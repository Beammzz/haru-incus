//! `GET /api/v1/hosts/{host}/logs?unit=hub|agent&lines=`: read the systemd
//! journal of `incus-ui.service` or `incus-ui-agent.service` on a host.

use std::time::Duration;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use protocol::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, ToSchema};

use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::keys::extract::{Allow, ReadSystemLogs};

const DEFAULT_LINES: u32 = 200;
const MAX_LINES: u32 = 1000;
/// Hub-side RPC timeout (the agent caps `journalctl` at 10 s).
const RPC_TIMEOUT: Duration = Duration::from_secs(15);

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/hosts/{host}/logs", get(logs))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogUnit {
    Hub,
    Agent,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HostLogsQuery {
    /// Which service's journal to read: `hub` or `agent`.
    pub unit: LogUnit,
    /// Number of newest lines to return (1 to 1000, default 200).
    pub lines: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct HostLog {
    /// Newest lines last, in `short-iso` format.
    pub text: String,
    /// The start is missing: the output was over 256 KiB.
    pub truncated: bool,
}

/// `GET /api/v1/hosts/{host}/logs?unit=hub|agent&lines=` → [`HostLog`].
/// Not cached by browsers: a log can hold secrets or addresses.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/logs",
    operation_id = "hostLogs",
    summary = "Read the hub's or agent's journal on a host",
    tag = "hosts",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        HostLogsQuery,
    ),
    responses(
        (status = 200, description = "The service's journal", body = HostLog),
        (status = 400, description = "Bad unit or line count", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host, or `unit=hub` on a host without the hub", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`conflict`)", body = ErrorResponse),
        (status = 502, description = "The agent failed to read the journal (`agent_error`)", body = ErrorResponse),
    ),
)]
pub async fn logs(
    State(state): State<AppState>,
    _caller: Allow<ReadSystemLogs>,
    Path(host): Path<String>,
    query: Result<Query<HostLogsQuery>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let known: Option<(i64,)> = sqlx::query_as("SELECT 1 FROM hosts WHERE id = ?")
        .bind(&host)
        .fetch_optional(&state.db)
        .await?;
    if known.is_none() {
        return Err(ApiError::HOST_NOT_FOUND);
    }

    let Query(query) = query.map_err(|_| {
        ApiError::bad_request("expected unit=hub|agent and optional lines=1..=1000")
    })?;
    let lines = query.lines.unwrap_or(DEFAULT_LINES);
    if !(1..=MAX_LINES).contains(&lines) {
        return Err(ApiError::bad_request(format!(
            "lines must be between 1 and {MAX_LINES}"
        )));
    }

    let reply = state
        .registry
        .call(
            &host,
            "host.logs",
            json!({ "unit": query.unit, "lines": lines }),
            RPC_TIMEOUT,
        )
        .await
        .map_err(map_rpc_error)?;
    let log: HostLog = serde_json::from_value(reply)
        .map_err(|e| ApiError::agent_error(format!("malformed host.logs reply: {e}")))?;

    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(log),
    ))
}

fn map_rpc_error(err: RpcError) -> ApiError {
    match err.code.as_str() {
        "host_offline" => ApiError::HOST_OFFLINE,
        "timeout" => ApiError::HOST_TIMEOUT,
        "busy" => ApiError::HOST_BUSY,
        "no_such_unit" => ApiError::not_found(err.message),
        "unknown_op" => ApiError::conflict("update HaruIncus on this host first"),
        "bad_args" => ApiError::bad_request(err.message),
        _ => ApiError::agent_error(err.message),
    }
}
