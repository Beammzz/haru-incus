//! An instance's snapshots, and deleting the instance itself. The list is read
//! live from Incus; every write is a job.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::host_openings;
use crate::incus::{self, segment};
use crate::instances::detail::unix_seconds;
use crate::instances::edit::api::takes_a_host_card;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::{Allow, Delete, ReadInstances, WriteInstances};
use crate::oci::steps::{NEW_FOR, PREVIOUS_OF, Target, config_value, is_version};
use crate::oci::update::hide_secrets;
use crate::projects::{InProject, Project, ProjectQuery};
use crate::storage::missing;

/// Zero time in RFC 3339: tells Incus a snapshot never expires.
const NO_EXPIRY: &str = "0001-01-01T00:00:00Z";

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
    /// Unix seconds when the snapshot expires. Left out, Incus applies
    /// `snapshots.expiry` (or never expires).
    #[serde(default)]
    #[schema(nullable = false)]
    expires_at: Option<i64>,
}

fn present_nullable_i64<'de, D>(deserializer: D) -> Result<Option<Option<i64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<i64>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateSnapshotRequest {
    /// Unix seconds when the snapshot expires; null clears expiry so it is kept
    /// until deleted.
    #[serde(default, deserialize_with = "present_nullable_i64")]
    #[schema(value_type = Option<i64>, required = true)]
    expires_at: Option<Option<i64>>,
}

#[derive(Deserialize, ToSchema)]
pub struct RenameSnapshotRequest {
    /// 1 to 63 letters, digits, `-`, `_` or `.`.
    name: String,
}

#[derive(Deserialize, ToSchema)]
pub struct DeleteSnapshotsRequest {
    /// One or more existing snapshot names to delete.
    names: Vec<String>,
}

/// Format unix seconds as an RFC 3339 UTC timestamp for Incus `expires_at`.
fn format_expiry(seconds: i64) -> Result<String, ApiError> {
    if seconds <= 0 {
        return Err(ApiError::bad_request(
            "expires_at: must be a positive unix timestamp",
        ));
    }
    let dt = OffsetDateTime::from_unix_timestamp(seconds)
        .map_err(|_| ApiError::bad_request("expires_at: timestamp out of range"))?;
    let year = dt.year();
    if !(1..=9999).contains(&year) {
        return Err(ApiError::bad_request("expires_at: timestamp out of range"));
    }
    Ok(format!(
        "{year:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        u8::from(dt.month()),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
    ))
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

/// `POST .../{name}/snapshots {name?, expires_at?}` → `202 {job_id}`. Never stateful.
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
        (status = 400, description = "Bad name, expiry or body", body = ErrorResponse),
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
        return Err(ApiError::bad_request(
            "body: expected {\"name\"?, \"expires_at\"?}",
        ));
    };
    if req.name.as_deref().is_some_and(|n| !valid_new_name(n)) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    let expires_at = req.expires_at.map(format_expiry).transpose()?;
    target::check(&state, &host, &project, &name).await?;
    // Incus picks the next free name for an empty one.
    let mut payload = json!({"name": req.name.unwrap_or_default(), "stateful": false});
    if let Some(expires_at) = expires_at {
        payload["expires_at"] = expires_at.into();
    }
    target::spawn_request(
        &state,
        &caller,
        "snapshot.create",
        &host,
        &project,
        &name,
        "POST",
        format!("/1.0/instances/{name}/snapshots"),
        Some(payload),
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

/// Whether the instance reaches more of the host as it is in the snapshot: a
/// restore brings back the settings that it had.
async fn opens_more(
    state: &AppState,
    host: &str,
    project: &Project,
    name: &str,
    snap: &str,
) -> Result<bool, ApiError> {
    let path = format!("/1.0/instances/{name}");
    let now = incus::get(&state.registry, host, &project.path(&path))
        .await
        .map_err(missing("no such instance"))?;
    let path = format!("{path}/snapshots/{}", segment(snap));
    let then = incus::get(&state.registry, host, &project.path(&path))
        .await
        .map_err(missing("no such snapshot"))?;
    let openings =
        |record: &Value| host_openings(&record["expanded_config"], &record["expanded_devices"]);
    if !openings(&then).is_subset(&openings(&now)) {
        return Ok(true);
    }
    let cards = [(project, &now["expanded_devices"], &then["expanded_devices"])];
    takes_a_host_card(&state.registry, host, cards).await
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
        (status = 403, description = "A snapshot that gives the instance more access to the host than it has now, without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance or snapshot", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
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
    // Before it is read: in a swap the name is another's for a moment.
    let _held = state.locks.write(&host, &project.key(&name))?;
    let access = caller.host_access(&host, unix(state.clock.now()));
    let may_open = access.is_ok();
    if opens_more(&state, &host, &project, &name, &snap).await? {
        access?;
    }
    let target = Target::new(state.clone(), host.clone(), project.clone());
    let turn = state.locks.host_wide(&host);
    let instance = name.clone();
    let job = async move {
        // It brings back the snapshot's profiles and settings, which a change
        // of a profile goes by.
        let _turn = turn.lock().await;
        // The instance can have lost some access while this waited.
        if !may_open {
            let more = opens_more(
                &target.state,
                &target.host,
                &target.project,
                &instance,
                &snap,
            );
            if more.await.map_err(|e| e.message.into_owned())? {
                return Err("the snapshot gives it more access to the host than it has now".into());
            }
        }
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

/// `PATCH .../{name}/snapshots/{snap} {expires_at}` → `202 {job_id}`.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/instances/{name}/snapshots/{snap}",
    operation_id = "updateSnapshot",
    summary = "Change or clear a snapshot's expiry",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ("snap" = String, Path, description = "Snapshot name"),
        ProjectQuery,
    ),
    request_body = UpdateSnapshotRequest,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name, expiry or body", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    caller: Allow<WriteInstances>,
    Path((host, name, snap)): Path<(String, String, String)>,
    InProject(project): InProject,
    body: Result<Json<UpdateSnapshotRequest>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    if !valid_existing_name(&snap) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    let Ok(Json(req)) = body else {
        return Err(ApiError::bad_request(
            "body: expected {\"expires_at\": <unix seconds or null>}",
        ));
    };
    let Some(expires_at) = req.expires_at else {
        return Err(ApiError::bad_request(
            "expires_at: field is required (unix seconds or null)",
        ));
    };
    let expires_at = match expires_at {
        Some(ts) => format_expiry(ts)?,
        None => NO_EXPIRY.to_owned(),
    };
    target::check(&state, &host, &project, &name).await?;
    let snap = utf8_percent_encode(&snap, NON_ALPHANUMERIC);
    target::spawn_request(
        &state,
        &caller,
        "snapshot.update",
        &host,
        &project,
        &name,
        "PUT",
        format!("/1.0/instances/{name}/snapshots/{snap}"),
        Some(json!({"expires_at": expires_at})),
    )
}

/// `POST .../{name}/snapshots/{snap}/rename {name}` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/snapshots/{snap}/rename",
    operation_id = "renameSnapshot",
    summary = "Rename a snapshot",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ("snap" = String, Path, description = "Snapshot name"),
        ProjectQuery,
    ),
    request_body = RenameSnapshotRequest,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad snapshot name or body", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn rename(
    State(state): State<AppState>,
    caller: Allow<WriteInstances>,
    Path((host, name, snap)): Path<(String, String, String)>,
    InProject(project): InProject,
    body: Result<Json<RenameSnapshotRequest>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    if !valid_existing_name(&snap) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    };
    if !valid_new_name(&req.name) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    target::check(&state, &host, &project, &name).await?;
    let snap = utf8_percent_encode(&snap, NON_ALPHANUMERIC);
    target::spawn_request(
        &state,
        &caller,
        "snapshot.rename",
        &host,
        &project,
        &name,
        "POST",
        format!("/1.0/instances/{name}/snapshots/{snap}"),
        Some(json!({"name": req.name})),
    )
}

