//! The app event stream (`GET /api/v1/events`) and the committed OpenAPI file.
//! The app side is a real WebSocket client on a real socket.

use std::future::{Future, poll_fn};
use std::net::SocketAddr;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use protocol::AgentMsg;
use serde_json::{Value, json};
use server::app::router;
use server::auth::session;
use server::hosts::status::HostStatus;
use server::instances::model::{InstanceSummary, Kind};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::ServiceExt;

mod common;

use common::hub::{Hub, T};
use common::tls::AgentCert;
use server::clock::Clock;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How the app proves who it is.
enum Auth<'a> {
    None,
    Bearer(&'a str),
    /// A cookie and, optionally, an `Origin`.
    Cookie(&'a str, Option<&'a str>),
}

/// Serve the hub's web router on a real socket.
async fn serve(hub: &Hub) -> SocketAddr {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let app = router(hub.state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(tcp, app).await });
    addr
}

async fn try_connect(addr: SocketAddr, auth: Auth<'_>) -> Result<Ws, tungstenite::Error> {
    try_connect_to(addr, "/api/v1/events", auth).await
}

async fn try_connect_to(
    addr: SocketAddr,
    path: &str,
    auth: Auth<'_>,
) -> Result<Ws, tungstenite::Error> {
    let mut req = format!("ws://{addr}{path}").into_client_request().unwrap();
    let headers = req.headers_mut();
    match auth {
        Auth::None => {}
        Auth::Bearer(token) => {
            headers.insert(
                header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            );
        }
        Auth::Cookie(token, origin) => {
            headers.insert(
                header::COOKIE,
                format!("__Host-session={token}").parse().unwrap(),
            );
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
        }
    }
    tokio_tungstenite::connect_async(req)
        .await
        .map(|(ws, _)| ws)
}

async fn connect(hub: &Hub, addr: SocketAddr) -> Ws {
    try_connect(addr, Auth::Bearer(&hub.session)).await.unwrap()
}

/// The status of a refused handshake.
fn refused(result: Result<Ws, tungstenite::Error>) -> StatusCode {
    match result {
        Err(tungstenite::Error::Http(res)) => res.status(),
        Err(other) => panic!("expected an HTTP refusal, got {other:?}"),
        Ok(_) => panic!("the handshake was accepted"),
    }
}

/// The next JSON text message (pings are skipped), within 5 s.
async fn next(ws: &mut Ws) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await.expect("the socket ended").unwrap() {
                Message::Text(t) => return serde_json::from_str(&t).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected frame {other:?}"),
            }
        }
    })
    .await
    .expect("no message within 5 s")
}

/// `ws` ends (a Close frame, an error or EOF) within 5 s.
async fn expect_closed(ws: &mut Ws) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            }
        }
    })
    .await
    .expect("the socket stayed open");
}

fn instance(name: &str, status: &str) -> InstanceSummary {
    InstanceSummary {
        host_id: "h1".into(),
        host_name: "web-1".into(),
        name: name.into(),
        kind: Kind::Container,
        status: status.into(),
        ipv4: vec!["192.0.2.7".into()],
        image: None,
        previous_of: None,
        new_for: None,
        stale: false,
    }
}

#[tokio::test]
async fn events_require_auth() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;
    assert_eq!(
        refused(try_connect(addr, Auth::None).await),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        refused(try_connect(addr, Auth::Bearer("nope")).await),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        refused(
            try_connect(
                addr,
                Auth::Cookie("nope", Some("https://incus.example.com"))
            )
            .await
        ),
        StatusCode::UNAUTHORIZED
    );
    // Signed in but not a WebSocket upgrade: 400 with the error body.
    let (status, body) = hub.get("/api/v1/events").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
    // And without a session, 401 first.
    let (status, _) = hub.api(Method::GET, "/api/v1/events", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn cookie_ws_bad_origin_rejected() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;
    let s = hub.session.as_str();
    for origin in [
        Some("https://evil.example.org"),
        Some("http://incus.example.com"),
        Some("null"),
        // Browsers always send an Origin on a WebSocket; a cookie without one
        // is not a browser.
        None,
    ] {
        assert_eq!(
            refused(try_connect(addr, Auth::Cookie(s, origin)).await),
            StatusCode::FORBIDDEN,
            "{origin:?}"
        );
    }
    // The right origin connects; a bearer token needs no Origin at all.
    try_connect(addr, Auth::Cookie(s, Some("https://incus.example.com")))
        .await
        .unwrap();
    try_connect(addr, Auth::Bearer(s)).await.unwrap();
}

