//! API key activity log and recording middleware.
//!
//! Records every write, read of files, shell open/close, and refusal (`401`, `403`, `404`) for
//! known API keys. Never records query strings, request bodies, tokens, or
//! shell input. Equal consecutive entries merge into one with an incremented
//! `count`; at most the newest 500 entries per key are kept.

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};

use axum::extract::connect_info::MockConnectInfo;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{Extensions, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde::Serialize;
use sqlx::SqlitePool;
use utoipa::ToSchema;

use crate::access_log::cut;
use crate::app::AppState;
use crate::auth::session::unix;
use crate::client_ip;
use crate::keys::access::Area;

/// Maximum number of activity entries retained per API key.
pub const MAX_ENTRIES: i64 = 500;

/// Set by the auth extractors when a request presents a known API key token.
#[derive(Debug, Clone, Copy)]
pub struct KeyUse {
    pub id: i64,
    pub area: Option<Area>,
    pub refused: bool,
}

/// Request extension inserted by [`record`] and populated at most once by an extractor.
pub type KeyUseSlot = Arc<OnceLock<KeyUse>>;

/// Record `used` into the request's [`KeyUseSlot`], if present.
pub(crate) fn mark(extensions: &Extensions, used: KeyUse) {
    if let Some(slot) = extensions.get::<KeyUseSlot>() {
        let _ = slot.set(used);
    }
}

/// One activity event to persist for an API key.
#[derive(Debug, Clone)]
pub struct Entry {
    pub method: String,
    pub path: String,
    pub status: u16,
    pub area: Option<Area>,
    pub ip: Option<String>,
}

/// One row returned by `GET /api/v1/keys/{id}/activity` (newest first).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ActivityEntry {
    /// Unix seconds of the first occurrence in this run.
    pub first_at: i64,
    /// Unix seconds of the most recent occurrence in this run.
    pub last_at: i64,
    /// Number of consecutive identical entries merged into this row.
    pub count: i64,
    pub method: String,
    /// Request path without query string.
    pub path: String,
    pub status: u16,
    pub area: Option<String>,
    pub ip: Option<String>,
}

#[derive(sqlx::FromRow)]
struct LastRow {
    id: i64,
    method: String,
    path: String,
    status: i64,
    area: Option<String>,
    ip: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ActivityRow {
    first_at: i64,
    last_at: i64,
    count: i64,
    method: String,
    path: String,
    status: i64,
    area: Option<String>,
    ip: Option<String>,
}

/// Middleware that inserts a [`KeyUseSlot`] for extractors, copies any
/// recorded [`KeyUse`] onto the response for [`crate::access_log`], updates
/// `last_used` / `last_ip` at most once a minute, and notes writes and refusals.
pub async fn record(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let slot: KeyUseSlot = Arc::new(OnceLock::new());
    req.extensions_mut().insert(Arc::clone(&slot));

    let method = req.method().clone();
    // Path only — never query string, body, or headers.
    let path = cut(req.uri().path()).to_owned();
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| peer.0)
        .or_else(|| {
            req.extensions()
                .get::<MockConnectInfo<SocketAddr>>()
                .map(|peer| peer.0)
        })
        .map(|peer| {
            client_ip::resolve(peer.ip(), req.headers(), &state.config.trusted_proxies).to_string()
        });

    let mut res = next.run(req).await;

    let Some(used) = slot.get().copied() else {
        return res;
    };
    res.extensions_mut().insert(used);

    let status = res.status();
    // A 429 flood must not write to SQLite at all.
    if status == StatusCode::TOO_MANY_REQUESTS {
        return res;
    }

    let refused = used.refused
        || matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        );
    let is_write = !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS);

    if !refused {
        touch_last_used(&state, used.id, ip.as_deref()).await;
    }

    // Reading files with a shell's permission; a shell itself (`101`) has
    // entries of its own.
    let reads_files =
        matches!(used.area, Some(Area::Shell | Area::HostShell)) && status == StatusCode::OK;

    if is_write || refused || reads_files {
        note(
            &state,
            used.id,
            Entry {
                method: cut(method.as_str()).to_owned(),
                path,
                status: status.as_u16(),
                area: used.area,
                ip,
            },
        )
        .await;
    }

    res
}