/// `POST .../{name}/snapshots:delete {names}` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/snapshots:delete",
    operation_id = "deleteSnapshots",
    summary = "Delete multiple snapshots",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = DeleteSnapshotsRequest,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Empty list, bad snapshot name or body", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn remove_bulk(
    State(state): State<AppState>,
    caller: Allow<Delete>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    body: Result<Json<DeleteSnapshotsRequest>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::bad_request(
            "body: expected {\"names\": [<snapshot>, ...]}",
        ));
    };
    if req.names.is_empty() {
        return Err(ApiError::bad_request(
            "names: at least one snapshot is required",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut names = Vec::with_capacity(req.names.len());
    for snap in req.names {
        if !valid_existing_name(&snap) {
            return Err(ApiError::BAD_SNAPSHOT_NAME);
        }
        if seen.insert(snap.clone()) {
            names.push(snap);
        }
    }
    target::check(&state, &host, &project, &name).await?;
    let registry = state.registry.clone();
    let host_id = host.clone();
    let proj = project.clone();
    let instance = name.clone();
    let job = NewJob::new("snapshot.delete", &host);
    target::spawn_write(&state, &caller, job, &host, &project, &name, async move {
        let mut errors = Vec::new();
        for snap in names {
            let encoded = utf8_percent_encode(&snap, NON_ALPHANUMERIC);
            let path = proj.path(&format!("/1.0/instances/{instance}/snapshots/{encoded}"));
            if let Err(e) = incus::call(&registry, &host_id, "DELETE", &path, None).await {
                errors.push(format!("{snap}: {e}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    })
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
        // One that is left would open the next instance of this name.
        rdp.revoke_instances(&db, &host_id, &project_name, &[instance_name.as_str()])
            .await
            .map_err(|e| format!("deleted, but {e}"))
    })
}
