//! `/api/v1/hosts/{host}/profiles`: the profiles of a host, read live. They are
//! for people: a profile can hold passwords and reach the host.

pub mod write;

use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::IntoResponse;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, segment};
use crate::instances::edit::api::{Editable, editable_of};
use crate::instances::snapshots::valid_existing_name;
use crate::instances::target;
use crate::projects::{DEFAULT, InProject, Project, ProjectQuery};
use crate::storage::{instance_users, missing};

/// The records of every project.
const ALL: &str = "/1.0/profiles?recursion=1&all-projects=true";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/hosts/{host}/profiles",
            get(list).post(write::create_profile),
        )
        .route(
            "/api/v1/hosts/{host}/profiles/{profile}",
            get(show).delete(write::delete_profile),
        )
        .route(
            "/api/v1/hosts/{host}/profiles/{profile}/copy",
            post(write::copy_profile),
        )
        .route(
            "/api/v1/hosts/{host}/profiles/{profile}/rename",
            post(write::rename_profile),
        )
        .route(
            "/api/v1/hosts/{host}/profiles/{profile}/settings",
            patch(write::update_profile_settings),
        )
        .route(
            "/api/v1/hosts/{host}/profiles/{profile}/devices/{device}",
            put(write::set_profile_device).delete(write::remove_profile_device),
        )
        .route(
            "/api/v1/hosts/{host}/profiles/{profile}/yaml",
            get(write::get_profile_yaml).put(write::set_profile_yaml),
        )
}

/// An instance that has the profile.
#[derive(Serialize, ToSchema)]
pub struct ProfileUser {
    pub project: String,
    pub name: String,
}

#[derive(Serialize, ToSchema)]
pub struct ProfileSummary {
    pub name: String,
    /// The project it is in. Projects without profiles of their own use those
    /// of `default`.
    pub project: String,
    pub description: String,
    /// The names of its devices.
    pub devices: Vec<String>,
    /// The instances of every project that have it, `default`'s first.
    pub used_by: Vec<ProfileUser>,
}

/// One profile. It can hold passwords.
#[derive(Serialize, ToSchema)]
pub struct ProfileDetail {
    /// As for an instance, with `kind` `profile`: it doesn't run, has no
    /// profiles and inherits nothing.
    pub editable: Editable,
    /// The instances of every project that have it, `default`'s first.
    pub used_by: Vec<ProfileUser>,
    /// A digest of `used_by`, which a save gives back to say that these were
    /// seen.
    pub used_by_digest: String,
}

/// The `used_by_digest` of the profile `record`.
fn users_digest(record: &Value) -> String {
    // Sorted, so it doesn't follow the order in which Incus lists them.
    let users = instance_users(&record["used_by"]);
    let names: Vec<Value> = users
        .iter()
        .map(|user| json!([user.project, user.name]))
        .collect();
    hex::encode(Sha256::digest(Value::from(names).to_string()))
}

fn users(record: &Value) -> Vec<ProfileUser> {
    instance_users(&record["used_by"])
        .into_iter()
        .map(|user| ProfileUser {
            project: user.project,
            name: user.name,
        })
        .collect()
}

fn summary(record: &Value) -> Option<ProfileSummary> {
    let devices = record["devices"].as_object().into_iter().flatten();
    let mut devices: Vec<String> = devices.map(|(name, _)| name.clone()).collect();
    devices.sort();
    Some(ProfileSummary {
        name: record["name"].as_str()?.to_owned(),
        project: Project::of(record).name().to_owned(),
        description: record["description"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        devices,
        used_by: users(record),
    })
}

/// Incus's path of a profile that is there. Its name may be one the hub
/// wouldn't make, but not one that changes what is asked for, such as `..`.
fn profile_path(project: &Project, name: &str) -> Result<String, ApiError> {
    if !valid_existing_name(name) {
        return Err(ApiError::bad_request("profile: not the name of a profile"));
    }
    Ok(project.path(&format!("/1.0/profiles/{}", segment(name))))
}

/// [`profile_path`] on a host that is online and can tell the project.
async fn checked_path(
    state: &AppState,
    host: &str,
    project: &Project,
    name: &str,
) -> Result<String, ApiError> {
    let path = profile_path(project, name)?;
    target::check_host(state, host).await?;
    target::check_project(state, host, project)?;
    Ok(path)
}

/// `GET /api/v1/hosts/{host}/profiles` → `[ProfileSummary]`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/profiles",
    operation_id = "listProfiles",
    summary = "The profiles of a host",
    tag = "profiles",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "Of every project: `default`'s first, then by project and name", body = Vec<ProfileSummary>),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API keys may not use it (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(host): Path<String>,
) -> Result<Json<Vec<ProfileSummary>>, ApiError> {
    target::check_host(&state, &host).await?;
    let records = incus::get(&state.registry, &host, ALL).await?;
    let records = records.as_array().into_iter().flatten();
    let mut all: Vec<ProfileSummary> = records.filter_map(summary).collect();
    all.sort_by(|a, b| {
        let key = |p: &ProfileSummary| (p.project != DEFAULT, p.project.clone(), p.name.clone());
        key(a).cmp(&key(b))
    });
    Ok(Json(all))
}

/// `GET /api/v1/hosts/{host}/profiles/{profile}` → [`ProfileDetail`], read live.
/// Not cached by browsers: the config can hold passwords.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/profiles/{profile}",
    operation_id = "getProfile",
    summary = "Show a profile and what uses it",
    tag = "profiles",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("profile" = String, Path, description = "Profile name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "What can be edited, and the instances that have it", body = ProfileDetail),
        (status = 400, description = "Bad profile or project name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API keys may not use it (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host or profile", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn show(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<impl IntoResponse, ApiError> {
    let path = checked_path(&state, &host, &project, &name).await?;
    // With its ETag, as a save needs one: an agent that gives none can't edit.
    let read = incus::get_tagged(&state.registry, &host, &path)
        .await
        .map_err(missing("no such profile"))?;
    let record = read.value;
    let detail = ProfileDetail {
        editable: editable_of(&state.registry, &host, &record, "profile", Vec::new()).await,
        used_by: users(&record),
        used_by_digest: users_digest(&record),
    };
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(detail),
    ))
}
