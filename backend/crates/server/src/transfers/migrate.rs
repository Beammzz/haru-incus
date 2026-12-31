//! `/api/v1/hosts/{host}/instances/{name}/migrate`: copy or move an instance to
//! another independent host via the hub, streaming `backup.export` on the source
//! agent straight into `backup.import` on the destination agent.

use std::collections::VecDeque;
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use protocol::STREAM_CHUNK;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::timeout;
use utoipa::ToSchema;

use crate::agents::streams::{AgentStream, StreamEvent};
use crate::app::AppState;
use crate::auth::extract::FreshAuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::files::{self, STALLED};
use crate::incus;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::lock::{Claim, WriteGuard};
use crate::oci::steps::{NEW_FOR, PREVIOUS_OF, Target, config_value, is_version};
use crate::projects::{InProject, Project, ProjectQuery, api};
use crate::storage::{self, pool_path};
use crate::transfers::backup::{QUIET, made, without_settings};

/// Bytes of an import that the destination agent hasn't written yet.
const MAX_UNWRITTEN: usize = 512 << 10;
/// Waiting for the destination agent to finish writing and return the Incus operation.
const FINISH_TIMEOUT: Duration = Duration::from_secs(115);
/// Maximum size of the final JSON line from `backup.import`.
const MAX_HEAD: usize = 256;

/// Source lock: shared for copy, exclusive for move (`delete_source: true`) so
/// nothing can start, modify, or double-move the source while it is transferring.
#[allow(dead_code)]
enum SourceLock {
    Shared(WriteGuard),
    Exclusive(Claim),
}

#[derive(Deserialize, ToSchema)]
pub struct MigrateInstance {
    /// Destination host id (must be a different online host).
    pub target_host: String,
    /// Name of the instance on the destination host; defaults to the source
    /// instance's name.
    #[serde(default)]
    #[schema(nullable = false)]
    pub to: Option<String>,
    /// Destination Incus project; `default` if omitted.
    #[serde(default)]
    #[schema(nullable = false)]
    pub project: Option<String>,
    /// Destination storage pool.
    pub pool: String,
    /// Whether snapshots go along.
    #[serde(default)]
    pub snapshots: bool,
    /// Delete the source instance after the destination is created and cleaned
    /// up (move). Requires the source instance to be stopped.
    #[serde(default)]
    pub delete_source: bool,
}

fn is_a_version(name: &str, record: &Value) -> Option<String> {
    let kept_for = config_value(record, PREVIOUS_OF);
    let new_for = config_value(record, NEW_FOR);
    if is_version(record, name) {
        Some("its last update was cut short; roll back first".into())
    } else if !kept_for.is_empty() {
        Some(format!("it is the kept version of {kept_for}"))
    } else if !new_for.is_empty() {
        Some(format!("it is the unfinished new version of {new_for}"))
    } else {
        None
    }
}

/// Refuse moving an instance that has a sibling kept (`<name>-old`) or
/// unfinished (`<name>-new`) OCI version so deleting the source cannot orphan it.
async fn check_sibling_versions(from: &Target, name: &str) -> Result<(), ApiError> {
    let new_name = format!("{name}-new");
    if let Some(record) = from.find(&new_name).await?
        && config_value(&record, NEW_FOR) == name
    {
        return Err(ApiError::conflict(format!(
            "{name} has an unfinished update ({new_name}); roll it back or update it again first"
        )));
    }
    let old_name = format!("{name}-old");
    if let Some(record) = from.find(&old_name).await?
        && config_value(&record, PREVIOUS_OF) == name
    {
        return Err(ApiError::conflict(format!(
            "{name} has a kept previous version ({old_name}); delete it first before moving"
        )));
    }
    Ok(())
}

