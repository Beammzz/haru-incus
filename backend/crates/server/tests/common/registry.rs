//! A fake OCI registry on loopback HTTP that always asks for a token first.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head};
use axum::{Json, Router};
use serde_json::json;
use url::Url;

use super::hub::Hub;

const TOKEN: &str = "anonymous-token";

#[derive(Default)]
struct Script {
    /// The `Docker-Content-Digest` of `(repo, tag)`; `None` leaves it out.
    tags: HashMap<(String, String), Option<String>>,
    requests: Vec<String>,
    /// The realm to name instead of this server's `/token`.
    realm: Option<String>,
    /// The token reply instead of a token.
    token_reply: Option<(StatusCode, String)>,
    /// What a manifest request with a token answers instead.
    manifest_status: Option<StatusCode>,
}

#[derive(Clone)]
pub struct FakeRegistry {
    pub url: Url,
    script: Arc<Mutex<Script>>,
}

impl FakeRegistry {
    pub async fn new() -> FakeRegistry {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", tcp.local_addr().unwrap())).unwrap();
        let fake = FakeRegistry {
            url,
            script: Arc::default(),
        };
        let app = Router::new()
            .route("/token", get(token))
            .route("/v2/{*path}", head(manifest))
            .with_state(fake.clone());
        tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
        fake
    }

    pub fn set(&self, repo: &str, tag: &str, digest: &str) {
        self.insert(repo, tag, Some(digest.into()));
    }

    pub fn set_without_digest(&self, repo: &str, tag: &str) {
        self.insert(repo, tag, None);
    }

    fn insert(&self, repo: &str, tag: &str, digest: Option<String>) {
        let key = (repo.into(), tag.into());
        self.script.lock().unwrap().tags.insert(key, digest);
    }

    pub fn set_realm(&self, realm: &str) {
        self.script.lock().unwrap().realm = Some(realm.into());
    }

    pub fn set_token_reply(&self, status: StatusCode, body: &str) {
        self.script.lock().unwrap().token_reply = Some((status, body.into()));
    }

    pub fn set_manifest_status(&self, status: StatusCode) {
        self.script.lock().unwrap().manifest_status = Some(status);
    }

    /// What was asked, as `METHOD path[?query]`.
    pub fn requests(&self) -> Vec<String> {
        self.script.lock().unwrap().requests.clone()
    }

    /// Point the row `name` of `registries` here.
    pub async fn use_for(&self, hub: &Hub, name: &str) {
        let done = sqlx::query("UPDATE registries SET url = ? WHERE name = ?")
            .bind(self.url.as_str())
            .bind(name)
            .execute(&hub.state.db)
            .await
            .unwrap();
        assert_eq!(done.rows_affected(), 1, "no registry {name}");
    }
}

async fn token(State(fake): State<FakeRegistry>, RawQuery(query): RawQuery) -> Response {
    let mut script = fake.script.lock().unwrap();
    let query = query.unwrap_or_default();
    script.requests.push(format!("GET /token?{query}"));
    match &script.token_reply {
        Some((status, body)) => (*status, body.clone()).into_response(),
        // Docker Hub sends the token under both names.
        None => Json(json!({"token": TOKEN, "access_token": TOKEN})).into_response(),
    }
}

async fn manifest(
    State(fake): State<FakeRegistry>,
    Path(path): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut script = fake.script.lock().unwrap();
    script.requests.push(format!("HEAD /v2/{path}"));
    let (repo, tag) = path.split_once("/manifests/").unwrap();
    let accept: Vec<&str> = headers
        .get_all(header::ACCEPT)
        .iter()
        .flat_map(|v| v.to_str().unwrap().split(','))
        .map(str::trim)
        .collect();
    for want in [
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.oci.image.manifest.v1+json",
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    ] {
        if !accept.contains(&want) {
            return StatusCode::BAD_REQUEST.into_response();
        }
    }
    let bearer = format!("Bearer {TOKEN}");
    if headers.get(header::AUTHORIZATION).map(|v| v.as_bytes()) != Some(bearer.as_bytes()) {
        let realm = script
            .realm
            .clone()
            .unwrap_or_else(|| format!("{}token", fake.url));
        let challenge =
            format!("Bearer realm=\"{realm}\",service=\"fake\",scope=\"repository:{repo}:pull\"");
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, challenge)],
        )
            .into_response();
    }
    if let Some(status) = script.manifest_status {
        // `Location` matters only to a 3xx: it must not be followed.
        return (status, [(header::LOCATION, "/token")]).into_response();
    }
    match script.tags.get(&(repo.to_owned(), tag.to_owned())) {
        Some(Some(digest)) => [("docker-content-digest", digest.clone())].into_response(),
        Some(None) => StatusCode::OK.into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
