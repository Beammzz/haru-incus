//! `/api/v1/hosts/{host}/projects`: the Incus projects of a host, read live,
//! and their writes, each a job. What a write may not do is checked before the
//! `202`.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use axum::{Json, Router};
use futures_util::future::try_join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use super::{DEFAULT, Project, limits, project_path};
use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, IncusError, segment};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::storage;

type Accepted = (StatusCode, Json<ActionResponse>);

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hosts/{host}/projects", get(list).post(create))
        .route(
            "/api/v1/hosts/{host}/projects/{project}",
            patch(update).delete(remove),
        )
}

/// What a separate project has for itself. Never networks: Incus needs OVN for
/// that.
const FEATURES: [&str; 4] = [
    "features.images",
    "features.profiles",
    "features.storage.buckets",
    "features.storage.volumes",
];

#[derive(Debug, Serialize, ToSchema)]
pub struct ProjectInfo {
    pub name: String,
    pub description: String,
    /// Whether it has profiles, images, volumes or buckets of its own. Never for
    /// `default`, whose the others use.
    pub separate: bool,
    /// How many instances are in it, kept versions too.
    pub instances: u32,
    /// How many other things are in it, which keep it from being deleted.
    pub others: u32,
    /// Bytes.
    pub memory: Budget,
    /// CPUs.
    pub cpus: Budget,
    /// Bytes.
    pub disk: Budget,
}

/// What Incus lets the instances of a project be given.
#[derive(Debug, PartialEq, Serialize, ToSchema)]
pub struct Budget {
    /// The most that can be given out; null is no limit.
    #[schema(required = true)]
    pub limit: Option<u64>,
    /// The sum of the limits that its instances have, stopped ones too: not what
    /// they use. One without a limit isn't in it.
    pub given: u64,
}

fn budget(resource: &Value) -> Budget {
    // `Limit` and `Usage` in the 7.0.2 release, in lower case in later builds of it.
    let of = |lower: &str, upper: &str| resource[lower].as_u64().or(resource[upper].as_u64());
    Budget {
        // -1 is none.
        limit: of("limit", "Limit"),
        given: of("usage", "Usage").unwrap_or(0),
    }
}

/// What is in a project.
struct Contents {
    instances: Vec<String>,
    /// The fingerprints of images that Incus only cached: it makes them again.
    cached: Vec<String>,
    /// Incus's URLs of what else there is.
    others: Vec<String>,
}

/// What is in the project of `record`, but for its own `default` profile, which
/// comes and goes with it.
async fn contents(registry: &Registry, host: &str, record: &Value) -> Result<Contents, IncusError> {
    const IMAGES: &str = "/1.0/images/";
    let project = Project::of(&json!({"project": record["name"]}));
    let (instances, _) = storage::users(&record["used_by"]);
    let mut others: Vec<String> = record["used_by"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|url| url.as_str()?.split('?').next())
        .filter(|path| !path.starts_with("/1.0/instances/") && *path != "/1.0/profiles/default")
        .map(str::to_owned)
        .collect();
    let mut cached = Vec::new();
    if others.iter().any(|path| path.starts_with(IMAGES)) {
        let path = project.path("/1.0/images?recursion=1");
        let images = incus::get(registry, host, &path).await?;
        cached = images
            .as_array()
            .into_iter()
            .flatten()
            .filter(|image| image["cached"] == true)
            .filter_map(|image| Some(image["fingerprint"].as_str()?.to_owned()))
            .collect();
        others.retain(|path| {
            let image = path.strip_prefix(IMAGES);
            !image.is_some_and(|image| cached.iter().any(|cached| cached == image))
        });
    }
    Ok(Contents {
        instances,
        cached,
        others,
    })
}

