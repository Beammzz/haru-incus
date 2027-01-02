//! `/api/v1/updates` and the per-host update, rollback, generation and reboot
//! routes: thin handlers over [`Updates`](super::Updates).

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::instances::target::ActionResponse;
use crate::keys::access::KeyHosts;
use crate::keys::extract::{Allow, Caller, ReadUpdates, WriteUpdates};

use super::{
    HostCleanup, HostGeneration, UpdatePreview, UpdateRunDetail, UpdateScope, UpdatesOverview,
};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/updates", get(list))
        .route("/api/v1/updates/check", post(check))
        .route("/api/v1/updates/rollout", post(rollout))
        .route("/api/v1/updates/runs/{id}", get(run))
        .route("/api/v1/hosts/{host}/update/preview", post(preview))
        .route("/api/v1/hosts/{host}/update", post(update))
        .route("/api/v1/hosts/{host}/rollback", post(rollback))
        .route("/api/v1/hosts/{host}/generations", get(generations))
        .route(
            "/api/v1/hosts/{host}/cleanup",
            get(cleanup_info).post(cleanup),
        )
        .route("/api/v1/hosts/{host}/reboot", post(reboot))
        .route("/api/v1/hosts/{host}/shutdown", post(shutdown))
}

#[derive(Deserialize, ToSchema)]
pub struct CheckUpdatesRequest {
    /// Check this host only; without it, every online host with updates enabled.
    host_id: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateScopeRequest {
    scope: UpdateScope,
}

/// Unknown fields are refused: a misspelled `generation` must not become a
/// rollback to the default one.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostRollbackRequest {
    /// The generation to switch to; without it, the one before the current
    /// one, or the newest if the current one is the oldest.
    generation: Option<u32>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostCleanupRequest {
    /// Of `removable`, those to delete. One that isn't old any more stays. With
    /// none, only what nothing uses in the Nix store goes.
    generations: Vec<u32>,
}

#[derive(Serialize, ToSchema)]
pub struct RunStarted {
    run_id: String,
}

#[derive(Serialize, ToSchema)]
pub struct RolloutStarted {
    rollout_id: String,
}

fn body<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(b)| b).map_err(|_| ApiError::BAD_UPDATE_BODY)
}

fn scope(body: Result<Json<UpdateScopeRequest>, JsonRejection>) -> Result<UpdateScope, ApiError> {
    body.map(|Json(b)| b.scope)
        .map_err(|_| ApiError::BAD_SCOPE_BODY)
}

/// `GET /api/v1/updates` → `{hosts, active_rollout, last_rollout}`. Every
/// host is listed, whatever its agent can do.
#[utoipa::path(
    get,
    path = "/api/v1/updates",
    operation_id = "listUpdates",
    summary = "Update status of every host",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 200, description = "Hosts by name, and the rollouts", body = UpdatesOverview),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    caller: Allow<ReadUpdates>,
) -> Result<Json<UpdatesOverview>, ApiError> {
    let mut overview = state.updates.summary().await?;
    overview.hosts.retain(|h| caller.sees(&h.host_id));
    if caller.key().is_some_and(|k| k.hosts != KeyHosts::All) {
        overview.active_rollout = None;
        overview.last_rollout = None;
    }
    Ok(Json(overview))
}

/// `POST /api/v1/updates/check {host_id?}` → `202`. The results arrive as
/// `update.status` events.
#[utoipa::path(
    post,
    path = "/api/v1/updates/check",
    operation_id = "checkUpdates",
    summary = "Check for updates in the background",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    request_body = CheckUpdatesRequest,
    responses(
        (status = 202, description = "Checking"),
        (status = 400, description = "Bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
    ),
)]
pub async fn check(
    State(state): State<AppState>,
    caller: Allow<ReadUpdates>,
    req: Result<Json<CheckUpdatesRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let host_id = body(req)?.host_id;
    state
        .updates
        .trigger_check_for(host_id, |id| caller.sees(id))
        .await?;
    Ok(StatusCode::ACCEPTED)
}

fn require_fresh_for_person(caller: &Caller) -> Result<(), ApiError> {
    if let Caller::Person(user) = caller
        && !user.fresh
    {
        return Err(ApiError::REAUTH_REQUIRED);
    }
    Ok(())
}

