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
use crate::error::{ApiError, ErrorResponse};
use crate::incus;
use crate::instances::detail::unix_seconds;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::{Allow, Delete, ReadInstances, WriteInstances};
use crate::oci::steps::{NEW_FOR, PREVIOUS_OF, Target, config_value, is_version};
use crate::oci::update::hide_secrets;
use crate::projects::{InProject, ProjectQuery};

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

/// The name of a snapshot or a profile that may exist: Incus and other tools
/// allow more than the hub makes, such as spaces and `:`. It can be a segment
/// of a path, percent-encoded: no `/`, and not `.` or `..`.
pub(crate) fn valid_existing_name(name: &str) -> bool {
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
        ProjectQuery,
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
    _caller: Allow<ReadInstances>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<Json<Vec<Snapshot>>, ApiError> {
    target::check(&state, &host, &project, &name).await?;
    let path = project.path(&format!("/1.0/instances/{name}/snapshots?recursion=1"));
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
        ProjectQuery,
    ),
    request_body = CreateSnapshotRequest,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or body", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    caller: Allow<WriteInstances>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    body: Result<Json<CreateSnapshotRequest>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    };
    if req.name.as_deref().is_some_and(|n| !valid_new_name(n)) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    target::check(&state, &host, &project, &name).await?;
    // Incus picks the next free name for an empty one.
    let body = json!({"name": req.name.unwrap_or_default(), "stateful": false});
    target::spawn_request(
        &state,
        &caller,
        "snapshot.create",
        &host,
        &project,
        &name,
        "POST",
        format!("/1.0/instances/{name}/snapshots"),
        Some(body),
    )
}

/// Why no snapshot of the instance of `record`, which is at `name`, may be
/// restored: Incus puts back the whole config, so the marks of an update would
/// go, and the MAC that the container has now would come back.
fn is_a_version(name: &str, record: &Value) -> Option<String> {
    let kept_for = config_value(record, PREVIOUS_OF);
    let new_for = config_value(record, NEW_FOR);
    if is_version(record, name) {
        Some("its last update was cut short; roll back first".into())
    } else if !kept_for.is_empty() {
        Some(format!(
            "it is the kept version of {kept_for}; restore it as {kept_for} first"
        ))
    } else if !new_for.is_empty() {
        Some(format!("it is the unfinished new version of {new_for}"))
    } else {
        None
    }
}

/// The `snapshot.restore` job.
async fn run_restore(mut target: Target, name: String, snap: String) -> Result<(), String> {
    let path = format!("/1.0/instances/{name}");
    let record = target
        .call("GET", &path, None)
        .await
        .map_err(|e| e.to_string())?;
    hide_secrets(&mut target, &record);
    if let Some(why) = is_a_version(&name, &record) {
        return Err(why);
    }
    target
        .call("PUT", &path, Some(json!({"restore": snap})))
        .await
        .map(drop)
        .map_err(|e| e.to_string())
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
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn restore(
    State(state): State<AppState>,
    caller: Allow<Delete>,
    Path((host, name, snap)): Path<(String, String, String)>,
    InProject(project): InProject,
) -> Result<Accepted, ApiError> {
    if !valid_existing_name(&snap) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    target::check(&state, &host, &project, &name).await?;
    let target = Target::new(state.clone(), host.clone(), project.clone());
    let turn = state.locks.host_wide(&host);
    let instance = name.clone();
    let job = async move {
        // It brings back the snapshot's profiles and settings, which a change
        // of a profile goes by.
        let _turn = turn.lock().await;
        run_restore(target, instance, snap).await
    };
    let new = NewJob::new("snapshot.restore", &host);
    target::spawn_write(&state, &caller, new, &host, &project, &name, job)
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
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn remove(
    State(state): State<AppState>,
    caller: Allow<Delete>,
    Path((host, name, snap)): Path<(String, String, String)>,
    InProject(project): InProject,
) -> Result<Accepted, ApiError> {
    if !valid_existing_name(&snap) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    target::check(&state, &host, &project, &name).await?;
    let snap = utf8_percent_encode(&snap, NON_ALPHANUMERIC);
    target::spawn_request(
        &state,
        &caller,
        "snapshot.delete",
        &host,
        &project,
        &name,
        "DELETE",
        format!("/1.0/instances/{name}/snapshots/{snap}"),
        None,
    )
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
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn remove_instance(
    State(state): State<AppState>,
    caller: Allow<Delete>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<Accepted, ApiError> {
    target::check(&state, &host, &project, &name).await?;
    let registry = state.registry.clone();
    let db = state.db.clone();
    let rdp = state.rdp.clone();
    let host_id = host.clone();
    let project_name = project.name().to_owned();
    let instance_name = name.clone();
    let path = project.path(&format!("/1.0/instances/{name}"));
    let job = crate::jobs::NewJob::new("instance.delete", &host);
    target::spawn_write(&state, &caller, job, &host, &project, &name, async move {
        crate::incus::call(&registry, &host_id, "DELETE", &path, None)
            .await
            .map_err(|e| e.to_string())?;
        let _ =
            crate::rdp::store::delete_for_instance(&db, &host_id, &project_name, &instance_name)
                .await;
        rdp.notify_revoke(crate::rdp::store::RevokeEvent::Instance {
            host_id,
            project: project_name,
            instance: instance_name,
        });
        Ok(())
    })
}