async fn info(registry: &Registry, host: &str, record: Value) -> Result<ProjectInfo, IncusError> {
    let text = |key: &str| record[key].as_str().unwrap_or_default().to_owned();
    let name = text("name");
    let path = format!("{}/state", project_path(&name));
    let (contents, state) = tokio::try_join!(
        contents(registry, host, &record),
        incus::get(registry, host, &path)
    )?;
    let resources = &state["resources"];
    let own = |feature: &&str| record["config"][*feature] == "true";
    let mut memory = budget(&resources["memory"]);
    memory.limit = memory.limit.map(limits::as_asked);
    let count = |all: &[String]| u32::try_from(all.len()).unwrap_or(u32::MAX);
    Ok(ProjectInfo {
        separate: name != DEFAULT && FEATURES.iter().any(own),
        name,
        description: text("description"),
        instances: count(&contents.instances),
        others: count(&contents.others),
        memory,
        cpus: budget(&resources["cpu"]),
        disk: budget(&resources["disk"]),
    })
}

/// `GET /api/v1/hosts/{host}/projects` → `[ProjectInfo]`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/projects",
    operation_id = "listProjects",
    summary = "The Incus projects of a host",
    tag = "projects",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "`default`, then the others by name", body = Vec<ProjectInfo>),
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
) -> Result<Json<Vec<ProjectInfo>>, ApiError> {
    target::check_host(&state, &host).await?;
    let records = incus::get(&state.registry, &host, "/1.0/projects?recursion=1").await?;
    let records = records.as_array().cloned().unwrap_or_default();
    let infos = records.into_iter().map(|r| info(&state.registry, &host, r));
    let mut all = try_join_all(infos).await?;
    all.sort_by(|a, b| (a.name != DEFAULT, &a.name).cmp(&(b.name != DEFAULT, &b.name)));
    Ok(Json(all))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateProject {
    /// 1 to 40 letters, digits, `.` or `-`, with a letter or digit at both ends.
    name: String,
    #[schema(nullable = false)]
    description: Option<String>,
    /// Give it its own profiles, images, volumes and buckets, with a copy of the
    /// `default` profile. Else it uses those of `default`.
    separate: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateProject {
    description: String,
}

/// A name for a new project. Incus would take more.
fn valid_new_name(name: &str) -> bool {
    let ends = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    name.len() <= 40
        && ends(name.chars().next())
        && ends(name.chars().last())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

/// The project as Incus has it. `404` if there is none.
pub(crate) async fn read(registry: &Registry, host: &str, name: &str) -> Result<Value, ApiError> {
    if Project::named(name).is_none() {
        return Err(ApiError::not_found("no such project"));
    }
    incus::get(registry, host, &project_path(name))
        .await
        .map_err(storage::missing("no such project"))
}

/// Give the new project `name` the `default` profile of `default`: an empty one
/// has neither a disk nor a network.
async fn copy_profile(registry: &Registry, host: &str, name: &str) -> Result<(), IncusError> {
    const PROFILE: &str = "/1.0/profiles/default";
    let profile = incus::get(registry, host, PROFILE).await?;
    let copy = json!({
        "description": profile["description"],
        "config": profile["config"],
        "devices": profile["devices"],
    });
    let path = Project(name.to_owned()).path(PROFILE);
    incus::call(registry, host, "PUT", &path, Some(copy))
        .await
        .map(drop)
}

/// `POST /api/v1/hosts/{host}/projects` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/projects",
    operation_id = "createProject",
    summary = "Create an Incus project",
    tag = "projects",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = CreateProject,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or the name is taken (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Path(host): Path<String>,
    request: Result<Json<CreateProject>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = storage::volumes::body(request)?;
    if !valid_new_name(&req.name) {
        return Err(ApiError::bad_request(
            "name: 1 to 40 letters, digits, '.' or '-', starting and ending with a letter or digit",
        ));
    }
    target::check_host(&state, &host).await?;
    match read(&state.registry, &host, &req.name).await {
        Ok(_) => {
            return Err(ApiError::conflict(
                "there is already a project of this name",
            ));
        }
        Err(e) if e.status == StatusCode::NOT_FOUND => {}
        Err(e) => return Err(e),
    }
    let config: Map<String, Value> = FEATURES
        .iter()
        .map(|key| ((*key).to_owned(), req.separate.to_string().into()))
        .collect();
    let new = json!({
        "name": req.name, "description": req.description.unwrap_or_default(), "config": config,
    });
    let job = NewJob::new("project.create", &host).target(&req.name);
    let registry = state.registry.clone();
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let send = |method, path: String, body| {
            let (registry, host) = (&registry, &host);
            async move { incus::call(registry, host, method, &path, body).await }
        };
        send("POST", "/1.0/projects".to_owned(), Some(new))
            .await
            .map_err(|e| e.to_string())?;
        if !req.separate {
            return Ok(());
        }
        let Err(why) = copy_profile(&registry, &host, &req.name).await else {
            return Ok(());
        };
        match send("DELETE", project_path(&req.name), None).await {
            Ok(_) => Err(format!(
                "the profile couldn't be copied, so the project was removed again: {why}"
            )),
            Err(e) => Err(format!(
                "the profile couldn't be copied: {why}; delete the project and try again ({e})"
            )),
        }
    }))
}

