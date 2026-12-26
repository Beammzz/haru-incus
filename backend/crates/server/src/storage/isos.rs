//! ISOs: a host downloads one from a link, or it comes as an upload. The host's
//! agent passes it on to Incus, which then moves it into the pool.

use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use url::Url;
use utoipa::ToSchema;

use super::volumes::{Accepted, BAD_NAME, body};
use super::{missing, pool_path, valid_volume_name, volume_path};
use crate::agents::streams::{AgentStream, StreamEvent};
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::auth::guard::SessionGuard;
use crate::error::{ApiError, ErrorResponse};
use crate::files::{self, Pieces, content_length, send_upload};
use crate::incus;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::{NewJob, ProgressTx};
use crate::keys::extract::Caller;
use crate::oci::options::vm_support;

/// Longest line of the agent about an ISO.
const MAX_LINE: usize = 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hosts/{host}/isos", post(download))
        .route("/api/v1/hosts/{host}/pools/{pool}/isos/{name}", put(upload))
}

// No `Debug`: the URL can hold a token.
#[derive(Deserialize, ToSchema)]
pub struct DownloadIso {
    pool: String,
    /// 1 to 63 of letters, digits, `.`, `_` and `-`, with a letter or digit at
    /// both ends.
    name: String,
    /// `http` or `https`. The host fetches it, so it can also be an address
    /// that only the host reaches.
    url: String,
    /// The SHA-256 it must have, in hex.
    #[schema(nullable = false)]
    sha256: Option<String>,
}

/// A line of the agent about an ISO: how far it is, or the operation in which
/// Incus moves it into the pool, which is the last one.
#[derive(Deserialize)]
struct Line {
    #[serde(default)]
    done: u64,
    total: Option<u64>,
    operation: Option<String>,
}

impl Line {
    fn parse(line: &[u8]) -> Result<Line, ApiError> {
        serde_json::from_slice(line)
            .map_err(|e| ApiError::agent_error(format!("malformed line about an ISO: {e}")))
    }
}

/// Free bytes of a pool, if Incus can say.
type Free = Option<u64>;

/// The host takes ISOs, and this one can get its name in the pool.
async fn check(state: &AppState, host: &str, pool: &str, name: &str) -> Result<Free, ApiError> {
    if pool.is_empty() {
        return Err(ApiError::bad_request("pool: not a pool name"));
    }
    if !valid_volume_name(name) {
        return Err(ApiError::bad_request(BAD_NAME));
    }
    target::check_host(state, host).await?;
    let reg = &state.registry;
    if let Err(why) = vm_support(reg, host).await? {
        return Err(ApiError::bad_request(why));
    }
    let resources = format!("{}/resources", pool_path(pool));
    let resources = incus::get(reg, host, &resources)
        .await
        .map_err(missing("no such pool"))?;
    match incus::get(reg, host, &volume_path(pool, name)).await {
        Ok(_) => {
            let why = format!("there is already a volume `{name}` in this pool");
            return Err(ApiError::conflict(why));
        }
        Err(e) if e.http == Some(404) => {}
        Err(e) => return Err(e.into()),
    }
    let space = &resources["space"];
    // Some drivers give a total of 0.
    let total = space["total"].as_u64().filter(|total| *total > 0);
    let used = space["used"].as_u64().unwrap_or_default();
    Ok(total.map(|total| total.saturating_sub(used)))
}

/// Why `size` bytes don't fit.
fn no_room(free: Free, size: u64) -> Option<String> {
    let free = free.filter(|free| size > *free)?;
    let mib = |bytes: u64| bytes >> 20;
    Some(format!(
        "the pool has only {} MiB free, the ISO has {} MiB",
        mib(free),
        mib(size)
    ))
}

/// `POST /api/v1/hosts/{host}/isos` → `202 {job_id}`. The job doesn't end with
/// the request or the session, but with the host's link.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/isos",
    operation_id = "downloadIso",
    summary = "Have a host download an ISO",
    description = "The job tells its progress. What isn't an ISO, or has another SHA-256, leaves nothing behind.",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = DownloadIso,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body, or a host that can't run VMs", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or pool", body = ErrorResponse),
        (status = 409, description = "The name is taken (`conflict`), the host is not online (`host_offline`) or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
pub async fn download(
    State(state): State<AppState>,
    user: AuthUser,
    Path(host): Path<String>,
    request: Result<Json<DownloadIso>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = body(request)?;
    let is_web = Url::parse(&req.url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"));
    if !is_web {
        return Err(ApiError::bad_request("url: not an http or https address"));
    }
    let mut args = json!({"pool": req.pool, "name": req.name, "url": req.url});
    if let Some(sum) = req.sha256 {
        if sum.len() != 64 || !sum.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ApiError::bad_request("sha256: not 64 hex digits"));
        }
        args["sha256"] = sum.to_ascii_lowercase().into();
    }
    let free = check(&state, &host, &req.pool, &req.name).await?;
    // Opened here, so that an agent that is too old is an answer, not a job.
    let stream = files::open(&state.registry, &host, "iso.download", args).await?;
    let job = NewJob::new("iso.download", &host).target(&req.name);
    let registry = state.registry.clone();
    let work = move |progress| async move {
        let operation = follow(&stream, free, &progress).await?;
        incus::wait(&registry, &host, &operation)
            .await
            .map_err(|e| e.to_string())
    };
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job_with_progress(
        &state, &caller, job, work,
    ))
}

