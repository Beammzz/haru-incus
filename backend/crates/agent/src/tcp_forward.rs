//! Raw TCP forwarding to an instance's IPv4 address: stream kind
//! `tcp.forward {project?, instance, port}`. Used by the hub's RD Gateway to
//! reach port 3389 (or a custom port) inside a running instance.
//!
//! The addresses in an instance's state are what the guest says they are, so
//! they are only taken as a hint. Which cards it has, their MAC addresses and
//! the host's end of each come from its config, which the guest can't write.
//! The connection goes out of that end only ([`connect`]), and nothing is sent
//! to a machine with another MAC address.

use std::collections::BTreeSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::AsRawFd;
use std::time::Duration;

use hyper::Method;
use protocol::{RpcError, STREAM_CHUNK};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};

use crate::incus::{Incus, err, instance_path, parse, plain_name};
use crate::streams::{Input, StreamEnd, StreamIo};

/// TCP connect to the instance must finish within this.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout for probing whether a guest port speaks RDP.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// TPKT v3 + X.224 Connection Request (0xE0) with RDP_NEG_REQ (SSL | HYBRID).
const RDP_X224_CR: [u8; 19] = [
    0x03, 0x00, // TPKT version 3, reserved 0
    0x00, 0x13, // TPKT length = 19
    0x0e, // X.224 length indicator = 14
    0xe0, // X.224 Connection Request (CR)
    0x00, 0x00, // DST-REF
    0x00, 0x00, // SRC-REF
    0x00, // CLASS 0
    0x01, 0x00, // RDP_NEG_REQ: type=0x01, flags=0x00
    0x08, 0x00, // RDP_NEG_REQ: length=8
    0x03, 0x00, 0x00, 0x00, // requestedProtocols = PROTOCOL_SSL | PROTOCOL_HYBRID
];

#[derive(Deserialize)]
struct TcpForwardArgs {
    project: Option<String>,
    instance: String,
    port: u16,
}

/// A card of an instance, as its config has it.
#[derive(Debug, Clone, PartialEq)]
struct Card {
    /// Its name among the instance's devices.
    name: String,
    /// In lower case.
    mac: String,
    /// The host's network device that the card is reached over.
    device: String,
}

/// Where an instance is reached.
#[derive(Debug)]
struct Place {
    addr: SocketAddr,
    card: Card,
}

/// The path of the instance `name`, from that of its state.
fn record_path(name: &str, state_path: &str) -> String {
    state_path.replacen(&format!("/{name}/state"), &format!("/{name}"), 1)
}

async fn metadata(incus: &Incus, path: &str) -> Result<Value, RpcError> {
    let (status, mut body) = incus.call(Method::GET, path, None).await?;
    if status == 404 {
        return Err(err(
            "not_found",
            incus_error_text(&body, "instance not found"),
        ));
    }
    if status >= 400 || body["type"].as_str() == Some("error") {
        return Err(err("incus_error", incus_error_text(&body, "Incus error")));
    }
    Ok(body["metadata"].take())
}

async fn find(incus: &Incus, args: &TcpForwardArgs) -> Result<Place, RpcError> {
    if args.port == 0 {
        return Err(err("bad_args", "port must be 1..=65535"));
    }
    if !plain_name(&args.instance) {
        return Err(err("bad_args", "invalid instance name"));
    }

    let state_path = instance_path(args.project.as_deref(), &args.instance, "state")?;
    let state = metadata(incus, &state_path).await?;
    if state["status"].as_str() != Some("Running") {
        return Err(err("not_running", "instance is not running"));
    }
    let record_path = record_path(&args.instance, &state_path);
    let cards = cards(&metadata(incus, &record_path).await?);
    if cards.is_empty() {
        return Err(err(
            "no_address",
            "instance has no network card on a bridge of the host",
        ));
    }
    let own = own_addresses().map_err(|e| err("io_error", format!("host addresses: {e}")))?;
    let Some((ip, card)) = pick_ipv4(&state["network"], &cards, &own) else {
        return Err(err(
            "no_address",
            "instance has no IPv4 address on a network card that Incus gave it",
        ));
    };
    let addr = SocketAddr::from((ip, args.port));
    Ok(Place { addr, card })
}

