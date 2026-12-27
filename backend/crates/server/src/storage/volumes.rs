//! Custom volumes: create, rename, resize, delete, attach and detach. Every
//! write is a job; what it may not do is checked before the `202`.

use std::collections::HashMap;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use super::{bytes, instance_users, missing, pool_path, users, valid_volume_name, volume_path};
use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, segment};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::create::mount_path;
use crate::projects::{DEFAULT, InProject, Project, ProjectQuery};

pub(super) type Accepted = (StatusCode, Json<ActionResponse>);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hosts/{host}/volumes", post(create))
        .route(
            "/api/v1/hosts/{host}/pools/{pool}/volumes/{name}",
            patch(update).delete(remove),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/volumes",
            post(attach),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/volumes/{device}",
            delete(detach_volume),
        )
}

/// What a new volume holds. ISOs are added as files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum NewVolumeKind {
    Filesystem,
    Block,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateVolume {
    pool: String,
    /// 1 to 63 of letters, digits, `.`, `_` and `-`, with a letter or digit at
    /// both ends.
    name: String,
    kind: NewVolumeKind,
    /// The size limit. A block volume needs one; 0 or none is no limit.
    #[schema(nullable = false)]
    size_mib: Option<u64>,
}

/// One of the two.
#[derive(Deserialize, ToSchema)]
pub struct UpdateVolume {
    /// The new name.
    #[schema(nullable = false)]
    name: Option<String>,
    /// The new size limit; 0 is none. A block volume only grows.
    #[schema(nullable = false)]
    size_mib: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub struct AttachVolume {
    pool: String,
    volume: String,
    /// Where a filesystem volume is mounted; the other kinds have none.
    #[schema(nullable = false)]
    path: Option<String>,
}

pub(super) const BAD_NAME: &str =
    "name: 1 to 63 letters, digits, '.', '_' or '-', with a letter or digit at both ends";
const NEEDS_SIZE: &str = "size_mib: a block volume needs a size";

pub(crate) fn body<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    // The rejection says which field it is.
    let Json(body) = body.map_err(|e| ApiError::bad_request(e.body_text()))?;
    Ok(body)
}

/// The size as Incus takes it; empty, which is no limit, for none or 0.
pub(super) fn size(mib: Option<u64>) -> Option<String> {
    mib.filter(|mib| *mib > 0).map(|mib| format!("{mib}MiB"))
}

/// Who uses the volume, as a sentence; `None` if no one does.
fn in_use(volume: &Value) -> Option<String> {
    let (_, profiles) = users(&volume["used_by"]);
    let instances = instance_users(&volume["used_by"])
        .into_iter()
        .map(|user| match user.project.as_str() {
            DEFAULT => user.name,
            project => format!("{project}/{}", user.name),
        })
        .collect();
    let named = |kind: &str, names: Vec<String>| {
        names
            .into_iter()
            .map(|name| format!("the {kind} `{name}`"))
            .collect::<Vec<_>>()
    };
    let users = [named("instance", instances), named("profile", profiles)].concat();
    (!users.is_empty()).then(|| format!("it is used by {}", users.join(" and ")))
}

/// Run one request to the host's Incus, which changes a volume or a bucket, as
/// `job`.
pub(super) fn request_job(
    state: &AppState,
    user: AuthUser,
    host: &str,
    job: NewJob,
    method: &'static str,
    path: String,
    body: Option<Value>,
) -> Accepted {
    let registry = state.registry.clone();
    let host_id = host.to_owned();
    target::spawn_host_job(state, &Caller::Person(user), job, async move {
        incus::call(&registry, &host_id, method, &path, body)
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    })
}

