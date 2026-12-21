//! `/api/v1/instances` and the instance actions.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agents::registry::HostView;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::ApiError;
use crate::hosts::status::HostStatus;
use crate::incus;
use crate::instances::model::InstanceSummary;

/// How long Incus may take to stop or restart an instance cleanly.
const STATE_TIMEOUT_SECS: i64 = 60;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/instances", get(list)).route(
        "/api/v1/hosts/{host}/instances/{name}/actions",
        post(action),
    )
}

#[derive(Deserialize)]
struct ListQuery {
    host: Option<String>,
}

/// `GET /api/v1/instances?host=` → `[InstanceSummary]` from the cache, by host
/// name then instance name. `host` (an id) limits it to one host; an unknown
/// one gives an empty list. A host that is offline keeps its entries, marked
/// `stale`.
async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(query): Query<ListQuery>,
) -> Json<Vec<InstanceSummary>> {
    Json(state.instances.list(query.host.as_deref()))
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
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

#[derive(Deserialize)]
struct ActionRequest {
    action: Action,
    #[serde(default)]
    force: bool,
}

/// Incus instance names: letters, digits and `-`, at most 63 characters.
fn valid_instance_name(name: &str) -> bool {
    (1..=63).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn online(live: Option<HostView>) -> bool {
    live.is_some_and(|h| h.status == HostStatus::Online)
}

/// `POST /api/v1/hosts/{host}/instances/{name}/actions {action, force}` →
/// `202 {job_id}`; follow it with `GET /api/v1/jobs/{id}`. Unknown host:
/// `404 not_found`; a host that is not online: `409 host_offline` at once; a
/// bad name or body: `400 bad_request`.
async fn action(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    body: Result<Json<ActionRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let Ok(Json(req)) = body else {
        return Err(ApiError::BAD_ACTION);
    };
    if !valid_instance_name(&name) {
        return Err(ApiError::BAD_INSTANCE_NAME);
    }
    let known: Option<(i64,)> = sqlx::query_as("SELECT 1 FROM hosts WHERE id = ?")
        .bind(&host)
        .fetch_optional(&state.db)
        .await?;
    if known.is_none() {
        return Err(ApiError::HOST_NOT_FOUND);
    }
    if !online(state.registry.host(&host)) {
        return Err(ApiError::HOST_OFFLINE);
    }

    // `force` only means something for stopping.
    let incus_body = json!({
        "action": req.action.name(),
        "force": req.force && req.action != Action::Start,
        "timeout": STATE_TIMEOUT_SECS,
    });
    let path = format!("/1.0/instances/{name}/state");
    let registry = state.registry.clone();
    let host_id = host.clone();
    let job_id = state.jobs.spawn("instance.action", &host, async move {
        let op = incus::send(&registry, &host_id, "PUT", &path, Some(incus_body))
            .await
            .map_err(|e| e.to_string())?;
        match op {
            Value::String(operation) => incus::wait(&registry, &host_id, &operation)
                .await
                .map_err(|e| e.to_string()),
            _ => Ok(()),
        }
    });
    Ok((StatusCode::ACCEPTED, Json(json!({ "job_id": job_id }))))
}