/// Update `api_keys.last_used` and `last_ip` at most once per minute per key.
async fn touch_last_used(state: &AppState, key: i64, ip: Option<&str>) {
    let now = unix(state.clock.now());
    if !state.key_limits.should_touch_last_used(key, now) {
        return;
    }
    if let Err(err) = sqlx::query("UPDATE api_keys SET last_used = ?, last_ip = ? WHERE id = ?")
        .bind(now)
        .bind(ip)
        .bind(key)
        .execute(&state.db)
        .await
    {
        tracing::warn!("api_keys last_used update failed for key {key}: {err}");
    }
}

/// Persist one activity entry for `key`, merging consecutive identical entries
/// and pruning older rows beyond [`MAX_ENTRIES`].
pub async fn note(state: &AppState, key: i64, entry: Entry) {
    let now = unix(state.clock.now());
    if let Err(err) = note_in_db(&state.db, key, now, entry).await {
        tracing::warn!("api_key_activity write failed for key {key}: {err}");
    }
}

async fn note_in_db(
    pool: &SqlitePool,
    key: i64,
    now: i64,
    entry: Entry,
) -> Result<(), sqlx::Error> {
    let method = cut(&entry.method).to_owned();
    let path = cut(&entry.path).to_owned();
    let status = i64::from(entry.status);
    let area = entry.area.map(|a| a.as_str().to_owned());
    let ip = entry.ip;

    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;

    let last: Option<LastRow> = sqlx::query_as(
        "SELECT id, method, path, status, area, ip \
         FROM api_key_activity \
         WHERE key_id = ? \
         ORDER BY id DESC \
         LIMIT 1",
    )
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(last) = last
        && last.method == method
        && last.path == path
        && last.status == status
        && last.area == area
        && last.ip == ip
    {
        sqlx::query("UPDATE api_key_activity SET count = count + 1, last_at = ? WHERE id = ?")
            .bind(now)
            .bind(last.id)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO api_key_activity \
             (key_id, first_at, last_at, count, method, path, status, area, ip) \
             VALUES (?, ?, ?, 1, ?, ?, ?, ?, ?)",
        )
        .bind(key)
        .bind(now)
        .bind(now)
        .bind(&method)
        .bind(&path)
        .bind(status)
        .bind(&area)
        .bind(&ip)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "DELETE FROM api_key_activity \
             WHERE key_id = ? \
               AND id NOT IN ( \
                   SELECT id FROM api_key_activity \
                   WHERE key_id = ? \
                   ORDER BY id DESC \
                   LIMIT ? \
               )",
        )
        .bind(key)
        .bind(key)
        .bind(MAX_ENTRIES)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// List activity entries for key `id`, newest first. Returns `None` if no such key exists.
pub async fn list(pool: &SqlitePool, key: i64) -> anyhow::Result<Option<Vec<ActivityEntry>>> {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM api_keys WHERE id = ?)")
        .bind(key)
        .fetch_one(pool)
        .await?;
    if !exists {
        return Ok(None);
    }
    let rows: Vec<ActivityRow> = sqlx::query_as(
        "SELECT first_at, last_at, count, method, path, status, area, ip \
         FROM api_key_activity \
         WHERE key_id = ? \
         ORDER BY last_at DESC, id DESC",
    )
    .bind(key)
    .fetch_all(pool)
    .await?;
    Ok(Some(
        rows.into_iter()
            .map(|r| ActivityEntry {
                first_at: r.first_at,
                last_at: r.last_at,
                count: r.count,
                method: r.method,
                path: r.path,
                status: r.status as u16,
                area: r.area,
                ip: r.ip,
            })
            .collect(),
    ))
}
