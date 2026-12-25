use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use server::app::{AppState, router};
use server::auth::extract::{AuthUser, FreshAuthUser};
use server::auth::{check_totp, create_user, password, reset_login, session};
use server::client_ip;
use server::clock::TestClock;
use server::db;
use sqlx::SqlitePool;
use tower::ServiceExt;

mod common;

const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const PASSWORD: &str = "correct horse battery";
const T: u64 = 1_111_111_109;

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

/// The code an authenticator shows at `secs`, made by the library, not by `verify`.
fn code_at(secs: u64) -> String {
    let secret = totp_rs::Secret::try_from_base32(SECRET).unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
    totp.generate(secs).to_string()
}

async fn pool_with_user() -> (SqlitePool, i64) {
    let pool = db::open_in_memory().await.unwrap();
    create_user(&pool, "alice", PASSWORD, SECRET).await.unwrap();
    let id = sqlx::query_scalar("SELECT id FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    (pool, id)
}

#[tokio::test]
async fn same_code_twice_is_rejected() {
    let (pool, id) = pool_with_user().await;
    let code = code_at(T);
    assert!(check_totp(&pool, id, &code, at(T)).await.unwrap());
    assert!(!check_totp(&pool, id, &code, at(T)).await.unwrap());
    assert!(!check_totp(&pool, id, &code, at(T + 10)).await.unwrap());
}

#[tokio::test]
async fn older_step_after_newer_is_rejected() {
    let (pool, id) = pool_with_user().await;
    // Both codes are inside the +-1 step window at T + 30.
    assert!(
        check_totp(&pool, id, &code_at(T + 30), at(T + 30))
            .await
            .unwrap()
    );
    assert!(
        !check_totp(&pool, id, &code_at(T), at(T + 30))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn next_step_accepted() {
    let (pool, id) = pool_with_user().await;
    assert!(check_totp(&pool, id, &code_at(T), at(T)).await.unwrap());
    assert!(
        check_totp(&pool, id, &code_at(T + 30), at(T + 30))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn wrong_code_does_not_burn_a_step() {
    let (pool, id) = pool_with_user().await;
    assert!(!check_totp(&pool, id, "000000", at(T)).await.unwrap());
    assert!(check_totp(&pool, id, &code_at(T), at(T)).await.unwrap());
}

#[tokio::test]
async fn unknown_user_is_rejected() {
    let (pool, id) = pool_with_user().await;
    assert!(!check_totp(&pool, id + 1, &code_at(T), at(T)).await.unwrap());
}

// ---- HTTP API ----

#[tokio::test]
async fn sign_out_all_ends_every_session() {
    let (pool, id) = pool_with_user().await;
    let tokens = [
        session::create(&pool, id, at(T)).await.unwrap(),
        session::create(&pool, id, at(T)).await.unwrap(),
    ];
    assert_eq!(session::delete_all(&pool).await.unwrap(), 2);
    for token in tokens {
        assert_eq!(session::lookup(&pool, &token, at(T)).await.unwrap(), None);
    }
    // The login itself is as it was.
    assert!(check_totp(&pool, id, &code_at(T), at(T)).await.unwrap());
}

#[tokio::test]
async fn reset_login_replaces_password_and_secret_and_signs_out() {
    const NEW_SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
    let (pool, id) = pool_with_user().await;
    let token = session::create(&pool, id, at(T)).await.unwrap();
    // A step used with the old secret doesn't count for the new one.
    assert!(check_totp(&pool, id, &code_at(T), at(T)).await.unwrap());

    // What is refused changes nothing.
    assert!(reset_login(&pool, "too short", NEW_SECRET).await.is_err());
    assert!(reset_login(&pool, "another long one", "x").await.is_err());
    assert!(
        session::lookup(&pool, &token, at(T))
            .await
            .unwrap()
            .is_some()
    );

    server::metrics::settings::change(&pool, None, Some(true))
        .await
        .unwrap();
    reset_login(&pool, "another long one", NEW_SECRET)
        .await
        .unwrap();
    let metrics = server::metrics::settings::load(&pool).await.unwrap();
    assert!(!metrics.export);
    assert_eq!(session::lookup(&pool, &token, at(T)).await.unwrap(), None);
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(password::verify("another long one", &hash));
    assert!(!password::verify(PASSWORD, &hash));
    assert!(!check_totp(&pool, id, &code_at(T), at(T)).await.unwrap());
    let secret = totp_rs::Secret::try_from_base32(NEW_SECRET).unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
    let code = totp.generate(T).to_string();
    assert!(check_totp(&pool, id, &code, at(T)).await.unwrap());

    let empty = db::open_in_memory().await.unwrap();
    assert!(reset_login(&empty, PASSWORD, SECRET).await.is_err());
}

#[tokio::test]
async fn sign_out_all_turns_keys_off() {
    use server::keys::access::{KeyHosts, Permissions};
    use server::keys::store::{self, NewKey};

    let (pool, id) = pool_with_user().await;
    let session_token = session::create(&pool, id, at(T)).await.unwrap();
    let (key_id, key_token) = store::create(
        &pool,
        &NewKey {
            name: "agent".to_owned(),
            hosts: KeyHosts::All,
            permissions: Permissions::default(),
            host_shell_until: None,
            expires_at: T as i64 + 30 * 86_400,
        },
        T as i64,
    )
    .await
    .unwrap();
    assert!(store::by_id(&pool, key_id).await.unwrap().unwrap().enabled);

    assert_eq!(session::delete_all(&pool).await.unwrap(), 1);
    assert_eq!(
        session::lookup(&pool, &session_token, at(T)).await.unwrap(),
        None
    );
    let key = store::find(&pool, &key_token).await.unwrap().unwrap();
    assert!(!key.enabled);
}

#[tokio::test]
async fn reset_login_turns_keys_off() {
    use server::keys::access::{KeyHosts, Permissions};
    use server::keys::store::{self, NewKey};

    const NEW_SECRET: &str = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
    let (pool, _id) = pool_with_user().await;
    let (key_id, _) = store::create(
        &pool,
        &NewKey {
            name: "agent".to_owned(),
            hosts: KeyHosts::All,
            permissions: Permissions::default(),
            host_shell_until: None,
            expires_at: T as i64 + 30 * 86_400,
        },
        T as i64,
    )
    .await
    .unwrap();

    // A refused reset_login leaves keys enabled.
    assert!(reset_login(&pool, "too short", NEW_SECRET).await.is_err());
    assert!(store::by_id(&pool, key_id).await.unwrap().unwrap().enabled);

    reset_login(&pool, "another long one", NEW_SECRET)
        .await
        .unwrap();
    assert!(!store::by_id(&pool, key_id).await.unwrap().unwrap().enabled);
}

const DAY: Duration = Duration::from_secs(24 * 3600);
const PROXY: &str = "192.0.2.1";
const CLIENT: &str = "198.51.100.7";

struct Hub {
    state: AppState,
    clock: TestClock,
}

impl Hub {
    async fn new() -> Hub {
        let clock = TestClock::new(at(T));
        let mut config = common::test_config();
        config.trusted_proxies = vec![PROXY.parse().unwrap()];
        let state = common::state_with(config, Arc::new(clock.clone())).await;
        create_user(&state.db, "alice", PASSWORD, SECRET)
            .await
            .unwrap();
        Hub { state, clock }
    }

    /// The code the authenticator shows now.
    fn code(&self) -> String {
        let now = self.clock.now_secs();
        code_at(now)
    }

    /// Move to the next 30 s step, so a new code can be used.
    fn next_step(&self) {
        self.clock.advance(Duration::from_secs(30));
    }

    async fn send_from(&self, peer: &str, req: Request<Body>) -> Response<Body> {
        let peer = SocketAddr::new(peer.parse().unwrap(), 40000);
        router(self.state.clone())
            .layer(MockConnectInfo(peer))
            .oneshot(req)
            .await
            .unwrap()
    }

    async fn send(&self, req: Request<Body>) -> Response<Body> {
        self.send_from(CLIENT, req).await
    }

    async fn login_from(&self, peer: &str, password: &str, code: &str) -> Response<Body> {
        self.send_from(peer, login_req(password, code)).await
    }

    /// Log in with good credentials as a bearer client and return the raw token.
    async fn login(&self) -> String {
        let res = self
            .send_from(CLIENT, bearer_login_req(PASSWORD, &self.code()))
            .await;
        assert_eq!(res.status(), StatusCode::OK);
        body_json(res).await["token"].as_str().unwrap().to_owned()
    }
}

trait NowSecs {
    fn now_secs(&self) -> u64;
}

impl NowSecs for TestClock {
    fn now_secs(&self) -> u64 {
        use server::clock::Clock;
        self.now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }
}

fn login_req(password: &str, code: &str) -> Request<Body> {
    login_req_for("alice", password, code)
}

fn login_req_for(username: &str, password: &str, code: &str) -> Request<Body> {
    json_post(
        "/api/v1/auth/login",
        json!({"username": username, "password": password, "totp": code}),
    )
}

/// A login that asks for the session token in the body (`"bearer": true`).
fn bearer_login_req(password: &str, code: &str) -> Request<Body> {
    json_post(
        "/api/v1/auth/login",
        json!({"username": "alice", "password": password, "totp": code, "bearer": true}),
    )
}

fn json_post(uri: &str, body: Value) -> Request<Body> {
    Request::post(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn bearer(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    req
}

fn cookie(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        header::COOKIE,
        format!("theme=dark; __Host-session={token}")
            .parse()
            .unwrap(),
    );
    req
}

fn csrf(mut req: Request<Body>) -> Request<Body> {
    req.headers_mut().insert("x-incus-ui", "1".parse().unwrap());
    req
}

fn me() -> Request<Body> {
    Request::get("/api/v1/auth/me").body(Body::empty()).unwrap()
}

fn logout() -> Request<Body> {
    Request::post("/api/v1/auth/logout")
        .body(Body::empty())
        .unwrap()
}

async fn body_json(res: Response<Body>) -> Value {
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn assert_error(res: Response<Body>, status: StatusCode, code: &str) {
    assert_eq!(res.status(), status);
    let body = body_json(res).await;
    assert_eq!(body["error"]["code"], code, "{body}");
    assert!(body["error"]["message"].is_string(), "{body}");
}

async fn session_count(hub: &Hub) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
        .fetch_one(&hub.state.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn login_ok_sets_host_cookie() {
    let hub = Hub::new().await;
    let res = hub.login_from(CLIENT, PASSWORD, &hub.code()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let set_cookie = res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    let body = body_json(res).await;
    // A web client gets the cookie only; the token is not in the body.
    assert!(body.get("token").is_none(), "{body}");
    assert_eq!(body["user"]["username"], "alice");
    let token = set_cookie
        .strip_prefix("__Host-session=")
        .and_then(|rest| rest.split(';').next())
        .unwrap();
    assert_eq!(token.len(), 64, "32 random bytes, hex");
    assert_eq!(
        set_cookie,
        format!(
            "__Host-session={token}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=7776000"
        )
    );
    // Only the SHA-256 of the token is stored.
    let stored: String = sqlx::query_scalar("SELECT token_hash FROM sessions")
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_ne!(stored, token);
    assert_eq!(stored.len(), 64);
}

#[tokio::test]
async fn login_wrong_totp_is_bad_credentials() {
    let hub = Hub::new().await;
    let res = hub.login_from(CLIENT, PASSWORD, "000000").await;
    assert!(res.headers().get(header::SET_COOKIE).is_none());
    assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    assert_eq!(session_count(&hub).await, 0);
}

#[tokio::test]
async fn login_wrong_password_or_user_is_bad_credentials() {
    let hub = Hub::new().await;
    let res = hub.login_from(CLIENT, "wrong password!", &hub.code()).await;
    assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    let res = hub.send(login_req_for("bob", PASSWORD, &hub.code())).await;
    assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    // The code was not used up by the failed attempts.
    hub.login().await;
}

#[tokio::test]
async fn login_reused_code_is_bad_credentials() {
    let hub = Hub::new().await;
    let code = hub.code();
    assert_eq!(
        hub.login_from(CLIENT, PASSWORD, &code).await.status(),
        StatusCode::OK
    );
    let res = hub.login_from(CLIENT, PASSWORD, &code).await;
    assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
}

#[tokio::test]
async fn bearer_login_returns_the_token_that_the_cookie_carries() {
    let hub = Hub::new().await;
    let res = hub
        .send_from(CLIENT, bearer_login_req(PASSWORD, &hub.code()))
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let set_cookie = res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    let body = body_json(res).await;
    let token = body["token"].as_str().unwrap();
    assert_eq!(token.len(), 64, "32 random bytes, hex");
    assert!(set_cookie.starts_with(&format!("__Host-session={token};")));
    // Only the SHA-256 of the token is stored.
    let stored: String = sqlx::query_scalar("SELECT token_hash FROM sessions")
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_ne!(stored, token);
}

#[tokio::test]
async fn login_with_bearer_false_has_no_token() {
    let hub = Hub::new().await;
    let req = json_post(
        "/api/v1/auth/login",
        json!({"username": "alice", "password": PASSWORD, "totp": hub.code(), "bearer": false}),
    );
    let res = hub.send(req).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(body_json(res).await.get("token").is_none());
}

#[tokio::test]
async fn bearer_token_works_for_me() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    let res = hub.send(bearer(me(), &token)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    assert_eq!(body["user"]["username"], "alice");

    let res = hub.send(cookie(me(), &token)).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn me_without_or_with_bad_token_is_unauthorized() {
    let hub = Hub::new().await;
    assert_error(
        hub.send(me()).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    let bad = "00".repeat(32);
    assert_error(
        hub.send(bearer(me(), &bad)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert_error(
        hub.send(cookie(me(), &bad)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
}

#[tokio::test]
async fn logout_kills_session() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    let res = hub.send(bearer(logout(), &token)).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let set_cookie = res.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.starts_with("__Host-session=;"), "{set_cookie}");
    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");
    assert_eq!(session_count(&hub).await, 0);
    assert_error(
        hub.send(bearer(me(), &token)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
}

#[tokio::test]
async fn session_idle_30d_expires() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    hub.clock.advance(30 * DAY - Duration::from_secs(1));
    assert_eq!(
        hub.send(bearer(me(), &token)).await.status(),
        StatusCode::OK
    );
    // That use counted, so the idle clock starts again.
    hub.clock.advance(30 * DAY - Duration::from_secs(1));
    assert_eq!(
        hub.send(bearer(me(), &token)).await.status(),
        StatusCode::OK
    );
    hub.clock.advance(30 * DAY);
    assert_error(
        hub.send(bearer(me(), &token)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert_eq!(session_count(&hub).await, 0, "expired session is deleted");
}

#[tokio::test]
async fn session_absolute_90d_expires() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    for _ in 0..3 {
        hub.clock.advance(29 * DAY);
        assert_eq!(
            hub.send(bearer(me(), &token)).await.status(),
            StatusCode::OK
        );
    }
    // 87 days so far; used every 29 days, so never idle.
    hub.clock.advance(3 * DAY - Duration::from_secs(1));
    assert_eq!(
        hub.send(bearer(me(), &token)).await.status(),
        StatusCode::OK
    );
    hub.clock.advance(Duration::from_secs(1));
    assert_error(
        hub.send(bearer(me(), &token)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
}

#[tokio::test]
async fn last_seen_written_at_most_once_a_minute() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    let last_seen = || async {
        sqlx::query_scalar::<_, i64>("SELECT last_seen FROM sessions")
            .fetch_one(&hub.state.db)
            .await
            .unwrap()
    };
    let start = last_seen().await;
    hub.clock.advance(Duration::from_secs(59));
    hub.send(bearer(me(), &token)).await;
    assert_eq!(last_seen().await, start);
    hub.clock.advance(Duration::from_secs(1));
    hub.send(bearer(me(), &token)).await;
    assert_eq!(last_seen().await, start + 60);
}

#[tokio::test]
async fn cookie_write_without_header_is_csrf() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    assert_error(
        hub.send(cookie(logout(), &token)).await,
        StatusCode::FORBIDDEN,
        "csrf",
    )
    .await;
    assert_eq!(session_count(&hub).await, 1, "nothing was done");
    // Reads need no header; writes with it pass.
    assert_eq!(
        hub.send(cookie(me(), &token)).await.status(),
        StatusCode::OK
    );
    let res = hub.send(csrf(cookie(logout(), &token))).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn bearer_write_without_header_ok() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    let res = hub.send(bearer(logout(), &token)).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn sixth_failure_from_one_ip_is_429() {
    let hub = Hub::new().await;
    for _ in 0..5 {
        let res = hub.login_from(CLIENT, "wrong password!", "000000").await;
        assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    }
    // Blocked even with the right credentials.
    let res = hub.login_from(CLIENT, PASSWORD, &hub.code()).await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
    // Another address is not blocked.
    let res = hub.login_from("198.51.100.8", PASSWORD, &hub.code()).await;
    assert_eq!(res.status(), StatusCode::OK);
    // The window slides.
    hub.clock.advance(Duration::from_secs(15 * 60));
    let res = hub.login_from(CLIENT, PASSWORD, &hub.code()).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn twenty_first_failure_total_is_429() {
    let hub = Hub::new().await;
    for i in 0..20 {
        let ip = format!("203.0.113.{}", i / 5 + 10);
        let res = hub.login_from(&ip, "wrong password!", "000000").await;
        assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    }
    let res = hub.login_from(CLIENT, PASSWORD, &hub.code()).await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
    hub.clock.advance(Duration::from_secs(15 * 60));
    let res = hub.login_from(CLIENT, PASSWORD, &hub.code()).await;
    assert_eq!(res.status(), StatusCode::OK);
}

fn reauth_req(token: &str, code: &str) -> Request<Body> {
    bearer(
        json_post("/api/v1/auth/reauth", json!({"totp": code})),
        token,
    )
}

/// 20 failed logins from addresses that never signed in fill the global budget.
async fn flood(hub: &Hub) {
    for i in 0..20 {
        let ip = format!("203.0.113.{}", i / 5 + 10);
        let res = hub.login_from(&ip, "wrong password!", "000000").await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn malformed_body_is_bad_credentials_and_counts() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    for _ in 0..5 {
        let res = hub
            .send_from(
                "198.51.100.8",
                json_post("/api/v1/auth/login", json!({"username": "alice"})),
            )
            .await;
        assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    }
    let res = hub.login_from("198.51.100.8", PASSWORD, &hub.code()).await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;

    for _ in 0..5 {
        let res = hub
            .send(bearer(
                json_post("/api/v1/auth/reauth", json!({"code": 1})),
                &token,
            ))
            .await;
        assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    }
    hub.next_step();
    let res = hub.send(reauth_req(&token, &hub.code())).await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
}

#[tokio::test]
async fn reauth_has_per_session_budget() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    hub.next_step();
    let other = hub.login().await;
    for _ in 0..5 {
        let res = hub.send(reauth_req(&token, "000000")).await;
        assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    }
    hub.next_step();
    let res = hub.send(reauth_req(&token, &hub.code())).await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
    // Another session from the same address has its own budget.
    let res = hub.send(reauth_req(&other, &hub.code())).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    // Reauth failures do not count against logins from that address.
    hub.next_step();
    hub.login().await;
    // The window slides.
    hub.clock.advance(Duration::from_secs(15 * 60));
    let res = hub.send(reauth_req(&token, &hub.code())).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn anonymous_flood_does_not_block_reauth() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    flood(&hub).await;
    // Also fill the per-address login budget of the owner's address.
    for _ in 0..5 {
        hub.login_from(CLIENT, "wrong password!", "000000").await;
    }
    assert_eq!(
        hub.login_from("198.51.100.99", PASSWORD, &hub.code())
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    hub.next_step();
    let res = hub.send(reauth_req(&token, &hub.code())).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn known_good_ip_skips_global_cap() {
    let hub = Hub::new().await;
    hub.login().await;
    flood(&hub).await;
    let res = hub.login_from("198.51.100.99", PASSWORD, &hub.code()).await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
    hub.next_step();
    hub.login().await;
}

#[tokio::test]
async fn known_good_ip_still_per_ip_limited() {
    let hub = Hub::new().await;
    hub.login().await;
    for _ in 0..5 {
        let res = hub.login_from(CLIENT, "wrong password!", "000000").await;
        assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    }
    hub.next_step();
    let res = hub.login_from(CLIENT, PASSWORD, &hub.code()).await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
}

#[tokio::test]
async fn known_good_expires_after_30_days() {
    let hub = Hub::new().await;
    hub.login().await;
    hub.clock.advance(30 * DAY - Duration::from_secs(60));
    flood(&hub).await;
    hub.next_step();
    hub.login().await; // still known good; this login renews it
    hub.clock.advance(30 * DAY);
    flood(&hub).await;
    let res = hub.login_from(CLIENT, PASSWORD, &hub.code()).await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
}

#[tokio::test]
async fn ipv6_failures_are_counted_per_64() {
    let hub = Hub::new().await;
    for i in 1..=5 {
        let res = hub
            .login_from(&format!("2001:db8:0:1::{i}"), "wrong password!", "000000")
            .await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let res = hub
        .login_from("2001:db8:0:1::99", PASSWORD, &hub.code())
        .await;
    assert_error(res, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
    let res = hub
        .login_from("2001:db8:0:2::1", PASSWORD, &hub.code())
        .await;
    assert_eq!(res.status(), StatusCode::OK);
}

fn xff(value: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("x-forwarded-for", value.parse().unwrap());
    h
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[tokio::test]
async fn xff_ignored_from_untrusted_peer() {
    let trusted = [ip(PROXY)];
    assert_eq!(
        client_ip::resolve(ip(CLIENT), &xff("203.0.113.5"), &trusted),
        ip(CLIENT)
    );
    // End to end: forged headers from one untrusted peer all count against it.
    let hub = Hub::new().await;
    for i in 0..5 {
        let req = login_req("wrong password!", "000000");
        let (mut parts, body) = req.into_parts();
        parts
            .headers
            .insert("x-forwarded-for", format!("203.0.113.{i}").parse().unwrap());
        let res = hub
            .send_from(CLIENT, Request::from_parts(parts, body))
            .await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let res = hub.login_from(CLIENT, PASSWORD, &hub.code()).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn xff_used_from_trusted_peer() {
    let trusted = [ip(PROXY), ip("192.0.2.2")];
    assert_eq!(
        client_ip::resolve(ip(PROXY), &xff("203.0.113.5"), &trusted),
        ip("203.0.113.5")
    );
    // Right-most address that is not a trusted proxy; the left part is client-controlled.
    assert_eq!(
        client_ip::resolve(
            ip(PROXY),
            &xff("203.0.113.99, 203.0.113.5, 192.0.2.2"),
            &trusted
        ),
        ip("203.0.113.5")
    );
    // Client-sent entries left of the client hop are never parsed.
    assert_eq!(
        client_ip::resolve(ip(PROXY), &xff("garbage, 203.0.113.5"), &trusted),
        ip("203.0.113.5")
    );
    let mut h = xff("garbage");
    h.append("x-forwarded-for", "203.0.113.5, 192.0.2.2".parse().unwrap());
    assert_eq!(
        client_ip::resolve(ip(PROXY), &h, &trusted),
        ip("203.0.113.5")
    );
    // A bad trusted hop right of the client still falls back to the peer.
    assert_eq!(
        client_ip::resolve(ip(PROXY), &xff("203.0.113.5, bad, 192.0.2.2"), &trusted),
        ip(PROXY)
    );
    // Several headers are one list, in order.
    let mut h = xff("203.0.113.99");
    h.append("x-forwarded-for", "203.0.113.6".parse().unwrap());
    assert_eq!(
        client_ip::resolve(ip(PROXY), &h, &trusted),
        ip("203.0.113.6")
    );
    // End to end: the limiter keys on the forwarded address, not the proxy.
    let hub = Hub::new().await;
    let via_proxy = |client: &str, password: &str, code: &str| {
        let (mut parts, body) = login_req(password, code).into_parts();
        parts
            .headers
            .insert("x-forwarded-for", client.parse().unwrap());
        Request::from_parts(parts, body)
    };
    for _ in 0..5 {
        let res = hub
            .send_from(PROXY, via_proxy("203.0.113.5", "wrong password!", "000000"))
            .await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let res = hub
        .send_from(PROXY, via_proxy("203.0.113.5", PASSWORD, &hub.code()))
        .await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    let res = hub
        .send_from(PROXY, via_proxy("203.0.113.6", PASSWORD, &hub.code()))
        .await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn missing_xff_uses_peer() {
    let trusted = [ip(PROXY)];
    assert_eq!(
        client_ip::resolve(ip(PROXY), &HeaderMap::new(), &trusted),
        ip(PROXY)
    );
    // Unparsable or all-trusted lists fall back to the peer too.
    for bad in [
        "",
        "not-an-ip",
        "203.0.113.5, garbage",
        "203.0.113.5:443",
        "192.0.2.1",
    ] {
        assert_eq!(
            client_ip::resolve(ip(PROXY), &xff(bad), &trusted),
            ip(PROXY),
            "{bad:?}"
        );
    }
}

#[tokio::test]
async fn reauth_makes_session_fresh_for_10_min() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    let fresh = || async {
        let res = hub.send(bearer(me(), &token)).await;
        body_json(res).await["fresh"].as_bool().unwrap()
    };
    // Logging in used password and TOTP, so the session starts fresh.
    assert!(fresh().await);
    hub.clock.advance(Duration::from_secs(10 * 60));
    assert!(!fresh().await);

    hub.next_step();
    let res = hub
        .send(bearer(
            json_post("/api/v1/auth/reauth", json!({"totp": hub.code()})),
            &token,
        ))
        .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert!(fresh().await);
    hub.clock.advance(Duration::from_secs(10 * 60 - 1));
    assert!(fresh().await);
    hub.clock.advance(Duration::from_secs(1));
    assert!(!fresh().await);
}

#[tokio::test]
async fn reauth_rejects_wrong_or_reused_code() {
    let hub = Hub::new().await;
    let login_code = hub.code();
    let res = hub
        .send_from(CLIENT, bearer_login_req(PASSWORD, &login_code))
        .await;
    let token = body_json(res).await["token"].as_str().unwrap().to_owned();
    for code in ["000000", login_code.as_str()] {
        let res = hub
            .send(bearer(
                json_post("/api/v1/auth/reauth", json!({"totp": code})),
                &token,
            ))
            .await;
        assert_error(res, StatusCode::UNAUTHORIZED, "bad_credentials").await;
    }
    // Cookie reauth is a write, so it needs the CSRF header.
    hub.next_step();
    let res = hub
        .send(cookie(
            json_post("/api/v1/auth/reauth", json!({"totp": hub.code()})),
            &token,
        ))
        .await;
    assert_error(res, StatusCode::FORBIDDEN, "csrf").await;
}

#[tokio::test]
async fn fresh_auth_user_needs_reauth() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    let app = || {
        axum::Router::new()
            .route(
                "/fresh",
                axum::routing::get(
                    |user: FreshAuthUser| async move { user.0.session_id.to_string() },
                ),
            )
            .with_state(hub.state.clone())
    };
    let get = || bearer(Request::get("/fresh").body(Body::empty()).unwrap(), &token);
    assert_eq!(app().oneshot(get()).await.unwrap().status(), StatusCode::OK);
    hub.clock.advance(Duration::from_secs(10 * 60));
    assert_error(
        app().oneshot(get()).await.unwrap(),
        StatusCode::FORBIDDEN,
        "reauth_required",
    )
    .await;
    let res = app()
        .oneshot(Request::get("/fresh").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_error(res, StatusCode::UNAUTHORIZED, "unauthorized").await;
}

fn with_origin(mut req: Request<Body>, origin: &str) -> Request<Body> {
    req.headers_mut()
        .insert(header::ORIGIN, origin.parse().unwrap());
    req
}

#[tokio::test]
async fn cookie_with_foreign_origin_is_csrf() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    for origin in [
        "https://evil.example.net",
        "http://incus.example.com",
        "https://incus.example.com:8443",
        "null",
    ] {
        let res = hub.send(with_origin(cookie(me(), &token), origin)).await;
        assert_error(res, StatusCode::FORBIDDEN, "csrf").await;
        let res = hub
            .send(with_origin(csrf(cookie(logout(), &token)), origin))
            .await;
        assert_error(res, StatusCode::FORBIDDEN, "csrf").await;
    }
    // Bearer requests do not care about Origin.
    let res = hub
        .send(with_origin(
            bearer(me(), &token),
            "https://evil.example.net",
        ))
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    // The right origin (the default port may be spelled out) passes.
    for origin in ["https://incus.example.com", "https://incus.example.com:443"] {
        let res = hub.send(with_origin(cookie(me(), &token), origin)).await;
        assert_eq!(res.status(), StatusCode::OK, "{origin}");
    }
    let res = hub
        .send(with_origin(
            csrf(cookie(logout(), &token)),
            "https://incus.example.com",
        ))
        .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn cookie_put_delete_patch_without_header_are_csrf() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    let app = axum::Router::new()
        .route("/w", axum::routing::any(|_: AuthUser| async { "ok" }))
        .with_state(hub.state.clone());
    for method in ["PUT", "DELETE", "PATCH"] {
        let req = Request::builder()
            .method(method)
            .uri("/w")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(cookie(req, &token)).await.unwrap();
        assert_error(res, StatusCode::FORBIDDEN, "csrf").await;
        let req = Request::builder()
            .method(method)
            .uri("/w")
            .body(Body::empty())
            .unwrap();
        let res = app
            .clone()
            .oneshot(csrf(cookie(req, &token)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{method}");
    }
}

#[tokio::test]
async fn cookie_with_invalid_authorization_is_unauthorized() {
    let hub = Hub::new().await;
    let token = hub.login().await;
    for auth in ["Bearer nope", "Basic YWxpY2U6eA==", "Bearer", "garbage"] {
        let mut req = cookie(logout(), &token);
        req.headers_mut()
            .insert(header::AUTHORIZATION, auth.parse().unwrap());
        let res = hub.send(req).await;
        assert_error(res, StatusCode::UNAUTHORIZED, "unauthorized").await;
    }
    assert_eq!(
        session_count(&hub).await,
        1,
        "the cookie session is untouched"
    );
}

#[tokio::test]
async fn logout_with_dead_session_still_clears_cookie() {
    let hub = Hub::new().await;
    let res = hub.send(cookie(csrf(logout()), &"00".repeat(32))).await;
    let set_cookie = res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.starts_with("__Host-session=;"), "{set_cookie}");
    assert!(set_cookie.contains("Max-Age=0"), "{set_cookie}");
    assert_error(res, StatusCode::UNAUTHORIZED, "unauthorized").await;
}

/// Not for the ten minutes and the time that the clock was set back.
#[tokio::test]
async fn a_clock_that_is_set_back_ends_the_fresh_window() {
    let state = common::state().await;
    create_user(&state.db, "alice", PASSWORD, SECRET)
        .await
        .unwrap();
    let token = session::create(&state.db, 1, at(T)).await.unwrap();
    let hash = session::token_hash(&token);
    for (now, fresh) in [
        (T, true),
        (T + 599, true),
        (T + 600, false),
        (T - 1, false),
        (T - 3600, false),
    ] {
        let peeked = session::peek(&state.db, &hash, at(now)).await.unwrap();
        assert_eq!(peeked.unwrap().fresh, fresh, "peek at {now}");
        let found = session::lookup(&state.db, &token, at(now)).await.unwrap();
        assert_eq!(found.unwrap().fresh, fresh, "lookup at {now}");
    }
    // A new code counts from the new time.
    session::mark_fresh(&state.db, 1, at(T - 3600))
        .await
        .unwrap();
    let peeked = session::peek(&state.db, &hash, at(T - 3600)).await;
    assert!(peeked.unwrap().unwrap().fresh);
}
