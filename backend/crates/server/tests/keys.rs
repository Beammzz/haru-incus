use std::collections::BTreeSet;

use server::auth::session::token_hash;
use server::db;
use server::jobs::NewJob;
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey, StoreError};
use sqlx::Row;

const NOW: i64 = 1_700_000_000;
const DAY: i64 = 86_400;

async fn insert_host(pool: &sqlx::SqlitePool, id: &str, name: &str) {
    sqlx::query("INSERT INTO hosts (id, name, created_at) VALUES (?, ?, ?)")
        .bind(id)
        .bind(name)
        .bind(NOW)
        .execute(pool)
        .await
        .unwrap();
}

fn new_key(name: &str, hosts: KeyHosts) -> NewKey {
    NewKey {
        name: name.to_owned(),
        hosts,
        permissions: Permissions {
            hosts: ReadLevel::Read,
            instances: Level::Read,
            ..Permissions::default()
        },
        host_shell_until: None,
        expires_at: NOW + 30 * DAY,
    }
}

fn is_valid_token(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("iui_") else {
        return false;
    };
    rest.len() == 43
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[tokio::test]
async fn create_stores_only_the_hash() {
    let pool = db::open_in_memory().await.unwrap();
    let (id, token) = store::create(&pool, &new_key("agent-1", KeyHosts::All), NOW)
        .await
        .unwrap();

    assert!(is_valid_token(&token), "unexpected token shape");

    let row = sqlx::query(
        "SELECT id, name, token_hash, enabled, all_hosts, permissions, \
                host_shell_until, created_at, expires_at, last_used, last_ip \
         FROM api_keys WHERE id = ?",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let stored_hash: String = row.get("token_hash");
    assert_eq!(stored_hash, token_hash(&token));

    // No text column of the row contains the raw token or its secret suffix.
    let secret = token.strip_prefix("iui_").unwrap();
    for col in ["name", "token_hash", "permissions"] {
        let val: String = row.get(col);
        assert!(!val.contains(&token), "column {col} leaked token");
        assert!(!val.contains(secret), "column {col} leaked secret");
    }
    let last_ip: Option<String> = row.get("last_ip");
    assert!(last_ip.is_none());

    let grant = store::by_id(&pool, id).await.unwrap().unwrap();
    assert_eq!(grant.id, id);
    assert_eq!(grant.name, "agent-1");
    assert!(grant.enabled);
    assert_eq!(grant.hosts, KeyHosts::All);
    assert_eq!(grant.permissions.hosts, ReadLevel::Read);
    assert_eq!(grant.permissions.instances, Level::Read);
    assert_eq!(grant.expires_at, NOW + 30 * DAY);
    assert_eq!(grant.host_shell_until, None);

    // Duplicate name is rejected with StoreError::NameTaken.
    let dup = store::create(&pool, &new_key("agent-1", KeyHosts::All), NOW).await;
    assert!(matches!(dup, Err(StoreError::NameTaken)));
}

#[tokio::test]
async fn find_needs_the_whole_token() {
    let pool = db::open_in_memory().await.unwrap();
    let (id, token) = store::create(&pool, &new_key("agent-1", KeyHosts::All), NOW)
        .await
        .unwrap();

    let found = store::find(&pool, &token).await.unwrap().unwrap();
    assert_eq!(found.id, id);

    // Prefix, suffix without "iui_", or a single altered character must not match.
    let prefix = &token[..token.len() - 1];
    assert!(store::find(&pool, prefix).await.unwrap().is_none());
    let without_prefix = token.strip_prefix("iui_").unwrap();
    assert!(store::find(&pool, without_prefix).await.unwrap().is_none());
    let mut flipped = token.clone();
    let last = flipped.pop().unwrap();
    flipped.push(if last == 'a' { 'b' } else { 'a' });
    assert!(store::find(&pool, &flipped).await.unwrap().is_none());
    assert!(store::find(&pool, "").await.unwrap().is_none());

    // Turning off all keys disables it in the database.
    let turned_off = store::turn_off_all(&pool).await.unwrap();
    assert_eq!(turned_off, 1);
    let after = store::find(&pool, &token).await.unwrap().unwrap();
    assert!(!after.enabled);
    assert!(!after.live(NOW));
    // Calling again affects 0 rows.
    assert_eq!(store::turn_off_all(&pool).await.unwrap(), 0);
}

#[tokio::test]
async fn twenty_first_key_is_refused() {
    let pool = db::open_in_memory().await.unwrap();
    for i in 1..=20 {
        store::create(&pool, &new_key(&format!("key-{i}"), KeyHosts::All), NOW)
            .await
            .unwrap();
    }
    let err = store::create(&pool, &new_key("key-21", KeyHosts::All), NOW).await;
    assert!(matches!(err, Err(StoreError::TooMany)));
}

#[tokio::test]
async fn deleting_a_host_takes_it_off_the_key() {
    let pool = db::open_in_memory().await.unwrap();
    insert_host(&pool, "h1", "phone-1").await;
    insert_host(&pool, "h2", "phone-2").await;

    let hosts = KeyHosts::Only(BTreeSet::from(["h1".to_owned(), "h2".to_owned()]));
    let (id, _) = store::create(&pool, &new_key("scoped", hosts), NOW)
        .await
        .unwrap();

    let before = store::by_id(&pool, id).await.unwrap().unwrap();
    assert!(before.sees("h1"));
    assert!(before.sees("h2"));

    sqlx::query("DELETE FROM hosts WHERE id = ?")
        .bind("h1")
        .execute(&pool)
        .await
        .unwrap();

    let after = store::by_id(&pool, id).await.unwrap().unwrap();
    assert!(!after.sees("h1"));
    assert!(after.sees("h2"));
    assert_eq!(
        after.hosts,
        KeyHosts::Only(BTreeSet::from(["h2".to_owned()]))
    );
}

// ---- HTTP API (Task 3) ----

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use server::app::{AppState, router};
use server::auth::{create_user, session};
use server::clock::{Clock, TestClock};
use tower::ServiceExt;

const T: u64 = 1_700_000_000;

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

struct KeyHub {
    state: AppState,
    clock: TestClock,
    session: String,
}

impl KeyHub {
    async fn new() -> Self {
        let clock = TestClock::new(at(T));
        let state = common::state_with(common::test_config(), Arc::new(clock.clone())).await;
        create_user(
            &state.db,
            "alice",
            "correct horse battery",
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        )
        .await
        .unwrap();
        let session = session::create(&state.db, 1, clock.now()).await.unwrap();
        Self {
            state,
            clock,
            session,
        }
    }

    async fn add_host(&self, id: &str, name: &str) {
        insert_host(&self.state.db, id, name).await;
    }

    async fn req(&self, method: Method, uri: &str, body: Option<Value>) -> Response<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.session));
        let body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let peer = SocketAddr::new("198.51.100.7".parse().unwrap(), 40000);
        router(self.state.clone())
            .layer(MockConnectInfo(peer))
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap()
    }

    async fn json(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let res = self.req(method, uri, body).await;
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let val = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, val)
    }

    async fn make_fresh(&self) {
        let id: i64 = sqlx::query_scalar("SELECT id FROM sessions LIMIT 1")
            .fetch_one(&self.state.db)
            .await
            .unwrap();
        session::mark_fresh(&self.state.db, id, self.clock.now())
            .await
            .unwrap();
    }

    fn expire_fresh(&self) {
        self.clock.advance(Duration::from_secs(11 * 60));
    }

    async fn create_key(&self, body: Value) -> (i64, String) {
        self.make_fresh().await;
        let (status, val) = self.json(Method::POST, "/api/v1/keys", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "create_key failed: {val}");
        (
            val["key"]["id"].as_i64().unwrap(),
            val["token"].as_str().unwrap().to_owned(),
        )
    }
}

