//! SQLite persistence for API keys.

use std::collections::BTreeSet;
use std::fmt;

use sqlx::{SqliteConnection, SqliteExecutor, SqlitePool};

use crate::agents::enroll::random_b64;
use crate::auth::session::token_hash;
use crate::keys::access::{
    HOST_SHELL_SECS, KeyGrant, KeyHosts, Level, Permissions, ReadLevel, needs_fresh,
};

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

/// Full view of a stored API key (never includes the token or its hash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRecord {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub all_hosts: bool,
    pub host_ids: Vec<String>,
    pub permissions: Permissions,
    pub host_shell_until: Option<i64>,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_used: Option<i64>,
    pub last_ip: Option<String>,
}

/// Partial permission changes applied inside [`update`].
#[derive(Debug, Default)]
pub struct PermissionsPatch {
    pub hosts: Option<ReadLevel>,
    pub instances: Option<Level>,
    pub settings: Option<ReadLevel>,
    pub logs: Option<ReadLevel>,
    pub system_logs: Option<ReadLevel>,
    pub snippets: Option<Level>,
    pub updates: Option<Level>,
    pub delete: Option<bool>,
    pub shell: Option<bool>,
}

/// Partial key changes applied atomically inside [`update`].
#[derive(Debug, Default)]
pub struct KeyPatch {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub all_hosts: Option<bool>,
    pub host_ids: Option<BTreeSet<String>>,
    pub permissions: Option<PermissionsPatch>,
    pub host_shell: Option<bool>,
    pub expires_at: Option<i64>,
}

/// Errors returned when creating or modifying an API key in the store.
#[derive(Debug)]
pub enum StoreError {
    NotFound,
    NameTaken,
    TooMany,
    UnknownHost,
    ReauthRequired,
    Other(anyhow::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("no such API key"),
            Self::NameTaken => f.write_str("an API key with that name already exists"),
            Self::TooMany => f.write_str("maximum number of API keys reached"),
            Self::UnknownHost => f.write_str("unknown host id"),
            Self::ReauthRequired => f.write_str("enter a fresh TOTP code first"),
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

#[derive(sqlx::FromRow)]
struct FullRow {
    id: i64,
    name: String,
    enabled: bool,
    all_hosts: bool,
    permissions: String,
    host_shell_until: Option<i64>,
    created_at: i64,
    expires_at: i64,
    last_used: Option<i64>,
    last_ip: Option<String>,
}

fn new_token() -> Result<(String, String), StoreError> {
    let secret = random_b64(32).map_err(StoreError::Other)?;
    let token = format!("{TOKEN_PREFIX}{secret}");
    let hash = token_hash(&token);
    Ok((token, hash))
}

async fn ensure_hosts_exist(
    conn: &mut SqliteConnection,
    host_ids: &BTreeSet<String>,
) -> Result<(), StoreError> {
    for host_id in host_ids {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM hosts WHERE id = ?)")
            .bind(host_id)
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| StoreError::Other(e.into()))?;
        if !exists {
            return Err(StoreError::UnknownHost);
        }
    }
    Ok(())
}

/// Create a new API key, returning `(id, raw_token)`. Only the SHA-256 of the
/// token is stored. Enforces `MAX_KEYS` and unique key names atomically.
pub async fn create(
    pool: &SqlitePool,
    new: &NewKey,
    now: i64,
) -> Result<(i64, String), StoreError> {
    let empty = BTreeSet::new();
    let check_hosts = match &new.hosts {
        KeyHosts::All => &empty,
        KeyHosts::Only(ids) => ids,
    };
    let (record, token) = create_record(pool, new, check_hosts, now).await?;
    Ok((record.id, token))
}

