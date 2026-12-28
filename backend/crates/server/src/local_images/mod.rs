//! `/api/v1/hosts/{host}/local-images`: the images a host keeps, read live, and
//! their names and deletion, each as a job. `/images` is the public image
//! server's list. They are for people.

use std::collections::BTreeSet;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::ImageType;
use crate::incus::{self, segment};
use crate::instances::detail::unix_seconds;
use crate::instances::edit::api::CHANGED;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::projects::{InProject, Project, ProjectQuery};
use crate::storage::{self, missing};

type Accepted = (StatusCode, Json<ActionResponse>);

/// The records of every project.
const ALL: &str = "/1.0/images?recursion=1&all-projects=true";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hosts/{host}/local-images", get(list))
        .route(
            "/api/v1/hosts/{host}/local-images/{fingerprint}",
            patch(update).delete(remove),
        )
}

/// An image that a host keeps.
#[derive(Serialize, ToSchema)]
pub struct LocalImage {
    pub fingerprint: String,
    /// The project it is in. Projects without images of their own use those of
    /// `default`.
    pub project: String,
    /// Its names, sorted; a cached one may have none.
    pub aliases: Vec<String>,
    pub description: String,
    pub kind: ImageType,
    /// An app image from an OCI registry.
    pub oci: bool,
    pub architecture: String,
    /// In bytes.
    pub size: u64,
    /// Unix seconds; null if the image doesn't say.
    #[schema(required = true)]
    pub created_at: Option<i64>,
    /// Downloaded for an instance, not added by a person.
    pub cached: bool,
    /// It says that it has cloud-init.
    pub cloud_init: bool,
}

fn aliases(record: &Value) -> BTreeSet<String> {
    let all = record["aliases"].as_array().into_iter().flatten();
    all.filter_map(|alias| alias["name"].as_str().map(str::to_owned))
        .collect()
}

fn local_image(record: &Value) -> Option<LocalImage> {
    let property = |key: &str| record["properties"][key].as_str().unwrap_or_default();
    Some(LocalImage {
        fingerprint: record["fingerprint"].as_str()?.to_owned(),
        project: Project::of(record).name().to_owned(),
        aliases: aliases(record).into_iter().collect(),
        description: property("description").to_owned(),
        kind: match record["type"].as_str() {
            Some("virtual-machine") => ImageType::Vm,
            _ => ImageType::Container,
        },
        oci: property("type") == "oci",
        architecture: record["architecture"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        size: record["size"].as_u64().unwrap_or_default(),
        created_at: unix_seconds(&record["created_at"]),
        cached: record["cached"] == true,
        cloud_init: property("variant").contains("cloud"),
    })
}

/// Incus's path of the alias `name`: it takes all after `aliases/` as the name,
/// `/` and all. `None` if a part between slashes is empty, `.` or `..`, as such
/// a path would ask for something else and the agent passes none of them on.
fn alias_path(name: &str) -> Option<String> {
    let parts: Option<Vec<String>> = name
        .split('/')
        .map(|part| (!matches!(part, "" | "." | "..")).then(|| segment(part)))
        .collect();
    Some(format!("/1.0/images/aliases/{}", parts?.join("/")))
}

/// A name that the hub gives an image. One that is there may be another.
fn valid_new_alias(name: &str) -> bool {
    name.len() <= 63
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/'))
        && alias_path(name).is_some()
}

/// [`Project::path`] of an image, on a host that is online and can tell the
/// project.
async fn checked_path(
    state: &AppState,
    host: &str,
    project: &Project,
    fingerprint: &str,
) -> Result<String, ApiError> {
    let hex = fingerprint.chars().all(|c| c.is_ascii_hexdigit());
    if !(12..=64).contains(&fingerprint.len()) || !hex {
        return Err(ApiError::bad_request("fingerprint: 12 to 64 hex digits"));
    }
    target::check_host(state, host).await?;
    target::check_project(state, host, project)?;
    Ok(project.path(&format!("/1.0/images/{fingerprint}")))
}

/// `GET /api/v1/hosts/{host}/local-images` → `[LocalImage]`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/local-images",
    operation_id = "listLocalImages",
    summary = "The images a host keeps",
    tag = "images",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "Of every project, newest first", body = Vec<LocalImage>),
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
) -> Result<Json<Vec<LocalImage>>, ApiError> {
    target::check_host(&state, &host).await?;
    let records = incus::get(&state.registry, &host, ALL).await?;
    let records = records.as_array().into_iter().flatten();
    let mut all: Vec<LocalImage> = records.filter_map(local_image).collect();
    // One without a time goes last; Incus lists them in no order.
    all.sort_by(|a, b| {
        (b.created_at.cmp(&a.created_at))
            .then_with(|| (&a.project, &a.fingerprint).cmp(&(&b.project, &b.fingerprint)))
    });
    Ok(Json(all))
}

/// `PATCH .../local-images/{fingerprint}`: what its names and description are
/// to be.
#[derive(Deserialize, ToSchema)]
pub struct UpdateLocalImage {
    /// All its names. A new one is 1 to 63 letters, digits, `-`, `_`, `.`, `:`
    /// or `/`, not starting with `/` or `-`, with no empty, `.` or `..` part
    /// between slashes. One that it has may be anything, but one with such a
    /// part can only be kept.
    aliases: Vec<String>,
    /// Empty takes the description away.
    description: String,
}

