//! `tcp.probe_rdp` and `tcp.forward`: what a guest says about its addresses
//! must not lead the agent to anything but that guest. A fake Incus on a unix
//! socket says where the instance is.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use axum::Router;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use protocol::{AgentMsg, RpcError};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UnixListener};
use tokio::time::timeout;

mod common;
use common::{HubEnd, ctx, fixture_root, start_session, temp_dir, until};

const MAC: &str = "10:66:6a:00:00:01";

fn reply(value: Option<Value>) -> Response {
    match value {
        Some(value) => axum::Json(json!({"type": "sync", "metadata": value})).into_response(),
        None => {
            let body = json!({"type": "error", "error": "Instance not found"});
            (StatusCode::NOT_FOUND, axum::Json(body)).into_response()
        }
    }
}

/// An Incus with the one instance `win`: its record, and the `network` of its
/// state.
async fn incus(record: Value, network: Value) -> PathBuf {
    let socket = temp_dir("forward").join("unix.socket");
    let state = json!({"status": "Running", "network": network});
    let of = move |name: String, value: Value| reply((name == "win").then_some(value));
    let app = Router::new()
        .route(
            "/1.0/instances/{name}",
            get(async move |Path(name): Path<String>| of(name, record)),
        )
        .route(
            "/1.0/instances/{name}/state",
            get(async move |Path(name): Path<String>| of(name, state)),
        );
    let listener = UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

/// `win`, with a card on the network `bridge`.
fn record(bridge: &str) -> Value {
    json!({
        "name": "win",
        "expanded_config": {"volatile.eth0.hwaddr": MAC},
        "expanded_devices": {
            "eth0": {"type": "nic", "name": "eth0", "network": bridge},
            "root": {"type": "disk", "path": "/", "pool": "default"},
        },
    })
}

fn says(name: &str, mac: &str, address: impl ToString) -> Value {
    json!({name: {"hwaddr": mac, "addresses": [
        {"family": "inet", "scope": "global", "address": address.to_string()},
    ]}})
}

async fn hub(record: Value, network: Value) -> HubEnd {
    let socket = incus(record, network).await;
    let mut hub = start_session(ctx(&socket, &fixture_root())).await;
    assert!(matches!(hub.next().await, AgentMsg::Hello(_)));
    hub
}

/// The error of the probe and that of the forward.
async fn refused(record: Value, network: Value, port: u16) -> [RpcError; 2] {
    let mut hub = hub(record, network).await;
    let args = json!({"instance": "win", "port": port});
    hub.send(json!({"type": "req", "id": 1, "op": "tcp.probe_rdp", "args": args}))
        .await;
    let res = until(&mut hub, |m| matches!(m, AgentMsg::Res { id: 1, .. })).await;
    let AgentMsg::Res {
        ok: false,
        error: Some(probe),
        ..
    } = res
    else {
        panic!("it was reached: {res:?}");
    };
    hub.send(json!({"type": "stream_open", "stream_id": 1, "kind": "tcp.forward", "args": args}))
        .await;
    let res = until(&mut hub, |m| {
        matches!(
            m,
            AgentMsg::StreamOpened { .. } | AgentMsg::StreamClose { .. }
        )
    })
    .await;
    let AgentMsg::StreamClose {
        error: Some(forward),
        ..
    } = res
    else {
        panic!("it was reached: {res:?}");
    };
    [probe, forward]
}

/// This machine's address towards others, if it has one.
fn own_address() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.200:9").ok()?;
    match socket.local_addr().unwrap() {
        SocketAddr::V4(addr) => Some(*addr.ip()),
        SocketAddr::V6(_) => None,
    }
}

/// The host's own services aren't the guest's: not on loopback, and not on
/// any other address that the host has.
#[tokio::test]
async fn a_guest_cannot_name_the_host() {
    let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut claims = vec![
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::new(127, 9, 9, 9),
        Ipv4Addr::UNSPECIFIED,
    ];
    claims.extend(own_address());
    for claim in claims {
        // Any device of the host; `lo` is one that is always there.
        for bridge in ["lo", "no-such-bridge"] {
            for error in refused(record(bridge), says("eth0", MAC, claim), port).await {
                assert_eq!(error.code, "no_address", "{claim}: {error:?}");
            }
        }
    }
    let knock = timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(knock.is_err(), "the host was connected to");
}