/// `POST /api/v1/updates/rollout {scope}` → `202 {rollout_id}`: update the
/// hosts that have an update, one at a time.
#[utoipa::path(
    post,
    path = "/api/v1/updates/rollout",
    operation_id = "startRollout",
    summary = "Update all hosts, one at a time",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    request_body = UpdateScopeRequest,
    responses(
        (status = 202, description = "Started", body = RolloutStarted),
        (status = 400, description = "Bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "No fresh TOTP code (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 409, description = "A rollout, update or rollback is already running, or no host has an update (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn rollout(
    State(state): State<AppState>,
    caller: Allow<WriteUpdates>,
    req: Result<Json<UpdateScopeRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<RolloutStarted>), ApiError> {
    require_fresh_for_person(&caller)?;
    if caller.key().is_some_and(|k| k.hosts != KeyHosts::All) {
        return Err(
            ApiError::KEY_FORBIDDEN.with_message("updating all hosts needs access to all hosts")
        );
    }
    let rollout_id = state
        .updates
        .start_rollout(scope(req)?, caller.key().is_some())
        .await?;
    Ok((StatusCode::ACCEPTED, Json(RolloutStarted { rollout_id })))
}

/// `GET /api/v1/updates/runs/{id}`: the run and its stored log.
#[utoipa::path(
    get,
    path = "/api/v1/updates/runs/{id}",
    operation_id = "getUpdateRun",
    summary = "Show an update or rollback run with its log",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = String, Path, description = "Run id")),
    responses(
        (status = 200, description = "The run", body = UpdateRunDetail),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 404, description = "No such run", body = ErrorResponse),
    ),
)]
pub async fn run(
    State(state): State<AppState>,
    caller: Allow<ReadUpdates>,
    Path(id): Path<String>,
) -> Result<Json<UpdateRunDetail>, ApiError> {
    let run = state
        .updates
        .get_run(&id)
        .await?
        .ok_or(ApiError::RUN_NOT_FOUND)?;
    if !caller.sees(&run.host_id) {
        return Err(ApiError::RUN_NOT_FOUND);
    }
    Ok(Json(run))
}

/// `POST /api/v1/hosts/{host}/update/preview {scope}`: a dry build on the
/// host, up to 10 minutes. Changes nothing there.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/update/preview",
    operation_id = "previewHostUpdate",
    summary = "Show what an update would build and download",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = UpdateScopeRequest,
    responses(
        (status = 200, description = "The dry build", body = UpdatePreview),
        (status = 400, description = "Bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), updates are not set up on it (`not_configured`), or its agent is busy (`conflict`)", body = ErrorResponse),
        (status = 502, description = "The dry build failed (`agent_error`)", body = ErrorResponse),
        (status = 504, description = "The host did not answer in time (`timeout`)", body = ErrorResponse),
    ),
)]
pub async fn preview(
    State(state): State<AppState>,
    _caller: Allow<ReadUpdates>,
    Path(host): Path<String>,
    req: Result<Json<UpdateScopeRequest>, JsonRejection>,
) -> Result<Json<UpdatePreview>, ApiError> {
    let scope = scope(req)?;
    Ok(Json(state.updates.preview(&host, scope).await?))
}

/// `POST /api/v1/hosts/{host}/update {scope}` → `202 {run_id}`. Also when the
/// agent's answer was lost; the run tells what became of it.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/update",
    operation_id = "startHostUpdate",
    summary = "Update a host",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = UpdateScopeRequest,
    responses(
        (status = 202, description = "Started", body = RunStarted),
        (status = 400, description = "Bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "No fresh TOTP code (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), updates are not set up on it (`not_configured`), or a rollout or another run is in the way (`conflict`)", body = ErrorResponse),
        (status = 502, description = "The agent refused for another reason (`agent_error`)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    caller: Allow<WriteUpdates>,
    Path(host): Path<String>,
    req: Result<Json<UpdateScopeRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<RunStarted>), ApiError> {
    require_fresh_for_person(&caller)?;
    let scope = scope(req)?;
    let run_id = state
        .updates
        .start_update(&host, scope, None, caller.key().is_some())
        .await?;
    Ok((StatusCode::ACCEPTED, Json(RunStarted { run_id })))
}

/// `POST /api/v1/hosts/{host}/rollback {generation?}` → `202 {run_id}`, as
/// for an update.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/rollback",
    operation_id = "startHostRollback",
    summary = "Roll a host back to an earlier generation",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = HostRollbackRequest,
    responses(
        (status = 202, description = "Started", body = RunStarted),
        (status = 400, description = "Bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "No fresh TOTP code (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or generation", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), updates are not set up on it (`not_configured`), or a rollout or another run is in the way (`conflict`)", body = ErrorResponse),
        (status = 502, description = "The agent refused for another reason (`agent_error`)", body = ErrorResponse),
    ),
)]
pub async fn rollback(
    State(state): State<AppState>,
    caller: Allow<WriteUpdates>,
    Path(host): Path<String>,
    req: Result<Json<HostRollbackRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<RunStarted>), ApiError> {
    require_fresh_for_person(&caller)?;
    let generation = body(req)?.generation;
    let run_id = state
        .updates
        .start_rollback(&host, generation, caller.key().is_some())
        .await?;
    Ok((StatusCode::ACCEPTED, Json(RunStarted { run_id })))
}

/// `GET /api/v1/hosts/{host}/generations`, live from the agent.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/generations",
    operation_id = "listHostGenerations",
    summary = "List a host's NixOS generations",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "The generations", body = Vec<HostGeneration>),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "The agent failed (`agent_error`)", body = ErrorResponse),
        (status = 504, description = "The host did not answer in time (`timeout`)", body = ErrorResponse),
    ),
)]
pub async fn generations(
    State(state): State<AppState>,
    _caller: Allow<ReadUpdates>,
    Path(host): Path<String>,
) -> Result<Json<Vec<HostGeneration>>, ApiError> {
    Ok(Json(state.updates.list_generations(&host).await?))
}

