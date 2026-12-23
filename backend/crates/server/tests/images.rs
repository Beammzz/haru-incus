//! The image list of the public image server, against a fake one.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::images::Images;

mod common;

use common::hub::{Hub, TestAgent, wait_until};
use common::incus::wait_until_async;
use common::tls::AgentCert;
use common::web::FakeWeb;
use common::{LogCapture, capture_logs};

const LIST: &str = "/streams/v1/images.json";
const ASKED: &str = "GET /streams/v1/images.json";

fn product(os: &str, release: &str, arch: &str, variant: &str) -> Value {
    let name = os.to_lowercase();
    json!({
        "aliases": format!("{name}/{release}/{variant},{name}/{release}"),
        "arch": arch, "os": os, "release": release, "variant": variant,
        "versions": {"20261218_01:52": {"items": {
            "root.squashfs": {"ftype": "squashfs"},
        }}},
    })
}

/// A list with these products.
fn list(products: &[Value]) -> String {
    let products: serde_json::Map<String, Value> = products
        .iter()
        .enumerate()
        .map(|(n, p)| (n.to_string(), p.clone()))
        .collect();
    json!({"format": "products:1.0", "products": products}).to_string()
}

/// A hub that reads its images from a fake server.
async fn setup() -> (Hub, FakeWeb) {
    let mut hub = Hub::new().await;
    let web = FakeWeb::new().await;
    hub.state.images = Arc::new(Images::new(web.url.clone()));
    (hub, web)
}

/// A connected host, which reports `aarch64`.
async fn online(hub: &Hub) -> (String, TestAgent) {
    let cert = AgentCert::new();
    let host = hub.host("phone-1", Some(&cert)).await;
    let agent = hub.agent(&host, &cert).await;
    (host, agent)
}

fn url(host: &str) -> String {
    format!("/api/v1/hosts/{host}/images")
}

fn assert_no_list(status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(
        body["error"],
        json!({"code": "registry_error", "message": "can't read the image server"})
    );
}

#[tokio::test]
async fn a_host_gets_images_of_its_arch() {
    let (hub, web) = setup().await;
    let body = list(&[
        product("Debian", "trixie", "amd64", "default"),
        product("Alpine", "3.25", "arm64", "default"),
        product("Alpine", "3.25", "arm64", "cloud"),
    ]);
    web.set(LIST, StatusCode::OK, body);
    let (host, _agent) = online(&hub).await;
    let (status, images) = hub.get(&url(&host)).await;
    assert_eq!(status, StatusCode::OK, "{images}");
    assert_eq!(
        images,
        json!([{
            "alias": "alpine/3.25/default",
            "os": "Alpine",
            "release": "3.25",
            "variant": "default",
            "search": ["alpine/3.25/default", "alpine/3.25"],
            "container": true,
            "vm": false,
            "cloud_alias": "alpine/3.25/cloud",
        }])
    );
    assert_eq!(web.requests(), [ASKED]);
}

#[tokio::test]
async fn two_requests_fetch_once() {
    let (hub, web) = setup().await;
    let body = list(&[product("Alpine", "3.25", "arm64", "default")]);
    web.set(LIST, StatusCode::OK, body);
    let (host, _agent) = online(&hub).await;
    let path = url(&host);
    let (one, two) = tokio::join!(hub.get(&path), hub.get(&path));
    assert_eq!((one.0, two.0), (StatusCode::OK, StatusCode::OK));
    assert_eq!(one.1, two.1);
    assert_eq!(web.requests(), [ASKED]);
}

/// Let `secs` pass at once.
async fn pass(secs: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(secs)).await;
    tokio::time::resume();
}

/// The releases in the list for an `x86_64` host.
async fn releases(images: &Images) -> Vec<String> {
    let list = images.catalog().await.unwrap().for_arch("x86_64");
    list.into_iter().map(|i| i.release).collect()
}

fn debian(release: &str) -> String {
    list(&[product("Debian", release, "amd64", "default")])
}

/// Wait until `n` reads have failed and the hub has noted it.
async fn failed(logs: &LogCapture, n: usize) {
    wait_until(|| logs.text().matches("WARN").count() == n).await;
}

#[tokio::test]
async fn a_failed_refresh_keeps_the_old_list() {
    let logs = capture_logs();
    let web = FakeWeb::new().await;
    let images = Images::new(web.url.clone());
    web.set(LIST, StatusCode::OK, debian("bookworm"));
    assert_eq!(releases(&images).await, ["bookworm"]);

    // Kept for 6 h.
    web.set(LIST, StatusCode::INTERNAL_SERVER_ERROR, "");
    pass(6 * 3600 - 60).await;
    assert_eq!(releases(&images).await, ["bookworm"]);
    assert_eq!(web.requests().len(), 1);
    pass(60).await;
    assert_eq!(releases(&images).await, ["bookworm"]);
    failed(&logs, 1).await;
    assert_eq!(web.requests().len(), 2);

    // Not asked again for 5 min.
    web.set(LIST, StatusCode::OK, debian("trixie"));
    pass(4 * 60).await;
    assert_eq!(releases(&images).await, ["bookworm"]);
    assert_eq!(web.requests().len(), 2);
    pass(60).await;
    // The old one still, while it is read.
    assert_eq!(releases(&images).await, ["bookworm"]);
    wait_until_async(async || releases(&images).await == ["trixie"]).await;
    assert_eq!(web.requests().len(), 3);
}