#[tokio::test]
async fn an_address_that_is_none_of_a_machine() {
    for claim in [
        "169.254.1.1",
        "224.0.0.1",
        "255.255.255.255",
        "0.1.2.3",
        "x",
    ] {
        for error in refused(record("lo"), says("eth0", MAC, claim), 3389).await {
            assert_eq!(error.code, "no_address", "{claim}: {error:?}");
        }
    }
}

/// Only the cards that Incus gave it count, by their MAC addresses.
#[tokio::test]
async fn an_address_on_no_card_of_the_instance() {
    let network = says("eth0", "10:66:6a:ff:ff:ff", "192.0.2.77");
    for error in refused(record("lo"), network, 3389).await {
        assert_eq!(error.code, "no_address", "{error:?}");
    }
}

/// A card that the host has no device of can't be told from another machine.
#[tokio::test]
async fn a_card_that_the_host_does_not_see() {
    for card in [
        json!({"type": "nic", "nictype": "macvlan", "parent": "lo"}),
        json!({"type": "nic", "nictype": "physical", "parent": "lo"}),
    ] {
        let mut record = record("lo");
        record["expanded_devices"]["eth0"] = card;
        let network = says("eth0", MAC, "192.0.2.77");
        for error in refused(record, network, 3389).await {
            assert_eq!(error.code, "no_address", "{error:?}");
            assert!(error.message.contains("bridge"), "{error:?}");
        }
    }
}

/// Runs `ip` with `args`, separated by spaces.
fn ip(args: &str) {
    let done = Command::new("ip").args(args.split(' ')).status();
    assert!(done.expect("no iproute2").success(), "ip {args}");
}

/// Takes the bridge and the namespaces away again.
struct Net;

impl Drop for Net {
    fn drop(&mut self) {
        for args in [
            "link del iuit-br",
            "netns del iuit-win",
            "netns del iuit-other",
            "link del iuit-lan",
            "netns del iuit-far",
        ] {
            let _ = Command::new("ip").args(args.split(' ')).status();
        }
    }
}

/// A namespace `iuit-<name>` whose `eth0` is on `bridge` (if there is one).
fn guest(name: &str, mac: &str, address: &str, bridge: Option<&str>) -> String {
    let (ns, veth) = (format!("iuit-{name}"), format!("iuit-{name}0"));
    ip(&format!("netns add {ns}"));
    ip(&format!(
        "link add {veth} type veth peer name eth0 address {mac} netns {ns}"
    ));
    if let Some(bridge) = bridge {
        ip(&format!("link set {veth} master {bridge}"));
    }
    ip(&format!("link set {veth} up"));
    ip(&format!("-n {ns} addr add {address}/24 dev eth0"));
    ip(&format!("-n {ns} link set eth0 up"));
    ip(&format!("-n {ns} link set lo up"));
    veth
}

/// Listen on 3389 in a namespace. Says `RDP` in its X.224 answer, then echoes.
fn listen_in(ns: &str) -> TcpListener {
    let ns = ns.to_owned();
    let listener = std::thread::spawn(move || {
        let file = std::fs::File::open(format!("/run/netns/{ns}")).unwrap();
        use std::os::fd::AsRawFd;
        // SAFETY: only this thread, which ends right after, changes its namespace.
        assert_eq!(
            unsafe { libc::setns(file.as_raw_fd(), libc::CLONE_NEWNET) },
            0
        );
        std::net::TcpListener::bind("0.0.0.0:3389").unwrap()
    });
    let listener = listener.join().unwrap();
    listener.set_nonblocking(true).unwrap();
    TcpListener::from_std(listener).unwrap()
}

async fn is_untouched(listener: &TcpListener, who: &str) {
    let knock = timeout(Duration::from_millis(300), listener.accept()).await;
    assert!(knock.is_err(), "{who} was connected to");
}