/// Create a new API key and return its full [`KeyRecord`] and raw token.
/// Validates every host id in `check_hosts` inside the transaction.
pub async fn create_record(
    pool: &SqlitePool,
    new: &NewKey,
    check_hosts: &BTreeSet<String>,
    now: i64,
) -> Result<(KeyRecord, String), StoreError> {
    let (token, hash) = new_token()?;
    let permissions_json =
        serde_json::to_string(&new.permissions).map_err(|e| StoreError::Other(e.into()))?;
    let all_hosts = matches!(new.hosts, KeyHosts::All);

    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|e| StoreError::Other(e.into()))?;

    ensure_hosts_exist(&mut tx, check_hosts).await?;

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

    let host_ids = match &new.hosts {
        KeyHosts::All => Vec::new(),
        KeyHosts::Only(ids) => {
            for host_id in ids {
                sqlx::query("INSERT INTO api_key_hosts (key_id, host_id) VALUES (?, ?)")
                    .bind(id)
                    .bind(host_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| StoreError::Other(e.into()))?;
            }
            ids.iter().cloned().collect()
        }
    };

    tx.commit().await.map_err(|e| StoreError::Other(e.into()))?;
    Ok((
        KeyRecord {
            id,
            name: new.name.clone(),
            enabled: true,
            all_hosts,
            host_ids,
            permissions: new.permissions,
            host_shell_until: new.host_shell_until,
            created_at: now,
            expires_at: new.expires_at,
            last_used: None,
            last_ip: None,
        },
        token,
    ))
}

/// List all API keys ordered by name (case-insensitive).
pub async fn list(pool: &SqlitePool) -> anyhow::Result<Vec<KeyRecord>> {
    let mut tx = pool.begin().await?;
    let rows: Vec<FullRow> = sqlx::query_as(
        "SELECT id, name, enabled, all_hosts, permissions, host_shell_until, \
                created_at, expires_at, last_used, last_ip \
         FROM api_keys ORDER BY name COLLATE NOCASE, name",
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(hydrate_full(&mut tx, row).await?);
    }
    Ok(out)
}