/// The cards of the instance `record` that the host has its own end of: on a
/// bridge, or a pair of devices.
fn cards(record: &Value) -> Vec<Card> {
    let text = |value: &Value| value.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let config = &record["expanded_config"];
    let devices = record["expanded_devices"].as_object();
    let nics = devices.into_iter().flatten();
    nics.filter(|(_, device)| device["type"] == "nic")
        .filter_map(|(name, device)| {
            let volatile = |key: &str| text(&config[format!("volatile.{name}.{key}")]);
            let mac = text(&device["hwaddr"]).or_else(|| volatile("hwaddr"))?;
            // The device of a managed bridge has the network's name.
            let host_end = match device["nictype"].as_str() {
                Some("bridged") => text(&device["parent"]).or_else(|| text(&device["network"])),
                Some("routed" | "p2p") => volatile("host_name"),
                None | Some("") => text(&device["network"]),
                Some(_) => None,
            };
            Some(Card {
                name: name.clone(),
                mac: mac.to_ascii_lowercase(),
                device: host_end?,
            })
        })
        .collect()
}

/// Every IPv4 address of the host.
fn own_addresses() -> io::Result<BTreeSet<Ipv4Addr>> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `list` is valid for the write of one pointer.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut own = BTreeSet::new();
    let mut next = list;
    // SAFETY: the list is what `getifaddrs` gave, not freed yet; an address of
    // the family `AF_INET` is a `sockaddr_in`.
    while let Some(entry) = unsafe { next.as_ref() } {
        next = entry.ifa_next;
        if let Some(addr) = unsafe { entry.ifa_addr.as_ref() }
            && i32::from(addr.sa_family) == libc::AF_INET
        {
            let addr = unsafe { &*entry.ifa_addr.cast::<libc::sockaddr_in>() };
            own.insert(Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr)));
        }
    }
    // SAFETY: from `getifaddrs`, and nothing of it is used any more.
    unsafe { libc::freeifaddrs(list) };
    Ok(own)
}

/// Connect to `place` over the host's end of its card and no other way, and
/// see that it is that card which answered, before anything is sent.
async fn connect(place: &Place) -> io::Result<TcpStream> {
    let Place { addr, card } = place;
    let socket = TcpSocket::new_v4()?;
    socket.bind_device(Some(card.device.as_bytes()))?;
    // Not through a router either.
    let on: libc::c_int = 1;
    // SAFETY: the socket is open, and `on` is a `c_int` of the size given.
    let set = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_DONTROUTE,
            (&raw const on).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if set != 0 {
        return Err(io::Error::last_os_error());
    }
    let tcp = socket.connect(*addr).await?;
    let table = tokio::fs::read_to_string("/proc/self/net/arp").await?;
    let SocketAddr::V4(addr) = addr else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    if neighbour(&table, *addr.ip(), &card.device).as_ref() != Some(&card.mac) {
        return Err(io::Error::other(format!(
            "{} is another machine's address",
            addr.ip()
        )));
    }
    Ok(tcp)
}

/// The MAC address that `ip` has on `device`, from the kernel's table of
/// neighbours.
fn neighbour(table: &str, ip: Ipv4Addr, device: &str) -> Option<String> {
    /// The entry has an address.
    const COMPLETE: u32 = 0x2;
    table.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [address, _, flags, mac, _, on] = fields[..] else {
            return None;
        };
        let flags = u32::from_str_radix(flags.strip_prefix("0x")?, 16).ok()?;
        let is_it = address.parse() == Ok(ip) && on == device && flags & COMPLETE != 0;
        is_it.then(|| mac.to_ascii_lowercase())
    })
}

/// RPC op `tcp.probe_rdp {project?, instance, port}`: verify the instance's
/// TCP port is reachable and responds to an RDP X.224 Connection Request with
/// an X.224 Connection Confirm (`0xD0`).
pub async fn probe_rdp(incus: &Incus, args: Value) -> Result<Value, RpcError> {
    let args: TcpForwardArgs = parse(args)?;
    let place = find(incus, &args).await?;
    let port = args.port;
    let tcp = match tokio::time::timeout(PROBE_TIMEOUT, connect(&place)).await {
        Ok(Ok(tcp)) => tcp,
        Ok(Err(e)) => {
            return Err(err(
                "connect_failed",
                format!("port {port} on {} is not reachable: {e}", args.instance),
            ));
        }
        Err(_) => {
            return Err(err(
                "connect_failed",
                format!("connecting to port {port} on {} timed out", args.instance),
            ));
        }
    };
    probe(tcp, port, &args.instance).await?;
    Ok(json!({ "ok": true }))
}

