//! `/api/v1/hosts`: adding, listing, showing and removing hosts.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use protocol::EnrollToken;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agents::enroll;
use crate::agents::registry::HostView;
use crate::app::AppState;
use crate::auth::extract::{AuthUser, FreshAuthUser};
use crate::auth::session::unix;
use crate::error::ApiError;
use crate::hosts::status::HostStatus;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hosts", get(list).post(create))
        .route("/api/v1/hosts/{id}", get(detail).delete(remove))
}

#[derive(Deserialize)]
struct CreateRequest {
    name: String,
}

/// 1 to 64 characters of letters, digits, `-`, `_` or `.`.
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `POST /api/v1/hosts {name}` → `201 {host_id, token, install_command}`.
/// The host is `pending` until its agent enrolls with the token (valid 1 h).
/// A bad name or body is `400 bad_request`, a taken name `409 conflict`.
async fn create(
    State(state): State<AppState>,
    _user: AuthUser,
    body: Result<Json<CreateRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_HOST_NAME);
    };
    if !valid_name(&req.name) {
        return Err(ApiError::BAD_HOST_NAME);
    }
    let now = state.clock.now();
    let host_id = enroll::random_b64(16)?;
    let mut tx = state.db.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO hosts (id, name, created_at) VALUES (?, ?, ?) ON CONFLICT (name) DO NOTHING",
    )
    .bind(&host_id)
    .bind(&req.name)
    .bind(unix(now))
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::HOST_EXISTS);
    }
    let secret = enroll::issue_token(&mut tx, &host_id, now).await?;
    tx.commit().await?;

    let token = EnrollToken {
        hub_urls: state
            .config
            .agent_urls
            .iter()
            .map(|u| u.to_string())
            .collect(),
        hub_fingerprint: state.identity.fingerprint.clone(),
        host_id: host_id.clone(),
        secret,
    }
    .encode();
    let body = json!({
        "host_id": host_id,
        "install_command": format!("incus-ui-agent enroll {token}"),
        "token": token,
    });
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(body),
    )
        .into_response())
}

/// A `hosts` row.
type Row = (String, String, Option<i64>);

/// The status and last-seen time to show: the registry's if it has seen a
/// link since the hub started, else `offline` since the last hello on record,
/// or `pending` if the host never said hello.
fn status(live: Option<&HostView>, last_hello: Option<i64>) -> (HostStatus, Option<SystemTime>) {
    if let Some(live) = live {
        return (live.status.clone(), live.last_seen);
    }
    match last_hello {
        Some(secs) => {
            let last_seen = UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64);
            (HostStatus::Offline { last_seen }, Some(last_seen))
        }
        None => (HostStatus::Pending, None),
    }
}

/// The list entry of a host.
fn summary(state: &AppState, (id, name, last_hello): Row) -> (Value, Option<HostView>) {
    let live = state.registry.host(&id);
    let (status, last_seen) = status(live.as_ref(), last_hello);
    let hello = live.as_ref().and_then(|l| l.hello.as_ref());
    let body = json!({
        "id": id,
        "name": name,
        "status": status,
        "last_seen": last_seen.map(unix),
        "arch": hello.map(|h| &h.arch),
        "os": hello.map(|h| &h.os),
        "incus_version": hello.map(|h| &h.incus_version),
        "agent_version": hello.map(|h| &h.agent_version),
    });
    (body, live)
}

/// `GET /api/v1/hosts` → `[{id, name, status, last_seen, arch, os,
/// incus_version, agent_version}]` by name. The agent fields are null until
/// the agent says hello after a hub start.
async fn list(State(state): State<AppState>, _user: AuthUser) -> Result<Json<Value>, ApiError> {
    let rows: Vec<Row> = sqlx::query_as("SELECT id, name, last_hello FROM hosts ORDER BY name")
        .fetch_all(&state.db)
        .await?;
    let hosts = rows.into_iter().map(|r| summary(&state, r).0).collect();
    Ok(Json(Value::Array(hosts)))
}

/// `GET /api/v1/hosts/{id}`: the list entry plus `hostname`, `kernel`,
/// `system`, `booted_kernel` and `host_info` (the latest `stats` push, or
/// null; no live call). Unknown id: `404 not_found`.
async fn detail(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let row: Option<Row> = sqlx::query_as("SELECT id, name, last_hello FROM hosts WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await?;
    let (mut body, live) = summary(&state, row.ok_or(ApiError::HOST_NOT_FOUND)?);
    let hello = live.as_ref().and_then(|l| l.hello.as_ref());
    body["hostname"] = json!(hello.map(|h| &h.hostname));
    body["kernel"] = json!(hello.map(|h| &h.kernel));
    body["system"] = json!(hello.and_then(|h| h.system.as_ref()));
    body["booted_kernel"] = json!(hello.and_then(|h| h.booted_kernel.as_ref()));
    body["host_info"] = live.and_then(|l| l.stats).unwrap_or(Value::Null);
    Ok(Json(body))
}

/// `DELETE /api/v1/hosts/{id}` (fresh TOTP) → `204`: deletes the host with
/// its pinned agent certificate and tokens, and closes its agent link.
/// Unknown id: `404 not_found`.
async fn remove(
    State(state): State<AppState>,
    _user: FreshAuthUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let deleted = sqlx::query("DELETE FROM hosts WHERE id = ?")
        .bind(&id)
        .execute(&state.db)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::HOST_NOT_FOUND);
    }
    state.registry.remove(&id);
    Ok(StatusCode::NO_CONTENT)
}
