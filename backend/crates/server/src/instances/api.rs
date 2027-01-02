//! `/api/v1/instances` and the instance actions.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};

use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::instances::edit::api as edit;
use crate::instances::model::InstanceSummary;
use crate::instances::target::{self, ActionResponse};
use crate::instances::{detail, log, snapshots};
use crate::jobs::NewJob;
use crate::keys::extract::{Allow, ReadInstances, WriteInstances};
use crate::oci::steps::{IMAGE, NEW_FOR, PREVIOUS_OF, Target, config_value, is_kept_for};
use crate::oci::update::hide_secrets;
use crate::oci::{create, options, rebuild, rollback, update};
use crate::projects::{AllProjects, InProject, ProjectQuery};

/// How long Incus may take to stop or restart an instance cleanly.
const STATE_TIMEOUT_SECS: i64 = 60;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/instances", get(list))
        .route("/api/v1/hosts/{host}/instances", post(create::create))
        .route("/api/v1/hosts/{host}/options", get(options::options))
        .route(
            "/api/v1/hosts/{host}/instances/{name}",
            get(detail::detail).delete(snapshots::remove_instance),
        )
        .route("/api/v1/hosts/{host}/instances/{name}/log", get(log::log))
        .route(
            "/api/v1/hosts/{host}/instances/{name}/editable",
            get(edit::editable),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/settings",
            patch(edit::update_settings),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/devices/{device}",
            put(edit::set_instance_device).delete(edit::remove_instance_device),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/yaml",
            get(edit::get_instance_yaml).put(edit::set_instance_yaml),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/snapshots",
            get(snapshots::list).post(snapshots::create),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/snapshots:delete",
            post(snapshots::remove_bulk),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/snapshots/{snap}",
            patch(snapshots::update).delete(snapshots::remove),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/snapshots/{snap}/rename",
            post(snapshots::rename),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/snapshots/{snap}/restore",
            post(snapshots::restore),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/actions",
            post(action),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/oci/update-check",
            get(update::check),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/oci/update",
            post(update::update),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/oci/rollback",
            post(rollback::rollback),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/rebuild",
            post(rebuild::rebuild),
        )
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ListQuery {
    /// Only this host (its id). An unknown id gives an empty list.
    host: Option<String>,
}

/// `GET /api/v1/instances?host=` → `[InstanceSummary]` from the cache, by host
/// name then instance name. Those outside of `default` only with
/// `all_projects=true`, and never for an API key. `host` (an id) limits it to one host; an unknown
/// one gives an empty list. A host that is offline keeps its entries, marked
/// `stale`.
#[utoipa::path(
    get,
    path = "/api/v1/instances",
    operation_id = "listInstances",
    summary = "List instances across hosts",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(ListQuery, AllProjects),
    responses(
        (status = 200, description = "The cached instances, by host name then instance name", body = Vec<InstanceSummary>),
        (status = 401, description = "Not signed in", body = ErrorResponse),
    ),
)]
async fn list(
    State(state): State<AppState>,
    caller: Allow<ReadInstances>,
    Query(query): Query<ListQuery>,
    Query(all): Query<AllProjects>,
) -> Json<Vec<InstanceSummary>> {
    let mut items = state.instances.list(query.host.as_deref());
    items.retain(|item| {
        all.shows(&item.project) && caller.sees_instance(&item.host_id, &item.project)
    });
    Json(items)
}

#[derive(Deserialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
enum Action {
    Start,
    Stop,
    Restart,
    Freeze,
    Unfreeze,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
            Action::Freeze => "freeze",
            Action::Unfreeze => "unfreeze",
        }
    }

    /// Whether the instance runs after this and may not have before.
    fn starts(self) -> bool {
        matches!(self, Action::Start | Action::Restart)
    }
}

#[derive(Deserialize, ToSchema)]
pub struct ActionRequest {
    action: Action,
    /// Only means something for `stop` and `restart`.
    #[serde(default)]
    force: bool,
}

/// Why the instance of `record`, which is at `name`, must not start: it is a
/// version of an instance that exists, and both would write to its volumes.
async fn beside_its_container(
    target: &Target,
    name: &str,
    record: &Value,
) -> Result<Option<String>, String> {
    let kept_for = config_value(record, PREVIOUS_OF);
    let new_for = config_value(record, NEW_FOR);
    for (of, why) in [
        (
            kept_for,
            format!("it is the kept version of {kept_for}; restore it as {kept_for} instead"),
        ),
        (
            new_for,
            format!("it is the unfinished new version of {new_for}"),
        ),
    ] {
        if of == name || !target::valid_instance_name(of) {
            continue;
        }
        let Some(instance) = target.find(of).await.map_err(|e| e.to_string())? else {
            continue;
        };
        // With another image it is someone else's, made after the first one
        // was deleted. A rebuild leaves no image mark: its kept version tells
        // whose it is, and its unfinished one can't.
        let image = config_value(record, IMAGE);
        let is_its = match image {
            "" => of == new_for || is_kept_for(record, &instance),
            _ => config_value(&instance, IMAGE) == image,
        };
        if is_its {
            return Ok(Some(why));
        }
    }
    Ok(None)
}

/// The job of an action, whose request to Incus has this `body`.
async fn act(mut target: Target, name: String, action: Action, body: Value) -> Result<(), String> {
    let path = format!("/1.0/instances/{name}");
    let record = target
        .call("GET", &path, None)
        .await
        .map_err(|e| e.to_string())?;
    hide_secrets(&mut target, &record);
    if action.starts()
        && let Some(why) = beside_its_container(&target, &name, &record).await?
    {
        return Err(why);
    }
    target
        .call("PUT", &format!("{path}/state"), Some(body))
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

/// `POST /api/v1/hosts/{host}/instances/{name}/actions {action, force}` →
/// `202 {job_id}`; follow it with `GET /api/v1/jobs/{id}`. Unknown host:
/// `404 not_found`; a host that is not online: `409 host_offline` at once; an
/// update or rollback in the way: `409 conflict`; a bad name or body: `400
/// bad_request`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/actions",
    operation_id = "instanceAction",
    summary = "Start, stop, restart, pause or resume an instance",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = ActionRequest,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name or body", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback of it is running (`conflict`)", body = ErrorResponse),
    ),
)]
async fn action(
    State(state): State<AppState>,
    caller: Allow<WriteInstances>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    body: Result<Json<ActionRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_ACTION);
    };
    target::check(&state, &host, &project, &name).await?;

    // `force` only means something for stopping.
    let incus_body = json!({
        "action": req.action.name(),
        "force": req.force && matches!(req.action, Action::Stop | Action::Restart),
        "timeout": STATE_TIMEOUT_SECS,
    });
    let target = Target::new(state.clone(), host.clone(), project.clone());
    let write = act(target, name.clone(), req.action, incus_body);
    let job = NewJob::new("instance.action", &host).action(req.action.name());
    target::spawn_write(&state, &caller, job, &host, &project, &name, write)
}
