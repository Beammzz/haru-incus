//! `/api/v1/instances` and the instance actions.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::instances::model::InstanceSummary;
use crate::instances::target::{self, ActionResponse};
use crate::instances::{detail, log, snapshots};
use crate::oci::steps::{IMAGE, NEW_FOR, PREVIOUS_OF, Target, config_value};
use crate::oci::update::hide_env;
use crate::oci::{create, options, rollback, update};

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
            "/api/v1/hosts/{host}/instances/{name}/snapshots",
            get(snapshots::list).post(snapshots::create),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/snapshots/{snap}",
            delete(snapshots::remove),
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
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ListQuery {
    /// Only this host (its id). An unknown id gives an empty list.
    host: Option<String>,
}

/// `GET /api/v1/instances?host=` → `[InstanceSummary]` from the cache, by host
/// name then instance name. `host` (an id) limits it to one host; an unknown
/// one gives an empty list. A host that is offline keeps its entries, marked
/// `stale`.
#[utoipa::path(
    get,
    path = "/api/v1/instances",
    operation_id = "listInstances",
    summary = "List instances across hosts",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(ListQuery),
    responses(
        (status = 200, description = "The cached instances, by host name then instance name", body = Vec<InstanceSummary>),
        (status = 401, description = "Not signed in", body = ErrorResponse),
    ),
)]
async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(query): Query<ListQuery>,
) -> Json<Vec<InstanceSummary>> {
    Json(state.instances.list(query.host.as_deref()))
}

#[derive(Deserialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
enum Action {
    Start,
    Stop,
    Restart,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
        }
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
/// version of a container that exists, and both would write to its volumes.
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
        let container = target.find(of).await.map_err(|e| e.to_string())?;
        // With another image it is someone else's, made after the container
        // was deleted.
        let image = config_value(record, IMAGE);
        if !image.is_empty() && container.is_some_and(|c| config_value(&c, IMAGE) == image) {
            return Ok(Some(why));
        }
    }
    Ok(None)
}

/// The job of a start or restart, whose request to Incus has this `body`.
async fn start(mut target: Target, name: String, body: Value) -> Result<(), String> {
    let path = format!("/1.0/instances/{name}");
    let record = target
        .call("GET", &path, None)
        .await
        .map_err(|e| e.to_string())?;
    hide_env(&mut target, &record);
    if let Some(why) = beside_its_container(&target, &name, &record).await? {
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
    summary = "Start, stop or restart an instance",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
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
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    body: Result<Json<ActionRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_ACTION);
    };
    target::check(&state, &host, &name).await?;

    // `force` only means something for stopping.
    let incus_body = json!({
        "action": req.action.name(),
        "force": req.force && req.action != Action::Start,
        "timeout": STATE_TIMEOUT_SECS,
    });
    let kind = "instance.action";
    if req.action == Action::Stop {
        let path = format!("/1.0/instances/{name}/state");
        return target::spawn_request(&state, kind, &host, &name, "PUT", path, Some(incus_body));
    }
    let target = Target::new(state.clone(), host.clone());
    let job = start(target, name.clone(), incus_body);
    target::spawn_write(&state, kind, &host, &name, job)
}
