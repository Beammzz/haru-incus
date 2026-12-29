//! Sessions: a random token for the client, only its SHA-256 in the database.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

/// A session unused for this long is gone.
pub const IDLE: Duration = Duration::from_secs(30 * 24 * 3600);
/// A session older than this is gone, however much it is used.
pub const ABSOLUTE: Duration = Duration::from_secs(90 * 24 * 3600);
/// How long a TOTP code (at login or reauth) keeps the session fresh.
pub const FRESH: Duration = Duration::from_secs(10 * 60);
/// `last_seen` is written at most this often, not on every request.
pub const TOUCH_EVERY: Duration = Duration::from_secs(60);

/// A valid session found from its token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    pub id: i64,
    pub user_id: i64,
    /// A TOTP code was given in the last `FRESH`.
    pub fresh: bool,
}

/// Unix seconds; times before 1970 count as 0.
pub fn unix(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn secs(d: Duration) -> i64 {
    d.as_secs() as i64
}

/// Hex SHA-256 of a token, as stored in `sessions.token_hash`.
pub fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Start a fresh session for `user_id`. Returns the raw token (32 random
/// bytes, hex), which is never stored. Expired sessions are cleared first.
pub async fn create(pool: &SqlitePool, user_id: i64, now: SystemTime) -> anyhow::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
    let token = hex::encode(bytes);
    let now = unix(now);
    delete_expired(pool, now).await?;
    sqlx::query(
        "INSERT INTO sessions (user_id, token_hash, created_at, last_seen, fresh_until) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(token_hash(&token))
    .bind(now)
    .bind(now)
    .bind(now + secs(FRESH))
    .execute(pool)
    .await?;
    Ok(token)
}

/// A session as the database has it (times in unix seconds).
#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    user_id: i64,
    created_at: i64,
    last_seen: i64,
    fresh_until: i64,
}

impl Row {
    async fn find(pool: &SqlitePool, token_hash: &str) -> sqlx::Result<Option<Row>> {
        sqlx::query_as(
            "SELECT id, user_id, created_at, last_seen, fresh_until \
             FROM sessions WHERE token_hash = ?",
        )
        .bind(token_hash)
        .fetch_optional(pool)
        .await
    }

    /// The session at `now`; `None` if it has been idle for [`IDLE`] or is
    /// older than [`ABSOLUTE`].
    fn at(&self, now: i64) -> Option<Session> {
        let expired = now - self.last_seen >= secs(IDLE) || now - self.created_at >= secs(ABSOLUTE);
        // More than `FRESH` left: the clock has been set back since the code.
        let left = self.fresh_until - now;
        (!expired).then_some(Session {
            id: self.id,
            user_id: self.user_id,
            fresh: 0 < left && left <= secs(FRESH),
        })
    }
}

/// The session with this [`token_hash`], if it still exists and has not
/// expired. Unlike [`lookup`] it writes nothing, so asking does not count as
/// use. By hash, not row id: SQLite may give a deleted row's id to a new one.
pub async fn peek(
    pool: &SqlitePool,
    token_hash: &str,
    now: SystemTime,
) -> anyhow::Result<Option<Session>> {
    let row = Row::find(pool, token_hash).await?;
    Ok(row.and_then(|row| row.at(unix(now))))
}

/// The session for `token`, if it exists and has not expired. An expired
/// session is deleted. Notes the use in `last_seen` (at most once per
/// `TOUCH_EVERY`).
pub async fn lookup(
    pool: &SqlitePool,
    token: &str,
    now: SystemTime,
) -> anyhow::Result<Option<Session>> {
    let now = unix(now);
    let Some(row) = Row::find(pool, &token_hash(token)).await? else {
        return Ok(None);
    };
    let session = row.at(now);
    if session.is_none() {
        delete(pool, row.id).await?;
    } else if now - row.last_seen >= secs(TOUCH_EVERY) {
        sqlx::query("UPDATE sessions SET last_seen = ? WHERE id = ?")
            .bind(now)
            .bind(row.id)
            .execute(pool)
            .await?;
    }
    Ok(session)
}

/// Mark the session fresh for `FRESH` from `now`.
pub async fn mark_fresh(pool: &SqlitePool, id: i64, now: SystemTime) -> anyhow::Result<()> {
    sqlx::query("UPDATE sessions SET fresh_until = ? WHERE id = ?")
        .bind(unix(now) + secs(FRESH))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete(pool: &SqlitePool, id: i64) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Sign out everywhere and turn off every API key and the metrics export, returning how many sessions
/// there were. Open sockets end at their next check.
pub async fn delete_all(pool: &SqlitePool) -> anyhow::Result<u64> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query("DELETE FROM sessions")
        .execute(&mut *tx)
        .await?;
    crate::keys::store::turn_off_all(&mut *tx).await?;
    crate::metrics::settings::turn_off(&mut *tx).await?;
    crate::rdp::store::delete_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(done.rows_affected())
}

async fn delete_expired(pool: &SqlitePool, now: i64) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE last_seen <= ? OR created_at <= ?")
        .bind(now - secs(IDLE))
        .bind(now - secs(ABSOLUTE))
        .execute(pool)
        .await?;
    Ok(())
}
