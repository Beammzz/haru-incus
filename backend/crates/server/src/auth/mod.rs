//! Users, passwords and TOTP.

pub mod password;
pub mod totp;

use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::SqlitePool;

/// Shortest password `create_user` accepts.
pub const MIN_PASSWORD_LEN: usize = 12;

/// Create the one and only user. `secret` is the base32 TOTP secret.
/// Fails if a user already exists, if the password is shorter than
/// `MIN_PASSWORD_LEN`, if the secret is not valid base32, or if the username
/// is not 1 to 64 characters of letters, digits, `.`, `_`, `-` or `@`.
pub async fn create_user(
    pool: &SqlitePool,
    username: &str,
    password: &str,
    secret: &str,
) -> anyhow::Result<()> {
    validate_username(username)?;
    anyhow::ensure!(
        password.chars().count() >= MIN_PASSWORD_LEN,
        "password must be at least {MIN_PASSWORD_LEN} characters"
    );
    anyhow::ensure!(totp::is_valid_secret(secret), "invalid TOTP secret");

    let hash = password::hash(password);
    let created_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    // One statement, so two racing callers cannot both create a user.
    let done = sqlx::query(
        "INSERT INTO users (username, password_hash, totp_secret, created_at) \
         SELECT ?, ?, ?, ? WHERE NOT EXISTS (SELECT 1 FROM users)",
    )
    .bind(username)
    .bind(hash)
    .bind(secret)
    .bind(created_at)
    .execute(pool)
    .await?;
    anyhow::ensure!(done.rows_affected() == 1, "a user already exists");
    Ok(())
}

/// Whether the user has been created yet.
pub async fn user_exists(pool: &SqlitePool) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(pool)
        .await?)
}

/// Check that `username` is acceptable (see `create_user`).
pub fn validate_username(username: &str) -> anyhow::Result<()> {
    let ok = (1..=64).contains(&username.len())
        && username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'));
    anyhow::ensure!(
        ok,
        "username must be 1 to 64 characters of letters, digits, '.', '_', '-' or '@'"
    );
    Ok(())
}
