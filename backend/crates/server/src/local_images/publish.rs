//! Publishing an instance, or one of its snapshots, as an image of its host.

use std::time::Duration;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout_at};
use utoipa::ToSchema;

use super::check_new_alias;
use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, IncusError, segment};
use crate::instances::snapshots::valid_existing_name;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::networks::is_true;
use crate::oci::steps::is_lost;
use crate::projects::{InProject, Project, ProjectQuery, project_path};
use crate::storage::{self, missing};

const RUNNING: &str = "stop it first, or pick a snapshot";

/// Between two looks at an operation while its host can't be reached.
const LOST_PAUSE: Duration = Duration::from_secs(1);

/// Incus makes the image first and names it after: a job that fails with one of
/// these leaves the image.
const AFTER_THE_IMAGE: [&str; 4] = [
    "Alias already exists",
    "Add new image alias",
    // And "Fetch image alias".
    "Fetch image",
    "Failed syncing image",
];

#[derive(Deserialize, ToSchema)]
pub struct PublishImage {
    /// The image's name: 1 to 63 letters, digits, `-`, `_`, `.`, `:` or `/`,
    /// starting and ending with a letter or digit, with no empty, `.` or `..`
    /// part between slashes.
    alias: String,
    /// Empty gives it none.
    description: String,
    /// The snapshot to publish. Left out, the instance as it is, which has to
    /// be stopped.
    #[serde(default)]
    #[schema(nullable = false)]
    snapshot: Option<String>,
}

/// Whose images those of `project` are: its own, or those of `default`.
async fn images_of(
    registry: &Registry,
    host: &str,
    project: &Project,
) -> Result<Project, ApiError> {
    if project.is_default() {
        return Ok(Project::default());
    }
    let record = incus::get(registry, host, &project_path(project.name()))
        .await
        .map_err(missing("no such project"))?;
    let own = record["config"]["features.images"].as_str();
    Ok(match is_true(own) {
        true => project.clone(),
        false => Project::default(),
    })
}

/// `409 conflict` if an image has the name `alias` where one published or
/// uploaded in `project` lands. Incus would only say so once it has made the image.
pub(super) async fn check_free(
    registry: &Registry,
    host: &str,
    project: &Project,
    alias: &str,
) -> Result<(), ApiError> {
    let images = images_of(registry, host, project).await?;
    let path = images.path("/1.0/images/aliases?recursion=1");
    let names = incus::get(registry, host, &path).await?;
    let mut names = names.as_array().into_iter().flatten();
    if names.any(|name| name["name"] == alias) {
        return Err(ApiError::conflict(format!(
            "there is already an image named '{alias}' in the project {}",
            images.name()
        )));
    }
    Ok(())
}

/// What the job says when publishing, or an upload, stops. `started`: Incus had taken it on,
/// and this is about its operation.
pub(super) fn failed(e: &IncusError, started: bool) -> String {
    let why = &e.message;
    if started && AFTER_THE_IMAGE.iter().any(|text| why.starts_with(text)) {
        return format!("{why} (the image may exist without its name)");
    }
    // An error reply to a look at the operation, or giving up on it, doesn't
    // say how it ended.
    if is_lost(e) || (started && (e.http.is_some() || why == incus::GAVE_UP)) {
        return format!("{why} (the image may exist)");
    }
    why.clone()
}

/// [`incus::wait`], but a lost link is waited out, within the same hour or so:
/// Incus goes on reading the disk, so the job must not end and let go of the
/// instance.
async fn follow(registry: &Registry, host: &str, operation: &str) -> Result<(), IncusError> {
    let deadline = Instant::now() + incus::FOLLOWS_FOR;
    loop {
        let waited = timeout_at(deadline, incus::wait(registry, host, operation)).await;
        match waited.unwrap_or_else(|_| Err(IncusError::incus(incus::GAVE_UP))) {
            Err(e) if is_lost(&e) && Instant::now() < deadline => sleep(LOST_PAUSE).await,
            result => return result,
        }
    }
}

/// The `image.publish` job.
async fn run(registry: &Registry, host: &str, path: &str, body: Value) -> Result<(), String> {
    let reply = incus::send(registry, host, "POST", path, Some(body))
        .await
        .map_err(|e| failed(&e, false))?;
    match reply {
        Value::String(operation) => follow(registry, host, &operation)
            .await
            .map_err(|e| failed(&e, true)),
        _ => Ok(()),
    }
}

/// `POST .../instances/{name}/publish` → `202 {job_id}`. Without a snapshot
/// the instance is held from every other write until the job ends: Incus only
/// looks once whether it runs, and would let it start while it is read.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/publish",
    operation_id = "publishImage",
    summary = "Publish an instance or a snapshot as an image",
    tag = "images",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = PublishImage,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name, project or body; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance or snapshot", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`) or its agent is too old for the project (`agent_too_old`); the instance isn't stopped and no snapshot is named, the image name is taken, an update or rollback of the instance is running or it is being published, or, without a snapshot, another write on it is running (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn publish(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<PublishImage>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let req = storage::volumes::body(request)?;
    check_new_alias("alias", &req.alias)?;
    let snapshot = req.snapshot.as_deref();
    if snapshot.is_some_and(|snapshot| !valid_existing_name(snapshot)) {
        return Err(ApiError::BAD_SNAPSHOT_NAME);
    }
    target::check(&state, &host, &project, &name).await?;
    // Before the instance is read, so that it is still what was read when the
    // job starts. A snapshot doesn't change.
    let key = project.key(&name);
    let guard = match snapshot {
        Some(_) => state.locks.write(&host, &key)?,
        None => state.locks.publish(&host, &key)?,
    };

    let registry = &state.registry;
    let instance = format!("/1.0/instances/{name}");
    let source = match snapshot {
        Some(snapshot) => {
            let path = format!("{instance}/snapshots/{}", segment(snapshot));
            incus::get(registry, &host, &project.path(&path))
                .await
                .map_err(missing("no such snapshot"))?;
            json!({"type": "snapshot", "name": format!("{name}/{snapshot}")})
        }
        None => {
            let record = incus::get(registry, &host, &project.path(&instance))
                .await
                .map_err(missing("no such instance"))?;
            if record["status"] != "Stopped" {
                return Err(ApiError::conflict(RUNNING));
            }
            json!({"type": "instance", "name": name})
        }
    };
    check_free(registry, &host, &project, &req.alias).await?;

    let body = json!({
        "source": source,
        "aliases": [{"name": req.alias}],
        "properties": {"description": req.description},
    });
    let path = project.path("/1.0/images");
    let job = NewJob::new("image.publish", &host)
        .target(&name)
        .project(&project);
    let registry = state.registry.clone();
    let write = async move {
        let _guard = guard;
        run(&registry, &host, &path, body).await
    };
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, write))
}
