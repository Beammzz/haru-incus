//! `/api/v1/hosts`: adding, listing, showing and removing hosts.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use protocol::EnrollToken;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::agents::enroll;
use crate::agents::registry::HostView;
use crate::app::AppState;
use crate::auth::extract::{AuthUser, FreshAuthUser};
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::hosts::status::HostStatus;
use crate::keys::extract::{Allow, ReadHosts};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hosts", get(list).post(create))
        .route("/api/v1/hosts/{id}", get(detail).delete(remove))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateRequest {
    /// 1 to 64 characters of letters, digits, `-`, `_` or `.`.
    name: String,
}

#[derive(Serialize, ToSchema)]
pub struct CreateResponse {
    host_id: String,
    /// The enrollment token (valid for 1 hour). Shown once.
    token: String,
    /// What to run on the host: `incus-ui-agent enroll <token>`.
    install_command: String,
}

/// A host as listed.
#[derive(Serialize, ToSchema)]
pub struct HostSummary {
    id: String,
    name: String,
    status: HostStatus,
    /// Unix seconds.
    #[schema(required = true)]
    last_seen: Option<i64>,
    /// The agent fields are null until the agent says hello after a hub start.
    #[schema(required = true)]
    arch: Option<String>,
    #[schema(required = true)]
    os: Option<String>,
    #[schema(required = true)]
    incus_version: Option<String>,
    #[schema(required = true)]
    agent_version: Option<String>,
    #[schema(required = true)]
    protocol_version: Option<u32>,
    is_hub_host: bool,
    update_enabled: bool,
    /// The latest `host.stats` push (uptime, load, memory and disk), or null
    /// if there was none since the agent connected. No live call is made.
    #[schema(value_type = Option<Object>, required = false)]
    host_info: Option<Value>,
}

/// A host in detail.
#[derive(Serialize, ToSchema)]
pub struct HostDetail {
    #[serde(flatten)]
    summary: HostSummary,
    #[schema(required = true)]
    hostname: Option<String>,
    #[schema(required = true)]
    kernel: Option<String>,
    /// The running NixOS system path, if the host is NixOS.
    #[schema(required = true)]
    system: Option<String>,
    #[schema(required = true)]
    booted_kernel: Option<String>,
    #[schema(required = true)]
    current_kernel: Option<String>,
    allow_reboot: bool,
    #[schema(required = true)]
    reboot_note: Option<String>,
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
#[utoipa::path(
    post,
    path = "/api/v1/hosts",
    operation_id = "createHost",
    summary = "Add a host and get its enrollment token",
    tag = "hosts",
    security(("bearer" = []), ("cookie" = [])),
    request_body = CreateRequest,
    responses(
        (status = 201, description = "The host exists, `pending` until its agent enrolls", body = CreateResponse),
        (status = 400, description = "Bad name or body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 409, description = "A host with that name exists", body = ErrorResponse),
    ),
)]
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
    let body = CreateResponse {
        host_id,
        install_command: format!("incus-ui-agent enroll {token}"),
        token,
    };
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
fn summary(state: &AppState, (id, name, last_hello): Row) -> (HostSummary, Option<HostView>) {
    let live = state.registry.host(&id);
    let (status, last_seen) = status(live.as_ref(), last_hello);
    let hello = live.as_ref().and_then(|l| l.hello.as_ref());
    let body = HostSummary {
        id,
        name,
        status,
        last_seen: last_seen.map(unix),
        arch: hello.map(|h| h.arch.clone()),
        os: hello.map(|h| h.os.clone()),
        incus_version: hello.map(|h| h.incus_version.clone()),
        agent_version: hello.map(|h| h.agent_version.clone()),
        protocol_version: hello.map(|h| h.protocol_version),
        is_hub_host: hello.is_some_and(|h| h.is_hub_host),
        update_enabled: hello.is_some_and(|h| h.update_enabled),
        host_info: live.as_ref().and_then(|l| l.stats.clone()),
    };
    (body, live)
}

/// `GET /api/v1/hosts` → `[{id, name, status, last_seen, arch, os,
/// incus_version, agent_version, protocol_version, is_hub_host,
/// update_enabled, host_info}]` by name. The agent fields are null (booleans
/// false) until the agent says hello after a hub start; `host_info` is the
/// latest `stats` push, or null (no live call).
#[utoipa::path(
    get,
    path = "/api/v1/hosts",
    operation_id = "listHosts",
    summary = "List hosts",
    tag = "hosts",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "All hosts by name", body = Vec<HostSummary>),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
    ),
)]
async fn list(
    State(state): State<AppState>,
    caller: Allow<ReadHosts>,
) -> Result<Json<Vec<HostSummary>>, ApiError> {
    let rows: Vec<Row> = sqlx::query_as("SELECT id, name, last_hello FROM hosts ORDER BY name")
        .fetch_all(&state.db)
        .await?;
    let hosts = rows
        .into_iter()
        .filter(|(id, _, _)| caller.sees(id))
        .map(|r| summary(&state, r).0)
        .collect();
    Ok(Json(hosts))
}

/// `GET /api/v1/hosts/{id}`: the list entry plus `hostname`, `kernel`,
/// `system`, `booted_kernel`, `current_kernel`, `allow_reboot` and
/// `reboot_note`. Unknown id: `404 not_found`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{id}",
    operation_id = "getHost",
    summary = "Show a host",
    tag = "hosts",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "The host", body = HostDetail),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
    ),
)]
async fn detail(
    State(state): State<AppState>,
    caller: Allow<ReadHosts>,
    Path(id): Path<String>,
) -> Result<Json<HostDetail>, ApiError> {
    if !caller.sees(&id) {
        return Err(ApiError::HOST_NOT_FOUND);
    }
    let row: Option<Row> = sqlx::query_as("SELECT id, name, last_hello FROM hosts WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.db)
        .await?;
    let (summary, live) = summary(&state, row.ok_or(ApiError::HOST_NOT_FOUND)?);
    let hello = live.as_ref().and_then(|l| l.hello.as_ref());
    Ok(Json(HostDetail {
        hostname: hello.map(|h| h.hostname.clone()),
        kernel: hello.map(|h| h.kernel.clone()),
        system: hello.and_then(|h| h.system.clone()),
        booted_kernel: hello.and_then(|h| h.booted_kernel.clone()),
        current_kernel: hello.and_then(|h| h.current_kernel.clone()),
        allow_reboot: hello.is_some_and(|h| h.allow_reboot),
        reboot_note: hello.and_then(|h| h.reboot_note.clone()),
        summary,
    }))
}

/// `DELETE /api/v1/hosts/{id}` (fresh TOTP) → `204`: deletes the host with
/// its pinned agent certificate and tokens, and closes its agent link.
/// Unknown id: `404 not_found`.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{id}",
    operation_id = "deleteHost",
    summary = "Delete a host (needs a fresh session)",
    tag = "hosts",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = String, Path, description = "Host id")),
    responses(
        (status = 204, description = "The host is gone"),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "A fresh TOTP is needed first (`reauth_required`), or a cookie request without the CSRF header or the right Origin (`csrf`)", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
    ),
)]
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
    state
        .rdp
        .notify_revoke(crate::rdp::store::RevokeEvent::Host(id));
    Ok(StatusCode::NO_CONTENT)
}
