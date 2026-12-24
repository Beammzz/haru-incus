//! SQLite persistence for API keys.

use std::collections::BTreeSet;
use std::fmt;

use sqlx::{SqliteConnection, SqliteExecutor, SqlitePool};

use crate::agents::enroll::random_b64;
use crate::auth::session::token_hash;
use crate::keys::access::{KeyGrant, KeyHosts, Permissions};

/// Prefix distinguishing an API key token from a session token.
pub const TOKEN_PREFIX: &str = "iui_";

/// Maximum number of API keys that may exist at once.
pub const MAX_KEYS: i64 = 20;

/// Parameters for creating a new API key.
#[derive(Debug, Clone)]
pub struct NewKey {
    pub name: String,
    pub hosts: KeyHosts,
    pub permissions: Permissions,
    pub host_shell_until: Option<i64>,
    pub expires_at: i64,
}

/// Errors returned when creating or modifying an API key in the store.
#[derive(Debug)]
pub enum StoreError {
    NameTaken,
    TooMany,
    Other(anyhow::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameTaken => f.write_str("an API key with that name already exists"),
            Self::TooMany => f.write_str("maximum number of API keys reached"),
            Self::Other(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Other(err) => Some(err.as_ref()),
            _ => None,
        }
    }
}

#[derive(sqlx::FromRow)]
struct GrantRow {
    id: i64,
    name: String,
    enabled: bool,
    all_hosts: bool,
    permissions: String,
    host_shell_until: Option<i64>,
    expires_at: i64,
}

/// Create a new API key, returning `(id, raw_token)`. Only the SHA-256 of the
/// token is stored. Enforces `MAX_KEYS` and unique key names atomically.
pub async fn create(
    pool: &SqlitePool,
    new: &NewKey,
    now: i64,
) -> Result<(i64, String), StoreError> {
    let secret = random_b64(32).map_err(StoreError::Other)?;
    let token = format!("{TOKEN_PREFIX}{secret}");
    let hash = token_hash(&token);
    let permissions_json =
        serde_json::to_string(&new.permissions).map_err(|e| StoreError::Other(e.into()))?;
    let all_hosts = matches!(new.hosts, KeyHosts::All);

    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|e| StoreError::Other(e.into()))?;

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM api_keys")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| StoreError::Other(e.into()))?;
    if count >= MAX_KEYS {
        return Err(StoreError::TooMany);
    }

    let id = sqlx::query(
        "INSERT INTO api_keys \
         (name, token_hash, enabled, all_hosts, permissions, host_shell_until, created_at, expires_at) \
         VALUES (?, ?, 1, ?, ?, ?, ?, ?)",
    )
    .bind(&new.name)
    .bind(&hash)
    .bind(all_hosts)
    .bind(&permissions_json)
    .bind(new.host_shell_until)
    .bind(now)
    .bind(new.expires_at)
    .execute(&mut *tx)
    .await
    .map_err(|err| match err.as_database_error() {
        Some(db) if db.is_unique_violation() => StoreError::NameTaken,
        _ => StoreError::Other(err.into()),
    })?
    .last_insert_rowid();

    if let KeyHosts::Only(host_ids) = &new.hosts {
        for host_id in host_ids {
            sqlx::query("INSERT INTO api_key_hosts (key_id, host_id) VALUES (?, ?)")
                .bind(id)
                .bind(host_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| StoreError::Other(e.into()))?;
        }
    }

    tx.commit().await.map_err(|e| StoreError::Other(e.into()))?;
    Ok((id, token))
}

/// Look up a key by its raw token (hashed with SHA-256).
pub async fn find(pool: &SqlitePool, token: &str) -> anyhow::Result<Option<KeyGrant>> {
    let hash = token_hash(token);
    let mut tx = pool.begin().await?;
    let row: Option<GrantRow> = sqlx::query_as(
        "SELECT id, name, enabled, all_hosts, permissions, host_shell_until, expires_at \
         FROM api_keys WHERE token_hash = ?",
    )
    .bind(&hash)
    .fetch_optional(&mut *tx)
    .await?;
    match row {
        Some(row) => Ok(Some(hydrate(&mut tx, row).await?)),
        None => Ok(None),
    }
}

/// Look up a key by its numeric id.
pub async fn by_id(pool: &SqlitePool, id: i64) -> anyhow::Result<Option<KeyGrant>> {
    let mut tx = pool.begin().await?;
    let row: Option<GrantRow> = sqlx::query_as(
        "SELECT id, name, enabled, all_hosts, permissions, host_shell_until, expires_at \
         FROM api_keys WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    match row {
        Some(row) => Ok(Some(hydrate(&mut tx, row).await?)),
        None => Ok(None),
    }
}

/// Disable every currently enabled API key, returning how many were turned off.
pub async fn turn_off_all<'e, E>(executor: E) -> sqlx::Result<u64>
where
    E: SqliteExecutor<'e>,
{
    let done = sqlx::query("UPDATE api_keys SET enabled = 0 WHERE enabled != 0")
        .execute(executor)
        .await?;
    Ok(done.rows_affected())
}

async fn hydrate(conn: &mut SqliteConnection, row: GrantRow) -> sqlx::Result<KeyGrant> {
    let hosts = if row.all_hosts {
        KeyHosts::All
    } else {
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT host_id FROM api_key_hosts WHERE key_id = ?")
                .bind(row.id)
                .fetch_all(conn)
                .await?;
        KeyHosts::Only(ids.into_iter().collect::<BTreeSet<_>>())
    };
    Ok(KeyGrant {
        id: row.id,
        name: row.name,
        enabled: row.enabled,
        expires_at: row.expires_at,
        hosts,
        permissions: Permissions::from_stored(&row.permissions),
        host_shell_until: row.host_shell_until,
    })
}