#[tokio::test]
async fn job_update_is_pushed() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;

    let (gate, wait) = tokio::sync::oneshot::channel::<Result<(), String>>();
    let id = hub
        .state
        .jobs
        .spawn("instance.action", "h1", async move { wait.await.unwrap() });
    let running = json!({"type": "job.updated", "job": {
        "id": id, "kind": "instance.action", "host_id": "h1", "state": "running"}});
    assert_eq!(next(&mut ws).await, running);

    gate.send(Err("it broke".into())).unwrap();
    let want = json!({"type": "job.updated", "job": {
        "id": id, "kind": "instance.action", "host_id": "h1",
        "state": "failure", "message": "it broke"}});
    assert_eq!(next(&mut ws).await, want);
    // The same shape as the polling endpoint.
    let (_, polled) = hub.get(&format!("/api/v1/jobs/{id}")).await;
    assert_eq!(polled, want["job"]);

    let id = hub
        .state
        .jobs
        .spawn("instance.action", "h1", async { Ok(()) });
    assert_eq!(next(&mut ws).await["job"]["state"], "running");
    let done = next(&mut ws).await;
    assert_eq!(done["job"]["id"], json!(id));
    assert_eq!(done["job"]["state"], "success");
}

#[tokio::test]
async fn host_status_change_is_pushed() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut ws = connect(&hub, addr).await;

    let mut agent = hub.agent(&id, &cert).await;
    assert_eq!(
        next(&mut ws).await,
        json!({"type": "host.status", "host_id": id, "status": {"state": "online"}})
    );

    // Raw Incus events stay inside the hub; stats are forwarded as is.
    agent
        .send(&AgentMsg::Event {
            data: json!({"type": "lifecycle"}),
        })
        .await;
    agent
        .send(&AgentMsg::Stats {
            data: json!({"cpu": {"total": 4}}),
        })
        .await;
    assert_eq!(
        next(&mut ws).await,
        json!({"type": "host.stats", "host_id": id, "data": {"cpu": {"total": 4}}})
    );

    drop(agent);
    assert_eq!(
        next(&mut ws).await,
        json!({"type": "host.status", "host_id": id,
               "status": {"state": "offline", "last_seen": T}})
    );
    let status = hub.status(&id).unwrap();
    assert!(matches!(status, HostStatus::Offline { .. }));

    // Deleting the host (fresh session) says so.
    let (code, _) = hub
        .api(
            Method::DELETE,
            &format!("/api/v1/hosts/{id}"),
            Some(&hub.session),
        )
        .await;
    assert_eq!(code, StatusCode::NO_CONTENT);
    assert_eq!(
        next(&mut ws).await,
        json!({"type": "host.removed", "host_id": id})
    );
}

#[tokio::test]
async fn instance_changed_is_pushed() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;
    let mut ws = connect(&hub, addr).await;
    for (action, source) in [
        ("network-updated", "/1.0/networks/br0"),
        (
            "instance-snapshot-created",
            "/1.0/instances/web/snapshots/s1",
        ),
    ] {
        agent
            .send(&AgentMsg::Event {
                data: json!({"type": "lifecycle", "project": "default",
                             "metadata": {"action": action, "source": source}}),
            })
            .await;
    }
    assert_eq!(
        next(&mut ws).await,
        json!({"type": "instance.changed", "host_id": id, "name": "web"})
    );
}