#[tokio::test]
async fn an_old_list_is_served_while_the_server_hangs() {
    let logs = capture_logs();
    let web = FakeWeb::new().await;
    let images = Images::new(web.url.clone());
    web.set(LIST, StatusCode::OK, debian("bookworm"));
    assert_eq!(releases(&images).await, ["bookworm"]);
    web.hold(LIST);
    pass(6 * 3600).await;
    let start = Instant::now();
    for _ in 0..3 {
        assert_eq!(releases(&images).await, ["bookworm"]);
    }
    assert!(start.elapsed() < Duration::from_secs(5));
    wait_until(|| web.requests().len() == 2).await;

    // Those requests are gone; the read goes on, and its failure is noted.
    web.set(LIST, StatusCode::INTERNAL_SERVER_ERROR, "");
    web.release(LIST);
    failed(&logs, 1).await;
    assert_eq!(releases(&images).await, ["bookworm"]);
    assert_eq!(web.requests().len(), 2);
}

#[tokio::test]
async fn a_dropped_request_does_not_stop_the_read() {
    let web = FakeWeb::new().await;
    let images = Images::new(web.url.clone());
    web.set(LIST, StatusCode::OK, debian("trixie"));
    web.hold(LIST);
    let request = tokio::time::timeout(Duration::from_millis(100), images.catalog());
    assert!(request.await.is_err(), "the server is holding its answer");
    web.release(LIST);
    assert_eq!(releases(&images).await, ["trixie"]);
    assert_eq!(web.requests(), [ASKED]);
}

#[tokio::test]
async fn requests_at_once_share_a_failing_read() {
    let (mut hub, web) = setup().await;
    let mut images = Images::new(web.url.clone());
    images.timeout = Duration::from_secs(1);
    hub.state.images = Arc::new(images);
    web.hold(LIST);
    let (host, _agent) = online(&hub).await;
    let path = url(&host);
    let start = Instant::now();
    let replies = tokio::join!(
        hub.get(&path),
        hub.get(&path),
        hub.get(&path),
        hub.get(&path)
    );
    // One after another they would take 4 s.
    assert!(start.elapsed() < Duration::from_secs(3));
    for (status, body) in [replies.0, replies.1, replies.2, replies.3] {
        assert_no_list(status, &body);
    }
    assert_eq!(web.requests(), [ASKED]);
}

#[tokio::test]
async fn a_slow_first_read_is_502_before_it_ends() {
    let (mut hub, web) = setup().await;
    let mut images = Images::new(web.url.clone());
    images.wait = Duration::from_millis(100);
    hub.state.images = Arc::new(images);
    let body = list(&[product("Alpine", "3.25", "arm64", "default")]);
    web.set(LIST, StatusCode::OK, body);
    web.hold(LIST);
    let (host, _agent) = online(&hub).await;
    for _ in 0..2 {
        let (status, reply) = hub.get(&url(&host)).await;
        assert_no_list(status, &reply);
    }
    // The one read goes on, and the next request has its list.
    web.release(LIST);
    assert_eq!(hub.get(&url(&host)).await.0, StatusCode::OK);
    assert_eq!(web.requests(), [ASKED]);
}

#[tokio::test]
async fn no_list_is_502() {
    let (hub, web) = setup().await;
    let (host, _agent) = online(&hub).await;
    let good = list(&[product("Alpine", "3.25", "arm64", "default")]);
    for (status, body) in [
        (StatusCode::NOT_FOUND, String::new()),
        (StatusCode::INTERNAL_SERVER_ERROR, good.clone()),
        // Not followed.
        (StatusCode::FOUND, good.clone()),
        (StatusCode::OK, "<html>".into()),
        (StatusCode::OK, list(&[])),
    ] {
        web.set(LIST, status, body);
        let (status, reply) = hub.get(&url(&host)).await;
        assert_no_list(status, &reply);
    }
    assert_eq!(web.requests(), [ASKED; 5]);
    // Without a list, the next request tries again.
    web.set(LIST, StatusCode::OK, good);
    assert_eq!(hub.get(&url(&host)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn an_oversized_list_is_502() {
    let (hub, web) = setup().await;
    let (host, _agent) = online(&hub).await;
    // Valid JSON, so only its size is wrong.
    let mut body = list(&[product("Alpine", "3.25", "arm64", "default")]);
    body.push_str(&" ".repeat(16 * 1024 * 1024));
    web.set(LIST, StatusCode::OK, body);
    let (status, reply) = hub.get(&url(&host)).await;
    assert_no_list(status, &reply);
}

#[tokio::test]
async fn unknown_and_offline_hosts() {
    let (hub, web) = setup().await;
    let (status, reply) = hub.get(&url("nope")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    let host = hub.host("phone-2", None).await;
    let (status, reply) = hub.get(&url(&host)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(reply["error"]["code"], "host_offline");
    assert_eq!(web.requests(), Vec::<String>::new());
}

#[tokio::test]
async fn needs_a_session() {
    let (hub, web) = setup().await;
    let (host, _agent) = online(&hub).await;
    let (status, _) = hub.api(Method::GET, &url(&host), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(web.requests(), Vec::<String>::new());
}
