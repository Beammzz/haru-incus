//! Helpers shared by the agent's integration tests: temp dirs, a fixture
//! host root, a fake Incus on a unix socket and an in-memory link.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use agent::host_shell::HostShell;
use agent::incus::Incus;
use agent::link::{self, Ctx};
use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message as AxMessage, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use futures_util::StreamExt;
use protocol::{AgentMsg, Hello};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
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

/// Write an executable script via a child shell so the test process itself
/// never opens the executable inode for writing — avoiding Linux `ETXTBSY`
/// ("Text file busy") when another test thread calls `fork()` concurrently.
pub fn write_executable(path: &Path, body: &str) {
    let mut src = path.as_os_str().to_os_string();
    src.push(".src");
    let src = PathBuf::from(src);
    std::fs::write(&src, body).unwrap();
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", "rm -f \"$2\" && cat \"$1\" > \"$2\"", "sh"])
        .arg(&src)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .status()
        .unwrap();
    let _ = std::fs::remove_file(&src);
    assert!(status.success(), "writing {}: {status}", path.display());
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A fake `nix` that runs the shell script `body` on the arguments after the
/// features. Without those it fails, like the real one on a host that hasn't
/// enabled them.
pub fn write_fake_nix(path: &Path, body: &str) {
    let script = format!(
        r#"#!/bin/sh
set -eu
if [ "$1" != "--extra-experimental-features" ] || [ "$2" != "nix-command flakes" ]; then
    echo "error: experimental Nix feature 'nix-command' is disabled: $*" >&2
    exit 1
fi
shift 2
{body}"#
    );
    write_executable(path, &script);
}

/// Like the real one, it gives the unit none of its own environment, only the
/// `PATH` set with `--setenv` (here behind the fake tools).
pub fn write_fake_systemd_run(bin_dir: &Path, args_log: &Path) {
    let script = bin_dir.join("systemd-run");
    write_executable(
        &script,
        &format!(
            r#"#!/bin/sh
set -eu
printf '%s\n---\n' "$*" >> "{args_log}"
unit=""
unit_path="{bin_dir}"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --unit=*) unit="${{1#--unit=}}" ;;
        --setenv=PATH=*) unit_path="$unit_path:${{1#--setenv=PATH=}}" ;;
        --)
            shift
            break
            ;;
    esac
    shift
done
if [ -n "$unit" ]; then
    runfile="{bin_dir}/${{unit}}.running"
    : > "$runfile"
    (
        trap 'rm -f "$runfile"' EXIT
        env -i PATH="$unit_path" "$@"
    ) </dev/null >/dev/null 2>&1 &
else
    nohup env -i PATH="$unit_path" "$@" </dev/null >/dev/null 2>&1 &
fi
exit 0
"#,
            args_log = args_log.display(),
            bin_dir = bin_dir.display(),
        ),
    );
}

/// A fake `systemctl`: `is-active` says what `state_file` has, else whether the
/// fake `systemd-run` still runs the unit; a reboot or poweroff is only logged.
pub fn write_fake_systemctl(bin_dir: &Path, state_file: &Path, reboot_log: &Path) {
    let script = bin_dir.join("systemctl");
    write_executable(
        &script,
        &format!(
            r#"#!/bin/sh
set -eu
if [ "$1" = "is-active" ]; then
    shift
    if [ "${{1:-}}" = "--" ]; then
        shift
    fi
    unit="${{1:-}}"
    if [ -f "{state_file}" ]; then
        state="$(cat "{state_file}")"
    elif [ -n "$unit" ] && [ -f "{bin_dir}/${{unit}}.running" ]; then
        state="active"
    else
        state="inactive"
    fi
    printf '%s\n' "$state"
    case "$state" in
        active|activating) exit 0 ;;
        *) exit 3 ;;
    esac
fi
if [ "$1" = "reboot" ] || [ "$1" = "poweroff" ]; then
    printf '%s %s\n' "$1" "$(date +%s%3N)" >> "{reboot_log}"
    exit 0
fi
echo "unexpected systemctl args: $*" >&2
exit 1
"#,
            state_file = state_file.display(),
            bin_dir = bin_dir.display(),
            reboot_log = reboot_log.display(),
        ),
    );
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
/// answered `201 {"echo": true}`. `POST .../exec` and `.../console` are recorded
/// and take the next answer given with [`FakeIncus::refuse`] or [`FakeIncus::op`].
pub struct FakeIncus {
    pub socket: PathBuf,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    answers: Arc<Mutex<VecDeque<Answer>>>,
}