#[tokio::test]
async fn instance_changes_are_pushed() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;
    let cache = &hub.state.instances;
    let marker = || hub.state.jobs.spawn("marker", "h1", async { Ok(()) });

    // First sight: everything is new.
    cache.set(
        "h1",
        vec![
            instance("a", "Running"),
            instance("b", "Running"),
            instance("d", "Running"),
        ],
    );
    let m = next(&mut ws).await;
    assert_eq!(m["type"], "instance.updated");
    assert_eq!(
        m["instance"],
        serde_json::to_value(instance("a", "Running")).unwrap()
    );
    assert_eq!(next(&mut ws).await["instance"]["name"], "b");
    assert_eq!(next(&mut ws).await["instance"]["name"], "d");

    // Only what changed: a changed, b vanished, c is new, d is unchanged.
    cache.set(
        "h1",
        vec![
            instance("a", "Stopped"),
            instance("c", "Running"),
            instance("d", "Running"),
        ],
    );
    let m = next(&mut ws).await;
    assert_eq!(
        (
            m["instance"]["name"].clone(),
            m["instance"]["status"].clone()
        ),
        (json!("a"), json!("Stopped"))
    );
    assert_eq!(next(&mut ws).await["instance"]["name"], "c");
    assert_eq!(
        next(&mut ws).await,
        json!({"type": "instance.removed", "host_id": "h1", "name": "b"})
    );

    // An unchanged refresh says nothing (the marker comes next).
    cache.set(
        "h1",
        vec![
            instance("a", "Stopped"),
            instance("c", "Running"),
            instance("d", "Running"),
        ],
    );
    marker();
    assert_eq!(next(&mut ws).await["type"], "job.updated");
    assert_eq!(next(&mut ws).await["type"], "job.updated");

    // Going stale flips every entry once; a second mark says nothing.
    cache.mark_stale("h1");
    cache.mark_stale("h1");
    for name in ["a", "c", "d"] {
        let m = next(&mut ws).await;
        assert_eq!(m["instance"]["name"], name);
        assert_eq!(m["instance"]["stale"], true);
    }
    // A good refresh clears the flag.
    cache.set(
        "h1",
        vec![
            instance("a", "Stopped"),
            instance("c", "Running"),
            instance("d", "Running"),
        ],
    );
    for name in ["a", "c", "d"] {
        let m = next(&mut ws).await;
        assert_eq!(m["instance"]["name"], name);
        assert_eq!(m["instance"]["stale"], false);
    }

    // A deleted host's instances all go.
    cache.remove("h1");
    let mut gone = [
        next(&mut ws).await,
        next(&mut ws).await,
        next(&mut ws).await,
    ];
    gone.sort_by_key(|m| m["name"].as_str().unwrap().to_owned());
    assert_eq!(
        gone[0],
        json!({"type": "instance.removed", "host_id": "h1", "name": "a"})
    );
    assert_eq!(
        gone[1],
        json!({"type": "instance.removed", "host_id": "h1", "name": "c"})
    );
    assert_eq!(
        gone[2],
        json!({"type": "instance.removed", "host_id": "h1", "name": "d"})
    );
}

#[tokio::test]
async fn client_messages_are_ignored_and_big_ones_close_the_socket() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;
    ws.send(Message::text("{\"type\":\"subscribe\"}"))
        .await
        .unwrap();
    ws.send(Message::binary(vec![0u8; 100])).await.unwrap();
    hub.state.jobs.spawn("k", "h1", async { Ok(()) });
    assert_eq!(next(&mut ws).await["type"], "job.updated");

    ws.send(Message::text("x".repeat(5 * 1024))).await.unwrap();
    expect_closed(&mut ws).await;
}

#[tokio::test]
async fn server_pings_every_20_seconds() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;
    // From here the runtime's clock only moves when everything is idle.
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    loop {
        match ws.next().await.expect("the socket ended").unwrap() {
            Message::Ping(_) => break,
            Message::Pong(_) => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_secs(19) && waited <= Duration::from_secs(21),
        "{waited:?}"
    );
}

/// The hub sends Close `1008` `session ended` within 1 s.
async fn expect_session_ended(ws: &mut Ws) {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(Some(frame)))) => {
                    assert_eq!(u16::from(frame.code), 1008);
                    assert_eq!(frame.reason.as_str(), "session ended");
                    return;
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Text(_))) => {}
                other => panic!("expected Close 1008, got {other:?}"),
            }
        }
    })
    .await
    .expect("no Close within 1 s");
}

/// A hub that asks the database about open sockets only every 60 s after the
/// opening check, so a later check cannot stand in for the logout's broadcast.
async fn patient_hub() -> Hub {
    let mut hub = Hub::new().await;
    hub.state.session_check = Duration::from_secs(60);
    hub
}