/// Read, apply `patch`, check `needs_fresh`, and write in one `BEGIN IMMEDIATE`
/// transaction so concurrent partial PATCHes keep both changes.
pub async fn update(
    pool: &SqlitePool,
    id: i64,
    patch: &KeyPatch,
    now: i64,
    fresh: bool,
) -> Result<KeyRecord, StoreError> {
    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|e| StoreError::Other(e.into()))?;

    let Some(row): Option<FullRow> = sqlx::query_as(
        "SELECT id, name, enabled, all_hosts, permissions, host_shell_until, \
                created_at, expires_at, last_used, last_ip \
         FROM api_keys WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| StoreError::Other(e.into()))?
    else {
        return Err(StoreError::NotFound);
    };

    let before_record = hydrate_full(&mut tx, row)
        .await
        .map_err(|e| StoreError::Other(e.into()))?;

    if let Some(ref ids) = patch.host_ids {
        ensure_hosts_exist(&mut tx, ids).await?;
    }

    let before_hosts = if before_record.all_hosts {
        KeyHosts::All
    } else {
        KeyHosts::Only(before_record.host_ids.iter().cloned().collect())
    };
    let before = KeyGrant {
        id: before_record.id,
        name: before_record.name.clone(),
        enabled: before_record.enabled,
        expires_at: before_record.expires_at,
        hosts: before_hosts,
        permissions: before_record.permissions,
        host_shell_until: before_record.host_shell_until,
    };

    let name = patch.name.clone().unwrap_or(before_record.name);
    let enabled = patch.enabled.unwrap_or(before_record.enabled);
    let all_hosts = patch.all_hosts.unwrap_or(before_record.all_hosts);
    let hosts = if all_hosts {
        KeyHosts::All
    } else if let Some(ref ids) = patch.host_ids {
        KeyHosts::Only(ids.clone())
    } else {
        match &before.hosts {
            KeyHosts::All => KeyHosts::Only(BTreeSet::new()),
            KeyHosts::Only(ids) => KeyHosts::Only(ids.clone()),
        }
    };

    let mut permissions = before_record.permissions;
    if let Some(ref p) = patch.permissions {
        if let Some(v) = p.hosts {
            permissions.hosts = v;
        }
        if let Some(v) = p.instances {
            permissions.instances = v;
        }
        if let Some(v) = p.settings {
            permissions.settings = v;
        }
        if let Some(v) = p.logs {
            permissions.logs = v;
        }
        if let Some(v) = p.system_logs {
            permissions.system_logs = v;
        }
        if let Some(v) = p.snippets {
            permissions.snippets = v;
        }
        if let Some(v) = p.updates {
            permissions.updates = v;
        }
        if let Some(v) = p.delete {
            permissions.delete = v;
        }
        if let Some(v) = p.shell {
            permissions.shell = v;
        }
    }

    let host_shell_until = match patch.host_shell {
        Some(true) => Some(now + HOST_SHELL_SECS),
        Some(false) => None,
        None => before_record.host_shell_until,
    };
    let expires_at = patch.expires_at.unwrap_or(before_record.expires_at);

    let after = KeyGrant {
        id,
        name: name.clone(),
        enabled,
        expires_at,
        hosts: hosts.clone(),
        permissions,
        host_shell_until,
    };

    if needs_fresh(&before, &after, now) && !fresh {
        return Err(StoreError::ReauthRequired);
    }

    let permissions_json =
        serde_json::to_string(&permissions).map_err(|e| StoreError::Other(e.into()))?;

    sqlx::query(
        "UPDATE api_keys \
         SET name = ?, enabled = ?, all_hosts = ?, permissions = ?, \
             host_shell_until = ?, expires_at = ? \
         WHERE id = ?",
    )
    .bind(&name)
    .bind(enabled)
    .bind(all_hosts)
    .bind(&permissions_json)
    .bind(host_shell_until)
    .bind(expires_at)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|err| match err.as_database_error() {
        Some(db) if db.is_unique_violation() => StoreError::NameTaken,
        _ => StoreError::Other(err.into()),
    })?;

    if all_hosts {
        sqlx::query("DELETE FROM api_key_hosts WHERE key_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| StoreError::Other(e.into()))?;
    } else if patch.host_ids.is_some() || before_record.all_hosts {
        sqlx::query("DELETE FROM api_key_hosts WHERE key_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| StoreError::Other(e.into()))?;
        if let KeyHosts::Only(ref ids) = hosts {
            for host_id in ids {
                sqlx::query("INSERT INTO api_key_hosts (key_id, host_id) VALUES (?, ?)")
                    .bind(id)
                    .bind(host_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| StoreError::Other(e.into()))?;
            }
        }
    }

    tx.commit().await.map_err(|e| StoreError::Other(e.into()))?;

    let host_ids = match hosts {
        KeyHosts::All => Vec::new(),
        KeyHosts::Only(ids) => ids.into_iter().collect(),
    };
    Ok(KeyRecord {
        id,
        name,
        enabled,
        all_hosts,
        host_ids,
        permissions,
        host_shell_until,
        created_at: before_record.created_at,
        expires_at,
        last_used: before_record.last_used,
        last_ip: before_record.last_ip,
    })
}

/// Delete an API key and its cascaded rows. Returns `false` if no such key.
pub async fn delete(pool: &SqlitePool, id: i64) -> anyhow::Result<bool> {
    let done = sqlx::query("DELETE FROM api_keys WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Replace an API key's secret with a newly generated token.
pub async fn rotate_secret(pool: &SqlitePool, id: i64) -> Result<String, StoreError> {
    let (token, hash) = new_token()?;
    let done = sqlx::query("UPDATE api_keys SET token_hash = ? WHERE id = ?")
        .bind(&hash)
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| StoreError::Other(e.into()))?;
    if done.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(token)
}

/// Look up a key by its raw token (hashed with SHA-256).
pub async fn find(pool: &SqlitePool, token: &str) -> anyhow::Result<Option<KeyGrant>> {
    by_hash(pool, &token_hash(token)).await
}

/// Look up a key by the [`token_hash`] of its current secret.
pub async fn by_hash(pool: &SqlitePool, hash: &str) -> anyhow::Result<Option<KeyGrant>> {
    let mut tx = pool.begin().await?;
    let row: Option<GrantRow> = sqlx::query_as(
        "SELECT id, name, enabled, all_hosts, permissions, host_shell_until, expires_at \
         FROM api_keys WHERE token_hash = ?",
    )
    .bind(hash)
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

async fn hydrate_full(conn: &mut SqliteConnection, row: FullRow) -> sqlx::Result<KeyRecord> {
    let host_ids = if row.all_hosts {
        Vec::new()
    } else {
        sqlx::query_scalar("SELECT host_id FROM api_key_hosts WHERE key_id = ? ORDER BY host_id")
            .bind(row.id)
            .fetch_all(conn)
            .await?
    };
    Ok(KeyRecord {
        id: row.id,
        name: row.name,
        enabled: row.enabled,
        all_hosts: row.all_hosts,
        host_ids,
        permissions: Permissions::from_stored(&row.permissions),
        host_shell_until: row.host_shell_until,
        created_at: row.created_at,
        expires_at: row.expires_at,
        last_used: row.last_used,
        last_ip: row.last_ip,
    })
}