async fn probe(mut tcp: TcpStream, port: u16, instance: &str) -> Result<(), RpcError> {
    let probe = async {
        tcp.write_all(&RDP_X224_CR).await?;
        let mut head = [0u8; 6];
        tcp.read_exact(&mut head).await?;
        let _ = tcp.shutdown().await;
        Ok::<[u8; 6], std::io::Error>(head)
    };

    let head = match tokio::time::timeout(PROBE_TIMEOUT, probe).await {
        Ok(Ok(head)) => head,
        Ok(Err(_)) | Err(_) => {
            return Err(err(
                "not_rdp",
                format!(
                    "port {port} on {instance} is open but did not respond with the RDP protocol"
                ),
            ));
        }
    };

    let tpkt_len = u16::from_be_bytes([head[2], head[3]]);
    let is_rdp =
        head[0] == 0x03 && head[1] == 0x00 && tpkt_len >= 11 && head[4] >= 6 && head[5] == 0xd0;
    if !is_rdp {
        return Err(err(
            "not_rdp",
            format!("port {port} on {instance} is open but did not respond with the RDP protocol"),
        ));
    }
    Ok(())
}

/// Stream kind `tcp.forward {project?, instance, port}`: resolve the instance's
/// IPv4 address from Incus and relay a raw TCP connection to `<ipv4>:<port>`.
pub async fn forward(incus: &Incus, args: Value, io: StreamIo) -> StreamEnd {
    let args: TcpForwardArgs = match parse(args) {
        Ok(args) => args,
        Err(e) => return e.into(),
    };
    let place = match find(incus, &args).await {
        Ok(place) => place,
        Err(e) => return e.into(),
    };
    let addr = place.addr;

    let tcp = match tokio::time::timeout(CONNECT_TIMEOUT, connect(&place)).await {
        Ok(Ok(tcp)) => tcp,
        Ok(Err(e)) => {
            return err("connect_failed", format!("cannot connect to {addr}: {e}")).into();
        }
        Err(_) => return err("connect_failed", format!("connecting to {addr} timed out")).into(),
    };
    let _ = tcp.set_nodelay(true);

    relay(tcp, io).await
}

/// Relay bytes between an already-connected `tcp` socket and `io`.
async fn relay(tcp: TcpStream, mut io: StreamIo) -> StreamEnd {
    if io.output.opened().await.is_err() {
        return StreamEnd::default();
    }
    let (mut rd, mut wr) = tcp.into_split();
    let mut buf = vec![0u8; 4 * STREAM_CHUNK];

    let read_from_tcp = async {
        loop {
            match rd.read(&mut buf).await {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    if io.output.data(&buf[..n]).await.is_err() {
                        return Ok(());
                    }
                }
                Err(e) => return Err(err("io_error", format!("tcp read: {e}"))),
            }
        }
    };

    let write_to_tcp = async {
        while let Some(input) = io.input.recv().await {
            if let Input::Data(bytes) = input
                && let Err(e) = wr.write_all(&bytes).await
            {
                return Err(err("io_error", format!("tcp write: {e}")));
            }
        }
        let _ = wr.shutdown().await;
        Ok(())
    };

    let res: Result<(), RpcError> = tokio::select! {
        r = read_from_tcp => r,
        w = write_to_tcp => w,
    };

    match res {
        Ok(()) => StreamEnd::default(),
        Err(e) => e.into(),
    }
}