async fn logout(hub: &Hub, token: &str) {
    let (status, _) = hub
        .api(Method::POST, "/api/v1/auth/logout", Some(token))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// A round trip: the socket is up and serving. The guard's opening check runs
/// beside that and may still be in flight; `guard.rs` has the test that the
/// broadcast alone ends a socket.
async fn expect_event(hub: &Hub, ws: &mut Ws) {
    hub.state.jobs.spawn("marker", "h1", async { Ok(()) });
    assert_eq!(next(ws).await["type"], "job.updated");
    assert_eq!(next(ws).await["type"], "job.updated");
}

#[tokio::test]
async fn logout_closes_the_event_socket_at_once() {
    let hub = patient_hub().await;
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;
    expect_event(&hub, &mut ws).await;
    logout(&hub, &hub.session).await;
    expect_session_ended(&mut ws).await;
}

#[tokio::test]
async fn logout_leaves_other_sessions_open() {
    let hub = patient_hub().await;
    let addr = serve(&hub).await;
    let other = session::create(&hub.state.db, 1, hub.clock.now())
        .await
        .unwrap();
    let mut kept = connect(&hub, addr).await;
    let mut gone = try_connect(addr, Auth::Bearer(&other)).await.unwrap();
    expect_event(&hub, &mut kept).await;
    logout(&hub, &other).await;
    // `gone` also has the two marker events queued.
    expect_session_ended(&mut gone).await;
    expect_event(&hub, &mut kept).await;
}

#[tokio::test]
async fn a_deleted_row_ends_the_socket_at_the_next_check() {
    let mut hub = Hub::new().await;
    hub.state.session_check = Duration::from_millis(50);
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;
    expect_event(&hub, &mut ws).await;
    sqlx::query("DELETE FROM sessions")
        .execute(&hub.state.db)
        .await
        .unwrap();
    expect_session_ended(&mut ws).await;
}

#[tokio::test]
async fn logout_closes_the_echo_socket() {
    let mut hub = patient_hub().await;
    with_diag(&mut hub);
    let addr = serve(&hub).await;
    let mut ws = try_connect_to(addr, "/api/v1/diag/echo", Auth::Bearer(&hub.session))
        .await
        .unwrap();
    ws.send(Message::text("hello")).await.unwrap();
    assert_eq!(ws.next().await.unwrap().unwrap(), Message::text("hello"));
    logout(&hub, &hub.session).await;
    expect_session_ended(&mut ws).await;
}

/// Turn the diagnostics routes on.
fn with_diag(hub: &mut Hub) {
    let mut config = common::test_config();
    config.diag = true;
    hub.state.config = Arc::new(config);
}

/// The status and error body of a refused handshake.
fn refusal(result: Result<Ws, tungstenite::Error>) -> (StatusCode, Value) {
    match result {
        Err(tungstenite::Error::Http(res)) => {
            let status = res.status();
            let body = res.into_body().unwrap_or_default();
            let text = String::from_utf8_lossy(&body);
            let json = serde_json::from_str(&text)
                .unwrap_or_else(|_| panic!("not a JSON error body: {status} {text:?}"));
            (status, json)
        }
        Err(other) => panic!("expected an HTTP refusal, got {other:?}"),
        Ok(_) => panic!("the handshake was accepted"),
    }
}

#[tokio::test]
async fn echo_refuses_what_the_event_socket_refuses() {
    let mut hub = Hub::new().await;
    with_diag(&mut hub);
    let addr = serve(&hub).await;
    let echo = "/api/v1/diag/echo";
    let s = hub.session.as_str();

    let (status, body) = refusal(try_connect_to(addr, echo, Auth::Cookie(s, None)).await);
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "csrf");

    let (status, body) = hub.get(echo).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
}

#[tokio::test]
async fn echo_refuses_a_bad_query_after_the_origin_check() {
    let mut hub = Hub::new().await;
    with_diag(&mut hub);
    let addr = serve(&hub).await;
    let echo = "/api/v1/diag/echo?ping=abc";
    let s = hub.session.as_str();

    let (status, body) = refusal(try_connect_to(addr, echo, Auth::Bearer(s)).await);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
    assert_eq!(body["error"]["message"], "bad query parameters");

    let (status, body) = refusal(try_connect_to(addr, echo, Auth::Cookie(s, None)).await);
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "csrf");
}