/// What the fake answers to the next exec or console.
enum Answer {
    Refuse(u16, String),
    Start(Arc<Op>),
}

/// How an operation ends: `metadata.return` and `err`.
#[derive(Clone, Default)]
pub struct OpEnd {
    pub code: Option<i32>,
    pub err: &'static str,
}

/// An exec or console operation: its two sockets and its end.
struct Op {
    end: OpEnd,
    /// Frames for the client on socket `0`, taken by that socket.
    output: Mutex<Option<mpsc::UnboundedReceiver<AxMessage>>>,
    seen: mpsc::UnboundedSender<OpSeen>,
    /// Whether the program reads socket `0`.
    reads: watch::Receiver<bool>,
    data_closed: watch::Sender<bool>,
}

/// What the client did on the sockets of an operation.
#[derive(Debug, PartialEq)]
pub enum OpSeen {
    Data(Vec<u8>),
    /// A text frame on `0`: real Incus ends the shell's input there.
    DataText(String),
    Control(String),
    DataClosed,
    ControlClosed,
}

/// The test's end of an operation: plays the program.
pub struct OpHandle {
    output: mpsc::UnboundedSender<AxMessage>,
    seen: mpsc::UnboundedReceiver<OpSeen>,
    reads: watch::Sender<bool>,
}

impl OpHandle {
    pub fn output(&self, bytes: &[u8]) {
        self.output.send(AxMessage::binary(bytes.to_vec())).unwrap();
    }

    /// The mark after the last output: an empty text frame.
    pub fn end_mark(&self) {
        self.output.send(AxMessage::text("")).unwrap();
    }

    /// Close socket `0` from Incus's side.
    pub fn close_data(&self) {
        self.output.send(AxMessage::Close(None)).unwrap();
    }

    /// Whether the program reads its input (it does at first).
    pub fn reads(&self, on: bool) {
        self.reads.send_replace(on);
    }

    pub async fn seen(&mut self) -> OpSeen {
        tokio::time::timeout(Duration::from_secs(10), self.seen.recv())
            .await
            .expect("the client should use the operation's sockets")
            .expect("operation gone")
    }

    /// Both sockets get closed by the client; data before that is skipped.
    pub async fn both_closed(&mut self) {
        let (mut data, mut control) = (false, false);
        while !(data && control) {
            match self.seen().await {
                OpSeen::DataClosed => data = true,
                OpSeen::ControlClosed => control = true,
                _ => {}
            }
        }
    }
}

#[derive(Clone)]
struct FakeState {
    seen: Arc<Mutex<Vec<Seen>>>,
    events: Arc<Vec<Value>>,
    answers: Arc<Mutex<VecDeque<Answer>>>,
    ops: Arc<Mutex<HashMap<String, Arc<Op>>>>,
}

impl FakeIncus {
    pub async fn start(events: Vec<Value>) -> FakeIncus {
        let socket = temp_dir("incus").join("unix.socket");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let state = FakeState {
            seen: seen.clone(),
            events: Arc::new(events),
            answers: Arc::default(),
            ops: Arc::default(),
        };
        let answers = state.answers.clone();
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
            .route("/1.0/etag", any(with_etag))
            .route("/1.0/instances/{name}/exec", post(start_op))
            .route(
                "/1.0/instances/{name}/console",
                post(start_op).fallback(record),
            )
            .route("/1.0/operations/{id}/websocket", get(op_ws))
            .route("/1.0/operations/{id}/wait", get(op_wait))
            .route("/1.0/binary", get(|| async { vec![0xffu8, 0xfe, 0x00] }))
            .route("/1.0/events", get(events_ws))
            .fallback(record)
            .with_state(state);
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        FakeIncus {
            socket,
            seen,
            answers,
        }
    }

