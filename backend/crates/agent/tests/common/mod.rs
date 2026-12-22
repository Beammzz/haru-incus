//! Helpers shared by the agent's integration tests: temp dirs, a fixture
//! host root, a fake Incus on a unix socket and an in-memory link.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use agent::incus::Incus;
use agent::link::{self, Ctx};
use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message as AxMessage, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::StreamExt;
use protocol::{AgentMsg, Hello};
use serde_json::{Value, json};
use tokio::io::DuplexStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::Role;

/// A fresh empty directory under the system temp dir.
pub fn temp_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "iua-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A host root with the `/proc`, `/etc` and `/run` files the agent reads.
pub fn fixture_root() -> PathBuf {
    let root = temp_dir("root");
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("proc/uptime", "12345.67 99999.00\n");
    write("proc/loadavg", "0.52 0.40 0.30 1/200 999\n");
    write(
        "proc/meminfo",
        "MemTotal:       16384 kB\nMemFree:          512 kB\nMemAvailable:    4096 kB\n",
    );
    write("proc/sys/kernel/hostname", "host-a\n");
    write("proc/sys/kernel/osrelease", "7.3.8\n");
    write(
        "etc/os-release",
        "NAME=NixOS\nPRETTY_NAME=\"NixOS 26.05 (Test)\"\n",
    );
    std::fs::create_dir_all(root.join("run")).unwrap();
    std::os::unix::fs::symlink(
        "/nix/store/abc-nixos-system",
        root.join("run/current-system"),
    )
    .unwrap();
    root
}

/// A request the fake Incus received.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub content_type: Option<String>,
    pub body: String,
}

/// A fake Incus API on a unix socket: `GET /1.0` has a server version,
/// `GET /1.0/plain` answers plain text, `GET /1.0/slow` never answers, `GET /1.0/big` is over `MAX_BODY`,
/// `GET /1.0/ctrl` is `MAX_BODY` control characters (6 bytes each as JSON),
/// `GET /1.0/binary` is not UTF-8, `GET /1.0/instances/{name}` see [`instance_info`], `/1.0/events` is a WebSocket that
/// pushes `events` and then stays open, and anything else is recorded and
/// answered `201 {"echo": true}`.
pub struct FakeIncus {
    pub socket: PathBuf,
    pub seen: Arc<Mutex<Vec<Seen>>>,
}

#[derive(Clone)]
struct FakeState {
    seen: Arc<Mutex<Vec<Seen>>>,
    events: Arc<Vec<Value>>,
}