/// The client goes away while the session row is being deleted: whatever was
/// deleted is still announced.
#[tokio::test]
async fn logout_is_announced_even_if_the_client_goes_away() {
    let mut hub = Hub::new().await;
    // A database on disk: the dropped request may hold a connection, and the
    // in-memory one has only one to watch the row from.
    let dir = std::env::temp_dir().join(format!("incus-ui-logout-{}", std::process::id()));
    hub.state.db = server::db::open(&dir).await.unwrap();
    server::auth::create_user(
        &hub.state.db,
        "alice",
        "correct horse battery",
        "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
    )
    .await
    .unwrap();
    let token = session::create(&hub.state.db, 1, hub.clock.now())
        .await
        .unwrap();
    let mut ended = hub.state.ended_sessions.subscribe();
    let request = Request::post("/api/v1/auth/logout")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let mut logout = Box::pin(router(hub.state.clone()).oneshot(request));
    // One step of the request at a time, until the row is gone.
    'steps: loop {
        let done = poll_fn(|cx| Poll::Ready(logout.as_mut().poll(cx).is_ready())).await;
        assert!(!done, "the logout finished before it could be dropped");
        for _ in 0..50 {
            let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
                .fetch_one(&hub.state.db)
                .await
                .unwrap();
            if rows == 0 {
                break 'steps;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    drop(logout);
    let announced = tokio::time::timeout(Duration::from_secs(1), ended.recv()).await;
    std::fs::remove_dir_all(&dir).unwrap();
    let hash = announced
        .expect("the deleted session was never announced")
        .unwrap();
    assert_eq!(hash, session::token_hash(&token));
}

/// A hub whose app sockets re-check their session every 50 ms.
async fn quick_hub() -> Hub {
    let mut hub = Hub::new().await;
    hub.state.session_check = Duration::from_millis(50);
    hub.state.ping_every = Duration::from_millis(50);
    hub
}

/// `ws` is still delivering events after several re-check intervals.
async fn expect_open(hub: &Hub, ws: &mut Ws) {
    tokio::time::sleep(Duration::from_millis(250)).await;
    hub.state.jobs.spawn("marker", "h1", async { Ok(()) });
    assert_eq!(next(ws).await["type"], "job.updated");
    assert_eq!(next(ws).await["type"], "job.updated");
}

#[tokio::test]
async fn logout_closes_the_event_socket() {
    let hub = quick_hub().await;
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;
    expect_open(&hub, &mut ws).await;
    let (status, _) = hub
        .api(Method::POST, "/api/v1/auth/logout", Some(&hub.session))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    expect_closed(&mut ws).await;
}

#[tokio::test]
async fn deleted_session_closes_only_its_own_cookie_socket() {
    let hub = quick_hub().await;
    let addr = serve(&hub).await;
    let other = session::create(&hub.state.db, 1, hub.clock.now())
        .await
        .unwrap();
    let origin = Some("https://incus.example.com");
    let mut kept = connect(&hub, addr).await;
    let mut gone = try_connect(addr, Auth::Cookie(&other, origin))
        .await
        .unwrap();
    sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
        .bind(session::token_hash(&other))
        .execute(&hub.state.db)
        .await
        .unwrap();
    // A later sign-in may get the deleted row's id; it is still another session.
    session::create(&hub.state.db, 1, hub.clock.now())
        .await
        .unwrap();
    expect_closed(&mut gone).await;
    expect_open(&hub, &mut kept).await;
}

#[tokio::test]
async fn idle_session_expiry_closes_the_event_socket() {
    let hub = quick_hub().await;
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;
    hub.clock.advance(session::IDLE - Duration::from_secs(1));
    // Checking an open socket must not count as use of the session.
    expect_open(&hub, &mut ws).await;
    hub.clock.advance(Duration::from_secs(1));
    expect_closed(&mut ws).await;
}

#[tokio::test]
async fn absolute_session_expiry_closes_the_event_socket() {
    let hub = quick_hub().await;
    let addr = serve(&hub).await;
    let mut ws = connect(&hub, addr).await;
    // Recently used, so only the absolute limit can end it.
    sqlx::query("UPDATE sessions SET last_seen = ?")
        .bind((T + session::ABSOLUTE.as_secs()) as i64)
        .execute(&hub.state.db)
        .await
        .unwrap();
    hub.clock.advance(session::ABSOLUTE);
    expect_closed(&mut ws).await;
}

#[test]
fn openapi_file_is_current() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docs/reference/openapi.json");
    let committed = std::fs::read_to_string(&path).expect("docs/reference/openapi.json exists");
    assert!(
        committed == server::openapi::spec_json(),
        "docs/reference/openapi.json is out of date; run \
         `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json` in backend/"
    );
}