    /// Answer the next exec or console with an error.
    pub fn refuse(&self, status: u16, error: &str) {
        let answer = Answer::Refuse(status, error.to_owned());
        self.answers.lock().unwrap().push_back(answer);
    }

    /// Start an operation for the next exec or console; it ends as `end`.
    pub fn op(&self, end: OpEnd) -> OpHandle {
        let (output, output_rx) = mpsc::unbounded_channel();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let (reads, reads_rx) = watch::channel(true);
        let op = Op {
            end,
            output: Mutex::new(Some(output_rx)),
            seen: seen_tx,
            reads: reads_rx,
            data_closed: watch::Sender::new(false),
        };
        let answer = Answer::Start(Arc::new(op));
        self.answers.lock().unwrap().push_back(answer);
        OpHandle {
            output,
            seen,
            reads,
        }
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// A version in `ETag`, and the `If-Match` that came.
async fn with_etag(headers: HeaderMap) -> impl IntoResponse {
    let if_match = headers.get("if-match").and_then(|v| v.to_str().ok());
    let body = json!({"type": "sync", "metadata": {"if_match": if_match}});
    ([("etag", "\"v1\"")], axum::Json(body))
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

async fn start_op(state: State<FakeState>, req: Request) -> Response {
    let (answers, ops) = (state.answers.clone(), state.ops.clone());
    record(state, req).await;
    let answer = answers.lock().unwrap().pop_front();
    match answer.expect("no exec or console expected") {
        Answer::Refuse(status, error) => {
            let body = json!({"type": "error", "error": error, "error_code": status});
            (StatusCode::from_u16(status).unwrap(), axum::Json(body)).into_response()
        }
        Answer::Start(op) => {
            let mut ops = ops.lock().unwrap();
            let id = format!("0f-{}", ops.len());
            ops.insert(id.clone(), op);
            let fds = json!({"0": format!("data-{id}"), "control": format!("control-{id}")});
            let body = json!({
                "type": "async",
                "status_code": 100,
                "operation": format!("/1.0/operations/{id}"),
                "metadata": {"id": id, "class": "websocket", "status": "Running", "metadata": {"fds": fds}},
            });
            (StatusCode::ACCEPTED, axum::Json(body)).into_response()
        }
    }
}

async fn op_ws(
    State(state): State<FakeState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    let op = state.ops.lock().unwrap()[&id].clone();
    let query = query.unwrap();
    if query == format!("secret=control-{id}") {
        return ws.on_upgrade(move |mut socket| async move {
            while let Some(Ok(msg)) = socket.recv().await {
                if let AxMessage::Text(t) = msg {
                    let _ = op.seen.send(OpSeen::Control(t.to_string()));
                }
            }
            let _ = op.seen.send(OpSeen::ControlClosed);
        });
    }
    assert_eq!(query, format!("secret=data-{id}"));
    ws.on_upgrade(move |socket| async move {
        use futures_util::SinkExt;
        let mut output = op.output.lock().unwrap().take().expect("one data socket");
        let mut reads = op.reads.clone();
        let (mut sink, mut stream) = socket.split();
        let write = async {
            while let Some(msg) = output.recv().await {
                let last = matches!(msg, AxMessage::Close(_));
                if sink.send(msg).await.is_err() || last {
                    break;
                }
            }
            std::future::pending::<()>().await
        };
        let read = async {
            loop {
                let _ = reads.wait_for(|on| *on).await;
                let seen = match stream.next().await {
                    Some(Ok(AxMessage::Binary(b))) => OpSeen::Data(b.to_vec()),
                    Some(Ok(AxMessage::Text(t))) => OpSeen::DataText(t.to_string()),
                    Some(Ok(AxMessage::Ping(_) | AxMessage::Pong(_))) => continue,
                    _ => break,
                };
                let _ = op.seen.send(seen);
            }
        };
        tokio::select! { () = write => {}, () = read => {} }
        let _ = op.seen.send(OpSeen::DataClosed);
        op.data_closed.send_replace(true);
    })
}

/// `Running` and no exit code until the client has closed socket `0`.
async fn op_wait(
    State(state): State<FakeState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> axum::Json<Value> {
    assert_eq!(query.as_deref(), Some("timeout=5"));
    let op = state.ops.lock().unwrap()[&id].clone();
    let mut closed = op.data_closed.subscribe();
    let ended = tokio::time::timeout(Duration::from_secs(5), closed.wait_for(|c| *c));
    let operation = if ended.await.is_err() {
        json!({"id": id, "status": "Running", "status_code": 103, "err": "", "metadata": {}})
    } else {
        let (status, code) = match op.end.err {
            "" => ("Success", 200),
            _ => ("Failure", 400),
        };
        let metadata = op.end.code.map_or(json!({}), |c| json!({"return": c}));
        json!({"id": id, "status": status, "status_code": code, "err": op.end.err, "metadata": metadata})
    };
    axum::Json(json!({"type": "sync", "status_code": 200, "metadata": operation}))
}

async fn events_ws(
    State(state): State<FakeState>,
    req: axum::extract::RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    assert_eq!(
        req.0.as_deref(),
        Some("type=lifecycle,operation&all-projects=true")
    );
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
        host_shell: HostShell {
            program: "/nonexistent".into(),
            args: vec![],
            user: "nobody".into(),
        },
        sftp_server: None,
        state_dir: root.join("var/lib/incus-ui-agent"),
        update: None,
        is_hub_host: false,
        updates: agent::updates::Updates::new(),
        pulse: agent::pulse::Pulse::default(),
    })
}

/// A link context without Incus, for host shells that run `host_shell`.
pub fn shell_ctx(host_shell: HostShell) -> Arc<Ctx> {
    let root = fixture_root();
    Arc::new(Ctx {
        incus: Incus::new("/nonexistent"),
        state_dir: root.join("var/lib/incus-ui-agent"),
        root,
        host_shell,
        sftp_server: None,
        update: None,
        is_hub_host: false,
        updates: agent::updates::Updates::new(),
        pulse: agent::pulse::Pulse::default(),
    })
}

/// The absolute path of a program on the tests' `PATH`.
pub fn which(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").unwrap();
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
        .unwrap_or_else(|| panic!("{name} is not on the PATH"))
}

/// OpenSSH's `sftp-server`, which is on no `PATH`: the Nix dev shell gives it.
pub fn sftp_server() -> PathBuf {
    std::env::var_os("SFTP_SERVER")
        .map(PathBuf::from)
        .into_iter()
        .chain(["/usr/lib/openssh/sftp-server".into()])
        .find(|file| file.is_file())
        .expect("set SFTP_SERVER to OpenSSH's sftp-server")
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
        current_kernel: None,
        update_enabled: false,
        allow_reboot: false,
        reboot_note: None,
        is_hub_host: false,
        projects: true,
    }
}

/// What the hub gets about streams.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Frame {
    Msg(AgentMsg),
    Data(u32, Vec<u8>),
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

