use std::time::{Duration, SystemTime};

use server::auth::{check_totp, create_user};
use server::db;
use sqlx::SqlitePool;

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
