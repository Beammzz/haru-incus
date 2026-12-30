//! Raw TCP forwarding to an instance's IPv4 address: stream kind
//! `tcp.forward {project?, instance, port}`. Used by the hub's RD Gateway to
//! reach port 3389 (or a custom port) inside a running instance.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use hyper::Method;
use protocol::{RpcError, STREAM_CHUNK};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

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

async fn resolve_instance_addr(
    incus: &Incus,
    args: &TcpForwardArgs,
) -> Result<SocketAddr, RpcError> {
    if args.port == 0 {
        return Err(err("bad_args", "port must be 1..=65535"));
    }
    if !plain_name(&args.instance) {
        return Err(err("bad_args", "invalid instance name"));
    }

    let path = instance_path(args.project.as_deref(), &args.instance, "state")?;
    let (status, body) = incus.call(Method::GET, &path, None).await?;
    if status == 404 {
        return Err(err(
            "not_found",
            incus_error_text(&body, "instance not found"),
        ));
    }
    if status >= 400 || body["type"].as_str() == Some("error") {
        return Err(err("incus_error", incus_error_text(&body, "Incus error")));
    }

    let meta = &body["metadata"];
    if meta["status"].as_str() != Some("Running") {
        return Err(err("not_running", "instance is not running"));
    }
    let Some(ip) = pick_ipv4(&meta["network"]) else {
        return Err(err("no_address", "instance has no IPv4 address"));
    };

    Ok(SocketAddr::from((ip, args.port)))
}

/// RPC op `tcp.probe_rdp {project?, instance, port}`: verify the instance's
/// TCP port is reachable and responds to an RDP X.224 Connection Request with
/// an X.224 Connection Confirm (`0xD0`).
pub async fn probe_rdp(incus: &Incus, args: Value) -> Result<Value, RpcError> {
    let args: TcpForwardArgs = parse(args)?;
    let addr = resolve_instance_addr(incus, &args).await?;
    probe_rdp_addr(addr, &args.instance).await?;
    Ok(json!({ "ok": true }))
}

async fn probe_rdp_addr(addr: SocketAddr, instance: &str) -> Result<(), RpcError> {
    let mut tcp = match tokio::time::timeout(PROBE_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(tcp)) => tcp,
        Ok(Err(e)) => {
            return Err(err(
                "connect_failed",
                format!("port {} on {instance} is not reachable: {e}", addr.port()),
            ));
        }
        Err(_) => {
            return Err(err(
                "connect_failed",
                format!("connecting to port {} on {instance} timed out", addr.port()),
            ));
        }
    };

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
                    "port {} on {instance} is open but did not respond with the RDP protocol",
                    addr.port()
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
            format!(
                "port {} on {instance} is open but did not respond with the RDP protocol",
                addr.port()
            ),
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
    let addr = match resolve_instance_addr(incus, &args).await {
        Ok(addr) => addr,
        Err(e) => return e.into(),
    };

    let tcp = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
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

/// Pick the instance's main IPv4 address from Incus's `state.network` object.
/// Prefers non-internal interfaces (`eth*`, `en*`, etc.) over `docker0`/`br-*`/`veth*`,
/// sorted by interface name, skipping `lo` and non-global addresses.
fn pick_ipv4(network: &Value) -> Option<Ipv4Addr> {
    let map = network.as_object()?;
    let mut ifaces: Vec<(&String, &Value)> =
        map.iter().filter(|(k, _)| k.as_str() != "lo").collect();
    ifaces.sort_by_key(|(k, _)| k.as_str());

    let mut fallback = None;
    for (name, iface) in ifaces {
        let Some(addrs) = iface["addresses"].as_array() else {
            continue;
        };
        let is_internal = name == "docker0" || name.starts_with("br-") || name.starts_with("veth");
        for entry in addrs {
            if entry["family"].as_str() != Some("inet") || entry["scope"].as_str() != Some("global")
            {
                continue;
            }
            let Some(addr) = entry["address"]
                .as_str()
                .and_then(|s| s.parse::<Ipv4Addr>().ok())
            else {
                continue;
            };
            if !is_internal {
                return Some(addr);
            }
            if fallback.is_none() {
                fallback = Some(addr);
            }
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_main_ipv4_skipping_lo_and_docker() {
        let net = json!({
            "lo": {
                "addresses": [{"family": "inet", "scope": "local", "address": "127.0.0.1"}]
            },
            "docker0": {
                "addresses": [{"family": "inet", "scope": "global", "address": "172.17.0.1"}]
            },
            "eth0": {
                "addresses": [
                    {"family": "inet6", "scope": "link", "address": "fe80::1"},
                    {"family": "inet", "scope": "global", "address": "10.0.0.42"}
                ]
            }
        });
        assert_eq!(pick_ipv4(&net), Some(Ipv4Addr::new(10, 0, 0, 42)));
    }

    #[test]
    fn falls_back_to_internal_when_only_option() {
        let net = json!({
            "br-123": {
                "addresses": [{"family": "inet", "scope": "global", "address": "172.18.0.1"}]
            }
        });
        assert_eq!(pick_ipv4(&net), Some(Ipv4Addr::new(172, 18, 0, 1)));
    }

    #[test]
    fn returns_none_when_no_global_ipv4() {
        let net = json!({
            "lo": {
                "addresses": [{"family": "inet", "scope": "local", "address": "127.0.0.1"}]
            }
        });
        assert_eq!(pick_ipv4(&net), None);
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
        probe_rdp_addr(addr, "win11").await.unwrap();
    }

    #[tokio::test]
    async fn probe_rejects_non_rdp_banner() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"SSH-2.0-OpenSSH_9.6\r\n").await.unwrap();
        });
        let err = probe_rdp_addr(addr, "web").await.unwrap_err();
        assert_eq!(err.code, "not_rdp");
    }

    #[tokio::test]
    async fn probe_reports_closed_port() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let err = probe_rdp_addr(addr, "web").await.unwrap_err();
        assert_eq!(err.code, "connect_failed");
    }
}