impl FakeIncus {
    pub async fn start(events: Vec<Value>) -> FakeIncus {
        let socket = temp_dir("incus").join("unix.socket");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let state = FakeState {
            seen: seen.clone(),
            events: Arc::new(events),
        };
        let app = Router::new()
            .route("/1.0", get(server_info))
            .route("/1.0/plain", get(|| async { "plain text" }))
            .route("/1.0/slow", get(std::future::pending::<&'static str>))
            .route(
                "/1.0/big",
                get(|| async { "a".repeat(agent::incus::MAX_BODY + 1) }),
            )
            .route(
                "/1.0/ctrl",
                get(|| async { "\u{1}".repeat(agent::incus::MAX_BODY) }),
            )
            .route(
                "/1.0/missing",
                get(|| async {
                    let body = json!({"type": "error", "error": "not found"});
                    (StatusCode::NOT_FOUND, axum::Json(body))
                }),
            )
            .route("/1.0/instances/{name}", get(instance_info).fallback(record))
            .route("/1.0/binary", get(|| async { vec![0xffu8, 0xfe, 0x00] }))
            .route("/1.0/events", get(events_ws))
            .fallback(record)
            .with_state(state);
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        FakeIncus { socket, seen }
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

async fn server_info() -> axum::Json<Value> {
    axum::Json(json!({
        "type": "sync",
        "status_code": 200,
        "metadata": { "environment": { "server_version": "7.0" } }
    }))
}

/// `gone` is unknown, `vm…` a virtual machine, any other name a container.
async fn instance_info(axum::extract::Path(name): axum::extract::Path<String>) -> Response {
    if name == "gone" {
        let body = json!({"type": "error", "error": "Instance not found"});
        return (StatusCode::NOT_FOUND, axum::Json(body)).into_response();
    }
    let kind = if name.starts_with("vm") {
        "virtual-machine"
    } else {
        "container"
    };
    axum::Json(json!({"type": "sync", "metadata": {"name": name, "type": kind}})).into_response()
}

async fn record(State(state): State<FakeState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes: Bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    state.seen.lock().unwrap().push(Seen {
        method: parts.method.to_string(),
        path: parts
            .uri
            .path_and_query()
            .map(|p| p.to_string())
            .unwrap_or_default(),
        content_type: parts
            .headers
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_owned()),
        body: String::from_utf8(bytes.to_vec()).unwrap(),
    });
    (StatusCode::CREATED, axum::Json(json!({ "echo": true }))).into_response()
}

async fn events_ws(
    State(state): State<FakeState>,
    req: axum::extract::RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    assert_eq!(req.0.as_deref(), Some("type=lifecycle,operation"));
    ws.on_upgrade(move |mut socket| async move {
        for e in state.events.iter() {
            if socket.send(AxMessage::text(e.to_string())).await.is_err() {
                return;
            }
        }
        while let Some(Ok(_)) = socket.recv().await {}
    })
}

/// A link context on `socket` and `root`.
pub fn ctx(socket: &Path, root: &Path) -> Arc<Ctx> {
    Arc::new(Ctx {
        incus: Incus::new(socket),
        root: root.to_owned(),
    })
}

pub fn test_hello() -> Hello {
    Hello {
        agent_version: "0.1.0".into(),
        protocol_version: protocol::PROTOCOL_VERSION,
        hostname: "host-a".into(),
        arch: "aarch64".into(),
        os: "NixOS".into(),
        kernel: "7.3.8".into(),
        incus_version: "7.0".into(),
        system: None,
        booted_kernel: None,
    }
}

/// The hub's end of an in-memory link whose agent end runs `link::session`.
pub struct HubEnd {
    pub ws: WebSocketStream<DuplexStream>,
    pub done: tokio::task::JoinHandle<anyhow::Result<()>>,
}

pub async fn start_session(ctx: Arc<Ctx>) -> HubEnd {
    start_session_buffered(ctx, 1 << 16).await
}

/// Like `start_session`, with `buffer` bytes in flight before writes block.
pub async fn start_session_buffered(ctx: Arc<Ctx>, buffer: usize) -> HubEnd {
    let (a, b) = tokio::io::duplex(buffer);
    let agent_ws = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
    let hub_ws = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
    let done = tokio::spawn(link::session(agent_ws, ctx, test_hello()));
    HubEnd { ws: hub_ws, done }
}

impl HubEnd {
    /// The next agent message (pings and pongs are skipped).
    pub async fn next(&mut self) -> AgentMsg {
        loop {
            match self.ws.next().await.expect("link open").expect("frame") {
                Message::Text(t) => return serde_json::from_str(&t).unwrap(),
                Message::Ping(_) | Message::Pong(_) => continue,
                other => panic!("unexpected frame {other:?}"),
            }
        }
    }

    pub async fn send(&mut self, v: Value) {
        use futures_util::SinkExt;
        self.ws.send(Message::text(v.to_string())).await.unwrap();
    }
}

/// Skip agent messages until one matches `pred`.
pub async fn until<F: FnMut(&AgentMsg) -> bool>(hub: &mut HubEnd, mut pred: F) -> AgentMsg {
    loop {
        let m = hub.next().await;
        if pred(&m) {
            return m;
        }
    }
}