fn incus_error_text(body: &Value, fallback: &str) -> String {
    body["error"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

/// Whether a machine other than this host can have `ip`. `own` are the host's.
fn is_another_machines(ip: Ipv4Addr, own: &BTreeSet<Ipv4Addr>) -> bool {
    !(ip.octets()[0] == 0
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || own.contains(&ip))
}

/// Pick the instance's main IPv4 address from Incus's `state.network` object,
/// and the card it is on. Only interfaces with the MAC address of one of
/// `cards` count, by interface name.
fn pick_ipv4(
    network: &Value,
    cards: &[Card],
    own: &BTreeSet<Ipv4Addr>,
) -> Option<(Ipv4Addr, Card)> {
    let mut ifaces: Vec<(&String, &Value)> = network.as_object()?.iter().collect();
    // Bridges and the like inside the guest come last.
    ifaces.sort_by_key(|(name, _)| {
        let is_internal = *name == "docker0" || name.starts_with("br-") || name.starts_with("veth");
        (is_internal, name.as_str())
    });
    ifaces.into_iter().find_map(|(name, iface)| {
        // Without an agent in a VM, Incus itself tells the address of each
        // device, by the device's name.
        let card = match iface["hwaddr"].as_str().filter(|mac| !mac.is_empty()) {
            Some(mac) => cards.iter().find(|c| c.mac.eq_ignore_ascii_case(mac))?,
            None => cards.iter().find(|c| c.name == *name)?,
        };
        let addresses = iface["addresses"].as_array().into_iter().flatten();
        let ip = addresses
            .filter(|a| a["family"] == "inet" && a["scope"] == "global")
            .filter_map(|a| a["address"].as_str()?.parse().ok())
            .find(|ip| is_another_machines(*ip, own))?;
        Some((ip, card.clone()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MAC: &str = "10:66:6a:00:00:01";

    fn card(name: &str, mac: &str) -> Card {
        Card {
            name: name.into(),
            mac: mac.into(),
            device: "incusbr0".into(),
        }
    }

    fn iface(mac: &str, addresses: &[&str]) -> Value {
        let global = |ip: &&str| json!({"family": "inet", "scope": "global", "address": ip});
        let addresses: Vec<Value> = addresses.iter().map(global).collect();
        json!({"hwaddr": mac, "addresses": addresses})
    }

    fn picked(network: Value, cards: &[Card]) -> Option<String> {
        let own = BTreeSet::from([Ipv4Addr::new(10, 0, 0, 1)]);
        pick_ipv4(&network, cards, &own).map(|(ip, card)| format!("{ip} {}", card.name))
    }

    #[test]
    fn picks_the_address_of_a_card() {
        let cards = [card("eth0", MAC), card("lan", "10:66:6a:00:00:02")];
        let net = json!({
            "lo": iface("", &["127.0.0.1"]),
            "docker0": iface("02:42:00:00:00:01", &["172.17.0.1"]),
            "eth0": {"hwaddr": MAC.to_uppercase(), "addresses": [
                {"family": "inet6", "scope": "link", "address": "fe80::1"},
                {"family": "inet", "scope": "link", "address": "10.0.0.41"},
                {"family": "inet", "scope": "global", "address": "10.0.0.42"},
            ]},
            "eth1": iface("10:66:6a:00:00:02", &["192.0.2.42"]),
        });
        assert_eq!(picked(net.clone(), &cards).unwrap(), "10.0.0.42 eth0");
        assert_eq!(picked(net.clone(), &cards[1..]).unwrap(), "192.0.2.42 lan");
        assert_eq!(picked(net, &[]), None);
    }

    /// A guest may have its card in a bridge of its own, which then has the
    /// address, but one of another name goes first.
    #[test]
    fn a_bridge_in_the_guest_comes_last() {
        let bridge = iface(MAC, &["10.0.0.7"]);
        let net = json!({"br-1": bridge, "eth0": iface(MAC, &["10.0.0.8"])});
        let cards = [card("eth0", MAC)];
        assert_eq!(picked(net, &cards).unwrap(), "10.0.0.8 eth0");
        assert_eq!(
            picked(json!({"br-1": bridge}), &cards).unwrap(),
            "10.0.0.7 eth0"
        );
    }

    /// What can't be the guest's is passed over, not taken for an end.
    #[test]
    fn skips_addresses_that_are_not_the_guests() {
        let cards = [card("eth0", MAC)];
        let bad = [
            "127.0.0.1",
            "0.0.0.0",
            "0.1.2.3",
            "169.254.0.9",
            "224.0.0.5",
            "255.255.255.255",
            "10.0.0.1",
            "10.0.0",
        ];
        assert_eq!(picked(json!({"eth0": iface(MAC, &bad)}), &cards), None);
        let mut some = bad.to_vec();
        some.push("10.0.0.9");
        let net = json!({"eth0": iface(MAC, &some)});
        assert_eq!(picked(net, &cards).unwrap(), "10.0.0.9 eth0");
    }

    /// A VM without Incus's agent, such as a Windows one: by the device's name.
    #[test]
    fn a_state_without_a_mac_address() {
        let cards = [card("lan", MAC)];
        let net = json!({"lan": iface("", &["10.0.0.9"])});
        assert_eq!(picked(net, &cards).unwrap(), "10.0.0.9 lan");
        assert_eq!(
            picked(json!({"eth0": iface("", &["10.0.0.9"])}), &cards),
            None
        );
    }

    #[test]
    fn the_hosts_end_of_each_card() {
        let nic = |rest: Value| {
            let mut nic = json!({"type": "nic"});
            for (key, value) in rest.as_object().unwrap() {
                nic[key] = value.clone();
            }
            nic
        };
        let record = json!({
            "expanded_config": {
                "volatile.a.hwaddr": "10:66:6A:00:00:0A",
                "volatile.b.hwaddr": "10:66:6a:00:00:0b",
                "volatile.c.hwaddr": "10:66:6a:00:00:0c",
                "volatile.c.host_name": "vethc",
                "volatile.d.hwaddr": "10:66:6a:00:00:0d",
                "volatile.e.hwaddr": "10:66:6a:00:00:0e",
                "volatile.g.hwaddr": "10:66:6a:00:00:10",
            },
            "expanded_devices": {
                "a": nic(json!({"network": "incusbr0"})),
                "b": nic(json!({"nictype": "bridged", "parent": "br0", "hwaddr": "10:66:6a:00:00:ff"})),
                "c": nic(json!({"nictype": "routed", "parent": "eth0"})),
                "d": nic(json!({"nictype": "macvlan", "parent": "eth0"})),
                "e": nic(json!({"nictype": "p2p"})),
                "f": nic(json!({"network": "no-mac"})),
                "g": {"type": "disk", "path": "/", "network": "incusbr0"},
            },
        });
        let cards = cards(&record);
        let cards: Vec<_> = cards
            .iter()
            .map(|c| [c.name.as_str(), &c.mac, &c.device])
            .collect();
        assert_eq!(
            cards,
            [
                ["a", "10:66:6a:00:00:0a", "incusbr0"],
                ["b", "10:66:6a:00:00:ff", "br0"],
                ["c", "10:66:6a:00:00:0c", "vethc"],
            ]
        );
    }

    #[test]
    fn neighbours_by_address_and_device() {
        let table = "\
IP address       HW type     Flags       HW address            Mask     Device
10.0.0.42        0x1         0x2         10:66:6A:00:00:01     *        incusbr0
10.0.0.42        0x1         0x2         10:66:6a:00:00:02     *        eth0
10.0.0.43        0x1         0x0         00:00:00:00:00:00     *        incusbr0
10.0.0.44        0x1         0x6         10:66:6a:00:00:04     *        incusbr0
";
        let of = |ip: [u8; 4], device: &str| neighbour(table, Ipv4Addr::from(ip), device);
        assert_eq!(of([10, 0, 0, 42], "incusbr0").as_deref(), Some(MAC));
        assert_eq!(
            of([10, 0, 0, 42], "eth0").as_deref(),
            Some("10:66:6a:00:00:02")
        );
        assert_eq!(of([10, 0, 0, 42], "incusbr1"), None);
        assert_eq!(of([10, 0, 0, 43], "incusbr0"), None);
        assert!(of([10, 0, 0, 44], "incusbr0").is_some());
        assert_eq!(of([10, 0, 0, 4], "incusbr0"), None);
    }

    #[test]
    fn the_path_of_the_record() {
        let of = |project: Option<&str>, name: &str| {
            record_path(name, &instance_path(project, name, "state").unwrap())
        };
        assert_eq!(of(None, "win"), "/1.0/instances/win");
        assert_eq!(of(None, "state"), "/1.0/instances/state");
        assert_eq!(of(None, "stately"), "/1.0/instances/stately");
        assert_eq!(of(Some("a"), "win"), "/1.0/instances/win?project=a");
        assert_eq!(
            of(Some("state"), "stat"),
            "/1.0/instances/stat?project=state"
        );
    }

    #[test]
    fn the_host_knows_its_own_addresses() {
        assert!(own_addresses().unwrap().contains(&Ipv4Addr::LOCALHOST));
    }

    #[tokio::test]
    async fn probe_accepts_x224_connection_confirm() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 19];
            sock.read_exact(&mut req).await.unwrap();
            assert_eq!(req, RDP_X224_CR);
            // TPKT v3, len 19, X.224 CC (0xD0), RDP_NEG_RSP
            let resp: [u8; 19] = [
                0x03, 0x00, 0x00, 0x13, 0x0e, 0xd0, 0x00, 0x00, 0x12, 0x34, 0x00, 0x02, 0x00, 0x08,
                0x00, 0x02, 0x00, 0x00, 0x00,
            ];
            sock.write_all(&resp).await.unwrap();
        });
        probe(TcpStream::connect(addr).await.unwrap(), 3389, "win11")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn probe_rejects_non_rdp_banner() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"SSH-2.0-OpenSSH_9.6\r\n").await.unwrap();
        });
        let tcp = TcpStream::connect(addr).await.unwrap();
        let err = probe(tcp, 22, "web").await.unwrap_err();
        assert_eq!(err.code, "not_rdp");
    }
}
