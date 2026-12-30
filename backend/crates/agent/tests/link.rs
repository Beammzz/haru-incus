//! Enrollment against the real hub over TLS, the link's pinning and `hello`,
//! and the 15 s timers (on tokio's paused clock).

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use agent::state::{self, State};
use agent::{enroll, info, link};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use protocol::{AgentMsg, EnrollToken};
use serde_json::{Value, json};
use server::agents::identity::Identity;
use server::agents::listener;
use server::app::AppState;
use server::auth::{create_user, session};
use server::clock::SystemClock;
use server::config::Config;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

mod common;
use common::{
    FakeIncus, OpEnd, OpSeen, ctx, fixture_root, start_session, start_session_buffered, temp_dir,
};

/// The real hub: its agent listener over TLS on 127.0.0.1, and its API
/// router (called in-process) for adding hosts.
struct Hub {
    state: AppState,
    session: String,
}

impl Hub {
    /// The hub's token lists a dead URL first, then the listener.
    async fn start() -> Hub {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        let dir = temp_dir("hub");
        let path = dir.join("hub.toml");
        std::fs::write(
            &path,
            format!(
                r#"
bind = "127.0.0.1:0"
agent_bind = "127.0.0.1:0"
agent_urls = ["https://127.0.0.1:1", "https://127.0.0.1:{port}"]
public_origin = "https://incus.example.com"
data_dir = "{}"
"#,
                dir.display()
            ),
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        let db = server::db::open_in_memory().await.unwrap();
        let state = AppState::new(
            config,
            Arc::new(SystemClock),
            db,
            Identity::generate(&[]).unwrap(),
        );
        create_user(
            &state.db,
            "alice",
            "correct horse battery",
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        )
        .await
        .unwrap();
        let session = session::create(&state.db, 1, SystemTime::now())
            .await
            .unwrap();
        tokio::spawn(listener::serve(tcp, state.clone()));
        Hub { state, session }
    }

    /// `POST /api/v1/hosts` and return the raw token.
    async fn add_host(&self, name: &str) -> String {
        let req = Request::post("/api/v1/hosts")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.session))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "name": name }).to_string()))
            .unwrap();
        let res = server::app::router(self.state.clone())
            .oneshot(req)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 16)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        body["token"].as_str().unwrap().to_owned()
    }
}

type Captured = (String, WebSocketStream<TlsStream<TcpStream>>);

/// A hub stand-in with `identity` that accepts one TLS connection and
/// WebSocket and hands it over with the client certificate's fingerprint.
/// The receiver errors if the handshake failed.
async fn capture_hub(identity: &Identity) -> (String, oneshot::Receiver<Captured>) {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://127.0.0.1:{}/", tcp.local_addr().unwrap().port());
    let acceptor = TlsAcceptor::from(Arc::new(listener::tls_config(identity).unwrap()));
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (stream, _) = tcp.accept().await.unwrap();
        let Ok(tls) = acceptor.accept(stream).await else {
            return;
        };
        let cert = tls.get_ref().1.peer_certificates().unwrap()[0].clone();
        let Ok(ws) = tokio_tungstenite::accept_async(tls).await else {
            return;
        };
        let _ = tx.send((protocol::fingerprint(&cert), ws));
    });
    (url, rx)
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn loaded(dir: &Path) -> State {
    state::load(dir).unwrap().expect("enrolled")
}

