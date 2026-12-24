//! The access log: one `access` event per request, and what it must not hold.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::json;
use server::app::router;
use tower::ServiceExt;

mod common;

use common::hub::Hub;
use common::{capture_logs, capture_logs_with};

/// Send `req` to the router as if from `peer`.
async fn send(hub: &Hub, peer: &str, req: Request<Body>) -> StatusCode {
    let mut req = req;
    let peer: SocketAddr = peer.parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(peer));
    router(hub.state.clone())
        .oneshot(req)
        .await
        .unwrap()
        .status()
}

fn get(uri: &str) -> axum::http::request::Builder {
    Request::builder().method(Method::GET).uri(uri)
}

/// The access lines of a capture.
fn lines(log: &str) -> Vec<&str> {
    log.lines().filter(|l| l.contains(" access: ")).collect()
}

#[tokio::test]
async fn a_request_gets_one_access_line() {
    let hub = Hub::new().await;
    let log = capture_logs();
    let req = get("/api/v1/auth/me")
        .header(header::AUTHORIZATION, format!("Bearer {}", hub.session))
        .header(header::USER_AGENT, "probe/1.0")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&hub, "203.0.113.9:40000", req).await, StatusCode::OK);
    let text = log.text();
    let lines = lines(&text);
    assert_eq!(lines.len(), 1, "{text}");
    for want in [
        " INFO ",
        "ip=\"203.0.113.9\"",
        "method=\"GET\"",
        "path=\"/api/v1/auth/me\"",
        "status=200",
        "latency_ms=",
        "user_agent=\"probe/1.0\"",
    ] {
        assert!(lines[0].contains(want), "{want}: {}", lines[0]);
    }
    assert!(!lines[0].contains("code="), "{}", lines[0]);
}

#[tokio::test]
async fn the_client_ip_comes_from_a_trusted_proxy_only() {
    let mut hub = Hub::new().await;
    let mut config = (*hub.state.config).clone();
    config.trusted_proxies = vec!["192.0.2.1".parse().unwrap()];
    hub.state.config = config.into();
    let log = capture_logs();
    for (peer, want) in [
        ("192.0.2.1:1", "ip=\"198.51.100.7\""),
        ("203.0.113.9:1", "ip=\"203.0.113.9\""),
    ] {
        let req = get("/api/v1/nothing")
            .header("x-forwarded-for", "198.51.100.7")
            .body(Body::empty())
            .unwrap();
        send(&hub, peer, req).await;
        let text = log.text();
        let line = lines(&text).pop().expect("an access line");
        assert!(line.contains(want), "{want}: {line}");
    }
}

#[tokio::test]
async fn refusals_and_unmatched_requests_are_logged_with_their_code() {
    let hub = Hub::new().await;
    let log = capture_logs();
    for (method, uri, status, code) in [
        (Method::GET, "/api/v1/auth/me", 401, "unauthorized"),
        (Method::GET, "/wp-login.php", 404, "not_found"),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&hub, "203.0.113.9:1", req).await.as_u16(), status);
        let text = log.text();
        let line = lines(&text).pop().expect("an access line");
        for want in [
            format!("path=\"{uri}\""),
            format!("status={status}"),
            format!("code=\"{code}\""),
        ] {
            assert!(line.contains(&want), "{want}: {line}");
        }
    }
    // A method no route takes.
    let req = Request::builder()
        .method(Method::PUT)
        .uri("/api/v1/auth/login")
        .body(Body::empty())
        .unwrap();
    send(&hub, "203.0.113.9:1", req).await;
    let text = log.text();
    assert!(lines(&text).pop().unwrap().contains("status=405"), "{text}");
}

#[tokio::test]
async fn secrets_never_reach_the_log() {
    let hub = Hub::new().await;
    // Everything the hub logs, at every level.
    let log = capture_logs_with("trace");
    let login = json!({
        "username": "alice",
        "password": "hunter2-hunter2-secret",
        "totp": "918273",
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/login?token=query-secret")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, "__Host-session=cookie-secret")
        .header(header::AUTHORIZATION, "Bearer bearer-secret")
        .header(header::PROXY_AUTHORIZATION, "Basic proxy-secret")
        .body(Body::from(login.to_string()))
        .unwrap();
    assert_eq!(
        send(&hub, "203.0.113.9:1", req).await,
        StatusCode::UNAUTHORIZED
    );
    let text = log.text();
    let line = lines(&text).pop().expect("an access line");
    assert!(line.contains("path=\"/api/v1/auth/login\""), "{line}");
    assert!(line.contains("code=\"bad_credentials\""), "{line}");
    for secret in [
        "hunter2",
        "918273",
        "query-secret",
        "cookie-secret",
        "bearer-secret",
        "proxy-secret",
    ] {
        assert!(!text.contains(secret), "{secret} in the log:\n{text}");
    }
}

#[tokio::test]
async fn client_text_is_escaped_and_cut_short() {
    let hub = Hub::new().await;
    let log = capture_logs();
    let ua = axum::http::HeaderValue::from_bytes(b"a\tb\" status=200 \xff").unwrap();
    let req = get(&format!("/{}", "p".repeat(2000)))
        .header(header::USER_AGENT, ua)
        .body(Body::empty())
        .unwrap();
    send(&hub, "203.0.113.9:1", req).await;
    let text = log.text();
    let line = lines(&text).pop().expect("an access line");
    assert!(line.contains(r#"user_agent="a\tb\" status=200 "#), "{line}");
    assert!(line.len() < 1024, "{} bytes", line.len());
}

#[tokio::test]
async fn health_checks_are_logged_at_debug_only() {
    let hub = Hub::new().await;
    let healthz = || get("/healthz").body(Body::empty()).unwrap();
    {
        let log = capture_logs();
        send(&hub, "203.0.113.9:1", healthz()).await;
        assert!(lines(&log.text()).is_empty(), "{}", log.text());
    }
    let log = capture_logs_with("access=debug");
    send(&hub, "203.0.113.9:1", healthz()).await;
    let text = log.text();
    assert!(lines(&text)[0].contains(" DEBUG "), "{text}");
}

#[tokio::test]
async fn a_keys_request_is_logged_with_its_id() {
    use server::auth::session::unix;
    use server::clock::Clock;
    use server::keys::access::{KeyHosts, Permissions, ReadLevel};
    use server::keys::store::{self, NewKey};

    let hub = Hub::new().await;
    let now = unix(hub.clock.now());
    let (key_id, token) = store::create(
        &hub.state.db,
        &NewKey {
            name: "log-key".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                hosts: ReadLevel::Read,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * 86_400,
        },
        now,
    )
    .await
    .unwrap();

    // Person's request has no key= field.
    let log = capture_logs();
    let req = get("/api/v1/hosts")
        .header(header::AUTHORIZATION, format!("Bearer {}", hub.session))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&hub, "203.0.113.9:1", req).await, StatusCode::OK);
    let text = log.text();
    let person_line = lines(&text).pop().expect("person access line");
    assert!(!person_line.contains("key="), "{person_line}");

    // API key's request has key=<id>.
    let req = get("/api/v1/hosts")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&hub, "203.0.113.9:1", req).await, StatusCode::OK);
    let text = log.text();
    let key_line = lines(&text).pop().expect("key access line");
    assert!(
        key_line.contains(&format!("key={key_id}")),
        "expected key={key_id} in: {key_line}"
    );
}