/// `POST /api/v1/hosts/{host}/volumes` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/volumes",
    operation_id = "createVolume",
    summary = "Create a volume",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = CreateVolume,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Path(host): Path<String>,
    request: Result<Json<CreateVolume>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = body(request)?;
    if req.pool.is_empty() {
        return Err(ApiError::bad_request("pool: not a pool name"));
    }
    if !valid_volume_name(&req.name) {
        return Err(ApiError::bad_request(BAD_NAME));
    }
    let size = size(req.size_mib);
    let content_type = match req.kind {
        NewVolumeKind::Filesystem => "filesystem",
        NewVolumeKind::Block if size.is_none() => return Err(ApiError::bad_request(NEEDS_SIZE)),
        NewVolumeKind::Block => "block",
    };
    target::check_host(&state, &host).await?;
    let config: Map<String, Value> = size
        .map(|size| ("size".to_owned(), size.into()))
        .into_iter()
        .collect();
    let new = json!({
        "name": req.name, "type": "custom", "content_type": content_type, "config": config,
    });
    let path = format!("{}/volumes/custom", pool_path(&req.pool));
    let job = NewJob::new("volume.create", &host).target(&req.name);
    Ok(request_job(
        &state,
        user,
        &host,
        job,
        "POST",
        path,
        Some(new),
    ))
}

/// The `PATCH` that gives `volume` the new size limit.
fn resize(volume: &Value, size_mib: u64) -> Result<Value, ApiError> {
    match volume["content_type"].as_str() {
        Some("iso") => {
            return Err(ApiError::bad_request(
                "size_mib: an ISO has the size of its file",
            ));
        }
        Some("block") => {
            if size_mib == 0 {
                return Err(ApiError::bad_request(NEEDS_SIZE));
            }
            let now = bytes(&volume["config"]["size"]);
            if now.is_some_and(|now| size_mib.saturating_mul(1 << 20) < now) {
                return Err(ApiError::bad_request(
                    "size_mib: a block volume can only grow",
                ));
            }
        }
        _ => {}
    }
    // Incus would clear a description that the request leaves out.
    Ok(json!({
        "description": volume["description"],
        "config": {"size": size(Some(size_mib)).unwrap_or_default()},
    }))
}

/// `PATCH /api/v1/hosts/{host}/pools/{pool}/volumes/{name}` → `202 {job_id}`.
/// Incus refuses to rename a volume that a running instance uses: the job then
/// fails with its message.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/pools/{pool}/volumes/{name}",
    operation_id = "updateVolume",
    summary = "Rename or resize a volume",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Volume name"),
        ProjectQuery,
    ),
    request_body = UpdateVolume,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body, or a size the volume can't get", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, or, for a size, no such volume", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, pool, name)): Path<(String, String, String)>,
    InProject(project): InProject,
    request: Result<Json<UpdateVolume>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = body(request)?;
    let path = project.path(&volume_path(&pool, &name));
    let (kind, method, new) = match (req.name, req.size_mib) {
        (Some(new), None) => {
            if !valid_volume_name(&new) {
                return Err(ApiError::bad_request(BAD_NAME));
            }
            target::check_host(&state, &host).await?;
            ("volume.rename", "POST", json!({"name": new}))
        }
        (None, Some(size_mib)) => {
            target::check_host(&state, &host).await?;
            let volume = incus::get(&state.registry, &host, &path)
                .await
                .map_err(missing("no such volume"))?;
            ("volume.resize", "PATCH", resize(&volume, size_mib)?)
        }
        _ => return Err(ApiError::bad_request("one of name and size_mib")),
    };
    let job = NewJob::new(kind, &host).target(&name).project(&project);
    let new = Some(new);
    Ok(request_job(&state, user, &host, job, method, path, new))
}

/// `DELETE /api/v1/hosts/{host}/pools/{pool}/volumes/{name}` → `202 {job_id}`.
/// Only a volume that no instance or profile has.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/pools/{pool}/volumes/{name}",
    operation_id = "deleteVolume",
    summary = "Delete a volume that nothing uses",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Volume name"),
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or volume", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or the volume is in use (`conflict`, naming the user)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, pool, name)): Path<(String, String, String)>,
    InProject(project): InProject,
) -> Result<Accepted, ApiError> {
    target::check_host(&state, &host).await?;
    let path = project.path(&volume_path(&pool, &name));
    let volume = incus::get(&state.registry, &host, &path)
        .await
        .map_err(missing("no such volume"))?;
    if let Some(why) = in_use(&volume) {
        return Err(ApiError::conflict(why));
    }
    let registry = state.registry.clone();
    let job = NewJob::new("volume.delete", &host)
        .target(&name)
        .project(&project);
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        // Again right before: it may have been taken meanwhile.
        let volume = incus::get(&registry, &host, &path)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(why) = in_use(&volume) {
            return Err(why);
        }
        incus::call(&registry, &host, "DELETE", &path, None)
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    }))
}

