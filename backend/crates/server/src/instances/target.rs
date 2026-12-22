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

#[derive(Serialize, ToSchema)]
pub struct ActionResponse {
    /// Follow it with `GET /api/v1/jobs/{id}` or `job.updated` events.
    pub job_id: String,
}

/// Incus instance names: letters, digits and `-`, at most 63 characters.
pub fn valid_instance_name(name: &str) -> bool {
    (1..=63).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The instance name is valid and its host is known and online. Gives the
/// host's name. Never waits on the host.
pub async fn check(state: &AppState, host: &str, name: &str) -> Result<String, ApiError> {
    if !valid_instance_name(name) {
        return Err(ApiError::BAD_INSTANCE_NAME);
    }
    check_host(state, host).await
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

/// Run `write`, which changes the instance `name`, as a job of `kind`. `409
/// conflict` while an update or rollback needs that name for itself.
pub fn spawn_write(
    state: &AppState,
    kind: &str,
    host: &str,
    name: &str,
    write: impl Future<Output = Result<(), String>> + Send + 'static,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let guard = state.locks.write(host, name)?;
    let job_id = state.jobs.spawn(kind, host, async move {
        let _guard = guard;
        write.await
    });
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}

/// [`spawn_write`] of one request to the host's Incus, waiting for the
/// operation if Incus starts one.
pub fn spawn_request(
    state: &AppState,
    kind: &str,
    host: &str,
    name: &str,
    method: &'static str,
    path: String,
    body: Option<Value>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let registry = state.registry.clone();
    let host_id = host.to_owned();
    spawn_write(state, kind, host, name, async move {
        incus::call(&registry, &host_id, method, &path, body)
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    })
}
