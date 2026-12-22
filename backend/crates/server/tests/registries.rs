//! Registry digests against a fake registry, and `GET /api/v1/registries`.

use axum::http::{Method, StatusCode};
use serde_json::json;
use server::oci::image::ImageRef;
use server::oci::registry::{Registries, RegistryError};

mod common;

use common::hub::Hub;
use common::registry::FakeRegistry;

const TOKEN_REQUEST: &str = "GET /token?service=fake&scope=repository%3Alibrary%2Fredis%3Apull";
const HEAD_REQUEST: &str = "HEAD /v2/library/redis/manifests/7";

fn redis() -> ImageRef {
    ImageRef::new("docker.io", "redis", "7").unwrap()
}

fn digest_of(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

async fn fake() -> FakeRegistry {
    let fake = FakeRegistry::new().await;
    fake.set("library/redis", "7", &digest_of('a'));
    fake
}

async fn ask(fake: &FakeRegistry) -> Result<String, RegistryError> {
    Registries::default().digest(&fake.url, &redis()).await
}

#[tokio::test]
async fn digest_uses_an_anonymous_token() {
    let fake = fake().await;
    assert_eq!(ask(&fake).await, Ok(digest_of('a')));
    assert_eq!(fake.requests(), [HEAD_REQUEST, TOKEN_REQUEST, HEAD_REQUEST]);
}

#[tokio::test]
async fn digest_of_a_missing_image_is_not_found() {
    let fake = FakeRegistry::new().await;
    assert_eq!(ask(&fake).await, Err(RegistryError::NotFound));
    // docker.io answers a missing repo with a second 401.
    fake.set_manifest_status(StatusCode::UNAUTHORIZED);
    assert_eq!(ask(&fake).await, Err(RegistryError::NotFound));
}

#[tokio::test]
async fn digest_denied_token_is_not_found() {
    let fake = fake().await;
    fake.set_token_reply(StatusCode::FORBIDDEN, r#"{"errors":[{"code":"DENIED"}]}"#);
    assert_eq!(ask(&fake).await, Err(RegistryError::NotFound));
    assert_eq!(fake.requests(), [HEAD_REQUEST, TOKEN_REQUEST]);
}

#[tokio::test]
async fn digest_rate_limit() {
    let fake = fake().await;
    fake.set_manifest_status(StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(ask(&fake).await, Err(RegistryError::RateLimited));
    fake.set_token_reply(StatusCode::TOO_MANY_REQUESTS, "");
    assert_eq!(ask(&fake).await, Err(RegistryError::RateLimited));
}

#[tokio::test]
async fn digest_refuses_a_foreign_http_realm() {
    let fake = fake().await;
    let other = FakeRegistry::new().await;
    fake.set_realm(&format!("{}token", other.url));
    assert_eq!(ask(&fake).await, Err(RegistryError::BadReply));
    assert_eq!(other.requests(), Vec::<String>::new());
    assert_eq!(fake.requests(), [HEAD_REQUEST]);
}

#[tokio::test]
async fn digest_does_not_follow_redirects() {
    let fake = fake().await;
    fake.set_manifest_status(StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(ask(&fake).await, Err(RegistryError::BadReply));
    assert_eq!(fake.requests(), [HEAD_REQUEST, TOKEN_REQUEST, HEAD_REQUEST]);
}

#[tokio::test]
async fn digest_token_reply_is_capped() {
    let fake = fake().await;
    let reply = |len: usize| format!(r#"{{"token":"anonymous-token","x":"{}"}}"#, "x".repeat(len));
    fake.set_token_reply(StatusCode::OK, &reply(60 * 1024));
    assert_eq!(ask(&fake).await, Ok(digest_of('a')));
    fake.set_token_reply(StatusCode::OK, &reply(64 * 1024));
    assert_eq!(ask(&fake).await, Err(RegistryError::BadReply));
}

#[tokio::test]
async fn digest_missing_header_is_a_bad_reply() {
    let fake = fake().await;
    fake.set_without_digest("library/redis", "7");
    assert_eq!(ask(&fake).await, Err(RegistryError::BadReply));
    for bad in ["sha256:abc".to_owned(), digest_of('A'), digest_of('g')] {
        fake.set("library/redis", "7", &bad);
        assert_eq!(ask(&fake).await, Err(RegistryError::BadReply), "{bad}");
    }
}

#[tokio::test]
async fn digest_of_an_unreachable_registry() {
    // A port that was just free: nothing listens on it.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = url::Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
    let got = Registries::default().digest(&url, &redis()).await;
    assert_eq!(got, Err(RegistryError::Unreachable));
}

#[tokio::test]
async fn registries_are_listed() {
    let hub = Hub::new().await;
    let (status, body) = hub.get("/api/v1/registries").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!([{"name": "docker.io"}, {"name": "ghcr.io"}]));
}

#[tokio::test]
async fn registries_need_a_session() {
    let hub = Hub::new().await;
    let (status, body) = hub.api(Method::GET, "/api/v1/registries", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "unauthorized");
}
