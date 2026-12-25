//! How long the history is kept, and whether `/metrics` is open.

use sqlx::{SqliteExecutor, SqlitePool};

use crate::agents::enroll::random_b64;
use crate::auth::session::token_hash;

/// Tells the token from a session's and an API key's.
const TOKEN_PREFIX: &str = "ium_";

/// The days that can be chosen.
pub const KEEP_DAYS: [i64; 3] = [7, 30, 90];

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Settings {
    pub keep_days: i64,
    pub export: bool,
    pub token_hash: Option<String>,
}

pub async fn load(db: &SqlitePool) -> sqlx::Result<Settings> {
    sqlx::query_as("SELECT keep_days, export, token_hash FROM metrics_settings WHERE id = 1")
        .fetch_one(db)
        .await
}

/// Change what is given.
pub async fn change(
    db: &SqlitePool,
    keep_days: Option<i64>,
    export: Option<bool>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE metrics_settings SET keep_days = COALESCE(?, keep_days), \
         export = COALESCE(?, export) WHERE id = 1",
    )
    .bind(keep_days)
    .bind(export)
    .execute(db)
    .await?;
    Ok(())
}

/// Close `/metrics` until someone opens it again.
pub async fn turn_off<'e>(db: impl SqliteExecutor<'e>) -> sqlx::Result<()> {
    sqlx::query("UPDATE metrics_settings SET export = 0 WHERE id = 1")
        .execute(db)
        .await?;
    Ok(())
}

/// Make a token; the one before opens nothing any more.
pub async fn new_token(db: &SqlitePool) -> anyhow::Result<String> {
    let token = format!("{TOKEN_PREFIX}{}", random_b64(32)?);
    sqlx::query("UPDATE metrics_settings SET token_hash = ? WHERE id = 1")
        .bind(token_hash(&token))
        .execute(db)
        .await?;
    Ok(token)
}