#[tokio::test]
async fn enroll_then_link_sends_hello_first() {
    let hub = Hub::start().await;
    let raw = hub.add_host("host-a").await;
    let token = EnrollToken::decode(&raw).unwrap();
    let dir = temp_dir("state").join("agent");

    enroll::enroll(&raw, &dir, false).await.unwrap();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join(state::KEY_FILE)), 0o600);
    assert_eq!(mode(&dir.join(state::CERT_FILE)), 0o600);
    let state = loaded(&dir);
    assert_eq!(state.hub.hub_urls, token.hub_urls);
    assert_eq!(state.hub.hub_fingerprint, hub.state.identity.fingerprint);
    assert_eq!(state.hub.host_id, token.host_id);
    let files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(files.len(), 3, "{files:?}");

    // The real hub's /agent takes the pinned certificate; the dead first URL is skipped.
    let (url, mut ws) = link::connect(&state).await.unwrap();
    assert_eq!(url.as_str(), token.hub_urls[1]);
    ws.close(None).await.unwrap();

    // Enrolled already: refused without --force, files unchanged.
    let key_before = std::fs::read(dir.join(state::KEY_FILE)).unwrap();
    let e = enroll::enroll(&raw, &dir, false).await.unwrap_err();
    assert!(format!("{e:#}").contains("--force"), "{e:#}");
    // --force with the used token: the hub says 403, and nothing is replaced.
    let e = enroll::enroll(&raw, &dir, true).await.unwrap_err();
    assert!(format!("{e:#}").contains(enroll::REFUSED), "{e:#}");
    assert_eq!(
        std::fs::read(dir.join(state::KEY_FILE)).unwrap(),
        key_before
    );

    // Hello is the first message on the link, from this host's facts.
    let incus = FakeIncus::start(vec![]).await;
    let root = fixture_root();
    let (url, rx) = capture_hub(&hub.state.identity).await;
    let mut state = state;
    state.hub.hub_urls = vec![url];
    let cert_fp = protocol::fingerprint(&state.cert_der);
    let run = tokio::spawn(link::run(state, ctx(&incus.socket, &root)));
    let (peer_fp, mut ws) = tokio::time::timeout(Duration::from_secs(10), rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(peer_fp, cert_fp);
    use futures_util::StreamExt;
    let Some(Ok(Message::Text(first))) = ws.next().await else {
        panic!("no text frame first")
    };
    let AgentMsg::Hello(hello) = serde_json::from_str(&first).unwrap() else {
        panic!("first message is not hello: {first}")
    };
    assert_eq!(hello.protocol_version, protocol::PROTOCOL_VERSION);
    assert_eq!(hello.agent_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(hello.hostname, "host-a");
    assert_eq!(hello.os, "NixOS 26.05 (Test)");
    assert_eq!(hello.kernel, "7.3.8");
    assert_eq!(hello.arch, std::env::consts::ARCH);
    assert_eq!(hello.incus_version, "7.0");
    assert_eq!(hello.system.as_deref(), Some("/nix/store/abc-nixos-system"));
    assert_eq!(hello.booted_kernel, None);
    assert_eq!(hello.current_kernel, None);
    assert!(!hello.update_enabled);
    assert!(!hello.allow_reboot);
    assert_eq!(hello.reboot_note, None);
    assert!(!hello.is_hub_host);
    run.abort();
}

#[tokio::test]
async fn link_refuses_hub_with_other_fingerprint() {
    let hub = Hub::start().await;
    let dir = temp_dir("state");
    enroll::enroll(&hub.add_host("host-a").await, &dir, false)
        .await
        .unwrap();

    // Another hub (another key) at the URL: the TLS handshake fails, no WebSocket.
    let other = Identity::generate(&[]).unwrap();
    let (url, rx) = capture_hub(&other).await;
    let mut state = loaded(&dir);
    state.hub.hub_urls = vec![url];
    let e = link::connect(&state).await.unwrap_err();
    assert!(
        format!("{e:#}").contains("does not match the pinned"),
        "{e:#}"
    );
    assert!(rx.await.is_err(), "the impostor got a WebSocket");

    // A token pinning another hub's fingerprint: enrollment fails, nothing is written.
    let mut token = EnrollToken::decode(&hub.add_host("host-b").await).unwrap();
    token.hub_fingerprint = other.fingerprint.clone();
    let dir = temp_dir("state").join("agent");
    let e = enroll::enroll(&token.encode(), &dir, false)
        .await
        .unwrap_err();
    assert!(
        format!("{e:#}").contains("does not match the pinned"),
        "{e:#}"
    );
    assert!(!dir.exists());
}

#[tokio::test(start_paused = true)]
async fn stats_pushed_every_15s() {
    let root = fixture_root();
    // No Incus: the event subscription just keeps retrying.
    let mut hub = start_session(ctx(&root.join("missing.socket"), &root)).await;
    let start = Instant::now();
    assert!(matches!(hub.next().await, AgentMsg::Hello(_)));
    let mut expected = serde_json::to_value(info::host_info(&root).unwrap()).unwrap();
    let fixed = expected.as_object_mut().unwrap();
    fixed.remove("disk_total");
    fixed.remove("disk_used");
    let mut at = Vec::new();
    while at.len() < 3 {
        if let AgentMsg::Stats { mut data } = hub.next().await {
            // Disk usage moves while tests run; the rest is fixed by the fixture.
            let obj = data.as_object_mut().unwrap();
            let total = obj.remove("disk_total").unwrap().as_u64().unwrap();
            let used = obj.remove("disk_used").unwrap().as_u64().unwrap();
            assert!(total > 0 && used <= total);
            assert_eq!(data, expected);
            at.push(start.elapsed().as_secs());
        }
    }
    assert_eq!(at, [15, 30, 45]);
}

/// The first push has a value already; none without `/proc/stat`, or when it
/// says nothing new.
#[tokio::test(start_paused = true)]
async fn stats_have_the_cpu_use_since_the_last_push() {
    let root = fixture_root();
    let stat = root.join("proc/stat");
    std::fs::write(&stat, "cpu  100 0 0 900 0 0 0 0 0 0\n").unwrap();
    let mut hub = start_session(ctx(&root.join("missing.socket"), &root)).await;
    assert!(matches!(hub.next().await, AgentMsg::Hello(_)));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut seen = Vec::new();
    let steps = [
        Some("cpu  150 0 0 1050 0 0 0 0 0 0\n"),
        Some("cpu  150 0 0 1050 0 0 0 0 0 0\n"),
        None,
        Some("cpu  160 0 0 1060 0 0 0 0 0 0\n"),
        Some("cpu  250 0 0 1070 0 0 0 0 0 0\n"),
    ];
    for text in steps {
        match text {
            Some(text) => std::fs::write(&stat, text).unwrap(),
            None => std::fs::remove_file(&stat).unwrap(),
        }
        let data = loop {
            if let AgentMsg::Stats { data } = hub.next().await {
                break data;
            }
        };
        seen.push(data["cpu_used"].as_f64());
    }
    assert_eq!(seen, [Some(0.25), None, None, None, Some(0.9)]);
}

#[tokio::test(start_paused = true)]
async fn silent_hub_drops_the_link() {
    let root = fixture_root();
    let hub = start_session(ctx(&root.join("missing.socket"), &root)).await;
    // The hub end never reads, so it never answers the pings.
    let start = Instant::now();
    let e = hub.done.await.unwrap().unwrap_err();
    assert!(format!("{e:#}").contains("nothing from the hub"), "{e:#}");
    assert_eq!(start.elapsed().as_secs(), 45);
    drop(hub.ws);
}

#[tokio::test(start_paused = true)]
async fn stuck_send_drops_the_link() {
    let root = fixture_root();
    // 16 bytes of buffer and a hub that never reads: even hello can't be written.
    let hub = start_session_buffered(ctx(&root.join("missing.socket"), &root), 16).await;
    let start = Instant::now();
    let e = tokio::time::timeout(Duration::from_secs(300), hub.done)
        .await
        .expect("the session gives up")
        .unwrap()
        .unwrap_err();
    assert!(format!("{e:#}").contains("timed out"), "{e:#}");
    assert_eq!(start.elapsed().as_secs(), 45);
    drop(hub.ws);
}

#[tokio::test]
async fn enroll_reads_token_from_stdin() {
    use std::io::Write;
    let hub = Hub::start().await;
    let token = hub.add_host("host-a").await;
    let dir = temp_dir("state");
    let out = tokio::task::spawn_blocking(move || {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_incus-ui-agent"))
            .env_remove("RUST_LOG")
            .args(["enroll", "-", "--state-dir"])
            .arg(&dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // Wrapped like a terminal would.
        let (a, b) = token.split_at(20);
        write!(child.stdin.take().unwrap(), "  {a}\n{b}\n").unwrap();
        (child.wait_with_output().unwrap(), dir)
    })
    .await
    .unwrap();
    let (out, dir) = out;
    assert!(out.status.success(), "{out:?}");
    assert!(state::load(&dir).unwrap().is_some());
}

/// The real binary with an instance's shell and a host shell open: whatever
/// `RUST_LOG` says, neither what is typed or shown nor the secrets of the Incus
/// sockets get into its log. The host shell ends when the agent does.
#[tokio::test]
async fn a_shell_never_reaches_the_log() {
    use futures_util::{SinkExt, StreamExt};
    let hub = Hub::start().await;
    for (name, level) in [
        ("host-a", "trace"),
        (
            "host-b",
            "info,tungstenite=trace,tungstenite::protocol::frame=trace,tungstenite::handshake=trace",
        ),
    ] {
        let dir = temp_dir("state");
        enroll::enroll(&hub.add_host(name).await, &dir, false)
            .await
            .unwrap();
        let (url, rx) = capture_hub(&hub.state.identity).await;
        let mut config = loaded(&dir).hub;
        config.hub_urls = vec![url];
        std::fs::write(dir.join(state::HUB_FILE), toml::to_string(&config).unwrap()).unwrap();

        let incus = FakeIncus::start(vec![]).await;
        let mut op = incus.op(OpEnd::default());
        // A `login` that only takes `-f harumi`, and says it is there.
        let login = dir.join("login");
        let script = "#!/bin/sh\ntest \"$*\" = '-f harumi' && echo pid $$ && read -r line && \
            echo host-$line && read -r line\n";
        common::write_executable(&login, script);
        std::fs::set_permissions(&login, std::fs::Permissions::from_mode(0o700)).unwrap();
        let log_file = dir.join("log");
        let mut agent = std::process::Command::new(env!("CARGO_BIN_EXE_incus-ui-agent"))
            .env("RUST_LOG", level)
            .args(["run", "--state-dir"])
            .arg(&dir)
            .arg("--incus-socket")
            .arg(&incus.socket)
            .args(["--shell-user", "harumi", "--login-program"])
            .arg(&login)
            .stderr(std::fs::File::create(&log_file).unwrap())
            .spawn()
            .unwrap();
        let shell = async {
            let (_, mut ws) = rx.await.unwrap();
            let open = json!({"type": "stream_open", "stream_id": 1, "kind": "incus.exec",
                "args": {"instance": "web-1", "command": ["sh"], "cols": 80, "rows": 24}});
            ws.send(Message::text(open.to_string())).await.unwrap();
            let typed = protocol::frame::encode(1, b"typed-text");
            ws.send(Message::binary(typed)).await.unwrap();
            assert_eq!(op.seen().await, OpSeen::Data(b"typed-text".to_vec()));
            op.output(b"shown-text");
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Binary(b) = msg {
                    assert!(b.ends_with(b"shown-text"));
                    break;
                }
            }

            let open = |id: u32| {
                json!({"type": "stream_open", "stream_id": id, "kind": "host.shell",
                    "args": {"cols": 80, "rows": 24}})
            };
            for id in [2, 3] {
                ws.send(Message::text(open(id).to_string())).await.unwrap();
            }
            let mut shown = [String::new(), String::new()];
            let mut typed = [false; 2];
            while !shown.iter().all(|s| s.contains("host-typed-too")) {
                if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
                    let (id, data) = protocol::frame::decode(&b).unwrap();
                    let i = id as usize - 2;
                    shown[i] += std::str::from_utf8(data).unwrap();
                    // Not before: the terminal's echo could land in the pid's line.
                    if !typed[i] && shown[i].contains('\n') {
                        typed[i] = true;
                        let typed = protocol::frame::encode(id, b"typed-too\r");
                        ws.send(Message::binary(typed)).await.unwrap();
                    }
                }
            }
            // One ends before the agent, one with it.
            let close = json!({"type": "stream_close", "stream_id": 2}).to_string();
            ws.send(Message::text(close)).await.unwrap();
            let pids = shown.map(|s| {
                let pid = s.lines().find_map(|l| l.strip_prefix("pid ")).unwrap();
                format!("/proc/{}", pid.trim())
            });
            while std::fs::exists(&pids[0]).unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(std::fs::exists(&pids[1]).unwrap());
            pids[1].clone()
        };
        let shell = tokio::time::timeout(Duration::from_secs(20), shell).await;
        // As systemd does.
        unsafe { libc::kill(agent.id() as libc::pid_t, libc::SIGTERM) };
        agent.wait().unwrap();
        let pid = shell.expect("the shells should work");
        for tries in 0.. {
            // Not ours to reap, so a zombie counts as gone.
            let stat = std::fs::read_to_string(format!("{pid}/stat")).unwrap_or_default();
            if stat.is_empty() || stat.contains(") Z ") {
                break;
            }
            assert!(tries < 500, "the host shell outlived the agent: {stat}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let log = std::fs::read_to_string(&log_file).unwrap();
        assert!(log.contains("connected to the hub"), "{log}");
        assert!(log.contains("host shell 2 opened for harumi"), "{log}");
        assert!(log.contains("host shell 2 closed after 0 s"), "{log}");
        if level == "trace" {
            assert!(log.contains("TRACE"), "the level isn't used");
        }
        let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
        for secret in [
            "typed-text",
            "shown-text",
            "typed-too",
            "secret=",
            "data-0f",
            "control-0f",
        ] {
            assert!(!log.contains(secret), "{level}: {secret} is in the log");
            assert!(!log.contains(&hex(secret)), "{level}: {secret} in hex");
        }
    }
}

#[test]
fn run_without_enrollment_exits_0() {
    let dir = temp_dir("empty");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_incus-ui-agent"))
        .env_remove("RUST_LOG")
        .args(["run", "--state-dir"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not enrolled"), "{stderr}");

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_incus-ui-agent"))
        .env_remove("RUST_LOG")
        .args(["enroll", "not-a-token", "--state-dir"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("enrollment failed"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}

#[tokio::test]
async fn hub_close_then_eof_is_a_normal_end() {
    use futures_util::{SinkExt, StreamExt};
    let hub = Hub::start().await;
    let dir = temp_dir("state");
    enroll::enroll(&hub.add_host("host-a").await, &dir, false)
        .await
        .unwrap();
    let (url, rx) = capture_hub(&hub.state.identity).await;
    let mut state = loaded(&dir);
    state.hub.hub_urls = vec![url];
    let (_, ws) = link::connect(&state).await.unwrap();
    let root = fixture_root();
    let session = tokio::spawn(link::session(
        ws,
        ctx(&root.join("missing.socket"), &root),
        common::test_hello(),
    ));
    let (_, mut hub_ws) = rx.await.unwrap();
    assert!(matches!(hub_ws.next().await, Some(Ok(Message::Text(_)))));
    // Like the real hub: a Close frame, then the TCP stream ends with no TLS
    // close_notify, so the agent reads EOF after the Close.
    hub_ws.send(Message::Close(None)).await.unwrap();
    drop(hub_ws);
    if let Err(e) = session.await.unwrap() {
        panic!("{e:?}")
    }
}

#[tokio::test]
async fn hub_message_over_16_mib_ends_the_link() {
    use futures_util::{SinkExt, StreamExt};
    let hub = Hub::start().await;
    let dir = temp_dir("state");
    enroll::enroll(&hub.add_host("host-a").await, &dir, false)
        .await
        .unwrap();
    let (url, rx) = capture_hub(&hub.state.identity).await;
    let mut state = loaded(&dir);
    state.hub.hub_urls = vec![url];
    let (_, ws) = link::connect(&state).await.unwrap();
    let root = fixture_root();
    let session = tokio::spawn(link::session(
        ws,
        ctx(&root.join("missing.socket"), &root),
        common::test_hello(),
    ));
    let (_, mut hub_ws) = rx.await.unwrap();
    assert!(matches!(hub_ws.next().await, Some(Ok(Message::Text(_)))));
    // One byte over the limit ends the link with an error.
    let _ = hub_ws.send(Message::text("x".repeat((16 << 20) + 1))).await;
    let err = tokio::time::timeout(Duration::from_secs(10), session)
        .await
        .expect("the link should end")
        .unwrap()
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("reading from the hub"),
        "{err:#}"
    );
}