/// `POST /api/v1/hosts/{host}/instances/{name}/migrate` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/migrate",
    operation_id = "migrateInstance",
    summary = "Copy or move an instance to another host",
    description = "Streams an exported archive from the source host straight into the destination host through the hub. The destination instance is left stopped with autostart off, none of incus-ui's marks, and no clashing MAC addresses. Attached volumes aren't included. With `delete_source: true`, deletes the source instance only after the destination succeeds (requires the source to be stopped). Needs a fresh TOTP code.",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Source host id"),
        ("name" = String, Path, description = "Source instance name"),
        ProjectQuery,
    ),
    request_body = MigrateInstance,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name, same host, bad project or pool", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No TOTP code in the last 10 minutes (`reauth_required`), an API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance, project or pool", body = ErrorResponse),
        (status = 409, description = "A host is not online (`host_offline`), its agent is too old (`agent_too_old`), the source must be stopped, the destination name is taken, or another operation is running (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn migrate(
    State(state): State<AppState>,
    FreshAuthUser(user): FreshAuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<MigrateInstance>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let req = storage::volumes::body(request)?;
    if req.target_host == host {
        return Err(ApiError::bad_request(
            "target_host: choose another host; use Copy for the same host",
        ));
    }
    let to = req.to.unwrap_or_else(|| name.clone());
    if !target::valid_new_name(&to) {
        let message = target::BAD_NEW_NAME.replacen("name:", "to:", 1);
        return Err(ApiError::bad_request(message));
    }
    if req.pool.is_empty() {
        return Err(ApiError::bad_request("pool: not a pool name"));
    }
    let dest_project = match &req.project {
        Some(p) => Project::named(p)
            .ok_or_else(|| ApiError::bad_request("project: not the name of a project"))?,
        None => Project::default(),
    };

    target::check(&state, &host, &project, &name).await?;
    target::check_host(&state, &req.target_host).await?;
    target::check_project(&state, &req.target_host, &dest_project)?;
    if !dest_project.is_default() {
        api::read(&state.registry, &req.target_host, dest_project.name()).await?;
    }

    // Acquire locks on both hosts before reading state so it holds until the job finishes.
    let source_lock = if req.delete_source {
        SourceLock::Exclusive(state.locks.claim_rollback(&host, &project.key(&name))?)
    } else {
        SourceLock::Shared(state.locks.write(&host, &project.key(&name))?)
    };
    let dest_claim = state
        .locks
        .claim_import(&req.target_host, &dest_project.key(&to))?;

    let from = Target::new(state.clone(), host.clone(), project.clone());
    let there = Target::new(state.clone(), req.target_host.clone(), dest_project.clone());

    let source = from
        .find(&name)
        .await?
        .ok_or(ApiError::INSTANCE_NOT_FOUND)?;
    if req.delete_source {
        if let Some(why) = is_a_version(&name, &source) {
            return Err(ApiError::conflict(format!("{name} can't be moved: {why}")));
        }
        if source["status"] != "Stopped" {
            return Err(ApiError::conflict(format!(
                "{name} has to be stopped first to move it"
            )));
        }
        check_sibling_versions(&from, &name).await?;
    }
    if there.find(&to).await?.is_some() {
        return Err(ApiError::conflict(format!(
            "there is already an instance named {to}"
        )));
    }
    // Check that the destination pool exists before starting the job.
    let pool_check = format!("{}/resources", pool_path(&req.pool));
    incus::get(&state.registry, &req.target_host, &pool_check)
        .await
        .map_err(|e| match e.http {
            Some(404) => ApiError::not_found("no such pool"),
            _ => e.into(),
        })?;

    let caller = Caller::Person(user);
    let job = NewJob::new("instance.migrate", &host)
        .target(&name)
        .project(&project);
    let target_host = req.target_host;
    let pool = req.pool;
    let snapshots = req.snapshots;
    let delete_source = req.delete_source;
    let state_clone = state.clone();

    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let _held = (source_lock, dest_claim);
        run(
            &state_clone,
            &host,
            &project,
            &name,
            &there,
            &target_host,
            &dest_project,
            &to,
            &pool,
            snapshots,
            delete_source,
        )
        .await
    }))
}

#[allow(clippy::too_many_arguments)]
async fn run(
    state: &AppState,
    source_host: &str,
    source_project: &Project,
    source_name: &str,
    there: &Target,
    target_host: &str,
    dest_project: &Project,
    to: &str,
    pool: &str,
    snapshots: bool,
    delete_source: bool,
) -> Result<(), String> {
    let mut export_args = json!({"name": source_name, "snapshots": snapshots});
    if !source_project.is_default() {
        export_args["project"] = json!(source_project.name());
    }
    let export_stream = files::open(&state.registry, source_host, "backup.export", export_args)
        .await
        .map_err(|e| e.message.into_owned())?;

    let mut import_args = json!({"name": to, "pool": pool});
    if !dest_project.is_default() {
        import_args["project"] = json!(dest_project.name());
    }
    let import_stream = files::open(&state.registry, target_host, "backup.import", import_args)
        .await
        .map_err(|e| {
            let msg = e.message.into_owned();
            if msg.contains("missing field `size`") {
                "update incus-ui on the destination host first".to_owned()
            } else {
                without_settings(&msg)
            }
        })?;

    let operation = pipe_streams(&export_stream, &import_stream, to)
        .await
        .map_err(|e| without_settings(&e))?;

    made(there, to, &operation).await?;

    if delete_source {
        let path = source_project.path(&format!("/1.0/instances/{source_name}"));
        if let Err(e) = incus::call(&state.registry, source_host, "DELETE", &path, None).await {
            return Err(format!(
                "copied to {to} on destination host, but deleting {source_name} failed: {e}"
            ));
        }
        let _ = crate::rdp::store::delete_for_instance(
            &state.db,
            source_host,
            source_project.name(),
            source_name,
        )
        .await;
        state
            .rdp
            .notify_revoke(crate::rdp::store::RevokeEvent::Instance {
                host_id: source_host.to_owned(),
                project: source_project.name().to_owned(),
                instance: source_name.to_owned(),
            });
    }

    Ok(())
}

