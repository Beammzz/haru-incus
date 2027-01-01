//! Instance shells (`GET .../instances/{name}/shell`) and host shells (`GET
//! .../hosts/{host}/shell`): a real app socket on one side, a hand-rolled
//! agent on the other.

use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime};

use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use protocol::{AgentMsg, HubMsg, RpcError, STREAM_CHUNK, STREAM_WINDOW};
use serde_json::{Value, json};
use server::app::AppState;
use server::auth::session;
use server::clock::Clock;
use server::hosts::status::HostStatus;
use server::instances::model::{InstanceSummary, Kind};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

mod common;

use common::hub::{
    Auth, Hub, TestAgent, Ws, at, expect_session_ended, hello, logout, refusal, res_ok, serve,
    try_connect_to,
};
use common::tls::{self, AgentCert};

const ORIGIN: &str = "https://incus.example.com";

/// A hub with the instances `web` (container), `vm` and `redis` (OCI) on one
/// online host.
struct Setup {
    hub: Hub,
    addr: SocketAddr,
    host: String,
    cert: AgentCert,
    agent: TestAgent,
}

async fn setup() -> Setup {
    setup_with(|_| {}).await
}

async fn setup_with(change: impl FnOnce(&mut AppState)) -> Setup {
    let mut hub = Hub::new().await;
    change(&mut hub.state);
    let cert = AgentCert::new();
    let host = hub.host("homelab", Some(&cert)).await;
    let agent = hub.agent(&host, &cert).await;
    let instance = |name: &str, kind| InstanceSummary {
        host_id: host.clone(),
        host_name: "homelab".into(),
        project: "default".into(),
        name: name.into(),
        kind,
        status: "Running".into(),
        ipv4: vec![],
        networks: vec![],
        image: None,
        previous_of: None,
        new_for: None,
        stale: false,
    };
    hub.state.instances.set(
        &host,
        vec![
            instance("web", Kind::Container),
            instance("vm", Kind::Vm),
            instance("redis", Kind::Oci),
        ],
    );
    let addr = serve(&hub).await;
    Setup {
        hub,
        addr,
        host,
        cert,
        agent,
    }
}

impl Setup {
    /// Open `{instance}/shell?{query}` as the signed-in app.
    async fn app(&self, instance: &str, query: &str) -> Ws {
        let path = path(&self.host, instance, query);
        try_connect_to(self.addr, &path, Auth::Bearer(&self.hub.session))
            .await
            .unwrap()
    }

    /// An open shell in `web`, with the id of its stream.
    async fn shell(&mut self) -> (Ws, u32) {
        let mut app = self.app("web", "kind=exec").await;
        let (id, _, _) = opening(&mut self.agent).await;
        self.agent
            .send(&AgentMsg::StreamOpened { stream_id: id })
            .await;
        assert_eq!(text(&mut app).await, json!({"type": "opened"}));
        (app, id)
    }

    /// Ask for a shell on the host `host` itself, as the signed-in app.
    async fn host_app(&self, host: &str) -> Ws {
        let path = format!("/api/v1/hosts/{host}/shell");
        try_connect_to(self.addr, &path, Auth::Bearer(&self.hub.session))
            .await
            .unwrap()
    }

    /// An open shell on the host itself, with the id of its stream.
    async fn host_shell(&mut self) -> (Ws, u32) {
        let mut app = self.host_app(&self.host).await;
        let (id, kind, _) = opening(&mut self.agent).await;
        assert_eq!(kind, "host.shell");
        self.agent
            .send(&AgentMsg::StreamOpened { stream_id: id })
            .await;
        assert_eq!(text(&mut app).await, json!({"type": "opened"}));
        (app, id)
    }

    /// The last code is over 10 minutes old.
    fn go_stale(&self) {
        self.hub.clock.advance(session::FRESH);
    }

    /// Nothing at all comes from the hub to the agent.
    async fn expect_agent_not_asked(&mut self) {
        let msg = timeout(Duration::from_millis(300), self.agent.msg()).await;
        assert!(msg.is_err(), "the agent got {msg:?}");
    }
}

fn path(host: &str, instance: &str, query: &str) -> String {
    format!("/api/v1/hosts/{host}/instances/{instance}/shell?{query}")
}

/// The next message from the hub, which must open a stream.
async fn opening(agent: &mut TestAgent) -> (u32, String, Value) {
    match agent.msg().await {
        HubMsg::StreamOpen {
            stream_id,
            kind,
            args,
        } => (stream_id, kind, args),
        other => panic!("expected stream_open, got {other:?}"),
    }
}

/// The next frame for the app that is no ping, within 5 s.
async fn frame(app: &mut Ws) -> Message {
    timeout(Duration::from_secs(5), async {
        loop {
            match app.next().await.expect("the socket ended").unwrap() {
                Message::Ping(_) | Message::Pong(_) => {}
                other => return other,
            }
        }
    })
    .await
    .expect("nothing for the app within 5 s")
}

async fn text(app: &mut Ws) -> Value {
    match frame(app).await {
        Message::Text(t) => serde_json::from_str(&t).unwrap(),
        other => panic!("expected text, got {other:?}"),
    }
}

async fn expect_close_1000(app: &mut Ws) {
    match frame(app).await {
        Message::Close(Some(close)) => assert_eq!(u16::from(close.code), 1000),
        other => panic!("expected Close 1000, got {other:?}"),
    }
}

/// `count` bytes of output.
async fn output(app: &mut Ws, count: usize) -> Vec<u8> {
    let mut got = Vec::new();
    while got.len() < count {
        match frame(app).await {
            Message::Binary(b) => got.extend_from_slice(&b),
            other => panic!("expected output, got {other:?}"),
        }
    }
    got
}

