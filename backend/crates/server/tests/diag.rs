use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use server::app::router;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

mod common;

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
async fn diag_headers_shows_x_forwarded_for() {
    let peer: SocketAddr = "198.51.100.9:4242".parse().unwrap();
    let app = router(common::state().await).layer(MockConnectInfo(peer));
    let res = app
        .oneshot(
            Request::get("/api/v1/diag/headers")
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
    let peer: SocketAddr = "198.51.100.9:4242".parse().unwrap();
    let app = router(common::state().await).layer(MockConnectInfo(peer));
    let res = app
        .oneshot(
            Request::get("/api/v1/diag/headers")
                .header("Cookie", "__Host-session=secret-token")
                .header("Authorization", "Bearer secret-token")
                .header("Proxy-Authorization", "Basic c2VjcmV0")
                .header("User-Agent", "test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let text = body_string(res.into_body()).await;
    assert!(!text.contains("secret"), "{text}");
    assert!(!text.contains("c2VjcmV0"), "{text}");
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    for name in ["cookie", "authorization", "proxy-authorization"] {
        assert_eq!(json["headers"][name], "<redacted>", "{name}");
    }
    assert_eq!(json["headers"]["user-agent"], "test");
}

#[tokio::test]
async fn diag_page_is_html() {
    let app = router(common::state().await);
    let res = app
        .oneshot(Request::get("/diag").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ct = res.headers()["content-type"].to_str().unwrap().to_owned();
    assert!(ct.starts_with("text/html"), "{ct}");
    assert!(body_string(res.into_body()).await.contains("Idle test"));
}

async fn spawn_server() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router(common::state().await).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    addr
}

#[tokio::test]
async fn echo_returns_text_and_binary() {
    let addr = spawn_server().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/v1/diag/echo"))
        .await
        .unwrap();

    ws.send(Message::text("hello")).await.unwrap();
    let got = ws.next().await.unwrap().unwrap();
    assert_eq!(got, Message::text("hello"));

    ws.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    let got = ws.next().await.unwrap().unwrap();
    assert_eq!(got, Message::binary(vec![1u8, 2, 3]));
}

#[tokio::test]
async fn echo_sends_pings_when_requested() {
    let addr = spawn_server().await;
    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/api/v1/diag/echo?ping=1"))
            .await
            .unwrap();
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
        .await
        .expect("no frame within 5s")
        .unwrap()
        .unwrap();
    assert!(matches!(got, Message::Ping(_)), "{got:?}");
}