/// Pipe compressed tar chunks from `export` into `import` with backpressure,
/// noticing early destination errors while waiting on export, then signal EOF
/// and read the Incus operation path from `import`.
async fn pipe_streams(
    export: &AgentStream,
    import: &AgentStream,
    to: &str,
) -> Result<String, String> {
    let mut answers = Answers::default();
    let mut any_bytes = false;

    loop {
        let event = timeout(QUIET, async {
            loop {
                tokio::select! {
                    biased;
                    ev = import.next() => {
                        match ev {
                            StreamEvent::Opened => {}
                            StreamEvent::Data(bytes) => {
                                import.ack(bytes.len());
                                answers.feed(&bytes)?;
                            }
                            StreamEvent::Closed { error: Some(error), .. } => {
                                return Err(error.message);
                            }
                            StreamEvent::Closed { error: None, .. } => {
                                return Err("destination import stream closed early".to_owned());
                            }
                        }
                    }
                    ev = export.next() => return Ok(ev),
                }
            }
        })
        .await
        .map_err(|_| "source host timed out during export".to_owned())??;

        match event {
            StreamEvent::Opened => {}
            StreamEvent::Data(bytes) => {
                export.ack(bytes.len());
                if bytes.is_empty() {
                    continue;
                }
                any_bytes = true;
                for chunk in bytes.chunks(STREAM_CHUNK) {
                    while answers.unwritten() + chunk.len() > MAX_UNWRITTEN {
                        answers.wait(import).await?;
                    }
                    import.input(chunk).await.map_err(|e| e.message)?;
                    answers.pieces.push_back(chunk.len());
                }
            }
            StreamEvent::Closed { error: None, .. } => break,
            StreamEvent::Closed {
                error: Some(error), ..
            } => return Err(error.message),
        }
    }

    if !any_bytes {
        return Err("source host sent an empty archive".to_owned());
    }

    let maybe_made = |why: String| {
        format!("{why} ({to} may have been made: if it is there, it was not cleaned up; delete it)")
    };

    import
        .finish_input()
        .await
        .map_err(|e| maybe_made(e.message))?;
    while answers.unwritten() > 0 {
        answers.wait(import).await.map_err(maybe_made)?;
    }

    let end = async {
        let mut said = answers.part;
        while said.len() <= MAX_HEAD {
            match import.next().await {
                StreamEvent::Closed { error: None, .. } => return Ok(said),
                StreamEvent::Closed {
                    error: Some(error), ..
                } => return Err(error.message),
                StreamEvent::Opened => {}
                StreamEvent::Data(bytes) => {
                    import.ack(bytes.len());
                    said.extend(bytes);
                }
            }
        }
        Err("destination host answered too much".to_owned())
    };
    let said = timeout(FINISH_TIMEOUT, end)
        .await
        .map_err(|_| maybe_made("destination host timed out finishing import".to_owned()))?
        .map_err(maybe_made)?;

    #[derive(Deserialize)]
    struct Line {
        operation: String,
    }
    let line: Line = serde_json::from_slice(&said)
        .map_err(|e| maybe_made(format!("malformed backup.import reply: {e}")))?;
    Ok(line.operation)
}

#[derive(Default)]
struct Answers {
    pieces: VecDeque<usize>,
    part: Vec<u8>,
}

impl Answers {
    fn unwritten(&self) -> usize {
        self.pieces.iter().sum()
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.part.extend_from_slice(bytes);
        while let Some((answer, rest)) = self.part.split_first_chunk::<4>()
            && let Some(piece) = self.pieces.pop_front()
        {
            if u32::from_be_bytes(*answer) as usize != piece {
                return Err("destination host wrote unexpected byte count".to_owned());
            }
            self.part = rest.to_vec();
        }
        Ok(())
    }

    async fn wait(&mut self, stream: &AgentStream) -> Result<(), String> {
        let event = timeout(STALLED, stream.next())
            .await
            .map_err(|_| "destination host stalled during import".to_owned())?;
        let bytes = match event {
            StreamEvent::Opened => return Ok(()),
            StreamEvent::Data(bytes) => bytes,
            StreamEvent::Closed {
                error: Some(error), ..
            } => return Err(error.message),
            StreamEvent::Closed { error: None, .. } => {
                return Err("destination import stream closed early".to_owned());
            }
        };
        stream.ack(bytes.len());
        self.feed(&bytes)
    }
}