/// `GET /api/v1/hosts/{host}/cleanup`, live from the agent.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/cleanup",
    operation_id = "getHostCleanup",
    summary = "Show what a cleanup would delete on a host, and the last one",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "The old generations, and the last cleanup with the end of its log", body = HostCleanup),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or updates are not set up on it (`not_configured`)", body = ErrorResponse),
        (status = 502, description = "The agent failed (`agent_error`)", body = ErrorResponse),
        (status = 504, description = "The host did not answer in time (`timeout`)", body = ErrorResponse),
    ),
)]
pub async fn cleanup_info(
    State(state): State<AppState>,
    _caller: Allow<ReadUpdates>,
    Path(host): Path<String>,
) -> Result<Json<HostCleanup>, ApiError> {
    Ok(Json(state.updates.cleanup_info(&host).await?))
}

/// `POST /api/v1/hosts/{host}/cleanup {generations}` → `202 {job_id}`. The job
/// ends with the cleanup, which goes on if the hub or the agent restarts.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/cleanup",
    operation_id = "startHostCleanup",
    summary = "Delete old generations and clean the Nix store of a host",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = HostCleanupRequest,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body", body = ErrorResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "No fresh TOTP code (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), updates are not set up on it (`not_configured`), or a rollout or a run is in the way (`conflict`)", body = ErrorResponse),
        (status = 502, description = "The agent refused for another reason (`agent_error`)", body = ErrorResponse),
    ),
)]
pub async fn cleanup(
    State(state): State<AppState>,
    caller: Allow<WriteUpdates>,
    Path(host): Path<String>,
    req: Result<Json<HostCleanupRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    require_fresh_for_person(&caller)?;
    let generations = body(req)?.generations;
    let job_id = state
        .updates
        .cleanup(&host, generations, caller.key().map(|k| k.id))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}

/// `POST /api/v1/hosts/{host}/reboot` → `202 {job_id}`. The job succeeds once
/// the agent has taken the request.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/reboot",
    operation_id = "rebootHost",
    summary = "Reboot a host",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "No fresh TOTP code (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), updates are not set up on it (`not_configured`), reboot is off (`reboot_disabled`), or a rollout or a run is in the way (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn reboot(
    State(state): State<AppState>,
    caller: Allow<WriteUpdates>,
    Path(host): Path<String>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    require_fresh_for_person(&caller)?;
    let job_id = state
        .updates
        .reboot(&host, caller.key().map(|k| k.id))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}

/// `POST /api/v1/hosts/{host}/shutdown` → `202 {job_id}`. The job succeeds once
/// the agent has taken the request.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/shutdown",
    operation_id = "shutdownHost",
    summary = "Shut down a host",
    tag = "updates",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 401, description = "Not signed in or the session has expired", body = ErrorResponse),
        (status = 403, description = "No fresh TOTP code (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), updates are not set up on it (`not_configured`), reboot/shutdown is off (`reboot_disabled`), or a rollout or a run is in the way (`conflict`)", body = ErrorResponse),
    ),
)]
pub async fn shutdown(
    State(state): State<AppState>,
    caller: Allow<WriteUpdates>,
    Path(host): Path<String>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    require_fresh_for_person(&caller)?;
    let job_id = state
        .updates
        .shutdown(&host, caller.key().map(|k| k.id))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}
