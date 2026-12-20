use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use server::app::{AppState, router};
use server::config::Config;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

fn test_config() -> Config {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "incus-ui-diag-test-{}-{}.toml",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(
        &path,
        r#"
bind = "127.0.0.1:0"
agent_bind = "127.0.0.1:0"
public_origin = "https://incus.example.com"
data_dir = "/tmp/incus-ui-test"
"#,
    )
    .unwrap();
    let config = Config::load(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    config
}

fn state() -> AppState {
    AppState {
        config: Arc::new(test_config()),
    }
}

async fn body_string(body: Body) -> String {
    String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

#[tokio::test]
async fn healthz_ok() {
    let app = router(state());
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
    let app = router(state()).layer(MockConnectInfo(peer));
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
async fn diag_page_is_html() {
    let app = router(state());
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
            router(state()).into_make_service_with_connect_info::<SocketAddr>(),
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