/// Why `instance` can't get `volume` at `path`.
fn refusal(instance: &Value, volume: &Value, path: Option<&str>) -> Option<String> {
    let kind = volume["content_type"].as_str().unwrap_or_default();
    match (kind, path) {
        ("filesystem", None) => return Some("path: a filesystem volume needs one".into()),
        ("filesystem", Some(_)) => return None,
        (_, Some(_)) => return Some("path: only a filesystem volume has one".into()),
        _ => {}
    }
    if instance["type"] != "virtual-machine" {
        return Some("only a VM can have this volume".into());
    }
    // A block volume is one disk: two machines writing to it would break it.
    (kind == "block").then(|| in_use(volume)).flatten()
}

/// The lowest `vol-<n>` that no device of the instance has, its profiles'
/// included: a device of the same name would take its place.
fn free_device(instance: &Value) -> String {
    let taken = |name: &str| {
        ["devices", "expanded_devices"]
            .iter()
            .any(|devices| instance[devices].get(name).is_some())
    };
    let mut n = 0;
    loop {
        let name = format!("vol-{n}");
        if !taken(&name) {
            return name;
        }
        n += 1;
    }
}

/// The instance and the volume, read now.
async fn pair(
    registry: &Registry,
    host: &str,
    instance: &str,
    volume: &str,
) -> Result<(Value, Value), ApiError> {
    let instance = incus::get(registry, host, instance).await?;
    let volume = incus::get(registry, host, volume)
        .await
        .map_err(missing("no such volume"))?;
    Ok((instance, volume))
}

/// `POST /api/v1/hosts/{host}/instances/{name}/volumes` → `202 {job_id}`: the
/// volume becomes a disk device `vol-<n>`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/volumes",
    operation_id = "attachVolume",
    summary = "Attach a volume to an instance",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = AttachVolume,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or body, or this instance can't have this volume", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance or volume", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn attach(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<AttachVolume>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = body(request)?;
    if req.pool.is_empty() || req.volume.is_empty() {
        return Err(ApiError::bad_request("pool and volume: a name each"));
    }
    if req.path.as_deref().is_some_and(|path| !mount_path(path)) {
        return Err(ApiError::bad_request(
            "path: not an absolute path below '/' without '..'",
        ));
    }
    target::check(&state, &host, &project, &name).await?;
    let instance_path = project.path(&format!("/1.0/instances/{name}"));
    let source = project.path(&volume_path(&req.pool, &req.volume));
    let (instance, volume) = pair(&state.registry, &host, &instance_path, &source).await?;
    if let Some(why) = refusal(&instance, &volume, req.path.as_deref()) {
        return Err(ApiError::bad_request(why));
    }
    let registry = state.registry.clone();
    let turn = state.locks.attaching(&host);
    let host_id = host.clone();
    let job = async move {
        let _turn = turn.lock().await;
        // Read again, now that no other attach can change the answer.
        let (instance, volume) = pair(&registry, &host_id, &instance_path, &source)
            .await
            .map_err(|e| e.message.into_owned())?;
        if let Some(why) = refusal(&instance, &volume, req.path.as_deref()) {
            return Err(why);
        }
        let mut device = json!({"type": "disk", "pool": req.pool, "source": req.volume});
        if let Some(path) = req.path {
            device["path"] = path.into();
        }
        // Windows without the virtio driver reads an ISO on USB only.
        if volume["content_type"] == "iso" && is_windows(&instance) {
            device["io.bus"] = "usb".into();
        }
        let devices = json!({"devices": {free_device(&instance): device}});
        incus::call(&registry, &host_id, "PATCH", &instance_path, Some(devices))
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    };
    let new = NewJob::new("volume.attach", &host);
    target::spawn_write(
        &state,
        &Caller::Person(user),
        new,
        &host,
        &project,
        &name,
        job,
    )
}

