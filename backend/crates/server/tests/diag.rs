use std::net::SocketAddr;
use std::sync::Arc;
use std::time::SystemTime;

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use server::app::router;
use server::auth::session;
use server::clock::SystemClock;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

mod common;

const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

/// A state with `diag` on and one signed-in session; returns it with the token.
async fn diag_state() -> (server::app::AppState, String) {
    let mut config = common::test_config();
    config.diag = true;
    let state = common::state_with(config, Arc::new(SystemClock)).await;
    server::auth::create_user(&state.db, "alice", "correct horse battery", SECRET)
        .await
        .unwrap();
    let token = session::create(&state.db, 1, SystemTime::now())
        .await
        .unwrap();
    (state, token)
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

async fn body_string(body: Body) -> String {
    String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

#[tokio::test]
async fn healthz_ok() {
    let app = router(common::state().await);
    let res = app
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body_string(res.into_body()).await, "ok");
}

#[tokio::test]
async fn healthz_says_when_the_database_is_gone() {
    let state = common::state().await;
    state.db.close().await;
    let res = router(state)
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn diag_routes_do_not_exist_by_default() {
    let peer: SocketAddr = "198.51.100.9:4242".parse().unwrap();
    let app = router(common::state().await).layer(MockConnectInfo(peer));
    for path in ["/api/v1/diag/headers", "/api/v1/diag/echo", "/diag"] {
        let res = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        let text = body_string(res.into_body()).await;
        if path.starts_with("/api/") {
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(json["error"]["code"], "not_found", "{path}");
        }
    }
}

#[tokio::test]
async fn diag_routes_need_a_session_when_on() {
    let (state, _) = diag_state().await;
    let peer: SocketAddr = "198.51.100.9:4242".parse().unwrap();
    let app = router(state).layer(MockConnectInfo(peer));
    for path in ["/api/v1/diag/headers", "/api/v1/diag/echo", "/diag"] {
        let res = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn diag_headers_shows_x_forwarded_for() {
    let (state, token) = diag_state().await;
    let peer: SocketAddr = "198.51.100.9:4242".parse().unwrap();
    let app = router(state).layer(MockConnectInfo(peer));
    let res = app
        .oneshot(
            Request::get("/api/v1/diag/headers")
                .header("Authorization", bearer(&token))
                .header("X-Forwarded-For", "203.0.113.7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let json: serde_json::Value =
        serde_json::from_str(&body_string(res.into_body()).await).unwrap();
    assert_eq!(json["peer"], "198.51.100.9:4242");
    assert_eq!(json["headers"]["x-forwarded-for"], "203.0.113.7");
}

#[tokio::test]
async fn diag_headers_redacts_credentials() {
    let (state, token) = diag_state().await;
    let peer: SocketAddr = "198.51.100.9:4242".parse().unwrap();
    let app = router(state).layer(MockConnectInfo(peer));
    let res = app
        .oneshot(
            Request::get("/api/v1/diag/headers")
                .header("Authorization", bearer(&token))
                .header("Cookie", "__Host-session=secret-cookie")
                .header("Proxy-Authorization", "Basic c2VjcmV0")
                .header("User-Agent", "test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let text = body_string(res.into_body()).await;
    assert!(!text.contains(&token), "{text}");
    assert!(!text.contains("c2VjcmV0"), "{text}");
    assert!(!text.contains("secret-cookie"), "{text}");
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    for name in ["authorization", "cookie", "proxy-authorization"] {
        assert_eq!(json["headers"][name], "<redacted>", "{name}");
    }
    assert_eq!(json["headers"]["user-agent"], "test");
}

#[tokio::test]
async fn diag_page_is_html() {
    let (state, token) = diag_state().await;
    let app = router(state);
    let res = app
        .oneshot(
            Request::get("/diag")
                .header("Authorization", bearer(&token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ct = res.headers()["content-type"].to_str().unwrap().to_owned();
    assert!(ct.starts_with("text/html"), "{ct}");
    assert!(body_string(res.into_body()).await.contains("Idle test"));
}

/// A server on a real port with `diag` on, and a session token.
async fn spawn_server() -> (SocketAddr, String) {
    let (state, token) = diag_state().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router(state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (addr, token)
}

async fn connect(
    addr: SocketAddr,
    token: &str,
    query: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let mut req = format!("ws://{addr}/api/v1/diag/echo{query}")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Authorization", bearer(token).parse().unwrap());
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

#[tokio::test]
async fn echo_refuses_a_socket_without_a_session() {
    let (addr, _) = spawn_server().await;
    let err = tokio_tungstenite::connect_async(format!("ws://{addr}/api/v1/diag/echo"))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, tokio_tungstenite::tungstenite::Error::Http(r) if r.status() == 401),
        "{err:?}"
    );
}

#[tokio::test]
async fn echo_returns_text_and_binary() {
    let (addr, token) = spawn_server().await;
    let mut ws = connect(addr, &token, "").await;

    ws.send(Message::text("hello")).await.unwrap();
    let got = ws.next().await.unwrap().unwrap();
    assert_eq!(got, Message::text("hello"));

    ws.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    let got = ws.next().await.unwrap().unwrap();
    assert_eq!(got, Message::binary(vec![1u8, 2, 3]));
}

#[tokio::test]
async fn echo_closes_on_a_message_over_1_mib() {
    let (addr, token) = spawn_server().await;
    let mut ws = connect(addr, &token, "").await;

    // Just under the cap still echoes.
    let ok = vec![7u8; 1024 * 1024 - 16];
    ws.send(Message::binary(ok.clone())).await.unwrap();
    assert_eq!(ws.next().await.unwrap().unwrap(), Message::binary(ok));

    ws.send(Message::binary(vec![7u8; 2 * 1024 * 1024]))
        .await
        .unwrap();
    // The hub drops the socket instead of echoing: a close, an error or the end.
    let next = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
        .await
        .expect("socket still open after 5s");
    assert!(
        !matches!(next, Some(Ok(Message::Binary(_) | Message::Text(_)))),
        "{next:?}"
    );
}

#[tokio::test]
async fn echo_sends_pings_when_requested() {
    let (addr, token) = spawn_server().await;
    let mut ws = connect(addr, &token, "?ping=1").await;
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
        .await
        .expect("no frame within 5s")
        .unwrap()
        .unwrap();
    assert!(matches!(got, Message::Ping(_)), "{got:?}");
}
