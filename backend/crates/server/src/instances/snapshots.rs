//! An instance's snapshots, and deleting the instance itself. The list is read
//! live from Incus; every write is a job.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus;
use crate::instances::detail::unix_seconds;
use crate::instances::target::{self, ActionResponse};

#[derive(Debug, Serialize, ToSchema)]
pub struct Snapshot {
    pub name: String,
    /// Unix seconds.
    #[schema(required = true)]
    pub created_at: Option<i64>,
    /// Unix seconds; null if it is kept until deleted.
    #[schema(required = true)]
    pub expires_at: Option<i64>,
    /// Includes the memory of the running instance.
    pub stateful: bool,
    /// Bytes; null if the storage driver cannot tell.
    #[schema(required = true)]
    pub size: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateSnapshotRequest {
    /// 1 to 63 letters, digits, `-`, `_` or `.`. Left out, Incus picks one.
    #[serde(default)]
    #[schema(nullable = false)]
    name: Option<String>,
}

/// A name for a new snapshot.
fn valid_new_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !matches!(name, "." | "..")
}

/// The name of a snapshot that may exist: Incus's own patterns and other
/// tools allow more than [`valid_new_name`], such as spaces and `:`.
fn valid_existing_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && !name.chars().any(|c| c == '/' || c.is_control())
        && !matches!(name, "." | "..")
}

fn from_record(record: &Value) -> Option<Snapshot> {
    // Older Incus versions give `<instance>/<snapshot>`.
    let name = record["name"].as_str()?.rsplit('/').next()?;
    Some(Snapshot {
        name: name.to_owned(),
        created_at: unix_seconds(&record["created_at"]),
        expires_at: unix_seconds(&record["expires_at"]),
        stateful: record["stateful"].as_bool().unwrap_or(false),
        size: record["size"].as_u64(),
    })
}

type Accepted = (StatusCode, Json<ActionResponse>);

/// `GET .../{name}/snapshots` → `[Snapshot]`, newest first, read live.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/snapshots",
    operation_id = "listSnapshots",
    summary = "List an instance's snapshots, newest first",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
    ),
    responses(
        (status = 200, description = "The snapshots", body = Vec<Snapshot>),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
) -> Result<Json<Vec<Snapshot>>, ApiError> {
    target::check(&state, &host, &name).await?;
    let path = format!("/1.0/instances/{name}/snapshots?recursion=1");
    let records = incus::get(&state.registry, &host, &path).await?;
    let mut all: Vec<Snapshot> = records
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(from_record)
        .collect();
    all.sort_by(|a, b| (b.created_at, &b.name).cmp(&(a.created_at, &a.name)));
    Ok(Json(all))
}

/// `POST .../{name}/snapshots {name?}` → `202 {job_id}`. Never stateful.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/snapshots",
    operation_id = "createSnapshot",
    summary = "Create a snapshot",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
    ),
    request_body = CreateSnapshotRequest,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or body", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    body: Result<Json<CreateSnapshotRequest>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    };
    if req.name.as_deref().is_some_and(|n| !valid_new_name(n)) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    target::check(&state, &host, &name).await?;
    // Incus picks the next free name for an empty one.
    let body = json!({"name": req.name.unwrap_or_default(), "stateful": false});
    Ok(target::spawn_request(
        &state,
        "snapshot.create",
        &host,
        "POST",
        format!("/1.0/instances/{name}/snapshots"),
        Some(body),
    ))
}

/// `POST .../{name}/snapshots/{snap}/restore` → `202 {job_id}`. Incus restarts
/// a running instance around it.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/snapshots/{snap}/restore",
    operation_id = "restoreSnapshot",
    summary = "Put an instance back to a snapshot",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ("snap" = String, Path, description = "Snapshot name"),
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
    ),
)]
pub async fn restore(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name, snap)): Path<(String, String, String)>,
) -> Result<Accepted, ApiError> {
    if !valid_existing_name(&snap) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    target::check(&state, &host, &name).await?;
    Ok(target::spawn_request(
        &state,
        "snapshot.restore",
        &host,
        "PUT",
        format!("/1.0/instances/{name}"),
        Some(json!({"restore": snap})),
    ))
}

/// `DELETE .../{name}/snapshots/{snap}` → `202 {job_id}`.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/instances/{name}/snapshots/{snap}",
    operation_id = "deleteSnapshot",
    summary = "Delete a snapshot",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ("snap" = String, Path, description = "Snapshot name"),
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
    ),
)]
pub async fn remove(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name, snap)): Path<(String, String, String)>,
) -> Result<Accepted, ApiError> {
    if !valid_existing_name(&snap) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    target::check(&state, &host, &name).await?;
    let snap = utf8_percent_encode(&snap, NON_ALPHANUMERIC);
    Ok(target::spawn_request(
        &state,
        "snapshot.delete",
        &host,
        "DELETE",
        format!("/1.0/instances/{name}/snapshots/{snap}"),
        None,
    ))
}

/// `DELETE .../{name}` → `202 {job_id}`. Its snapshots go with it. Incus
/// refuses a running instance: the job then fails with its message.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/instances/{name}",
    operation_id = "deleteInstance",
    summary = "Delete a stopped instance and its snapshots",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
    ),
)]
pub async fn remove_instance(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
) -> Result<Accepted, ApiError> {
    target::check(&state, &host, &name).await?;
    Ok(target::spawn_request(
        &state,
        "instance.delete",
        &host,
        "DELETE",
        format!("/1.0/instances/{name}"),
        None,
    ))
}