/// Pass on the progress of a download, to its operation. The agent gives up one
/// that doesn't get on, and a lost link ends the stream: no limit here.
async fn follow(stream: &AgentStream, free: Free, progress: &ProgressTx) -> Result<String, String> {
    let mut said = Vec::new();
    let mut size = None;
    loop {
        match stream.next().await {
            StreamEvent::Opened => {}
            StreamEvent::Data(bytes) => {
                stream.ack(bytes.len());
                said.extend(bytes);
            }
            StreamEvent::Closed { error, .. } => {
                let early = || "the agent ended the download too early".to_owned();
                return Err(error.map_or_else(early, |e| e.message));
            }
        }
        while let Some(end) = said.iter().position(|b| *b == b'\n') {
            let rest = said.split_off(end + 1);
            let line = Line::parse(&std::mem::replace(&mut said, rest));
            let line = line.map_err(|e| e.message.into_owned())?;
            if let Some(operation) = line.operation {
                if let Some(size) = size {
                    progress.send(size, Some(size));
                }
                return Ok(operation);
            }
            size = line.total;
            if let Some(why) = size.and_then(|size| no_room(free, size)) {
                return Err(why);
            }
            progress.send(line.done, line.total);
        }
        if said.len() > MAX_LINE {
            return Err("the agent sent something else than its progress".into());
        }
    }
}

/// `PUT /api/v1/hosts/{host}/pools/{pool}/isos/{name}` → `202 {job_id}` once
/// Incus has all of it. Ends with the session.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/pools/{pool}/isos/{name}",
    operation_id = "uploadIso",
    summary = "Upload an ISO",
    description = "The answer comes once Incus has all of it; the job is its move into the pool. A part leaves nothing behind.",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("pool" = String, Path, description = "Pool name"),
        ("name" = String, Path, description = "Name of the new ISO, as for a volume"),
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = 202, description = "Incus has it and moves it into the pool", body = ActionResponse),
        (status = 400, description = "Bad name, no ISO, no room for it, or a host that can't run VMs", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or pool", body = ErrorResponse),
        (status = 408, description = "The upload stopped for a minute", body = ErrorResponse),
        (status = 409, description = "The name is taken (`conflict`), the host is not online (`host_offline`) or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 411, description = "No Content-Length", body = ErrorResponse),
        (status = 502, description = "Incus refused it (`incus_error`, with its message)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
pub async fn upload(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, pool, name)): Path<(String, String, String)>,
    headers: HeaderMap,
    file: Body,
) -> Result<Accepted, ApiError> {
    let mut guard = SessionGuard::new(&state, &headers)?;
    let mut file = Pieces::new(file);
    let sent = tokio::select! {
        biased;
        () = guard.ended() => return Err(ApiError::UNAUTHORIZED),
        sent = import(&state, &host, &pool, &name, &headers, &mut file) => sent,
    };
    let operation = match sent {
        Ok(operation) => operation,
        Err(e) => {
            file.drain().await;
            return Err(e);
        }
    };
    let registry = state.registry.clone();
    let job = NewJob::new("iso.import", &host).target(&name);
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        incus::wait(&registry, &host, &operation)
            .await
            .map_err(|e| e.to_string())
    }))
}

/// Pass the file on to Incus: the operation that moves it into the pool.
async fn import(
    state: &AppState,
    host: &str,
    pool: &str,
    name: &str,
    headers: &HeaderMap,
    file: &mut Pieces,
) -> Result<String, ApiError> {
    let size = content_length(headers)?;
    let free = check(state, host, pool, name).await?;
    if let Some(why) = no_room(free, size) {
        return Err(ApiError::bad_request(why));
    }
    let args = json!({"pool": pool, "name": name, "size": size});
    let stream = files::open(&state.registry, host, "iso.upload", args).await?;
    let said = send_upload(&stream, file, size).await?;
    let operation = Line::parse(&said)?.operation;
    operation.ok_or_else(|| ApiError::agent_error("it gave no operation"))
}