    /// The next message about streams, or data of one. Replies count too;
    /// `hello`, events and stats are skipped.
    pub async fn next_stream(&mut self) -> Frame {
        let next = async {
            loop {
                match self.ws.next().await.expect("link open").expect("frame") {
                    Message::Binary(b) => {
                        let (id, data) = protocol::frame::decode(&b).unwrap();
                        assert!(data.len() <= protocol::STREAM_CHUNK, "{} bytes", data.len());
                        return Frame::Data(id, data.to_vec());
                    }
                    Message::Text(t) => match serde_json::from_str(&t).unwrap() {
                        AgentMsg::Hello(_) | AgentMsg::Event { .. } | AgentMsg::Stats { .. } => {}
                        msg => return Frame::Msg(msg),
                    },
                    _ => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), next)
            .await
            .expect("the agent should send something")
    }

    pub async fn input(&mut self, stream_id: u32, bytes: &[u8]) {
        use futures_util::SinkExt;
        let frame = protocol::frame::encode(stream_id, bytes);
        self.ws.send(Message::binary(frame)).await.unwrap();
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

/// What this thread logs, while it lives.
pub struct Log {
    text: Arc<Mutex<Vec<u8>>>,
    _guard: tracing::subscriber::DefaultGuard,
}

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    pub fn start() -> Log {
        // While `tracing` knows only one subscriber, the first thread to log a line
        // decides whether it is ever logged, even if that thread has none.
        static SECOND: OnceLock<tracing::Dispatch> = OnceLock::new();
        SECOND.get_or_init(|| tracing::Dispatch::new(tracing_subscriber::registry()));

        let text = Arc::new(Mutex::new(Vec::new()));
        let writer = text.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || LogWriter(writer.clone()))
            .finish();
        Log {
            text,
            _guard: tracing::subscriber::set_default(subscriber),
        }
    }

    pub fn text(&self) -> String {
        String::from_utf8(self.text.lock().unwrap().clone()).unwrap()
    }
}

/// What came with one `POST`.
#[derive(Debug, Default)]
pub struct Posted {
    /// The request line and the headers, in lower case.
    pub head: String,
    /// The same as they came.
    pub raw_head: String,
    pub body: Vec<u8>,
    /// Whether the body came to its proper end.
    pub ended: bool,
}

/// What a socket that acts as Incus does with a `POST`.
#[derive(Clone, Copy)]
pub enum OnPost {
    Takes,
    /// Answers an error before it has the body, as when its disk is full.
    Refuses,
    /// Reads no body.
    Hangs,
}

/// Take a chunked `POST`, answer it with `operation` if its body is ended, and
/// tell what came.
pub async fn take_post(
    stream: UnixStream,
    on: OnPost,
    operation: &str,
    tx: mpsc::UnboundedSender<Posted>,
) {
    let mut stream = BufReader::new(stream);
    let mut posted = Posted::default();
    while !posted.raw_head.ends_with("\r\n\r\n") {
        if stream.read_line(&mut posted.raw_head).await.unwrap() == 0 {
            return;
        }
    }
    posted.head = posted.raw_head.to_lowercase();
    // The link asks for the version by itself.
    if posted.head.starts_with("get ") {
        return;
    }
    match on {
        OnPost::Takes => {}
        OnPost::Refuses => {
            let body = json!({"type": "error", "error": "no space left on device"});
            answer(&mut stream, "500 Internal Server Error", &body).await;
            let _ = stream.get_mut().shutdown().await;
            let _ = stream.read_to_end(&mut Vec::new()).await;
            return;
        }
        OnPost::Hangs => std::future::pending().await,
    }
    loop {
        let mut size = String::new();
        if stream.read_line(&mut size).await.unwrap_or(0) == 0 {
            break;
        }
        let size = usize::from_str_radix(size.trim(), 16).unwrap();
        let mut chunk = vec![0; size + 2];
        if stream.read_exact(&mut chunk).await.is_err() {
            break;
        }
        if size == 0 {
            posted.ended = true;
            break;
        }
        posted.body.extend(&chunk[..size]);
    }
    if posted.ended {
        let body = json!({"type": "async", "operation": operation, "metadata": {}});
        answer(&mut stream, "202 Accepted", &body).await;
    }
    let _ = tx.send(posted);
}

async fn answer(stream: &mut BufReader<UnixStream>, status: &str, body: &Value) {
    let body = body.to_string();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all((head + &body).as_bytes()).await.unwrap();
}