/// What Incus is to get for `record` to have `description`; `None` if it has.
fn described(record: &Value, description: &str) -> Option<Value> {
    let mut properties = record["properties"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let now = properties.get("description").and_then(Value::as_str);
    if now.unwrap_or_default() == description {
        return None;
    }
    if description.is_empty() {
        properties.remove("description");
    } else {
        properties.insert("description".into(), description.into());
    }
    // A `PUT` replaces all of these. Without `profiles` Incus would give the
    // image `default`.
    let mut put = Map::new();
    for field in ["public", "auto_update", "expires_at"] {
        if let Some(value) = record.get(field) {
            put.insert(field.into(), value.clone());
        }
    }
    let profiles = record["profiles"].as_array().cloned().unwrap_or_default();
    put.insert("profiles".into(), profiles.into());
    put.insert("properties".into(), properties.into());
    Some(put.into())
}

/// A new description and names for an image.
struct Change {
    project: Project,
    path: String,
    fingerprint: String,
    add: Vec<String>,
    /// The paths of the names that go.
    remove: Vec<String>,
    put: Option<Value>,
    etag: String,
}

impl Change {
    /// The names are added first and removed last, so that nothing is taken
    /// away unless all the rest went well.
    async fn apply(self, registry: &Registry, host: &str) -> Result<(), String> {
        let names = self.project.path("/1.0/images/aliases");
        for name in &self.add {
            let body = json!({"name": name, "target": self.fingerprint});
            incus::call(registry, host, "POST", &names, Some(body))
                .await
                .map_err(|e| e.message)?;
        }
        if let Some(put) = self.put {
            incus::put_tagged(registry, host, &self.path, put, &self.etag)
                .await
                .map_err(|e| match e.http {
                    Some(412) => CHANGED.to_owned(),
                    _ => e.message,
                })?;
        }
        for path in &self.remove {
            incus::call(registry, host, "DELETE", path, None)
                .await
                .map_err(|e| e.message)?;
        }
        Ok(())
    }
}

/// `PATCH /api/v1/hosts/{host}/local-images/{fingerprint}` → `202 {job_id}`.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/local-images/{fingerprint}",
    operation_id = "updateLocalImage",
    summary = "Change the names and description of an image",
    tag = "images",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("fingerprint" = String, Path, description = "Of the image: 12 to 64 hex digits"),
        ProjectQuery,
    ),
    request_body = UpdateLocalImage,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad fingerprint, project or body, or a name to remove that has an empty, `.` or `..` part between slashes; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or image", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, fingerprint)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<UpdateLocalImage>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = storage::volumes::body(request)?;
    let path = checked_path(&state, &host, &project, &fingerprint).await?;
    let read = incus::get_tagged(&state.registry, &host, &path)
        .await
        .map_err(missing("no such image"))?;
    let record = read.value;

    let now = aliases(&record);
    let wanted: BTreeSet<String> = req.aliases.into_iter().collect();
    let add: Vec<String> = wanted.difference(&now).cloned().collect();
    if !add.iter().all(|name| valid_new_alias(name)) {
        return Err(ApiError::bad_request(
            "aliases: 1 to 63 letters, digits, '-', '_', '.', ':' or '/', not starting with \
             '/' or '-', with no empty, '.' or '..' part between slashes",
        ));
    }
    // Before the job, so that nothing is half saved.
    let remove = now
        .difference(&wanted)
        .map(|name| match alias_path(name) {
            Some(path) => Ok(project.path(&path)),
            None => Err(ApiError::bad_request(format!(
                "aliases: '{name}' can't be removed here, as it has an empty, '.' or '..' part \
                 between slashes"
            ))),
        })
        .collect::<Result<_, _>>()?;
    let change = Change {
        add,
        remove,
        put: described(&record, &req.description),
        etag: read.etag,
        // Incus takes the start of a fingerprint, but not two images of it.
        fingerprint: record["fingerprint"]
            .as_str()
            .unwrap_or(&fingerprint)
            .to_owned(),
        project: project.clone(),
        path,
    };

    let job = NewJob::new("image.update", &host)
        .target(&fingerprint)
        .project(&project);
    let registry = state.registry.clone();
    let write = async move { change.apply(&registry, &host).await };
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, write))
}

/// `DELETE /api/v1/hosts/{host}/local-images/{fingerprint}` → `202 {job_id}`.
/// Instances made from it keep running.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/local-images/{fingerprint}",
    operation_id = "deleteLocalImage",
    summary = "Delete an image",
    tag = "images",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("fingerprint" = String, Path, description = "Of the image: 12 to 64 hex digits"),
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad fingerprint or project", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or image", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old for the project (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, fingerprint)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<Accepted, ApiError> {
    let path = checked_path(&state, &host, &project, &fingerprint).await?;
    incus::get(&state.registry, &host, &path)
        .await
        .map_err(missing("no such image"))?;

    let job = NewJob::new("image.delete", &host)
        .target(&fingerprint)
        .project(&project);
    let registry = state.registry.clone();
    let write = async move {
        incus::call(&registry, &host, "DELETE", &path, None)
            .await
            .map(drop)
            .map_err(|e| e.message)
    };
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, write))
}