/// `PATCH /api/v1/hosts/{host}/projects/{project}` → `202 {job_id}`.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/projects/{project}",
    operation_id = "updateProject",
    summary = "Change the description of an Incus project",
    tag = "projects",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("project" = String, Path, description = "Project name"),
    ),
    request_body = UpdateProject,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or project", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, project)): Path<(String, String)>,
    request: Result<Json<UpdateProject>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = storage::volumes::body(request)?;
    target::check_host(&state, &host).await?;
    read(&state.registry, &host, &project).await?;
    let job = NewJob::new("project.update", &host).target(&project);
    let registry = state.registry.clone();
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let body = json!({"description": req.description});
        incus::call(
            &registry,
            &host,
            "PATCH",
            &project_path(&project),
            Some(body),
        )
        .await
        .map(drop)
        .map_err(|e| e.to_string())
    }))
}

/// What keeps the project from being deleted, as a sentence.
fn in_use(contents: &Contents) -> Option<String> {
    let instances = contents
        .instances
        .iter()
        .map(|name| format!("the instance `{name}`"));
    let others = contents.others.iter().map(|path| format!("`{path}`"));
    let all: Vec<String> = instances.chain(others).collect();
    (!all.is_empty()).then(|| format!("the project isn't empty: it has {}", all.join(" and ")))
}

/// `DELETE /api/v1/hosts/{host}/projects/{project}` → `202 {job_id}`. Only an
/// empty one; Incus checks that again.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/projects/{project}",
    operation_id = "deleteProject",
    summary = "Delete an empty Incus project",
    tag = "projects",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("project" = String, Path, description = "Project name"),
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "`default` can't be deleted", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or project", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or something is in the project (`conflict`, naming it)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, project)): Path<(String, String)>,
) -> Result<Accepted, ApiError> {
    if project == DEFAULT {
        return Err(ApiError::bad_request(
            "the project default can't be deleted",
        ));
    }
    target::check_host(&state, &host).await?;
    let record = read(&state.registry, &host, &project).await?;
    let contents = contents(&state.registry, &host, &record).await?;
    if let Some(why) = in_use(&contents) {
        return Err(ApiError::conflict(why));
    }
    let job = NewJob::new("project.delete", &host).target(&project);
    let registry = state.registry.clone();
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let own = Project(project.clone());
        let images = contents.cached.iter();
        let images = images.map(|image| own.path(&format!("/1.0/images/{}", segment(image))));
        for path in images.chain([project_path(&project)]) {
            incus::call(&registry, &host, "DELETE", &path, None)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_budget_in_either_spelling() {
        for resource in [
            json!({"Limit": 3, "Usage": 2}),
            json!({"limit": 3, "usage": 2}),
        ] {
            let budget = budget(&resource);
            assert_eq!((budget.limit, budget.given), (Some(3), 2));
        }
        assert_eq!(budget(&json!({"limit": -1, "usage": 0})).limit, None);
    }
}