/// The hub closes the stream `id` within `limit`; acks before that are skipped.
async fn expect_stream_close(agent: &mut TestAgent, id: u32, limit: Duration) {
    timeout(limit, async {
        loop {
            match agent.msg().await {
                HubMsg::StreamAck { .. } => {}
                HubMsg::StreamClose { stream_id } => return assert_eq!(stream_id, id),
                other => panic!("expected stream_close, got {other:?}"),
            }
        }
    })
    .await
    .expect("no stream_close in time");
}

/// Print like a program that never ends, inside the window, until the hub has
/// acknowledged nothing for a while. Gives the bytes sent.
async fn print_until_stuck(agent: &mut TestAgent, id: u32) -> usize {
    let (mut sent, mut acked) = (0, 0);
    loop {
        while sent - acked < STREAM_WINDOW {
            agent.binary(id, &[b'x'; STREAM_CHUNK]).await;
            sent += STREAM_CHUNK;
        }
        match timeout(Duration::from_millis(500), agent.msg()).await {
            Ok(HubMsg::StreamAck { stream_id, bytes }) => {
                assert_eq!(stream_id, id);
                acked += bytes as usize;
                assert!(acked <= sent);
            }
            Ok(other) => panic!("expected stream_ack, got {other:?}"),
            Err(_) => return sent,
        }
    }
}

fn close_with(stream_id: u32, code: Option<i32>, error: Option<(&str, &str)>) -> AgentMsg {
    AgentMsg::StreamClose {
        stream_id,
        code,
        error: error.map(|(code, message)| RpcError {
            code: code.into(),
            message: message.into(),
        }),
    }
}

#[tokio::test]
async fn shell_relays_bytes_both_ways() {
    let mut s = setup().await;
    let mut app = s.app("web", "kind=exec&force=false&cols=80&rows=24").await;
    let (id, kind, args) = opening(&mut s.agent).await;
    assert_eq!(kind, "incus.exec");
    assert_eq!(
        args,
        json!({
            "instance": "web",
            "command": ["sh", "-c", "command -v bash >/dev/null && exec bash -l || exec sh -l"],
            "cols": 80,
            "rows": 24,
        })
    );
    s.agent
        .send(&AgentMsg::StreamOpened { stream_id: id })
        .await;
    assert_eq!(text(&mut app).await, json!({"type": "opened"}));

    s.agent.binary(id, b"$ \xff\x00").await;
    assert_eq!(frame(&mut app).await, Message::binary(&b"$ \xff\x00"[..]));
    let ack = HubMsg::StreamAck {
        stream_id: id,
        bytes: 4,
    };
    assert_eq!(s.agent.msg().await, ack);

    app.send(Message::binary(&b"ls\n"[..])).await.unwrap();
    assert_eq!(s.agent.next_binary().await, (id, b"ls\n".to_vec()));

    // More than one frame may hold.
    let paste: Vec<u8> = (0..40 << 10).map(|i| i as u8).collect();
    app.send(Message::binary(paste.clone())).await.unwrap();
    let mut got = Vec::new();
    while got.len() < paste.len() {
        let (stream, bytes) = s.agent.next_binary().await;
        assert_eq!(stream, id);
        assert!(bytes.len() <= STREAM_CHUNK);
        got.extend(bytes);
    }
    assert!(got == paste);
}

#[tokio::test]
async fn a_screen_is_a_stream_of_its_own() {
    let mut s = setup().await;
    let _app = s.app("vm", "kind=screen&force=true").await;
    let (_, kind, args) = opening(&mut s.agent).await;
    assert_eq!(kind, "incus.screen");
    assert_eq!(args, json!({"instance": "vm", "force": true}));

    // An agent from before it.
    let mut app = s.app("vm", "kind=screen").await;
    // The end of the first one may come before.
    let id = loop {
        if let HubMsg::StreamOpen { stream_id, .. } = s.agent.msg().await {
            break stream_id;
        }
    };
    let error = Some(RpcError {
        code: "unknown_kind".into(),
        message: "unknown stream kind".into(),
    });
    let close = AgentMsg::StreamClose {
        stream_id: id,
        code: None,
        error,
    };
    s.agent.send(&close).await;
    let last = text(&mut app).await;
    assert_eq!(
        last,
        json!({"type": "error", "code": "agent_too_old",
            "message": "update HaruIncus on this host first"})
    );
}

#[tokio::test]
async fn initial_size_and_resize() {
    let mut s = setup().await;
    let _default = s.app("web", "kind=exec").await;
    let (_, _, args) = opening(&mut s.agent).await;
    assert_eq!((&args["cols"], &args["rows"]), (&json!(80), &json!(24)));

    let mut app = s.app("web", "kind=exec&cols=1000&rows=1").await;
    let (id, _, args) = opening(&mut s.agent).await;
    assert_eq!((&args["cols"], &args["rows"]), (&json!(1000), &json!(1)));

    // Only the last of these means something.
    for ignored in [
        "not json",
        r#"{"type":"other","cols":10,"rows":10}"#,
        r#"{"type":"resize","cols":0,"rows":10}"#,
        r#"{"type":"resize","cols":10,"rows":1001}"#,
        r#"{"type":"resize","cols":77,"rows":22}"#,
    ] {
        app.send(Message::text(ignored)).await.unwrap();
    }
    let resize = HubMsg::StreamResize {
        stream_id: id,
        cols: 77,
        rows: 22,
    };
    assert_eq!(s.agent.msg().await, resize);
}