/// On a real bridge, with real guests: `sudo` and iproute2 needed, so it runs
/// only when asked for (`docs/guides/guide-dev-setup.md`).
#[tokio::test]
#[ignore = "needs root and iproute2"]
async fn on_a_real_bridge() {
    const OTHER_MAC: &str = "10:66:6a:00:00:02";
    let _net = Net;
    ip("link add iuit-br type bridge");
    ip("addr add 198.51.100.1/24 dev iuit-br");
    ip("link set iuit-br up");
    guest("win", MAC, "198.51.100.10", Some("iuit-br"));
    guest("other", OTHER_MAC, "198.51.100.11", Some("iuit-br"));
    // Behind another device of the host, as its LAN is.
    let far = guest("far", "10:66:6a:00:00:03", "203.0.113.9", None);
    ip(&format!("link property add dev {far} altname iuit-lan"));
    ip(&format!("addr add 203.0.113.1/24 dev {far}"));
    let (win, other, lan) = (
        listen_in("iuit-win"),
        listen_in("iuit-other"),
        listen_in("iuit-far"),
    );
    let host = TcpListener::bind("198.51.100.1:3389").await.unwrap();

    // What is the guest's is reached, on a managed network and on a bridge
    // that Incus doesn't manage, and carries data both ways.
    let unmanaged = json!({"type": "nic", "nictype": "bridged", "parent": "iuit-br",
        "hwaddr": MAC.to_uppercase()});
    let mut on_unmanaged = record("x");
    on_unmanaged["expanded_devices"]["eth0"] = unmanaged;
    for record in [record("iuit-br"), on_unmanaged] {
        let mut hub = hub(record, says("Ethernet", MAC, "198.51.100.10")).await;
        let args = json!({"instance": "win", "port": 3389});
        hub.send(json!({"type": "req", "id": 1, "op": "tcp.probe_rdp", "args": args}))
            .await;
        let (mut tcp, _) = timeout(Duration::from_secs(5), win.accept())
            .await
            .expect("the guest wasn't connected to")
            .unwrap();
        let mut request = [0; 19];
        tcp.read_exact(&mut request).await.unwrap();
        tcp.write_all(&[3, 0, 0, 19, 14, 0xd0, 0, 0, 1, 2, 0, 2, 0, 8, 0, 2, 0, 0, 0])
            .await
            .unwrap();
        let res = until(&mut hub, |m| matches!(m, AgentMsg::Res { id: 1, .. })).await;
        assert!(matches!(res, AgentMsg::Res { ok: true, .. }), "{res:?}");

        hub.send(
            json!({"type": "stream_open", "stream_id": 1, "kind": "tcp.forward", "args": args}),
        )
        .await;
        let (mut tcp, _) = timeout(Duration::from_secs(5), win.accept())
            .await
            .expect("the guest wasn't connected to")
            .unwrap();
        until(&mut hub, |m| matches!(m, AgentMsg::StreamOpened { .. })).await;
        hub.input(1, b"ping").await;
        let mut got = [0; 4];
        tcp.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ping");
    }

    // The bridge's own address, another guest's, and one on the host's LAN.
    for claim in ["198.51.100.1", "198.51.100.11", "203.0.113.9"] {
        let errors = refused(record("iuit-br"), says("eth0", MAC, claim), 3389).await;
        for error in errors {
            let codes = ["no_address", "connect_failed"];
            assert!(codes.contains(&error.code.as_str()), "{claim}: {error:?}");
        }
    }
    is_untouched(&host, "the host").await;
    is_untouched(&lan, "the LAN").await;
    // The other guest may see a connection, which ends without a byte.
    while let Ok(Ok((mut tcp, _))) = timeout(Duration::from_millis(300), other.accept()).await {
        let mut got = Vec::new();
        let _ = timeout(Duration::from_secs(2), tcp.read_to_end(&mut got))
            .await
            .expect("it was left open");
        assert!(got.is_empty(), "the other guest got {got:?}");
    }
}
