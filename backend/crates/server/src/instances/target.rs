//! What every per-instance endpoint shares: checking the target, and running
//! a write, often one Incus request, as a job.

use std::future::Future;

use axum::Json;
use axum::http::StatusCode;
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::error::ApiError;
use crate::hosts::status::HostStatus;
use crate::incus;
use crate::jobs::{NewJob, ProgressTx};
use crate::keys::extract::Caller;
use crate::projects::Project;

#[derive(Serialize, ToSchema)]
pub struct ActionResponse {
    /// Follow it with `GET /api/v1/jobs/{id}` or `job.updated` events.
    pub job_id: String,
}

/// Incus instance names: letters, digits and `-`, at most 63 characters.
pub fn valid_instance_name(name: &str) -> bool {
    (1..=63).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// What is wrong with a name that [`valid_new_name`] refuses.
pub const BAD_NEW_NAME: &str =
    "name: 1 to 59 letters, digits or '-', starting with a letter and not ending with '-'";

/// The name of a new instance. Room is left for the `-old` and `-new` of an
/// update.
pub fn valid_new_name(name: &str) -> bool {
    name.len() <= 59
        && valid_instance_name(name)
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && !name.ends_with('-')
}

/// The instance name is valid and its host is known and online. Gives the
/// host's name. Never waits on the host.
pub async fn check(
    state: &AppState,
    host: &str,
    project: &Project,
    name: &str,
) -> Result<String, ApiError> {
    if !valid_instance_name(name) {
        return Err(ApiError::BAD_INSTANCE_NAME);
    }
    let host_name = check_host(state, host).await?;
    check_project(state, host, project)?;
    Ok(host_name)
}

/// The host's agent can tell the project from `default`. One from before
/// projects would use the instance of that name in `default`.
pub fn check_project(state: &AppState, host: &str, project: &Project) -> Result<(), ApiError> {
    let knows = || {
        let host = state.registry.host(host);
        host.is_some_and(|h| h.hello.is_some_and(|hello| hello.projects))
    };
    if project.is_default() || knows() {
        return Ok(());
    }
    Err(ApiError::AGENT_OUTDATED)
}

/// [`check`] without an instance: the host is known and online.
pub async fn check_host(state: &AppState, host: &str) -> Result<String, ApiError> {
    let known: Option<(String,)> = sqlx::query_as("SELECT name FROM hosts WHERE id = ?")
        .bind(host)
        .fetch_optional(&state.db)
        .await?;
    let (host_name,) = known.ok_or(ApiError::HOST_NOT_FOUND)?;
    let live = state.registry.host(host);
    if live.is_none_or(|h| h.status != HostStatus::Online) {
        return Err(ApiError::HOST_OFFLINE);
    }
    Ok(host_name)
}

/// Run `write`, which changes the instance `name` of `project`, as `job`. `409 conflict`
/// while an update or rollback needs that name for itself.
#[allow(clippy::too_many_arguments)]
pub fn spawn_write(
    state: &AppState,
    caller: &Caller,
    job: NewJob,
    host: &str,
    project: &Project,
    name: &str,
    write: impl Future<Output = Result<(), String>> + Send + 'static,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let guard = state.locks.write(host, &project.key(name))?;
    Ok(spawn_host_job(
        state,
        caller,
        job.target(name).project(project),
        async move {
            let _guard = guard;
            write.await
        },
    ))
}

/// Run `write`, which changes something of a host that is no instance, as
/// `job`: it takes no instance's lock.
pub fn spawn_host_job(
    state: &AppState,
    caller: &Caller,
    job: NewJob,
    write: impl Future<Output = Result<(), String>> + Send + 'static,
) -> (StatusCode, Json<ActionResponse>) {
    spawn_host_job_with_progress(state, caller, job, |_| write)
}

/// [`spawn_host_job`] of a `write` that tells how far it is.
pub fn spawn_host_job_with_progress<F>(
    state: &AppState,
    caller: &Caller,
    job: NewJob,
    write: impl FnOnce(ProgressTx) -> F,
) -> (StatusCode, Json<ActionResponse>)
where
    F: Future<Output = Result<(), String>> + Send + 'static,
{
    let job_id = state.jobs.spawn_with_progress(job.by(caller), write);
    (StatusCode::ACCEPTED, Json(ActionResponse { job_id }))
}

/// [`spawn_write`] of one request to the host's Incus, waiting for the
/// operation if Incus starts one.
#[allow(clippy::too_many_arguments)]
pub fn spawn_request(
    state: &AppState,
    caller: &Caller,
    kind: &str,
    host: &str,
    project: &Project,
    name: &str,
    method: &'static str,
    path: String,
    body: Option<Value>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let registry = state.registry.clone();
    let host_id = host.to_owned();
    let path = project.path(&path);
    let job = NewJob::new(kind, host);
    spawn_write(state, caller, job, host, project, name, async move {
        incus::call(&registry, &host_id, method, &path, body)
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    })
}