#[tokio::test]
async fn exit_code_is_sent_then_closed() {
    let mut s = setup().await;
    for code in [Some(3), None] {
        let (mut app, id) = s.shell().await;
        s.agent.binary(id, b"bye").await;
        s.agent.send(&close_with(id, code, None)).await;
        assert_eq!(frame(&mut app).await, Message::binary(&b"bye"[..]));
        assert_eq!(text(&mut app).await, json!({"type": "exit", "code": code}));
        expect_close_1000(&mut app).await;
        let ack = HubMsg::StreamAck {
            stream_id: id,
            bytes: 3,
        };
        // Nothing more is said about a stream the agent closed: the next
        // message is the next shell's.
        match timeout(Duration::from_millis(300), s.agent.msg()).await {
            Ok(msg) => assert_eq!(msg, ack),
            Err(_) => continue,
        }
        assert!(
            timeout(Duration::from_millis(300), s.agent.msg())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn oci_shell_is_not_a_login_shell() {
    let mut s = setup().await;
    let _app = s.app("redis", "kind=exec").await;
    let (_, _, args) = opening(&mut s.agent).await;
    assert_eq!(
        args["command"],
        json!([
            "sh",
            "-c",
            "command -v bash >/dev/null && exec bash || exec sh"
        ])
    );
}

#[tokio::test]
async fn console_with_force() {
    let mut s = setup().await;
    for (query, force) in [
        ("kind=console&cols=100&rows=30&force=true", true),
        ("kind=console&cols=100&rows=30", false),
    ] {
        let _app = s.app("vm", query).await;
        let (_, kind, args) = opening(&mut s.agent).await;
        assert_eq!(kind, "incus.console");
        assert_eq!(
            args,
            json!({"instance": "vm", "cols": 100, "rows": 30, "force": force})
        );
        // The app is gone: its stream is closed.
        drop(_app);
        assert!(matches!(s.agent.msg().await, HubMsg::StreamClose { .. }));
    }
}

/// An error message, then Close 1000.
async fn expect_error(app: &mut Ws, code: &str) -> String {
    let msg = text(app).await;
    assert_eq!(msg["type"], "error", "{msg}");
    assert_eq!(msg["code"], code, "{msg}");
    expect_close_1000(app).await;
    msg["message"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn refusals_are_messages() {
    let mut s = setup().await;
    let offline = s.hub.host("phone-1", None).await;
    let old = s.hub.host("phone-2", None).await;
    // Protocol v3 refuses v1 on the WebSocket handshake; attach directly to
    // keep exercising the registry's `STREAMS_SINCE` guard.
    let _old_link = s.hub.state.registry.attach(&old, hello(1)).unwrap();
    s.hub.wait_status(&old, HostStatus::Online).await;
    for (host, instance, code) in [
        // The name is looked at first, then the host.
        ("nope", "a_b", "bad_request"),
        ("nope", "web", "not_found"),
        (&offline, "web", "host_offline"),
        (&old, "web", "agent_too_old"),
    ] {
        let path = path(host, instance, "kind=exec");
        let auth = Auth::Bearer(&s.hub.session);
        let mut app = try_connect_to(s.addr, &path, auth).await.unwrap();
        let message = expect_error(&mut app, code).await;
        if code == "agent_too_old" {
            assert_eq!(
                message,
                "this host's agent is too old for shells; update it"
            );
        }
    }

    // The agent's own refusals are passed on, whenever they come.
    for code in [
        "not_running",
        "not_found",
        "console_busy",
        "agent_unavailable",
        "no_shell",
        "busy",
        "incus_error",
    ] {
        for opened in [false, true] {
            let mut app = s.app("web", "kind=exec").await;
            let (id, _, _) = opening(&mut s.agent).await;
            if opened {
                s.agent
                    .send(&AgentMsg::StreamOpened { stream_id: id })
                    .await;
                assert_eq!(text(&mut app).await["type"], "opened");
            }
            s.agent
                .send(&close_with(id, None, Some((code, "why it failed"))))
                .await;
            assert_eq!(expect_error(&mut app, code).await, "why it failed");
        }
    }
}

#[tokio::test]
async fn bad_query_is_400() {
    let s = setup().await;
    for query in [
        "",
        "kind=ssh",
        "kind=exec&force=maybe",
        "kind=exec&cols=0",
        "kind=exec&cols=1001",
        "kind=exec&rows=0",
        "kind=exec&rows=1001",
        "kind=exec&rows=70000",
        "kind=exec&cols=wide",
    ] {
        let path = path(&s.host, "web", query);
        let auth = Auth::Bearer(&s.hub.session);
        let (status, body) = refusal(try_connect_to(s.addr, &path, auth).await);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(body["error"]["code"], "bad_request", "{query}");
    }
    // Not an upgrade.
    let (status, body) = s.hub.get(&path(&s.host, "web", "kind=exec")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
}

#[tokio::test]
async fn shell_needs_a_session() {
    let s = setup().await;
    for auth in [
        Auth::None,
        Auth::Bearer("nope"),
        Auth::Cookie("nope", Some(ORIGIN)),
    ] {
        let path = path(&s.host, "web", "kind=exec");
        let (status, body) = refusal(try_connect_to(s.addr, &path, auth).await);
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "unauthorized");
    }
}

#[tokio::test]
async fn cookie_without_origin_is_403() {
    let mut s = setup().await;
    for (origin, query) in [
        (None, "kind=exec"),
        (Some("https://evil.example.org"), "kind=exec"),
        (None, "kind=ssh"),
    ] {
        let path = path(&s.host, "web", query);
        let auth = Auth::Cookie(&s.hub.session, origin);
        let (status, body) = refusal(try_connect_to(s.addr, &path, auth).await);
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "csrf");
    }
    let path = path(&s.host, "web", "kind=exec");
    let auth = Auth::Cookie(&s.hub.session, Some(ORIGIN));
    let _app = try_connect_to(s.addr, &path, auth).await.unwrap();
    opening(&mut s.agent).await;
}

/// A hub that asks the database about open sockets only once a minute, so
/// only the logout's broadcast can be what ends them.
async fn patient() -> Setup {
    setup_with(|state| state.session_check = Duration::from_secs(60)).await
}

#[tokio::test]
async fn logout_ends_the_shell() {
    let mut s = patient().await;
    let (mut app, id) = s.shell().await;
    logout(&s.hub, &s.hub.session).await;
    tokio::join!(
        expect_stream_close(&mut s.agent, id, Duration::from_secs(1)),
        expect_session_ended(&mut app),
    );
}

#[tokio::test]
async fn session_expiry_ends_the_shell() {
    let mut s = setup_with(|state| state.session_check = Duration::from_millis(50)).await;
    let (mut app, id) = s.shell().await;
    s.hub.clock.advance(session::IDLE);
    tokio::join!(
        expect_stream_close(&mut s.agent, id, Duration::from_secs(1)),
        expect_session_ended(&mut app),
    );
}

#[tokio::test]
async fn logout_ends_a_shell_whose_client_stopped_reading() {
    let mut s = patient().await;
    let (_app, id) = s.shell().await;
    print_until_stuck(&mut s.agent, id).await;
    logout(&s.hub, &s.hub.session).await;
    expect_stream_close(&mut s.agent, id, Duration::from_secs(1)).await;
}

#[tokio::test]
async fn app_disconnect_closes_the_stream() {
    let mut s = setup().await;
    // With a Close, and just gone.
    let (mut app, id) = s.shell().await;
    app.close(None).await.unwrap();
    expect_stream_close(&mut s.agent, id, Duration::from_secs(1)).await;
    // Its Close is answered: a clean end, not a lost connection.
    assert!(matches!(frame(&mut app).await, Message::Close(_)));
    assert!(app.next().await.is_none());
    let (app, id) = s.shell().await;
    drop(app);
    expect_stream_close(&mut s.agent, id, Duration::from_secs(1)).await;
}

#[tokio::test]
async fn a_message_over_64_kib_ends_the_shell() {
    let log = common::capture_logs_with("info,access=off");
    let mut s = setup().await;
    let (mut app, id) = s.shell().await;
    app.send(Message::binary(vec![b'a'; 64 << 10]))
        .await
        .unwrap();
    for _ in 0..4 {
        assert_eq!(s.agent.next_binary().await.1.len(), STREAM_CHUNK);
    }
    let _ = app.send(Message::binary(vec![b'a'; (64 << 10) + 1])).await;
    expect_stream_close(&mut s.agent, id, Duration::from_secs(1)).await;
    match frame(&mut app).await {
        Message::Close(Some(close)) => {
            assert_eq!(u16::from(close.code), 1009);
            assert_eq!(close.reason.as_str(), "message over 64 KiB");
        }
        other => panic!("expected Close 1009, got {other:?}"),
    }
    common::hub::wait_until(|| log.text().contains("shell closed")).await;
    assert!(log.text().contains("error=\"too_large\""), "{}", log.text());
}

#[tokio::test]
async fn link_loss_ends_the_shell() {
    let mut s = setup().await;
    let (mut app, _) = s.shell().await;
    drop(s.agent);
    let lost = Instant::now();
    expect_error(&mut app, "host_offline").await;
    assert!(lost.elapsed() < Duration::from_secs(1));

    // Replaced by a new link of the same agent: the same.
    s.agent = s.hub.agent(&s.host, &s.cert).await;
    let (mut app, _) = s.shell().await;
    let _old = std::mem::replace(&mut s.agent, s.hub.agent_v(&s.cert, 2).await);
    let replaced = Instant::now();
    expect_error(&mut app, "host_offline").await;
    assert!(replaced.elapsed() < Duration::from_secs(1));

    // Removed by hand: the same.
    let (mut app, _) = s.shell().await;
    s.hub.state.registry.remove(&s.host);
    expect_error(&mut app, "host_offline").await;
}

#[tokio::test]
async fn a_replaced_link_is_not_kept_alive() {
    let mut s = setup().await;
    let args = json!({"instance": "web", "cols": 80, "rows": 24, "force": false});
    let registry = s.hub.state.registry.clone();
    // Held on to, as by a relay whose client doesn't read.
    let stream = registry
        .open_stream(&s.host, "incus.console", args)
        .unwrap();
    opening(&mut s.agent).await;
    let _new = s.hub.agent_v(&s.cert, 2).await;
    s.agent.expect_closed().await;
    drop(stream);
}

#[tokio::test]
async fn silent_client_is_kept_then_dropped() {
    let mut s = setup_with(|state| state.shell_silence = Duration::from_secs(1)).await;
    let (mut app, id) = s.shell().await;
    // Nobody reads the socket meanwhile, so no ping is answered either.
    for i in 0..10u8 {
        s.agent.binary(id, &[i; 1000]).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let got = output(&mut app, 10_000).await;
    let want: Vec<u8> = (0..10u8).flat_map(|i| [i; 1000]).collect();
    assert!(got == want);

    // Any sign of life starts the second again.
    app.send(Message::text("still here")).await.unwrap();
    let silent = Instant::now();
    expect_stream_close(&mut s.agent, id, Duration::from_secs(3)).await;
    assert!(silent.elapsed() >= Duration::from_millis(900));
}

#[tokio::test]
async fn a_client_that_only_answers_pings_is_kept() {
    let mut s = setup_with(|state| {
        state.shell_silence = Duration::from_millis(500);
        state.ping_every = Duration::from_millis(100);
    })
    .await;
    let (mut app, id) = s.shell().await;
    // Reading answers the pings.
    assert!(
        timeout(Duration::from_millis(1500), frame(&mut app))
            .await
            .is_err()
    );
    s.agent.binary(id, b"still open").await;
    assert_eq!(output(&mut app, 10).await, b"still open");
}

#[tokio::test]
async fn slow_client_holds_only_its_own_shell() {
    let mut s = setup().await;
    let (mut slow, id) = s.shell().await;
    let sent = print_until_stuck(&mut s.agent, id).await;

    // The host still answers.
    let registry = s.hub.state.registry.clone();
    let host = s.host.clone();
    let call = tokio::spawn(async move {
        registry
            .call(&host, "host.info", json!({}), Duration::from_secs(5))
            .await
    });
    let (req, _, _) = s.agent.req().await;
    s.agent.send(&res_ok(req, json!("fine"))).await;
    assert_eq!(call.await.unwrap().unwrap(), json!("fine"));

    // Another shell works, in both directions.
    let (mut other, other_id) = s.shell().await;
    assert_ne!(other_id, id);
    s.agent.binary(other_id, b"$ ").await;
    assert_eq!(output(&mut other, 2).await, b"$ ");
    assert!(matches!(s.agent.msg().await, HubMsg::StreamAck { .. }));
    other.send(Message::binary(&b"ls"[..])).await.unwrap();
    assert_eq!(s.agent.next_binary().await, (other_id, b"ls".to_vec()));

    // So does the slow one's own input, although a send to it is stuck.
    slow.send(Message::binary(&b"\x03"[..])).await.unwrap();
    assert_eq!(s.agent.next_binary().await, (id, vec![3]));

    // Nothing was lost once it reads again.
    assert_eq!(output(&mut slow, sent).await.len(), sent);
}

#[tokio::test]
async fn an_agent_over_the_window_is_cut_off() {
    let mut s = setup().await;
    let (mut app, id) = s.shell().await;
    let sent = print_until_stuck(&mut s.agent, id).await;
    s.agent.binary(id, b"too much").await;
    // At once, not when the client has caught up.
    expect_stream_close(&mut s.agent, id, Duration::from_secs(1)).await;
    s.agent.binary(id, b"and more").await;
    assert!(output(&mut app, sent).await.iter().all(|b| *b == b'x'));
    expect_error(&mut app, "protocol_error").await;
    assert_eq!(s.hub.status(&s.host), Some(HostStatus::Online));
}

/// The log has one line at the opening and one at the end.
#[tokio::test]
async fn open_and_close_are_logged() {
    let log = common::capture_logs_with("info,access=off");
    let mut s = setup().await;
    let (mut app, id) = s.shell().await;
    s.agent.binary(id, b"shown-text").await;
    app.send(Message::binary(&b"typed-text"[..])).await.unwrap();
    s.agent.send(&close_with(id, Some(3), None)).await;
    output(&mut app, 10).await;
    text(&mut app).await;
    expect_close_1000(&mut app).await;
    drop(app);

    let mut app = s.app("vm", "kind=console").await;
    let (id, _, _) = opening_after_input(&mut s.agent).await;
    let error = Some(("console_busy", "someone's text"));
    s.agent.send(&close_with(id, None, error)).await;
    expect_error(&mut app, "console_busy").await;
    drop(app);

    let (_app, id) = s.shell().await;
    logout(&s.hub, &s.hub.session).await;
    expect_stream_close(&mut s.agent, id, Duration::from_secs(1)).await;

    common::hub::wait_until(|| log.text().matches("shell closed").count() == 3).await;
    let log = log.text();
    let lines: Vec<&str> = log.lines().filter(|l| l.contains(" shell ")).collect();
    assert_eq!(lines.len(), 6, "{log}");
    for (line, wants) in lines.iter().zip([
        &["shell opened", "kind=\"exec\"", "instance=\"web\""][..],
        &["shell closed", "instance=\"web\"", "exit=3"],
        &["shell opened", "kind=\"console\"", "instance=\"vm\""],
        &["shell closed", "error=\"console_busy\""],
        &["shell opened"],
        &["shell closed", "error=\"session_ended\""],
    ]) {
        for want in wants.iter().chain(&["host=\"homelab\"", "session=1"]) {
            assert!(line.contains(want), "{want} is not in {line}");
        }
        assert_eq!(line.contains("duration_s="), line.contains("closed"));
    }
    for secret in ["shown-text", "typed-text", "someone's text"] {
        assert!(!log.contains(secret), "{log}");
    }
}

/// [`opening`], skipping what is left of an earlier shell.
async fn opening_after_input(agent: &mut TestAgent) -> (u32, String, Value) {
    loop {
        match agent.next().await.expect("the link ended") {
            Message::Text(t) => {
                if let HubMsg::StreamOpen {
                    stream_id,
                    kind,
                    args,
                } = serde_json::from_str(&t).unwrap()
                {
                    return (stream_id, kind, args);
                }
            }
            Message::Binary(_) => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

fn free_port() -> SocketAddr {
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    socket.local_addr().unwrap()
}

/// Kills the process also when the test fails.
struct Process(std::process::Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The real binary with a shell open: whatever `RUST_LOG` says, what is typed
/// and shown and the session token stay out of its log.
#[tokio::test]
async fn a_shell_never_reaches_the_log() {
    for (i, level) in [
        "trace",
        "info,tungstenite=trace,tungstenite::protocol::frame=trace,tungstenite::handshake=trace",
    ]
    .into_iter()
    .enumerate()
    {
        let dir = std::env::temp_dir().join(format!("incus-ui-log-{}-{i}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = server::db::open(&dir).await.unwrap();
        let identity = server::agents::identity::load_or_create(&dir, &[]).unwrap();
        server::auth::create_user(
            &db,
            "alice",
            "correct horse battery",
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        )
        .await
        .unwrap();
        let token = session::create(&db, 1, SystemTime::now()).await.unwrap();
        let cert = AgentCert::new();
        sqlx::query(
            "INSERT INTO hosts (id, name, agent_fingerprint, created_at) VALUES ('h', 'homelab', ?, 0)",
        )
        .bind(cert.fingerprint())
        .execute(&db)
        .await
        .unwrap();
        db.close().await;

        let (bind, agent_bind) = (free_port(), free_port());
        let config = dir.join("config.toml");
        std::fs::write(
            &config,
            format!(
                "bind = \"{bind}\"\nagent_bind = \"{agent_bind}\"\n\
                 agent_urls = [\"https://192.0.2.10:8485\"]\n\
                 public_origin = \"{ORIGIN}\"\ndata_dir = {dir:?}\n"
            ),
        )
        .unwrap();
        let log_file = dir.join("log");
        let hub = Process(
            std::process::Command::new(env!("CARGO_BIN_EXE_incus-ui"))
                .env("RUST_LOG", level)
                .args(["serve", "--config"])
                .arg(&config)
                .stderr(std::fs::File::create(&log_file).unwrap())
                .spawn()
                .unwrap(),
        );

        let shell = async {
            let stream = loop {
                match tls::connect(agent_bind, &identity.fingerprint, &cert).await {
                    Ok(stream) => break stream,
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            };
            let (ws, _) = tokio_tungstenite::client_async("ws://localhost/agent", stream)
                .await
                .unwrap();
            let mut agent = TestAgent { ws };
            agent.send(&AgentMsg::Hello(hello(2))).await;
            // The hub reads the instances once the host is online.
            let (req, _, _) = agent.req().await;
            let list = json!({"status": 200, "body": {"metadata": []}});
            agent.send(&res_ok(req, list)).await;

            let path = path("h", "web", "kind=exec");
            let mut app = try_connect_to(bind, &path, Auth::Bearer(&token))
                .await
                .unwrap();
            let (id, _, _) = opening(&mut agent).await;
            app.send(Message::binary(&b"typed-text"[..])).await.unwrap();
            assert_eq!(agent.next_binary().await, (id, b"typed-text".to_vec()));
            agent.binary(id, b"shown-text").await;
            assert_eq!(output(&mut app, 10).await, b"shown-text");
            agent.send(&close_with(id, Some(0), None)).await;
            text(&mut app).await;
            expect_close_1000(&mut app).await;
        };
        timeout(Duration::from_secs(20), shell)
            .await
            .expect("the shell should work");
        drop(hub);

        let log = std::fs::read_to_string(&log_file).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(log.contains("shell opened"), "{log}");
        if level == "trace" {
            assert!(log.contains("TRACE"), "the level isn't used");
        }
        let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
        for secret in ["typed-text", "shown-text", &token] {
            assert!(!log.contains(secret), "{level}: {secret} is in the log");
            assert!(!log.contains(&hex(secret)), "{level}: {secret} in hex");
        }
    }
}

#[tokio::test]
async fn opening_needs_a_link() {
    let s = setup().await;
    let registry = &s.hub.state.registry;
    let err = |r: Result<_, RpcError>| r.err().unwrap().code;
    let unknown = registry.open_stream("nope", "incus.exec", json!({}));
    assert_eq!(err(unknown), "host_offline");
    s.hub.clock.advance(Duration::from_secs(31));
    registry.sweep();
    assert_eq!(
        s.hub.status(&s.host),
        Some(HostStatus::Offline {
            last_seen: at(common::hub::T)
        })
    );
    let swept = registry.open_stream(&s.host, "incus.exec", json!({}));
    assert_eq!(err(swept), "host_offline");
}

/// A new code, as the app sends it when it is told `reauth_required`.
async fn reauth(hub: &Hub) {
    let secret = totp_rs::Secret::try_from_base32("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
    let code = totp.generate(session::unix(hub.clock.now()) as u64);
    let code = code.to_string();
    let (status, _) = hub.post("/api/v1/auth/reauth", json!({"totp": code})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn host_shell_needs_a_fresh_code() {
    let mut s = setup().await;
    s.go_stale();
    let mut app = s.host_app(&s.host).await;
    let message = expect_error(&mut app, "reauth_required").await;
    assert_eq!(message, "enter a fresh TOTP code first");
    s.expect_agent_not_asked().await;

    reauth(&s.hub).await;
    let path = format!("/api/v1/hosts/{}/shell?cols=100&rows=30", s.host);
    let auth = Auth::Bearer(&s.hub.session);
    let mut app = try_connect_to(s.addr, &path, auth).await.unwrap();
    let (id, kind, args) = opening(&mut s.agent).await;
    assert_eq!(kind, "host.shell");
    assert_eq!(args, json!({"cols": 100, "rows": 30}));
    s.agent
        .send(&AgentMsg::StreamOpened { stream_id: id })
        .await;
    assert_eq!(text(&mut app).await, json!({"type": "opened"}));
    s.agent.binary(id, b"# ").await;
    assert_eq!(output(&mut app, 2).await, b"# ");
    assert!(matches!(s.agent.msg().await, HubMsg::StreamAck { .. }));
    app.send(Message::binary(&b"ls\n"[..])).await.unwrap();
    assert_eq!(s.agent.next_binary().await, (id, b"ls\n".to_vec()));
    // `login` always ends without a code.
    s.agent.send(&close_with(id, None, None)).await;
    assert_eq!(text(&mut app).await, json!({"type": "exit", "code": null}));
    expect_close_1000(&mut app).await;

    // An instance shell asks for none.
    s.go_stale();
    s.shell().await;
}

/// Whatever is asked for, the answer is the same.
#[tokio::test]
async fn a_stale_session_cannot_probe_hosts() {
    let mut s = setup().await;
    let offline = s.hub.host("phone-1", None).await;
    let old = s.hub.host("phone-2", None).await;
    // Protocol v3 refuses v1 on the WebSocket handshake; attach directly to
    // keep exercising the registry's `STREAMS_SINCE` guard.
    let mut old_link = s.hub.state.registry.attach(&old, hello(1)).unwrap();
    s.hub.wait_status(&old, HostStatus::Online).await;
    let hosts = [
        ("nope", "not_found"),
        (&*offline, "host_offline"),
        (&*old, "agent_too_old"),
    ];
    // Only a fresh session is told.
    for (host, code) in hosts {
        expect_error(&mut s.host_app(host).await, code).await;
    }
    s.go_stale();
    let known = s.host.clone();
    for (host, _) in hosts.into_iter().chain([(&*known, "")]) {
        let message = expect_error(&mut s.host_app(host).await, "reauth_required").await;
        assert_eq!(message, "enter a fresh TOTP code first", "{host}");
    }
    s.expect_agent_not_asked().await;
    let asked = timeout(Duration::from_millis(100), old_link.outbox.recv()).await;
    assert!(asked.is_err(), "{asked:?}");
    assert!(old_link.stream_outbox.try_recv().is_err());
}

#[tokio::test]
async fn host_shell_is_refused_like_any_socket() {
    let mut s = setup().await;
    let path = format!("/api/v1/hosts/{}/shell", s.host);
    let session = &s.hub.session;
    for (auth, query, status, code) in [
        (Auth::None, "", 401, "unauthorized"),
        (Auth::Bearer("nope"), "", 401, "unauthorized"),
        (Auth::Cookie(session, None), "?cols=0", 403, "csrf"),
        (
            Auth::Cookie(session, Some("https://evil.example.org")),
            "",
            403,
            "csrf",
        ),
        (Auth::Bearer(session), "?cols=0", 400, "bad_request"),
        (Auth::Bearer(session), "?rows=1001", 400, "bad_request"),
        (Auth::Bearer(session), "?rows=tall", 400, "bad_request"),
    ] {
        let path = format!("{path}{query}");
        let (got, body) = refusal(try_connect_to(s.addr, &path, auth).await);
        assert_eq!(got.as_u16(), status, "{query}");
        assert_eq!(body["error"]["code"], code, "{query}");
    }
    // Not an upgrade.
    let plain = reqwest::Client::new()
        .get(format!("http://{}{path}", s.addr))
        .bearer_auth(session);
    let plain = plain.send().await.unwrap();
    assert_eq!(plain.status().as_u16(), 400);
    assert!(plain.text().await.unwrap().contains("\"bad_request\""));
    s.expect_agent_not_asked().await;

    let auth = Auth::Cookie(&s.hub.session, Some(ORIGIN));
    let _app = try_connect_to(s.addr, &path, auth).await.unwrap();
    let (_, kind, args) = opening(&mut s.agent).await;
    assert_eq!(kind, "host.shell");
    assert_eq!(args, json!({"cols": 80, "rows": 24}));
}

#[tokio::test]
async fn host_shell_outlives_the_fresh_window() {
    let mut s = setup_with(|state| state.session_check = Duration::from_millis(50)).await;
    let (mut app, id) = s.host_shell().await;
    s.go_stale();
    // Several checks of the session later.
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.send(Message::binary(&b"id"[..])).await.unwrap();
    assert_eq!(s.agent.next_binary().await, (id, b"id".to_vec()));
    s.agent.binary(id, b"root").await;
    assert_eq!(output(&mut app, 4).await, b"root");
    // But not a second one.
    expect_error(&mut s.host_app(&s.host).await, "reauth_required").await;
}

/// A hub whose host shells may be idle for a second.
async fn impatient() -> Setup {
    setup_with(|state| {
        assert_eq!(state.host_shell_idle, Duration::from_secs(3600));
        state.host_shell_idle = Duration::from_secs(1);
        state.ping_every = Duration::from_millis(100);
    })
    .await
}

/// Output, resizes and pongs go on all the time, and none of them counts.
#[tokio::test]
async fn idle_host_shell_is_closed() {
    let mut s = impatient().await;
    // Not for instance shells.
    let (mut instance, other) = s.shell().await;
    let started = Instant::now();
    let (mut app, id) = s.host_shell().await;
    let resize = json!({"type": "resize", "cols": 100, "rows": 30}).to_string();
    let last = timeout(Duration::from_secs(5), async {
        loop {
            s.agent.binary(id, b"tick").await;
            app.send(Message::text(resize.clone())).await.unwrap();
            match frame(&mut app).await {
                Message::Binary(_) => {}
                Message::Text(text) => return serde_json::from_str::<Value>(&text).unwrap(),
                other => panic!("unexpected {other:?}"),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("still open");
    let after = started.elapsed();
    assert!(after >= Duration::from_secs(1), "{after:?}");
    assert!(after < Duration::from_secs(3), "{after:?}");
    let message = "closed after 1 second without typing";
    assert_eq!(
        last,
        json!({"type": "error", "code": "idle", "message": message})
    );
    expect_close_1000(&mut app).await;
    loop {
        match s.agent.msg().await {
            HubMsg::StreamClose { stream_id } => break assert_eq!(stream_id, id),
            HubMsg::StreamAck { .. } | HubMsg::StreamResize { .. } => {}
            unexpected => panic!("{unexpected:?}"),
        }
    }
    s.agent.binary(other, b"still open").await;
    assert_eq!(output(&mut instance, 10).await, b"still open");
}

#[tokio::test]
async fn typing_keeps_it_open() {
    let mut s = impatient().await;
    let (mut app, id) = s.host_shell().await;
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        app.send(Message::binary(&b"k"[..])).await.unwrap();
        assert_eq!(s.agent.next_binary().await, (id, b"k".to_vec()));
    }
    let typed = Instant::now();
    expect_error(&mut app, "idle").await;
    assert!(typed.elapsed() >= Duration::from_millis(900));
}

#[tokio::test]
async fn logout_ends_a_host_shell() {
    let mut s = patient().await;
    let (mut app, id) = s.host_shell().await;
    let (_stuck, stuck_id) = s.host_shell().await;
    print_until_stuck(&mut s.agent, stuck_id).await;
    logout(&s.hub, &s.hub.session).await;
    // The one whose client stopped reading ends as fast.
    let mut open = vec![id, stuck_id];
    timeout(Duration::from_secs(1), async {
        while !open.is_empty() {
            match s.agent.msg().await {
                HubMsg::StreamClose { stream_id } => open.retain(|id| *id != stream_id),
                HubMsg::StreamAck { .. } => {}
                other => panic!("expected stream_close, got {other:?}"),
            }
        }
    })
    .await
    .expect("a root shell is still open");
    expect_session_ended(&mut app).await;
}

/// Opened, refused and closed, with the client's address, never the content.
#[tokio::test]
async fn shell_content_is_not_logged() {
    let log = common::capture_logs_with("trace,sqlx=off,tungstenite=off");
    let mut s = setup_with(|state| {
        let mut config = (*state.config).clone();
        config.trusted_proxies = vec!["127.0.0.1".parse().unwrap()];
        state.config = std::sync::Arc::new(config);
    })
    .await;
    let offline = s.hub.host("phone-1", None).await;
    let connect = async |host: &str| {
        let url = format!("ws://{}/api/v1/hosts/{host}/shell", s.addr);
        let mut req =
            tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(url)
                .unwrap();
        let headers = req.headers_mut();
        let bearer = format!("Bearer {}", s.hub.session);
        headers.insert("authorization", bearer.parse().unwrap());
        // The first is the client's own invention.
        let forwarded = "192.0.2.66, 203.0.113.5";
        headers.insert("x-forwarded-for", forwarded.parse().unwrap());
        tokio_tungstenite::connect_async(req).await.unwrap().0
    };

    let mut app = connect(&s.host).await;
    let (id, _, _) = opening(&mut s.agent).await;
    s.agent
        .send(&AgentMsg::StreamOpened { stream_id: id })
        .await;
    text(&mut app).await;
    app.send(Message::binary(&b"typed-text"[..])).await.unwrap();
    assert_eq!(s.agent.next_binary().await, (id, b"typed-text".to_vec()));
    s.agent.binary(id, b"shown-text").await;
    output(&mut app, 10).await;
    app.close(None).await.unwrap();
    drop(app);

    let mut app = connect(&s.host).await;
    let (id, _, _) = opening_after_input(&mut s.agent).await;
    let error = Some(("shell_failed", "someone's text"));
    s.agent.send(&close_with(id, None, error)).await;
    expect_error(&mut app, "shell_failed").await;
    drop(app);

    expect_error(&mut connect(&offline).await, "host_offline").await;
    // What the client made up can't make a line of its own.
    let forged = "x%0Ashell%20opened%22";
    expect_error(&mut connect(forged).await, "not_found").await;
    s.go_stale();
    expect_error(&mut connect(&s.host).await, "reauth_required").await;

    common::hub::wait_until(|| log.text().matches("shell refused").count() == 3).await;
    let log = log.text();
    let lines: Vec<&str> = log
        .lines()
        .filter(|l| {
            ["shell opened", "shell closed", "shell refused"]
                .iter()
                .any(|m| l.contains(m))
        })
        .filter(|l| !l.contains(" access: "))
        .collect();
    assert_eq!(lines.len(), 7, "{log}");
    let host_id = format!("host_id={:?}", s.host);
    for (line, wants) in lines.iter().zip([
        &["shell opened", "host=\"homelab\""][..],
        &[
            "shell closed",
            "host=\"homelab\"",
            "duration_s=",
            "error=\"client_closed\"",
        ],
        &["shell opened"],
        &["shell closed", "error=\"shell_failed\""],
        &[
            "shell refused",
            "host_id=\"id-phone-1\"",
            "error=\"host_offline\"",
        ],
        &[
            "shell refused",
            "host_id=\"x\\nshell opened\\\"\"",
            "error=\"not_found\"",
        ],
        &["shell refused", &host_id, "error=\"reauth_required\""],
    ]) {
        for want in wants
            .iter()
            .chain(&["kind=\"host\"", "session=1", "ip=\"203.0.113.5\""])
        {
            assert!(line.contains(want), "{want} is not in {line}");
        }
        assert!(!line.contains("instance="), "{line}");
    }
    for secret in ["typed-text", "shown-text", "someone's text", &s.hub.session] {
        assert!(!log.contains(secret), "{secret} is in {log}");
    }
}

/// The hub refuses these itself, and the agent is never asked.
#[tokio::test]
async fn a_shell_that_no_agent_was_asked_for_is_not_logged_as_opened() {
    let log = common::capture_logs_with("info");
    let s = setup().await;
    let old = s.hub.host("phone-2", None).await;
    // Protocol v3 refuses v1 on the WebSocket handshake; attach directly to
    // keep exercising the registry's `STREAMS_SINCE` guard.
    let _old_link = s.hub.state.registry.attach(&old, hello(1)).unwrap();
    s.hub.wait_status(&old, HostStatus::Online).await;

    let path = path(&old, "web", "kind=exec");
    let auth = Auth::Bearer(&s.hub.session);
    let mut instance = try_connect_to(s.addr, &path, auth).await.unwrap();
    expect_error(&mut instance, "agent_too_old").await;
    expect_error(&mut s.host_app(&old).await, "agent_too_old").await;

    common::hub::wait_until(|| log.text().contains("shell refused")).await;
    let log = log.text();
    let lines: Vec<&str> = log.lines().filter(|l| l.contains(" shell ")).collect();
    // The instance's is in the access log.
    assert_eq!(lines.len(), 1, "{log}");
    for want in [
        "shell refused",
        "kind=\"host\"",
        "host_id=\"id-phone-2\"",
        "session=1",
        "ip=\"127.0.0.1\"",
        "error=\"agent_too_old\"",
    ] {
        assert!(lines[0].contains(want), "{want} is not in {log}");
    }
    let path = path.split('?').next().unwrap();
    assert!(log.contains(&format!("path={path:?} status=101")), "{log}");
}
