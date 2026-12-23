//! The image list of the public image server, against a fake one.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::images::Images;

mod common;

use common::hub::{Hub, TestAgent};
use common::tls::AgentCert;
use common::web::FakeWeb;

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

#[tokio::test]
async fn a_failed_refresh_keeps_the_old_list() {
    let web = FakeWeb::new().await;
    let images = Images::new(web.url.clone());
    let releases = async || {
        let list = images.catalog().await.unwrap().for_arch("x86_64");
        list.into_iter().map(|i| i.release).collect::<Vec<_>>()
    };
    let old = list(&[product("Debian", "bookworm", "amd64", "default")]);
    web.set(LIST, StatusCode::OK, old);
    assert_eq!(releases().await, ["bookworm"]);

    // Kept for 6 h.
    web.set(LIST, StatusCode::INTERNAL_SERVER_ERROR, "");
    pass(6 * 3600 - 60).await;
    assert_eq!(releases().await, ["bookworm"]);
    assert_eq!(web.requests().len(), 1);
    pass(60).await;
    assert_eq!(releases().await, ["bookworm"]);
    assert_eq!(web.requests().len(), 2);

    // Not asked again for 5 min.
    let new = list(&[product("Debian", "trixie", "amd64", "default")]);
    web.set(LIST, StatusCode::OK, new);
    pass(4 * 60).await;
    assert_eq!(releases().await, ["bookworm"]);
    assert_eq!(web.requests().len(), 2);
    pass(60).await;
    assert_eq!(releases().await, ["trixie"]);
    assert_eq!(web.requests().len(), 3);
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
