//! Users, passwords, TOTP, sessions and the auth API.

pub mod api;
pub mod extract;
pub mod guard;
pub mod limiter;
pub mod password;
pub mod session;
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
    validate_login(password, secret)?;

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

/// Give the user a new password and base32 TOTP secret, and end every session,
/// all or nothing. Fails without a user, or on what `create_user` refuses.
pub async fn reset_login(pool: &SqlitePool, password: &str, secret: &str) -> anyhow::Result<()> {
    validate_login(password, secret)?;
    let hash = password::hash(password);
    let mut tx = pool.begin().await?;
    // The last accepted step is of the old secret.
    let done =
        sqlx::query("UPDATE users SET password_hash = ?, totp_secret = ?, last_totp_step = NULL")
            .bind(hash)
            .bind(secret)
            .execute(&mut *tx)
            .await?;
    anyhow::ensure!(done.rows_affected() == 1, "there is no user yet");
    sqlx::query("DELETE FROM sessions")
        .execute(&mut *tx)
        .await?;
    crate::keys::store::turn_off_all(&mut *tx).await?;
    crate::metrics::settings::turn_off(&mut *tx).await?;
    crate::rdp::store::delete_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

fn validate_login(password: &str, secret: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        password.chars().count() >= MIN_PASSWORD_LEN,
        "password must be at least {MIN_PASSWORD_LEN} characters"
    );
    anyhow::ensure!(totp::is_valid_secret(secret), "invalid TOTP secret");
    Ok(())
}

/// Check a TOTP code for a user. A code is accepted once: its time step must be
/// newer than the last one accepted, and storing the new step is a single
/// conditional UPDATE, so two simultaneous uses of one code cannot both pass.
/// Unknown users and wrong codes return `Ok(false)` and change nothing.
pub async fn check_totp(
    pool: &SqlitePool,
    user_id: i64,
    code: &str,
    now: SystemTime,
) -> anyhow::Result<bool> {
    let secret: Option<String> = sqlx::query_scalar("SELECT totp_secret FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    let Some(step) = secret.and_then(|s| totp::verify(&s, code, now)) else {
        return Ok(false);
    };
    let done = sqlx::query(
        "UPDATE users SET last_totp_step = ? \
         WHERE id = ? AND (last_totp_step IS NULL OR last_totp_step < ?)",
    )
    .bind(step as i64)
    .bind(user_id)
    .bind(step as i64)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// The name of the one user, `None` before there is one.
pub async fn username(pool: &SqlitePool) -> anyhow::Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT username FROM users")
        .fetch_optional(pool)
        .await?)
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
