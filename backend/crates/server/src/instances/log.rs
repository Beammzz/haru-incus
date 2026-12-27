//! `GET /api/v1/hosts/{host}/instances/{name}/log`: what the instance printed
//! on its console; for an OCI instance, its app's output.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::IntoResponse;
use serde::Serialize;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::incus;
use crate::instances::target;
use crate::keys::extract::{Allow, ReadLogs};
use crate::projects::{InProject, ProjectQuery};

/// Only the end of a longer log is sent.
const MAX_LOG: usize = 256 * 1024;

#[derive(Debug, Serialize, ToSchema)]
pub struct InstanceLog {
    /// As printed, terminal escape sequences included.
    pub text: String,
    /// The start is missing: the log is over 256 KiB.
    pub truncated: bool,
}

/// The last `max` bytes of `text`, less if that would cut a character.
fn tail(text: &str, max: usize) -> &str {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// `GET .../{name}/log` → [`InstanceLog`], read live. Not cached by browsers:
/// a log can hold secrets.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/log",
    operation_id = "getInstanceLog",
    summary = "Show an instance's console log",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "The end of the log", body = InstanceLog),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn log(
    State(state): State<AppState>,
    _caller: Allow<ReadLogs>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<impl IntoResponse, ApiError> {
    target::check(&state, &host, &project, &name).await?;
    let path = project.path(&format!("/1.0/instances/{name}/console"));
    let full = incus::get_text(&state.registry, &host, &path).await?;
    let text = tail(&full, MAX_LOG);
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(InstanceLog {
            truncated: text.len() < full.len(),
            text: text.to_owned(),
        }),
    ))
}