/// What the VM's `image.os` says, its own or a profile's.
fn is_windows(instance: &Value) -> bool {
    let os = instance["expanded_config"]["image.os"].as_str();
    os.is_some_and(|os| os.to_ascii_lowercase().starts_with("windows"))
}

/// Whether the device is a custom volume of a pool, not a root disk, a host
/// path or something else.
fn is_volume(device: &Value) -> bool {
    let has = |key: &str| device[key].as_str().is_some_and(|v| !v.is_empty());
    device["type"] == "disk" && has("pool") && has("source") && device["path"] != "/"
}

/// The profile the instance has each of `devices` from: the last one that has
/// it wins. None of them may be the instance's own. Profiles are read one by
/// one, only until all are found.
pub(crate) async fn profiles_of(
    registry: &Registry,
    host: &str,
    project: &Project,
    instance: &Value,
    mut devices: Vec<String>,
) -> Result<HashMap<String, String>, ApiError> {
    let mut from = HashMap::new();
    let profiles = instance["profiles"].as_array().into_iter().flatten();
    for profile in profiles.rev().filter_map(Value::as_str) {
        if devices.is_empty() {
            break;
        }
        let path = project.path(&format!("/1.0/profiles/{}", segment(profile)));
        let record = incus::get(registry, host, &path)
            .await
            .map_err(missing("no such profile"))?;
        devices.retain(|device| {
            let has = record["devices"].get(device).is_some();
            if has {
                from.insert(device.clone(), profile.to_owned());
            }
            !has
        });
    }
    Ok(from)
}

/// Take the volume device `device` out of the instance `name`, as a job. The
/// whole instance is written back, for the version that was read: a change in
/// between is refused, not lost.
pub(crate) async fn detach(
    state: &AppState,
    caller: &Caller,
    host: &str,
    project: &Project,
    name: &str,
    device: &str,
) -> Result<Accepted, ApiError> {
    target::check(state, host, project, name).await?;
    let path = project.path(&format!("/1.0/instances/{name}"));
    let read = incus::get_tagged(&state.registry, host, &path).await?;
    let instance = read.value;
    let found = instance["expanded_devices"]
        .get(device)
        .ok_or_else(|| ApiError::not_found("no such device"))?;
    if !is_volume(found) {
        return Err(ApiError::bad_request("this device isn't a volume"));
    }
    if instance["devices"].get(device).is_none() {
        let asked = vec![device.to_owned()];
        let mut from = profiles_of(&state.registry, host, project, &instance, asked).await?;
        return Err(ApiError::bad_request(match from.remove(device) {
            Some(profile) => format!("it comes from the profile `{profile}`"),
            None => "it comes from a profile".into(),
        }));
    }
    let mut put: Map<String, Value> = [
        "architecture",
        "config",
        "description",
        "devices",
        "ephemeral",
        "profiles",
        "stateful",
    ]
    .into_iter()
    .map(|key| (key.to_owned(), instance[key].clone()))
    .collect();
    if let Some(devices) = put.get_mut("devices").and_then(Value::as_object_mut) {
        devices.remove(device);
    }
    let registry = state.registry.clone();
    let host_id = host.to_owned();
    let job = async move {
        incus::put_tagged(&registry, &host_id, &path, put.into(), &read.etag)
            .await
            .map_err(|e| match e.http {
                Some(412) => "it was changed meanwhile; try again".into(),
                _ => e.to_string(),
            })
    };
    let new = NewJob::new("volume.detach", host);
    target::spawn_write(state, caller, new, host, project, name, job)
}

/// `DELETE /api/v1/hosts/{host}/instances/{name}/volumes/{device}` →
/// `202 {job_id}`.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/instances/{name}/volumes/{device}",
    operation_id = "detachVolume",
    summary = "Detach a volume from an instance",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ("device" = String, Path, description = "Device name"),
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name, not a volume, or a device of a profile", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance or device", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or an update or rollback of the instance is running (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn detach_volume(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name, device)): Path<(String, String, String)>,
    InProject(project): InProject,
) -> Result<Accepted, ApiError> {
    let caller = Caller::Person(user);
    detach(&state, &caller, &host, &project, &name, &device).await
}