#[tokio::test]
async fn create_needs_a_fresh_code() {
    let hub = KeyHub::new().await;
    hub.expire_fresh();

    // Even a key with no permissions needs a fresh TOTP code.
    let (status, body) = hub
        .json(Method::POST, "/api/v1/keys", Some(json!({"name": "empty"})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "reauth_required");

    // Once fresh, create succeeds with 201, Cache-Control: no-store, and token.
    hub.make_fresh().await;
    let res = hub
        .req(Method::POST, "/api/v1/keys", Some(json!({"name": "empty"})))
        .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    assert_eq!(
        res.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let token = created["token"].as_str().unwrap();
    assert!(is_valid_token(token));
    assert_eq!(created["key"]["name"], "empty");
    assert_eq!(created["key"]["enabled"], true);
    assert_eq!(created["key"]["all_hosts"], false);
    assert_eq!(created["key"]["host_ids"], json!([]));

    // listKeys never exposes the token or hash.
    let (status, listed) = hub.json(Method::GET, "/api/v1/keys", None).await;
    assert_eq!(status, StatusCode::OK);
    let text = listed.to_string();
    assert!(!text.contains(token));
    assert!(!text.contains(&token_hash(token)));
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["name"], "empty");
}

#[tokio::test]
async fn two_changes_at_once_keep_both() {
    let hub = KeyHub::new().await;
    let (id, _) = hub.create_key(json!({"name": "parallel"})).await;
    hub.expire_fresh();

    let path = format!("/api/v1/keys/{id}");
    let (r1, r2) = tokio::join!(
        hub.json(
            Method::PATCH,
            &path,
            Some(json!({"permissions": {"logs": "read"}})),
        ),
        hub.json(
            Method::PATCH,
            &path,
            Some(json!({"permissions": {"updates": "read"}})),
        ),
    );
    assert_eq!(r1.0, StatusCode::OK, "r1: {}", r1.1);
    assert_eq!(r2.0, StatusCode::OK, "r2: {}", r2.1);

    let (status, listed) = hub.json(Method::GET, "/api/v1/keys", None).await;
    assert_eq!(status, StatusCode::OK);
    let key = &listed[0];
    assert_eq!(key["permissions"]["logs"], "read");
    assert_eq!(key["permissions"]["updates"], "read");
}

#[tokio::test]
async fn less_access_needs_no_code() {
    let hub = KeyHub::new().await;
    hub.add_host("a", "phone-1").await;
    hub.add_host("b", "phone-2").await;

    // 1. Key with updates: Write on {a}, 30 days.
    let (id, _) = hub
        .create_key(json!({
            "name": "risky",
            "host_ids": ["a"],
            "permissions": {"updates": "write"},
            "expires_in_days": 30,
        }))
        .await;
    hub.expire_fresh();

    let path = format!("/api/v1/keys/{id}");
    for (label, patch) in [
        (
            "logs none -> read",
            json!({"permissions": {"logs": "read"}}),
        ),
        ("name changed", json!({"name": "risky-renamed"})),
        ("end date earlier", json!({"expires_in_days": 7})),
        ("host a removed", json!({"host_ids": []})),
        (
            "updates write -> read",
            json!({"permissions": {"updates": "read"}}),
        ),
        ("turned off", json!({"enabled": false})),
    ] {
        let (status, body) = hub.json(Method::PATCH, &path, Some(patch)).await;
        assert_eq!(status, StatusCode::OK, "{label}: {body}");
    }

    // 2. The five widenings on a read-only key: none need a fresh code.
    let (ro_id, _) = hub
        .create_key(json!({
            "name": "readonly",
            "host_ids": ["a"],
            "permissions": {"hosts": "read", "instances": "read", "logs": "read"},
            "expires_in_days": 7,
        }))
        .await;
    let ro_path = format!("/api/v1/keys/{ro_id}");
    hub.expire_fresh();

    for (label, patch) in [
        ("ro: host b added", json!({"host_ids": ["a", "b"]})),
        ("ro: hosts -> All", json!({"all_hosts": true})),
        ("ro: end date later", json!({"expires_in_days": 90})),
        ("ro: off", json!({"enabled": false})),
        ("ro: off -> on", json!({"enabled": true})),
    ] {
        let (status, body) = hub.json(Method::PATCH, &ro_path, Some(patch)).await;
        assert_eq!(status, StatusCode::OK, "{label}: {body}");
    }

    // Read-only key expired -> extended: no fresh code needed.
    hub.json(Method::PATCH, &ro_path, Some(json!({"expires_in_days": 7})))
        .await;
    hub.clock.advance(Duration::from_secs(8 * DAY as u64));
    let (status, body) = hub
        .json(
            Method::PATCH,
            &ro_path,
            Some(json!({"expires_in_days": 30})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "ro expired -> extended: {body}");

    // 3. Turning delete on while the key is off needs no fresh code.
    let (off_id, _) = hub
        .create_key(json!({
            "name": "off-key",
            "host_ids": ["a"],
            "permissions": {"updates": "write"},
        }))
        .await;
    let off_path = format!("/api/v1/keys/{off_id}");
    hub.expire_fresh();
    let (status, _) = hub
        .json(Method::PATCH, &off_path, Some(json!({"enabled": false})))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = hub
        .json(
            Method::PATCH,
            &off_path,
            Some(json!({"permissions": {"delete": true}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "delete on while off: {body}");

    // 4. Delete never needs a fresh code.
    let mut rx = hub.state.key_changes.subscribe();
    let (status, _) = hub.json(Method::DELETE, &off_path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(rx.try_recv().unwrap(), off_id);
    let (status, _) = hub.json(Method::DELETE, &off_path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn more_risk_needs_one() {
    let hub = KeyHub::new().await;
    hub.add_host("a", "phone-1").await;
    hub.add_host("b", "phone-2").await;

    let (id, _) = hub
        .create_key(json!({
            "name": "risky",
            "host_ids": ["a"],
            "permissions": {"updates": "write"},
            "expires_in_days": 30,
        }))
        .await;
    let path = format!("/api/v1/keys/{id}");
    hub.expire_fresh();

    for (label, patch) in [
        ("delete on", json!({"permissions": {"delete": true}})),
        ("shell on", json!({"permissions": {"shell": true}})),
        ("host b added", json!({"host_ids": ["a", "b"]})),
        ("hosts -> All", json!({"all_hosts": true})),
        ("end date later", json!({"expires_in_days": 90})),
        ("host_shell on", json!({"host_shell": true})),
    ] {
        let (status, body) = hub.json(Method::PATCH, &path, Some(patch)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{label}: {body}");
        assert_eq!(body["error"]["code"], "reauth_required", "{label}");
    }

    // off -> on for a risky key needs a fresh code.
    let (status, _) = hub
        .json(Method::PATCH, &path, Some(json!({"enabled": false})))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = hub
        .json(Method::PATCH, &path, Some(json!({"enabled": true})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "off -> on: {body}");
    assert_eq!(body["error"]["code"], "reauth_required");

    // Turning on a key that got `delete: true` while off needs a fresh code.
    let (status, _) = hub
        .json(
            Method::PATCH,
            &path,
            Some(json!({"permissions": {"delete": true}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = hub
        .json(Method::PATCH, &path, Some(json!({"enabled": true})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "off+delete -> on: {body}");
    assert_eq!(body["error"]["code"], "reauth_required");

    // host_shell_until moved later needs a fresh code.
    let (hs_id, _) = hub
        .create_key(json!({
            "name": "hs-key",
            "host_ids": ["a"],
            "host_shell": true,
        }))
        .await;
    let hs_path = format!("/api/v1/keys/{hs_id}");
    hub.expire_fresh();
    let (status, body) = hub
        .json(Method::PATCH, &hs_path, Some(json!({"host_shell": true})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "host_shell extended: {body}");
    assert_eq!(body["error"]["code"], "reauth_required");

    // expired -> extended for a risky key needs a fresh code.
    let (exp_id, _) = hub
        .create_key(json!({
            "name": "exp-key",
            "host_ids": ["a"],
            "permissions": {"updates": "write"},
            "expires_in_days": 7,
        }))
        .await;
    let exp_path = format!("/api/v1/keys/{exp_id}");
    hub.clock.advance(Duration::from_secs(8 * DAY as u64));
    let (status, body) = hub
        .json(
            Method::PATCH,
            &exp_path,
            Some(json!({"expires_in_days": 30})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "expired -> extended: {body}");
    assert_eq!(body["error"]["code"], "reauth_required");
}

#[tokio::test]
async fn host_shell_true_starts_a_new_hour() {
    let hub = KeyHub::new().await;
    let (id, _) = hub.create_key(json!({"name": "shell-hour"})).await;
    let path = format!("/api/v1/keys/{id}");

    let now1 = session::unix(hub.clock.now());
    let (status, body) = hub
        .json(Method::PATCH, &path, Some(json!({"host_shell": true})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["host_shell_until"], now1 + 3600);

    // Advance 10 min, re-enable host_shell: starts a new hour.
    hub.clock.advance(Duration::from_secs(600));
    hub.make_fresh().await;
    let now2 = session::unix(hub.clock.now());
    let (status, body) = hub
        .json(Method::PATCH, &path, Some(json!({"host_shell": true})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["host_shell_until"], now2 + 3600);

    // host_shell: false sets null (no fresh code needed).
    hub.expire_fresh();
    let (status, body) = hub
        .json(Method::PATCH, &path, Some(json!({"host_shell": false})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["host_shell_until"].is_null());
}

#[tokio::test]
async fn new_secret_ends_the_old_one() {
    let hub = KeyHub::new().await;
    let (id, old_token) = hub
        .create_key(json!({
            "name": "rotate-me",
            "permissions": {"instances": "read", "logs": "read"},
        }))
        .await;
    let path = format!("/api/v1/keys/{id}/secret");

    // Needs a fresh code.
    hub.expire_fresh();
    let (status, body) = hub.json(Method::POST, &path, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "reauth_required");

    hub.make_fresh().await;
    let mut rx = hub.state.key_changes.subscribe();
    let res = hub.req(Method::POST, &path, None).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let new_token = body["token"].as_str().unwrap();
    assert!(is_valid_token(new_token));
    assert_ne!(new_token, old_token);
    assert_eq!(rx.try_recv().unwrap(), id);

    // Old token no longer resolves; new token resolves with permissions intact.
    assert!(
        store::find(&hub.state.db, &old_token)
            .await
            .unwrap()
            .is_none()
    );
    let grant = store::find(&hub.state.db, new_token)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(grant.id, id);
    assert_eq!(grant.permissions.instances, Level::Read);
    assert_eq!(grant.permissions.logs, ReadLevel::Read);
}

#[tokio::test]
async fn a_host_added_again_is_not_the_keys() {
    let hub = KeyHub::new().await;
    hub.add_host("host-old", "phone-1").await;
    let (id, _) = hub
        .create_key(json!({
            "name": "scoped-host",
            "host_ids": ["host-old"],
        }))
        .await;

    sqlx::query("DELETE FROM hosts WHERE id = ?")
        .bind("host-old")
        .execute(&hub.state.db)
        .await
        .unwrap();
    hub.add_host("host-new", "phone-1").await;

    let (status, listed) = hub.json(Method::GET, "/api/v1/keys", None).await;
    assert_eq!(status, StatusCode::OK);
    let key = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == id)
        .unwrap();
    assert_eq!(key["host_ids"], json!([]));
}

#[tokio::test]
async fn bad_values() {
    let hub = KeyHub::new().await;
    let (id, _) = hub.create_key(json!({"name": "valid"})).await;
    let patch_path = format!("/api/v1/keys/{id}");

    let long_name = "a".repeat(61);
    let bad_creates = [
        (
            "hosts write",
            json!({"name": "k1", "permissions": {"hosts": "write"}}),
        ),
        ("expires 31", json!({"name": "k2", "expires_in_days": 31})),
        (
            "unknown host",
            json!({"name": "k3", "host_ids": ["no-such-host"]}),
        ),
        ("empty name", json!({"name": ""})),
        ("blank name", json!({"name": "   "})),
        ("61 char name", json!({"name": long_name})),
        ("control char", json!({"name": "bad\nname"})),
        ("unknown field", json!({"name": "k4", "extra": true})),
        (
            "unknown perm",
            json!({"name": "k5", "permissions": {"admin": true}}),
        ),
    ];
    for (label, body) in bad_creates {
        let (status, res) = hub.json(Method::POST, "/api/v1/keys", Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "create {label}: {res}");
        assert_eq!(res["error"]["code"], "bad_request", "create {label}");
    }

    let bad_patches = [
        ("hosts write", json!({"permissions": {"hosts": "write"}})),
        ("expires 31", json!({"expires_in_days": 31})),
        ("unknown host", json!({"host_ids": ["no-such-host"]})),
        ("empty name", json!({"name": ""})),
        ("61 char name", json!({"name": "b".repeat(61)})),
        ("unknown field", json!({"extra": 1})),
        ("unknown perm", json!({"permissions": {"admin": true}})),
    ];
    for (label, body) in bad_patches {
        let (status, res) = hub.json(Method::PATCH, &patch_path, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "patch {label}: {res}");
        assert_eq!(res["error"]["code"], "bad_request", "patch {label}");
    }
}

// ---- API keys reading (Task 4) ----

async fn send_bearer(
    state: &AppState,
    bearer: &str,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    let body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let peer = SocketAddr::new("198.51.100.7".parse().unwrap(), 40000);
    let res = router(state.clone())
        .layer(MockConnectInfo(peer))
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, val, raw)
}

#[tokio::test]
async fn lists_show_only_the_keys_hosts() {
    let hub = KeyHub::new().await;
    hub.add_host("host-a", "phone-1").await;
    hub.add_host("host-b", "phone-2").await;

    // Seed cached instances on both hosts.
    use server::instances::model::{InstanceSummary, Kind};
    hub.state.instances.set(
        "host-a",
        vec![InstanceSummary {
            host_id: "host-a".into(),
            host_name: "phone-1".into(),
            project: "default".into(),
            name: "web-a".into(),
            kind: Kind::Container,
            status: "Running".into(),
            ipv4: vec![],
            networks: vec![],
            image: None,
            previous_of: None,
            new_for: None,
            stale: false,
        }],
    );
    hub.state.instances.set(
        "host-b",
        vec![InstanceSummary {
            host_id: "host-b".into(),
            host_name: "phone-2".into(),
            project: "default".into(),
            name: "web-b".into(),
            kind: Kind::Container,
            status: "Running".into(),
            ipv4: vec![],
            networks: vec![],
            image: None,
            previous_of: None,
            new_for: None,
            stale: false,
        }],
    );

    // Seed an active rollout and a finished rollout in update_rollouts.
    sqlx::query(
        "INSERT INTO update_rollouts \
         (id, scope, state, host_ids, current_index, message, started_at, finished_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("rollout-done")
    .bind("all")
    .bind("succeeded")
    .bind(r#"["host-a","host-b"]"#)
    .bind(2_i64)
    .bind(Option::<String>::None)
    .bind(NOW - 200)
    .bind(Some(NOW - 100))
    .execute(&hub.state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO update_rollouts \
         (id, scope, state, host_ids, current_index, message, started_at, finished_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind("rollout-active")
    .bind("all")
    .bind("running")
    .bind(r#"["host-a","host-b"]"#)
    .bind(0_i64)
    .bind(Option::<String>::None)
    .bind(NOW - 10)
    .bind(Option::<i64>::None)
    .execute(&hub.state.db)
    .await
    .unwrap();

    let (_, scoped_tok) = hub
        .create_key(json!({
            "name": "only-a",
            "host_ids": ["host-a"],
            "permissions": {"hosts": "read", "instances": "read", "updates": "read"},
        }))
        .await;
    let (_, all_tok) = hub
        .create_key(json!({
            "name": "all-hosts",
            "all_hosts": true,
            "permissions": {"hosts": "read", "instances": "read", "updates": "read"},
        }))
        .await;

    // GET /api/v1/hosts
    let (status, hosts, _) =
        send_bearer(&hub.state, &scoped_tok, Method::GET, "/api/v1/hosts", None).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = hosts
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["host-a"]);

    // GET /api/v1/instances (all and ?host=host-b)
    let (status, insts, _) = send_bearer(
        &hub.state,
        &scoped_tok,
        Method::GET,
        "/api/v1/instances",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = insts
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["web-a"]);

    let (status, insts_b, _) = send_bearer(
        &hub.state,
        &scoped_tok,
        Method::GET,
        "/api/v1/instances?host=host-b",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(insts_b, json!([]));

    // GET /api/v1/updates: scoped key sees only host-a and both rollouts null.
    let (status, updates, _) = send_bearer(
        &hub.state,
        &scoped_tok,
        Method::GET,
        "/api/v1/updates",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let host_ids: Vec<&str> = updates["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["host_id"].as_str().unwrap())
        .collect();
    assert_eq!(host_ids, vec!["host-a"]);
    assert!(updates["active_rollout"].is_null());
    assert!(updates["last_rollout"].is_null());

    // All-hosts key sees both hosts and both rollouts.
    let (status, updates_all, _) =
        send_bearer(&hub.state, &all_tok, Method::GET, "/api/v1/updates", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updates_all["hosts"].as_array().unwrap().len(), 2);
    assert_eq!(updates_all["active_rollout"]["id"], "rollout-active");
    assert_eq!(updates_all["last_rollout"]["id"], "rollout-active");
}

#[tokio::test]
async fn runs_and_jobs_of_another_host_are_not_found() {
    let hub = KeyHub::new().await;
    hub.add_host("host-a", "phone-1").await;
    hub.add_host("host-b", "phone-2").await;

    // Insert an update run on host-a and one on host-b.
    for (run_id, host_id) in [("run-a", "host-a"), ("run-b", "host-b")] {
        sqlx::query(
            "INSERT INTO host_update_runs \
             (id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, log, started_at, finished_at) \
             VALUES (?, ?, NULL, 'update', 'all', 'succeeded', NULL, NULL, NULL, '', ?, ?)",
        )
        .bind(run_id)
        .bind(host_id)
        .bind(NOW - 50)
        .bind(NOW - 10)
        .execute(&hub.state.db)
        .await
        .unwrap();
    }

    // Spawn instance and reboot jobs on host-a and host-b.
    let inst_job_a = hub
        .state
        .jobs
        .spawn(NewJob::new("instance.action", "host-a"), async { Ok(()) });
    let inst_job_b = hub
        .state
        .jobs
        .spawn(NewJob::new("instance.action", "host-b"), async { Ok(()) });
    let reboot_job_a = hub
        .state
        .jobs
        .spawn(NewJob::new("host.reboot", "host-a"), async { Ok(()) });
    let reboot_job_b = hub
        .state
        .jobs
        .spawn(NewJob::new("host.reboot", "host-b"), async { Ok(()) });

    let (_, updates_only_a) = hub
        .create_key(json!({
            "name": "updates-a",
            "host_ids": ["host-a"],
            "permissions": {"updates": "read"},
        }))
        .await;
    let (_, inst_only_a) = hub
        .create_key(json!({
            "name": "inst-a",
            "host_ids": ["host-a"],
            "permissions": {"instances": "read"},
        }))
        .await;

    // Update runs: host-a -> 200, host-b -> 404 (same as unknown).
    let (status, _) = (
        send_bearer(
            &hub.state,
            &updates_only_a,
            Method::GET,
            "/api/v1/updates/runs/run-a",
            None,
        )
        .await
        .0,
        (),
    );
    assert_eq!(status, StatusCode::OK);
    let (status_b, body_b, _) = send_bearer(
        &hub.state,
        &updates_only_a,
        Method::GET,
        "/api/v1/updates/runs/run-b",
        None,
    )
    .await;
    let (status_u, body_u, _) = send_bearer(
        &hub.state,
        &hub.session,
        Method::GET,
        "/api/v1/updates/runs/no-such-run",
        None,
    )
    .await;
    assert_eq!(status_b, StatusCode::NOT_FOUND);
    assert_eq!(status_u, StatusCode::NOT_FOUND);
    assert_eq!(body_b, body_u);

    // Jobs on host-b -> 404 (same as unknown).
    let (status_jb, body_jb, _) = send_bearer(
        &hub.state,
        &inst_only_a,
        Method::GET,
        &format!("/api/v1/jobs/{inst_job_b}"),
        None,
    )
    .await;
    let (status_ju, body_ju, _) = send_bearer(
        &hub.state,
        &hub.session,
        Method::GET,
        "/api/v1/jobs/no-such-job",
        None,
    )
    .await;
    assert_eq!(status_jb, StatusCode::NOT_FOUND);
    assert_eq!(status_ju, StatusCode::NOT_FOUND);
    assert_eq!(body_jb, body_ju);

    let (status_rb, _, _) = send_bearer(
        &hub.state,
        &updates_only_a,
        Method::GET,
        &format!("/api/v1/jobs/{reboot_job_b}"),
        None,
    )
    .await;
    assert_eq!(status_rb, StatusCode::NOT_FOUND);

    // Area check on host-a: host.reboot needs updates, others need instances.
    let (s, _, _) = send_bearer(
        &hub.state,
        &inst_only_a,
        Method::GET,
        &format!("/api/v1/jobs/{inst_job_a}"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let (s, body, _) = send_bearer(
        &hub.state,
        &inst_only_a,
        Method::GET,
        &format!("/api/v1/jobs/{reboot_job_a}"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "key_forbidden");

    let (s, _, _) = send_bearer(
        &hub.state,
        &updates_only_a,
        Method::GET,
        &format!("/api/v1/jobs/{reboot_job_a}"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let (s, body, _) = send_bearer(
        &hub.state,
        &updates_only_a,
        Method::GET,
        &format!("/api/v1/jobs/{inst_job_a}"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "key_forbidden");
}

#[tokio::test]
async fn settings_are_hidden() {
    use common::incus::{Call, env, fixture, incus, sync};

    const SECRET: &str = "s3cr3t-test-password-xyz";
    let env = env(incus(move |call: &Call| {
        // Who the inherited devices come from.
        if call.path.starts_with("/1.0/profiles/") {
            return sync(json!({"devices": {}}));
        }
        assert_eq!(call.path, "/1.0/instances/App-CT?recursion=1");
        let mut rec = fixture()
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "App-CT")
            .unwrap()
            .clone();
        rec["expanded_config"]["environment.DB_PASS"] = json!(SECRET);
        rec["expanded_devices"]["secret_disk"] = json!({"type": "disk", "path": "/secret"});
        sync(rec)
    }))
    .await;

    let now = server::auth::session::unix(env.hub.clock.now());
    let (_, no_settings) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "no-settings".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                instances: Level::Read,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();
    let (_, with_settings) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "with-settings".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                instances: Level::Read,
                settings: ReadLevel::Read,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    let url = format!("/api/v1/hosts/{}/instances/App-CT", env.host);

    // Without settings: config and devices are empty, settings_hidden is true, secret absent.
    let (status, body, raw) =
        send_bearer(&env.hub.state, &no_settings, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["config"], json!([]));
    assert_eq!(body["devices"], json!([]));
    assert_eq!(body["settings_hidden"], true);
    assert!(!raw.contains(SECRET), "secret leaked in response: {raw}");

    // With settings: config and devices populated, settings_hidden is false.
    let (status, body, raw) =
        send_bearer(&env.hub.state, &with_settings, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["settings_hidden"], false);
    assert!(!body["config"].as_array().unwrap().is_empty());
    assert!(!body["devices"].as_array().unwrap().is_empty());
    assert!(raw.contains(SECRET));

    // A person also gets full settings and settings_hidden == false.
    let (status, body, raw) =
        send_bearer(&env.hub.state, &env.hub.session, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["settings_hidden"], false);
    assert!(raw.contains(SECRET));
}

#[tokio::test]
async fn check_without_a_host_checks_only_the_keys() {
    use common::tls::AgentCert;
    use common::updates::{check_reply, connect_host, setup_hub};
    use protocol::{AgentMsg, HubMsg};

    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert_a = AgentCert::new();
    let cert_b = AgentCert::new();
    let id_a = hub.host("phone-1", Some(&cert_a)).await;
    let id_b = hub.host("phone-2", Some(&cert_b)).await;

    let mut agent_a = connect_host(&hub, &id_a, &cert_a, "phone-1", false, "/sys/a", "6.12").await;
    let mut agent_b = connect_host(&hub, &id_b, &cert_b, "phone-2", false, "/sys/b", "6.12").await;

    let now = server::auth::session::unix(hub.clock.now());
    let (_, key_a) = store::create(
        &hub.state.db,
        &NewKey {
            name: "updates-a".into(),
            hosts: KeyHosts::Only(BTreeSet::from([id_a.clone()])),
            permissions: Permissions {
                updates: Level::Read,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    // Asking for host-b explicitly is 404.
    let (status, _, _) = send_bearer(
        &hub.state,
        &key_a,
        Method::POST,
        "/api/v1/updates/check",
        Some(json!({"host_id": id_b})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Asking without host_id checks host-a only, never host-b.
    let (status, _, _) = send_bearer(
        &hub.state,
        &key_a,
        Method::POST,
        "/api/v1/updates/check",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let msg_a = tokio::time::timeout(Duration::from_secs(2), agent_a.msg())
        .await
        .expect("agent_a should receive host.update.check");
    match msg_a {
        HubMsg::Req { id, op, .. } => {
            assert_eq!(op, "host.update.check");
            agent_a
                .send(&AgentMsg::Res {
                    id,
                    ok: true,
                    data: Some(check_reply("/sys/a", "6.12", false, false)),
                    error: None,
                })
                .await;
        }
        other => panic!("unexpected message on agent_a: {other:?}"),
    }

    let res_b = tokio::time::timeout(Duration::from_millis(200), agent_b.msg()).await;
    assert!(
        res_b.is_err(),
        "agent_b should not have been checked, got: {:?}",
        res_b.ok()
    );
}

#[tokio::test]
async fn a_change_counts_from_the_next_request() {
    use common::incus::{Call, env, incus};

    let env = env(incus(|call: &Call| {
        assert_eq!(call.path, "/1.0/instances/web/console");
        (200, json!("hello from console\n"))
    }))
    .await;

    let now = server::auth::session::unix(env.hub.clock.now());
    let (key_id, token) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "log-reader".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                logs: ReadLevel::Read,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    let url = format!("/api/v1/hosts/{}/instances/web/log", env.host);
    let (status, body, _) = send_bearer(&env.hub.state, &token, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["text"], "hello from console\n");

    // Turn logs off via PATCH as a person.
    let (status, patch_res, _) = send_bearer(
        &env.hub.state,
        &env.hub.session,
        Method::PATCH,
        &format!("/api/v1/keys/{key_id}"),
        Some(json!({"permissions": {"logs": "none"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patch_res}");

    // The very next request with the same key is refused with 403 key_forbidden.
    let (status, body, _) = send_bearer(&env.hub.state, &token, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "key_forbidden");
    assert_eq!(
        body["error"]["message"],
        "this key may not: Container logs, read"
    );
}

#[tokio::test]
async fn a_key_in_the_cookie_is_nothing() {
    let hub = KeyHub::new().await;
    let (_, token) = hub
        .create_key(json!({
            "name": "cookie-test",
            "all_hosts": true,
            "permissions": {"hosts": "read"},
        }))
        .await;

    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/hosts")
        .header(header::COOKIE, format!("__Host-session={token}"))
        .body(Body::empty())
        .unwrap();
    let peer = SocketAddr::new("198.51.100.7".parse().unwrap(), 40000);
    let res = router(hub.state.clone())
        .layer(MockConnectInfo(peer))
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["code"], "unauthorized");
}

#[tokio::test]
async fn current_key_info() {
    let hub = KeyHub::new().await;
    hub.add_host("host-a", "phone-1").await;
    let (_, token) = hub
        .create_key(json!({
            "name": "self-info",
            "host_ids": ["host-a"],
            "permissions": {"hosts": "read", "instances": "read"},
            "expires_in_days": 7,
        }))
        .await;

    // Key gets 200 with its info.
    let (status, body, _) = send_bearer(&hub.state, &token, Method::GET, "/api/v1/key", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "self-info");
    assert_eq!(body["all_hosts"], false);
    assert_eq!(body["host_ids"], json!(["host-a"]));
    assert_eq!(body["permissions"]["hosts"], "read");
    assert_eq!(body["permissions"]["instances"], "read");
    assert!(body["host_shell_until"].is_null());
    assert_eq!(body["expires_at"], NOW + 7 * DAY);

    // Person gets 404.
    let (status, body, _) =
        send_bearer(&hub.state, &hub.session, Method::GET, "/api/v1/key", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
}

// ---- API keys acting (Task 5) ----

#[tokio::test]
async fn updates_need_no_code_from_a_key() {
    use common::tls::AgentCert;
    use common::updates::{connect_host, setup_hub};
    use protocol::{AgentMsg, HubMsg};

    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert_a = AgentCert::new();
    let cert_b = AgentCert::new();
    let cert_c = AgentCert::new();
    let id_a = hub.host("phone-1", Some(&cert_a)).await;
    let id_b = hub.host("phone-2", Some(&cert_b)).await;
    let id_c = hub.host("phone-3", Some(&cert_c)).await;

    let mut agent_a = connect_host(&hub, &id_a, &cert_a, "phone-1", false, "/sys/a", "6.12").await;
    let mut agent_b = connect_host(&hub, &id_b, &cert_b, "phone-2", false, "/sys/b", "6.12").await;
    let mut agent_c = connect_host(&hub, &id_c, &cert_c, "phone-3", false, "/sys/c", "6.12").await;

    let now = server::auth::session::unix(hub.clock.now());
    let (_, key_tok) = store::create(
        &hub.state.db,
        &NewKey {
            name: "updater".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                updates: Level::Write,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    // 1. Update host-a: 202 without reauth_required.
    let update_url = format!("/api/v1/hosts/{id_a}/update");
    let (res, _) = tokio::join!(
        send_bearer(
            &hub.state,
            &key_tok,
            Method::POST,
            &update_url,
            Some(json!({"scope": "all"})),
        ),
        async {
            let HubMsg::Req { id, op, .. } = agent_a.msg().await else {
                panic!("expected host.update.start");
            };
            assert_eq!(op, "host.update.start");
            agent_a
                .send(&AgentMsg::Res {
                    id,
                    ok: true,
                    data: Some(json!({})),
                    error: None,
                })
                .await;
        }
    );
    assert_eq!(res.0, StatusCode::ACCEPTED, "update: {}", res.1);
    assert!(res.1["run_id"].is_string());

    // 2. Rollback host-b: 202 without reauth_required.
    let rollback_url = format!("/api/v1/hosts/{id_b}/rollback");
    let (res, _) = tokio::join!(
        send_bearer(
            &hub.state,
            &key_tok,
            Method::POST,
            &rollback_url,
            Some(json!({})),
        ),
        async {
            let HubMsg::Req { id, op, .. } = agent_b.msg().await else {
                panic!("expected host.rollback");
            };
            assert_eq!(op, "host.rollback");
            agent_b
                .send(&AgentMsg::Res {
                    id,
                    ok: true,
                    data: Some(json!({})),
                    error: None,
                })
                .await;
        }
    );
    assert_eq!(res.0, StatusCode::ACCEPTED, "rollback: {}", res.1);
    assert!(res.1["run_id"].is_string());

    // 3. Reboot host-c: 202 without reauth_required.
    let reboot_url = format!("/api/v1/hosts/{id_c}/reboot");
    let (status, body, _) =
        send_bearer(&hub.state, &key_tok, Method::POST, &reboot_url, None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "reboot: {body}");
    assert!(body["job_id"].is_string());
    let HubMsg::Req { id, op, .. } = agent_c.msg().await else {
        panic!("expected host.reboot");
    };
    assert_eq!(op, "host.reboot");
    agent_c
        .send(&AgentMsg::Res {
            id,
            ok: true,
            data: Some(json!({})),
            error: None,
        })
        .await;
}

#[tokio::test]
async fn update_all_needs_all_hosts() {
    let hub = KeyHub::new().await;
    hub.add_host("host-a", "phone-1").await;

    let (_, scoped_tok) = hub
        .create_key(json!({
            "name": "scoped-updater",
            "host_ids": ["host-a"],
            "permissions": {"updates": "write"},
        }))
        .await;
    let (_, all_tok) = hub
        .create_key(json!({
            "name": "all-updater",
            "all_hosts": true,
            "permissions": {"updates": "write"},
        }))
        .await;

    // Key with a host list gets 403 key_forbidden.
    let (status, body, _) = send_bearer(
        &hub.state,
        &scoped_tok,
        Method::POST,
        "/api/v1/updates/rollout",
        Some(json!({"scope": "all"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "key_forbidden");

    // Key with all_hosts gets past the permission check (409 conflict: no updates available).
    let (status, body, _) = send_bearer(
        &hub.state,
        &all_tok,
        Method::POST,
        "/api/v1/updates/rollout",
        Some(json!({"scope": "all"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
}

#[tokio::test]
async fn host_path_needs_host_shell() {
    use common::incus::{Call, env, incus, sync};

    let env = env(incus(|call: &Call| {
        if call.method == "GET" && call.path == "/1.0/profiles/default" {
            return sync(json!({"name": "default", "config": {}, "devices": {}}));
        }
        sync(json!({}))
    }))
    .await;

    let now = server::auth::session::unix(env.hub.clock.now());
    let (key_id, token) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "creator".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                instances: Level::Write,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    let url = format!("/api/v1/hosts/{}/instances", env.host);
    let body = json!({
        "kind": "oci",
        "name": "app",
        "registry": "docker.io",
        "image": "library/nginx",
        "tag": "latest",
        "env": [],
        "ports": [],
        "volumes": [{"kind": "path", "source": "/var/data", "path": "/data"}],
        "entrypoint": null,
    });

    // Without host_shell -> 403 key_forbidden.
    let (status, res, _) = send_bearer(
        &env.hub.state,
        &token,
        Method::POST,
        &url,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{res}");
    assert_eq!(res["error"]["code"], "key_forbidden");

    // Turn host_shell on -> 202 {job_id}.
    sqlx::query("UPDATE api_keys SET host_shell_until = ? WHERE id = ?")
        .bind(now + 3600)
        .bind(key_id)
        .execute(&env.hub.state.db)
        .await
        .unwrap();

    let (status, res, _) =
        send_bearer(&env.hub.state, &token, Method::POST, &url, Some(body)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{res}");
    assert!(res["job_id"].is_string());
}

#[tokio::test]
async fn privileged_profile_needs_host_shell() {
    use common::incus::{Call, env, incus, sync};

    let env = env(incus(|call: &Call| {
        if call.method == "GET" && call.path == "/1.0/profiles/default" {
            return sync(json!({
                "name": "default",
                "config": {"security.privileged": "true"},
                "devices": {},
            }));
        }
        sync(json!({}))
    }))
    .await;

    let now = server::auth::session::unix(env.hub.clock.now());
    let (key_id, token) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "creator-priv".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                instances: Level::Write,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    let url = format!("/api/v1/hosts/{}/instances", env.host);
    let body = json!({
        "kind": "oci",
        "name": "privapp",
        "registry": "docker.io",
        "image": "library/nginx",
        "tag": "latest",
        "env": [],
        "ports": [],
        "volumes": [],
        "entrypoint": null,
    });

    // Without host_shell -> 403 key_forbidden.
    let (status, res, _) = send_bearer(
        &env.hub.state,
        &token,
        Method::POST,
        &url,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{res}");
    assert_eq!(res["error"]["code"], "key_forbidden");

    // Turn host_shell on -> 202 {job_id}.
    sqlx::query("UPDATE api_keys SET host_shell_until = ? WHERE id = ?")
        .bind(now + 3600)
        .bind(key_id)
        .execute(&env.hub.state.db)
        .await
        .unwrap();

    let (status, res, _) =
        send_bearer(&env.hub.state, &token, Method::POST, &url, Some(body)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{res}");
    assert!(res["job_id"].is_string());
}

#[tokio::test]
async fn delete_alone_can_follow_its_job() {
    use common::incus::{Call, env, incus, sync};

    let env = env(incus(|call: &Call| {
        assert_eq!(call.method, "DELETE");
        assert_eq!(call.path, "/1.0/instances/web");
        sync(json!({}))
    }))
    .await;

    let now = server::auth::session::unix(env.hub.clock.now());
    let (deleter_id, deleter_tok) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "deleter-1".into(),
            hosts: KeyHosts::Only(BTreeSet::from([env.host.clone()])),
            permissions: Permissions {
                delete: true,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();
    let (_, other_tok) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "deleter-2".into(),
            hosts: KeyHosts::Only(BTreeSet::from([env.host.clone()])),
            permissions: Permissions {
                delete: true,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    let delete_url = format!("/api/v1/hosts/{}/instances/web", env.host);
    let (status, body, _) = send_bearer(
        &env.hub.state,
        &deleter_tok,
        Method::DELETE,
        &delete_url,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let job_id = body["job_id"].as_str().unwrap();
    let job_url = format!("/api/v1/jobs/{job_id}");

    // The key that started the job can read it even without instances: read.
    let (status, body, _) =
        send_bearer(&env.hub.state, &deleter_tok, Method::GET, &job_url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], job_id);

    // Another key on the same host without instances: read gets 403 key_forbidden.
    let (status, body, _) =
        send_bearer(&env.hub.state, &other_tok, Method::GET, &job_url, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "key_forbidden");

    // Removing the host from the starter key hides the job with 404.
    sqlx::query("DELETE FROM api_key_hosts WHERE key_id = ?")
        .bind(deleter_id)
        .execute(&env.hub.state.db)
        .await
        .unwrap();
    let (status, body, _) =
        send_bearer(&env.hub.state, &deleter_tok, Method::GET, &job_url, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
}

// ---------------------------------------------------------------------------
// Task 7: Activity and limits
// ---------------------------------------------------------------------------

#[tokio::test]
async fn writes_and_refusals_are_noted() {
    let hub = KeyHub::new().await;
    hub.add_host("host-a", "phone-1").await;
    hub.add_host("host-b", "phone-2").await;

    let now = server::auth::session::unix(hub.clock.now());
    let (key_id, token) = store::create(
        &hub.state.db,
        &NewKey {
            name: "activity-key".into(),
            hosts: KeyHosts::Only(BTreeSet::from(["host-a".to_owned()])),
            permissions: Permissions {
                hosts: ReadLevel::Read,
                snippets: Level::Write,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    // 1. A read that works is NOT noted in activity.
    let (status, _, _) = send_bearer(&hub.state, &token, Method::GET, "/api/v1/hosts", None).await;
    assert_eq!(status, StatusCode::OK);

    // 2. A write IS noted.
    let (status, _, _) = send_bearer(
        &hub.state,
        &token,
        Method::POST,
        "/api/v1/cloud-init/snippets",
        Some(json!({"name": "base", "text": "#cloud-config\n"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // 3. A 403 refusal IS noted.
    let (status, _, _) = send_bearer(
        &hub.state,
        &token,
        Method::GET,
        "/api/v1/hosts/host-a/instances/web/log",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 4. A 404 for another host IS noted.
    let (status, _, _) = send_bearer(
        &hub.state,
        &token,
        Method::GET,
        "/api/v1/hosts/host-b/instances/web/log",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 5. A 401 of a key that is off IS noted.
    sqlx::query("UPDATE api_keys SET enabled = 0 WHERE id = ?")
        .bind(key_id)
        .execute(&hub.state.db)
        .await
        .unwrap();
    let (status, _, _) = send_bearer(&hub.state, &token, Method::GET, "/api/v1/hosts", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 6. An unknown token is NOT noted anywhere.
    let (status, _, _) = send_bearer(
        &hub.state,
        "iui_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        Method::GET,
        "/api/v1/hosts",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Person reads GET /api/v1/keys/{id}/activity -> newest first.
    let (status, body) = hub
        .json(
            Method::GET,
            &format!("/api/v1/keys/{key_id}/activity"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries = body.as_array().expect("activity array");
    assert_eq!(entries.len(), 4, "{entries:#?}");

    // Newest first: 401 off, 404 other host, 403 forbidden, 201 write.
    assert_eq!(entries[0]["status"], 401);
    assert_eq!(entries[0]["method"], "GET");
    assert_eq!(entries[0]["path"], "/api/v1/hosts");
    assert_eq!(entries[0]["area"], "hosts");
    assert_eq!(entries[0]["count"], 1);
    assert_eq!(entries[0]["ip"], "198.51.100.7");

    assert_eq!(entries[1]["status"], 404);
    assert_eq!(entries[1]["path"], "/api/v1/hosts/host-b/instances/web/log");
    assert_eq!(entries[1]["area"], "logs");

    assert_eq!(entries[2]["status"], 403);
    assert_eq!(entries[2]["path"], "/api/v1/hosts/host-a/instances/web/log");
    assert_eq!(entries[2]["area"], "logs");

    assert_eq!(entries[3]["status"], 201);
    assert_eq!(entries[3]["method"], "POST");
    assert_eq!(entries[3]["path"], "/api/v1/cloud-init/snippets");
    assert_eq!(entries[3]["area"], "snippets");

    // Nonexistent key returns 404 KEY_NOT_FOUND.
    let (status, body) = hub
        .json(Method::GET, "/api/v1/keys/999999/activity", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn equal_ones_become_one() {
    let hub = KeyHub::new().await;
    let now = server::auth::session::unix(hub.clock.now());
    let (key_id, token) = store::create(
        &hub.state.db,
        &NewKey {
            name: "dedup-key".into(),
            hosts: KeyHosts::All,
            permissions: Permissions::default(),
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    // 3 equal refusals in a row -> one entry with count == 3 and updated last_at.
    for i in 0..3 {
        if i > 0 {
            hub.clock.advance(Duration::from_secs(10));
        }
        let (status, _, _) =
            send_bearer(&hub.state, &token, Method::GET, "/api/v1/hosts", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    let (status, body) = hub
        .json(
            Method::GET,
            &format!("/api/v1/keys/{key_id}/activity"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries = body.as_array().unwrap();
    assert_eq!(entries.len(), 1, "{entries:#?}");
    assert_eq!(entries[0]["count"], 3);
    assert_eq!(entries[0]["first_at"], now);
    assert_eq!(entries[0]["last_at"], now + 20);

    // 501st different entry drops the oldest (the initial /api/v1/hosts entry).
    for i in 0..500 {
        hub.clock.advance(Duration::from_secs(1));
        server::keys::activity::note(
            &hub.state,
            key_id,
            server::keys::activity::Entry {
                method: "POST".into(),
                path: format!("/api/v1/test/{i}"),
                status: 201,
                area: Some(server::keys::access::Area::Snippets),
                ip: Some("198.51.100.7".into()),
            },
        )
        .await;
    }

    let (status, body) = hub
        .json(
            Method::GET,
            &format!("/api/v1/keys/{key_id}/activity"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let entries = body.as_array().unwrap();
    assert_eq!(entries.len(), 500);
    assert_eq!(entries[0]["path"], "/api/v1/test/499");
    assert_eq!(entries[499]["path"], "/api/v1/test/0");
    assert!(
        !entries.iter().any(|e| e["path"] == "/api/v1/hosts"),
        "oldest entry must have been pruned"
    );
}

#[tokio::test]
async fn nothing_secret_is_noted() {
    let hub = KeyHub::new().await;
    hub.add_host("host-a", "phone-1").await;
    let now = server::auth::session::unix(hub.clock.now());
    let (key_id, token) = store::create(
        &hub.state.db,
        &NewKey {
            name: "secret-check".into(),
            hosts: KeyHosts::Only(BTreeSet::from(["host-a".to_owned()])),
            permissions: Permissions {
                instances: Level::Write,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    let log = common::capture_logs_with("trace");
    let body = json!({
        "kind": "oci",
        "name": "web",
        "image": "ghcr.io/example/app:latest",
        "env": {
            "API_SECRET": "super-secret-env-value-9876"
        }
    });
    let _ = send_bearer(
        &hub.state,
        &token,
        Method::POST,
        "/api/v1/hosts/host-a/instances?x=query-secret-5432",
        Some(body),
    )
    .await;

    let (status, activity) = hub
        .json(
            Method::GET,
            &format!("/api/v1/keys/{key_id}/activity"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{activity}");
    let entries = activity.as_array().unwrap();
    assert_eq!(entries.len(), 1, "{entries:#?}");
    assert_eq!(entries[0]["path"], "/api/v1/hosts/host-a/instances");

    let activity_text = serde_json::to_string(&activity).unwrap();
    let log_text = log.text();
    let token_suffix = token.strip_prefix("iui_").unwrap();
    for secret in [
        "super-secret-env-value-9876",
        "query-secret-5432",
        token.as_str(),
        token_suffix,
    ] {
        assert!(
            !activity_text.contains(secret),
            "secret {secret:?} leaked into activity: {activity_text}"
        );
        assert!(
            !log_text.contains(secret),
            "secret {secret:?} leaked into logs:\n{log_text}"
        );
    }
}

#[tokio::test]
async fn the_121st_request_in_a_minute() {
    let hub = KeyHub::new().await;
    let now = server::auth::session::unix(hub.clock.now());
    let (key_id, token) = store::create(
        &hub.state.db,
        &NewKey {
            name: "rate-limit-key".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                hosts: ReadLevel::Read,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    for i in 0..120 {
        let (status, body, _) =
            send_bearer(&hub.state, &token, Method::GET, "/api/v1/hosts", None).await;
        assert_eq!(status, StatusCode::OK, "request #{i}: {body}");
    }

    // 121st request within 1 minute -> 429 rate_limited, and NOT recorded in activity.
    let (status, body, _) =
        send_bearer(&hub.state, &token, Method::GET, "/api/v1/hosts", None).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(
        body["error"]["message"],
        "at most 120 requests a minute with this key"
    );

    let (status, activity) = hub
        .json(
            Method::GET,
            &format!("/api/v1/keys/{key_id}/activity"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        activity.as_array().unwrap().len(),
        0,
        "429 must not write to api_key_activity: {activity}"
    );

    // One minute later on the hub clock -> 200 OK again.
    hub.clock.advance(Duration::from_secs(60));
    let (status, body, _) =
        send_bearer(&hub.state, &token, Method::GET, "/api/v1/hosts", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn last_used_is_written_once_a_minute() {
    let mut hub = KeyHub::new().await;
    let mut config = (*hub.state.config).clone();
    config.trusted_proxies = vec!["192.0.2.1".parse().unwrap()];
    hub.state.config = config.into();

    let now = server::auth::session::unix(hub.clock.now());
    let (key_id, token) = store::create(
        &hub.state.db,
        &NewKey {
            name: "touch-key".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                hosts: ReadLevel::Read,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap();

    let send_from = |peer: &str, xff: Option<&str>| {
        let state = hub.state.clone();
        let token = token.clone();
        let peer: SocketAddr = peer.parse().unwrap();
        let xff = xff.map(str::to_owned);
        async move {
            let mut b = Request::builder()
                .method(Method::GET)
                .uri("/api/v1/hosts")
                .header(header::AUTHORIZATION, format!("Bearer {token}"));
            if let Some(xff) = xff {
                b = b.header("x-forwarded-for", xff);
            }
            let res = router(state)
                .layer(MockConnectInfo(peer))
                .oneshot(b.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
        }
    };

    // First request at T from trusted proxy forwarding 203.0.113.10.
    send_from("192.0.2.1:40000", Some("203.0.113.10")).await;
    let (last_used, last_ip): (Option<i64>, Option<String>) =
        sqlx::query_as("SELECT last_used, last_ip FROM api_keys WHERE id = ?")
            .bind(key_id)
            .fetch_one(&hub.state.db)
            .await
            .unwrap();
    assert_eq!(last_used, Some(now));
    assert_eq!(last_ip.as_deref(), Some("203.0.113.10"));

    // 30 seconds later from another IP -> throttled, DB unchanged.
    hub.clock.advance(Duration::from_secs(30));
    send_from("203.0.113.20:40000", Some("198.51.100.99")).await;
    let (last_used, last_ip): (Option<i64>, Option<String>) =
        sqlx::query_as("SELECT last_used, last_ip FROM api_keys WHERE id = ?")
            .bind(key_id)
            .fetch_one(&hub.state.db)
            .await
            .unwrap();
    assert_eq!(last_used, Some(now));
    assert_eq!(last_ip.as_deref(), Some("203.0.113.10"));

    // 60 seconds after the first write -> updated; untrusted peer ignores X-Forwarded-For.
    hub.clock.advance(Duration::from_secs(30));
    send_from("203.0.113.20:40000", Some("198.51.100.99")).await;
    let (last_used, last_ip): (Option<i64>, Option<String>) =
        sqlx::query_as("SELECT last_used, last_ip FROM api_keys WHERE id = ?")
            .bind(key_id)
            .fetch_one(&hub.state.db)
            .await
            .unwrap();
    assert_eq!(last_used, Some(now + 60));
    assert_eq!(last_ip.as_deref(), Some("203.0.113.20"));
}

#[tokio::test]
async fn deleting_a_key_removes_its_activity() {
    let hub = KeyHub::new().await;
    let (id, token) = hub
        .create_key(json!({
            "name": "ephemeral",
            "all_hosts": true,
            "permissions": {"hosts": "read"},
        }))
        .await;

    // Trigger a refusal so an activity entry is recorded.
    let (status, _, _) =
        send_bearer(&hub.state, &token, Method::GET, "/api/v1/instances", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM api_key_activity WHERE key_id = ?")
        .bind(id)
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_eq!(count, 1);

    // Delete the key and confirm both the API and DB have no activity left.
    hub.expire_fresh();
    let (status, _) = hub
        .json(Method::DELETE, &format!("/api/v1/keys/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = hub
        .json(Method::GET, &format!("/api/v1/keys/{id}/activity"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM api_key_activity WHERE key_id = ?")
        .bind(id)
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_eq!(count, 0);
}
