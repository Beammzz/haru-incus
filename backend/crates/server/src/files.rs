//! The file explorer: folders and files of an instance or of a host itself,
//! through the host's agent (`docs/specs/spec-files.md`). Whoever may open a
//! shell there may use them. Paths come in the query or the body, never in the
//! URL's path, so no log has them.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{StreamExt, future, stream};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use protocol::{RpcError, STREAM_CHUNK};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::timeout;
use utoipa::{IntoParams, ToSchema};

use crate::agents::registry::Registry;
use crate::agents::streams::{AgentStream, StreamEvent};
use crate::app::AppState;
use crate::auth::guard::{Guard, KeyGuard, SessionGuard};
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::gives_host_access;
use crate::incus::INCUS_ERROR;
use crate::instances::{read, target};
use crate::keys::access::Area;
use crate::keys::extract::{Allow, Caller, HostShell, Shell};
use crate::keys::limits::SocketSlot;
use crate::projects::{InProject, Project, ProjectQuery};

/// Looking at the disk of a stopped instance mounts it first.
const RPC_TIMEOUT: Duration = Duration::from_secs(45);
/// Deleting a folder with all in it.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// A transfer ends if neither side gets on for this long.
pub(crate) const STALLED: Duration = Duration::from_secs(60);
/// For the last step of an upload: the agent has all of the file put on the
/// disk, for which it waits up to 100 seconds.
const FINISH_TIMEOUT: Duration = Duration::from_secs(115);
/// Bytes of an upload that the agent hasn't written yet. Its queue ends the
/// stream at 1 MiB.
const MAX_UNWRITTEN: usize = 512 << 10;
/// A client that is told of an error in the middle of its upload gets to send
/// this much more, or it might not read the answer.
const MAX_DRAIN: usize = 16 << 20;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// The first line of a download, with its size, or what comes after an upload.
const MAX_HEAD: usize = 256;

pub fn routes() -> Router<AppState> {
    let instance = "/api/v1/hosts/{host}/instances/{name}/files";
    let host = "/api/v1/hosts/{host}/files";
    Router::new()
        .route(instance, get(list_instance).delete(remove_instance))
        .route(&format!("{instance}/folder"), post(create_folder_instance))
        .route(&format!("{instance}/move"), post(move_instance))
        .route(
            &format!("{instance}/content"),
            get(download_instance).put(upload_instance),
        )
        .route(host, get(list_host).delete(remove_host))
        .route(&format!("{host}/folder"), post(create_folder_host))
        .route(&format!("{host}/move"), post(move_host))
        .route(
            &format!("{host}/content"),
            get(download_host).put(upload_host),
        )
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Folder {
    /// In no particular order.
    pub entries: Vec<FileEntry>,
    /// There are more than those given: a list ends at 5,000 entries or at
    /// 2 MiB of names and link targets.
    pub truncated: bool,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct FileEntry {
    pub name: String,
    pub kind: FileKind,
    /// In bytes.
    pub size: u64,
    /// The permission bits, such as 420 for `rw-r--r--`.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Unix seconds of the last change.
    pub modified: i64,
    /// Where a link points to, as it is written in it.
    #[serde(default)]
    pub target: Option<String>,
    /// What a link leads to; null if there is nothing.
    #[serde(default)]
    pub target_kind: Option<FileKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    File,
    Folder,
    Link,
    /// A device, pipe or socket.
    Other,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct PathQuery {
    /// Absolute, without `.` or `..` in it.
    path: String,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct RemoveQuery {
    /// Absolute, without `.` or `..` in it.
    path: String,
    /// Delete a folder with all in it. Without it, only an empty one.
    #[serde(default)]
    recursive: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct UploadQuery {
    /// Absolute, without `.` or `..` in it.
    path: String,
    /// Replace the file if there is one, keeping its mode and owner.
    #[serde(default)]
    overwrite: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderRequest {
    /// Of the new folder. The one it is in must exist.
    pub path: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveRequest {
    pub path: String,
    /// The new path; there must be nothing.
    pub to: String,
}

type Queried<T> = Result<Query<T>, QueryRejection>;
type Sent<T> = Result<Json<T>, JsonRejection>;

/// What was asked for, after the checks of [`Files::of_instance`] or
/// [`Files::of_host`].
struct Files {
    state: AppState,
    caller: Caller,
    host: String,
    /// `None`: the host's own files.
    instance: Option<(Project, String)>,
    /// An API key needs `host_shell` for this instance as well.
    opens_host: bool,
}

impl Files {
    async fn of_instance(
        state: AppState,
        caller: Caller,
        (host, name): (String, String),
        InProject(project): InProject,
    ) -> Result<Files, ApiError> {
        target::check(&state, &host, &project, &name).await?;
        // Root in such an instance is root on the host. As for its shell, the
        // answer is yes if it can't be read.
        let opens_host = caller.key().is_some()
            && match read::one(&state.registry, &host, &project, &name).await {
                Ok(record) => {
                    gives_host_access(&record["expanded_config"], &record["expanded_devices"])
                }
                Err(e) if e.http == Some(404) => return Err(ApiError::INSTANCE_NOT_FOUND),
                Err(_) => true,
            };
        if opens_host {
            caller.host_access(&host, unix(state.clock.now()))?;
        }
        Ok(Files {
            state,
            caller,
            host,
            instance: Some((project, name)),
            opens_host,
        })
    }

    async fn of_host(state: AppState, caller: Caller, host: String) -> Result<Files, ApiError> {
        // First, so a session that isn't fresh learns nothing about the hosts.
        caller.host_access(&host, unix(state.clock.now()))?;
        target::check_host(&state, &host).await?;
        Ok(Files {
            state,
            caller,
            host,
            instance: None,
            opens_host: false,
        })
    }

    /// `args` for the agent, with the instance.
    fn args(&self, mut args: Value) -> Value {
        if let Some((project, name)) = &self.instance {
            args["instance"] = json!(name);
            if !project.is_default() {
                args["project"] = json!(project.name());
            }
        }
        args
    }

    async fn call(&self, op: &str, args: Value, limit: Duration) -> Result<Value, ApiError> {
        let args = self.args(args);
        let reply = self.state.registry.call(&self.host, op, args, limit).await;
        reply.map_err(refused)
    }

    async fn list(&self, query: Queried<PathQuery>) -> Result<Response, ApiError> {
        let path = queried(query)?.path;
        let reply = self
            .call("files.list", json!({"path": path}), RPC_TIMEOUT)
            .await?;
        let folder: Folder = serde_json::from_value(reply)
            .map_err(|e| ApiError::agent_error(format!("malformed files.list reply: {e}")))?;
        let headers = [(header::CACHE_CONTROL, "no-store")];
        Ok((headers, Json(folder)).into_response())
    }

    async fn create_folder(&self, body: Sent<FolderRequest>) -> Result<StatusCode, ApiError> {
        let Json(FolderRequest { path }) =
            body.map_err(|_| ApiError::bad_request("expected {\"path\": string}"))?;
        self.call("files.mkdir", json!({"path": path}), RPC_TIMEOUT)
            .await?;
        Ok(StatusCode::NO_CONTENT)
    }

    async fn rename(&self, body: Sent<MoveRequest>) -> Result<StatusCode, ApiError> {
        let Json(MoveRequest { path, to }) =
            body.map_err(|_| ApiError::bad_request("expected {\"path\": string, \"to\": string}"))?;
        self.call("files.move", json!({"path": path, "to": to}), RPC_TIMEOUT)
            .await?;
        Ok(StatusCode::NO_CONTENT)
    }

    async fn remove(&self, query: Queried<RemoveQuery>) -> Result<StatusCode, ApiError> {
        let RemoveQuery { path, recursive } = queried(query)?;
        let args = json!({"path": path, "recursive": recursive});
        self.call("files.remove", args, REMOVE_TIMEOUT).await?;
        Ok(StatusCode::NO_CONTENT)
    }

    /// Ends when the session or key loses its access. With the key's place
    /// among its open sockets.
    fn guard(&self, headers: &HeaderMap) -> Result<(Guard, Option<SocketSlot>), ApiError> {
        match &self.caller {
            Caller::Person(_) => {
                let guard = SessionGuard::new(&self.state, headers)?;
                Ok((Guard::Session(guard), None))
            }
            Caller::Key(grant) => {
                let slot = self.state.key_limits.socket(grant.id)?;
                let area = match self.instance {
                    Some(_) => Area::Shell,
                    None => Area::HostShell,
                };
                let needs = Some((area, self.host.clone()));
                let guard = KeyGuard::new(&self.state, headers, grant.clone(), needs)?;
                let flag = guard.host_shell_flag();
                flag.store(self.opens_host, Ordering::Release);
                Ok((Guard::Key(guard), Some(slot)))
            }
        }
    }

    async fn stream(&self, kind: &str, args: Value) -> Result<AgentStream, ApiError> {
        open(&self.state.registry, &self.host, kind, self.args(args)).await
    }

    async fn download(
        &self,
        headers: &HeaderMap,
        query: Queried<PathQuery>,
    ) -> Result<Response, ApiError> {
        let path = queried(query)?.path;
        let (guard, slot) = self.guard(headers)?;
        let stream = self.stream("files.read", json!({"path": path})).await?;
        let mut head = Vec::new();
        let rest = loop {
            let StreamEvent::Data(bytes) = next(&stream).await? else {
                return Err(ApiError::agent_error("the file's size is missing"));
            };
            stream.ack(bytes.len());
            head.extend(bytes);
            if let Some(end) = head.iter().position(|b| *b == b'\n') {
                let rest = head.split_off(end + 1);
                break rest;
            }
            if head.len() > MAX_HEAD {
                return Err(ApiError::agent_error("the file's size is missing"));
            }
        };
        #[derive(Deserialize)]
        struct Head {
            size: u64,
        }
        let Head { size } = serde_json::from_slice(&head)
            .map_err(|e| ApiError::agent_error(format!("malformed files.read reply: {e}")))?;

        let name = path.rsplit('/').next().unwrap_or_default();
        let mut res = attachment(name, |tx| async move {
            let _slot = slot;
            let mut guard = guard;
            tokio::select! {
                biased;
                () = guard.ended() => Err("access ended".to_owned()),
                sent = send_rest(stream, rest, size, &tx) => sent,
            }
        });
        res.headers_mut()
            .insert(header::CONTENT_LENGTH, HeaderValue::from(size));
        Ok(res)
    }

    async fn upload(
        &self,
        headers: &HeaderMap,
        query: Queried<UploadQuery>,
        body: Body,
    ) -> Result<StatusCode, ApiError> {
        let UploadQuery { path, overwrite } = queried(query)?;
        let size = content_length(headers)?;
        let (mut guard, _slot) = self.guard(headers)?;
        let mut body = Pieces::new(body);
        let args = json!({"path": path, "size": size, "overwrite": overwrite});
        let sent = tokio::select! {
            biased;
            () = guard.ended() => return Err(ApiError::UNAUTHORIZED),
            sent = async {
                let stream = self.stream("files.write", args).await?;
                match send_upload(&stream, &mut body, size).await?.as_slice() {
                    [] => Ok(()),
                    _ => Err(ApiError::agent_error("it answered too often")),
                }
            } => sent,
        };
        if sent.is_err() {
            body.drain().await;
        }
        sent.map(|()| StatusCode::NO_CONTENT)
    }
}

fn queried<T>(query: Queried<T>) -> Result<T, ApiError> {
    query.map(|Query(query)| query).map_err(|_| {
        ApiError::BAD_QUERY.with_message("bad query parameters: expected path=/an/absolute/path")
    })
}

/// The size of an upload: the agent has to know when it has all.
pub(crate) fn content_length(headers: &HeaderMap) -> Result<u64, ApiError> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|size| size.to_str().ok()?.parse().ok())
        .ok_or(ApiError {
            status: StatusCode::LENGTH_REQUIRED,
            code: "length_required",
            message: "an upload needs a Content-Length".into(),
        })
}

/// A stream of the host's agent whose program has started.
pub(crate) async fn open(
    registry: &Registry,
    host: &str,
    kind: &str,
    args: Value,
) -> Result<AgentStream, ApiError> {
    let stream = registry.open_stream(host, kind, args).map_err(refused)?;
    match next(&stream).await? {
        StreamEvent::Opened => Ok(stream),
        _ => Err(ApiError::agent_error("it sent data before it had started")),
    }
}

/// The next event of a transfer, which must come soon and isn't the end.
async fn next(stream: &AgentStream) -> Result<StreamEvent, ApiError> {
    match timeout(STALLED, stream.next()).await {
        Err(_) => Err(ApiError::HOST_TIMEOUT),
        Ok(StreamEvent::Closed { error, .. }) => Err(match error {
            Some(error) => refused(error),
            None => ApiError::agent_error("it ended too early"),
        }),
        Ok(event) => Ok(event),
    }
}

/// Pass on `size` bytes from the agent, `first` of them already here.
async fn send_rest(
    stream: AgentStream,
    first: Vec<u8>,
    size: u64,
    tx: &mpsc::Sender<Bytes>,
) -> Result<(), String> {
    let mut left = size;
    let mut bytes = Bytes::from(first);
    loop {
        left = left
            .checked_sub(bytes.len() as u64)
            .ok_or("the agent sent more than the file's size")?;
        if !bytes.is_empty() {
            tx.send_timeout(bytes, STALLED)
                .await
                .map_err(|_| "the client stopped reading")?;
        }
        if left == 0 {
            return Ok(());
        }
        bytes = match next(&stream).await {
            Ok(StreamEvent::Data(bytes)) => bytes,
            Ok(_) => Bytes::new(),
            Err(e) => return Err(e.message.into_owned()),
        };
        // There is room for one more piece here, no matter how slow the client.
        stream.ack(bytes.len());
    }
}

/// The body of an upload.
pub(crate) struct Pieces {
    body: axum::body::BodyDataStream,
    /// How much [`send_upload`] has had of it.
    taken: u64,
}

impl Pieces {
    pub(crate) fn new(body: Body) -> Pieces {
        Pieces {
            body: body.into_data_stream(),
            taken: 0,
        }
    }

    pub(crate) fn taken(&self) -> u64 {
        self.taken
    }

    async fn next(&mut self) -> Result<Option<Bytes>, ApiError> {
        match timeout(STALLED, self.body.next()).await {
            Ok(None) => Ok(None),
            Ok(Some(Ok(bytes))) => {
                self.taken += bytes.len() as u64;
                Ok(Some(bytes))
            }
            // Nobody may be there to read these.
            Ok(Some(Err(_))) => Err(ApiError::bad_request("the upload was cut off")),
            Err(_) => Err(ApiError {
                status: StatusCode::REQUEST_TIMEOUT,
                code: "timeout",
                message: "the upload stopped".into(),
            }),
        }
    }

    /// Take what still comes, for a while: a client that is told of an error in
    /// the middle might not read it otherwise.
    pub(crate) async fn drain(&mut self) {
        let _ = timeout(DRAIN_TIMEOUT, async {
            let mut size = 0;
            while let Some(Ok(bytes)) = self.body.next().await {
                size += bytes.len();
                if size > MAX_DRAIN {
                    break;
                }
            }
        })
        .await;
    }
}

/// Pass on the whole body, never more than the agent has room for, and wait
/// until the file is there. Gives what the agent said after its last answer.
pub(crate) async fn send_upload(
    stream: &AgentStream,
    body: &mut Pieces,
    size: u64,
) -> Result<Vec<u8>, ApiError> {
    let mut left = size;
    let mut answers = Answers::default();
    while left > 0 {
        let Some(bytes) = body.next().await? else {
            return Err(ApiError::bad_request("the upload is shorter than it said"));
        };
        left = left
            .checked_sub(bytes.len() as u64)
            .ok_or(ApiError::bad_request("the upload is longer than it said"))?;
        for chunk in bytes.chunks(STREAM_CHUNK) {
            while answers.unwritten() + chunk.len() > MAX_UNWRITTEN {
                answers.wait(stream).await?;
            }
            stream.input(chunk).await.map_err(refused)?;
            answers.pieces.push_back(chunk.len());
        }
    }
    while answers.unwritten() > 0 {
        answers.wait(stream).await?;
    }
    // It gets its name.
    let end = async {
        let mut said = answers.part;
        while said.len() <= MAX_HEAD {
            match stream.next().await {
                StreamEvent::Closed { error: None, .. } => return Ok(said),
                StreamEvent::Closed {
                    error: Some(error), ..
                } => return Err(refused(error)),
                StreamEvent::Opened => {}
                StreamEvent::Data(bytes) => {
                    stream.ack(bytes.len());
                    said.extend(bytes);
                }
            }
        }
        Err(ApiError::agent_error("it answered too often"))
    };
    timeout(FINISH_TIMEOUT, end)
        .await
        .map_err(|_| ApiError::HOST_TIMEOUT)?
}

/// The agent answers each piece with its length, a big-endian `u32`, once it is
/// written.
#[derive(Default)]
struct Answers {
    /// The lengths of the pieces that have no answer.
    pieces: VecDeque<usize>,
    /// The start of an answer; after the last one what follows it.
    part: Vec<u8>,
}

impl Answers {
    fn unwritten(&self) -> usize {
        self.pieces.iter().sum()
    }

    async fn wait(&mut self, stream: &AgentStream) -> Result<(), ApiError> {
        let StreamEvent::Data(bytes) = next(stream).await? else {
            return Ok(());
        };
        stream.ack(bytes.len());
        self.part.extend(bytes);
        while let Some((answer, rest)) = self.part.split_first_chunk::<4>()
            && let Some(piece) = self.pieces.pop_front()
        {
            if u32::from_be_bytes(*answer) as usize != piece {
                return Err(ApiError::agent_error("it wrote something else"));
            }
            self.part = rest.to_vec();
        }
        Ok(())
    }
}

/// A download of the file `name`, whose body `send` puts into the channel, in a
/// task of its own. It ends well only if `send` says that all of it is there.
/// Else it is cut, also when it gave up on a client that doesn't read, or
/// panicked: a part must not look like the whole, and the end of the channel
/// alone doesn't tell. Nothing in the file may run in the app's origin.
pub(crate) fn attachment<F>(name: &str, send: impl FnOnce(mpsc::Sender<Bytes>) -> F) -> Response
where
    F: Future<Output = Result<(), String>> + Send + 'static,
{
    let (tx, mut rx) = mpsc::channel(1);
    let sent = tokio::spawn(send(tx));
    let pieces = stream::poll_fn(move |cx| rx.poll_recv(cx)).map(Ok);
    let end = stream::once(sent).filter_map(|sent| {
        future::ready(match sent {
            Ok(sent) => sent.err().map(Err),
            Err(e) => Some(Err(e.to_string())),
        })
    });
    let name = utf8_percent_encode(name, NON_ALPHANUMERIC);
    let disposition = format!("attachment; filename*=UTF-8''{name}");
    let mut res = Response::new(Body::from_stream(pieces.chain(end)));
    for (name, value) in [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        ),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        res.headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    res.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::try_from(disposition).expect("percent-encoded"),
    );
    res
}

/// What the agent's error means to the app.
pub(crate) fn refused(err: RpcError) -> ApiError {
    let with = |status, code| ApiError {
        status,
        code,
        message: err.message.clone().into(),
    };
    let conflict = |code| with(StatusCode::CONFLICT, code);
    match err.code.as_str() {
        "bad_args" | "not_iso" | "no_space" => ApiError::bad_request(err.message),
        "not_found" => ApiError::not_found(err.message),
        "denied" => with(StatusCode::FORBIDDEN, "file_denied"),
        "exists" => conflict("file_exists"),
        "not_empty" => conflict("not_empty"),
        "not_a_file" => conflict("not_a_file"),
        "not_a_folder" => conflict("not_a_folder"),
        "not_running" => conflict("not_running"),
        "agent_unavailable" => conflict("agent_unavailable"),
        "unsupported" => conflict("not_configured"),
        "unknown_op" | "unknown_kind" => ApiError::AGENT_OUTDATED,
        "host_offline" => ApiError::HOST_OFFLINE,
        "timeout" => ApiError::HOST_TIMEOUT,
        "busy" | "too_many_streams" => ApiError::HOST_BUSY,
        "files_failed" => with(StatusCode::BAD_GATEWAY, "files_failed"),
        INCUS_ERROR => with(StatusCode::BAD_GATEWAY, INCUS_ERROR),
        _ => ApiError::agent_error(err.message),
    }
}

/// `GET .../instances/{name}/files?path=` → [`Folder`], read live.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/files",
    operation_id = "listInstanceFiles",
    summary = "List a folder in an instance",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
        PathQuery,
    ),
    responses(
        (status = 200, description = "What is in the folder", body = Folder),
        (status = 400, description = "Bad path or instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No access (`file_denied`), or an API key without shell permission", body = ErrorResponse),
        (status = 404, description = "No such host, instance or folder", body = ErrorResponse),
        (status = 409, description = "`not_a_folder`, `not_running`, `agent_unavailable` (a VM without \
            Incus's agent), `agent_too_old`, `not_configured` or `host_offline`", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn list_instance(
    State(state): State<AppState>,
    Allow(caller, _): Allow<Shell>,
    Path(target): Path<(String, String)>,
    project: InProject,
    query: Queried<PathQuery>,
) -> Result<Response, ApiError> {
    let files = Files::of_instance(state, caller, target, project).await?;
    files.list(query).await
}

/// `DELETE .../instances/{name}/files?path=&recursive=`.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/instances/{name}/files",
    operation_id = "deleteInstanceFile",
    summary = "Delete a file or folder in an instance",
    description = "A link is deleted, not what it points to.",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
        RemoveQuery,
    ),
    responses(
        (status = 204, description = "It is gone"),
        (status = 400, description = "Bad path or instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host, instance or file", body = ErrorResponse),
        (status = 409, description = "`not_empty`, or as for the list", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`); a part may be gone", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn remove_instance(
    State(state): State<AppState>,
    Allow(caller, _): Allow<Shell>,
    Path(target): Path<(String, String)>,
    project: InProject,
    query: Queried<RemoveQuery>,
) -> Result<StatusCode, ApiError> {
    let files = Files::of_instance(state, caller, target, project).await?;
    files.remove(query).await
}

/// `POST .../instances/{name}/files/folder` `{path}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/files/folder",
    operation_id = "createInstanceFolder",
    summary = "Make a folder in an instance",
    description = "It belongs to the owner of the folder it is in.",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = FolderRequest,
    responses(
        (status = 204, description = "It is there"),
        (status = 400, description = "Bad path or instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host, instance or folder around it", body = ErrorResponse),
        (status = 409, description = "`file_exists`, or as for the list", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn create_folder_instance(
    State(state): State<AppState>,
    Allow(caller, _): Allow<Shell>,
    Path(target): Path<(String, String)>,
    project: InProject,
    body: Sent<FolderRequest>,
) -> Result<StatusCode, ApiError> {
    let files = Files::of_instance(state, caller, target, project).await?;
    files.create_folder(body).await
}

/// `POST .../instances/{name}/files/move` `{path, to}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/files/move",
    operation_id = "moveInstanceFile",
    summary = "Rename or move a file or folder in an instance",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = MoveRequest,
    responses(
        (status = 204, description = "It is there under its new path"),
        (status = 400, description = "Bad path or instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host, instance or file", body = ErrorResponse),
        (status = 409, description = "`file_exists`, or as for the list", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`), such as a move to another disk", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn move_instance(
    State(state): State<AppState>,
    Allow(caller, _): Allow<Shell>,
    Path(target): Path<(String, String)>,
    project: InProject,
    body: Sent<MoveRequest>,
) -> Result<StatusCode, ApiError> {
    let files = Files::of_instance(state, caller, target, project).await?;
    files.rename(body).await
}

/// `GET .../instances/{name}/files/content?path=`: the file itself.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/files/content",
    operation_id = "downloadInstanceFile",
    summary = "Download a file from an instance",
    description = "A regular file, or a link to one. The connection is cut if it can't be sent whole.",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
        PathQuery,
    ),
    responses(
        (status = 200, description = "The file", content_type = "application/octet-stream", body = Vec<u8>),
        (status = 400, description = "Bad path or instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host, instance or file", body = ErrorResponse),
        (status = 409, description = "`not_a_file`, or as for the list", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn download_instance(
    State(state): State<AppState>,
    Allow(caller, _): Allow<Shell>,
    Path(target): Path<(String, String)>,
    project: InProject,
    headers: HeaderMap,
    query: Queried<PathQuery>,
) -> Result<Response, ApiError> {
    let files = Files::of_instance(state, caller, target, project).await?;
    files.download(&headers, query).await
}

/// `PUT .../instances/{name}/files/content?path=&overwrite=`: the body is the file.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/instances/{name}/files/content",
    operation_id = "uploadInstanceFile",
    summary = "Upload a file to an instance",
    description = "It appears under its name only once all of it is there.",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
        UploadQuery,
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = 204, description = "The file is there"),
        (status = 400, description = "Bad path or instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host, instance or folder", body = ErrorResponse),
        (status = 409, description = "`file_exists`, `not_a_file`, or as for the list", body = ErrorResponse),
        (status = 408, description = "The upload stopped for a minute", body = ErrorResponse),
        (status = 411, description = "No Content-Length", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn upload_instance(
    State(state): State<AppState>,
    Allow(caller, _): Allow<Shell>,
    Path(target): Path<(String, String)>,
    project: InProject,
    headers: HeaderMap,
    query: Queried<UploadQuery>,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let files = Files::of_instance(state, caller, target, project).await?;
    files.upload(&headers, query, body).await
}

/// `GET /api/v1/hosts/{host}/files?path=` → [`Folder`], read live.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/files",
    operation_id = "listHostFiles",
    summary = "List a folder on a host itself",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id"), PathQuery),
    responses(
        (status = 200, description = "What is in the folder", body = Folder),
        (status = 400, description = "Bad path", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No TOTP code in the last 10 minutes (`reauth_required`), no access \
            (`file_denied`), or an API key without host_shell permission", body = ErrorResponse),
        (status = 404, description = "No such host or folder", body = ErrorResponse),
        (status = 409, description = "`not_a_folder`, `agent_too_old`, `not_configured` or \
            `host_offline`", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn list_host(
    State(state): State<AppState>,
    Allow(caller, _): Allow<HostShell>,
    Path(host): Path<String>,
    query: Queried<PathQuery>,
) -> Result<Response, ApiError> {
    Files::of_host(state, caller, host).await?.list(query).await
}

/// `DELETE /api/v1/hosts/{host}/files?path=&recursive=`.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/files",
    operation_id = "deleteHostFile",
    summary = "Delete a file or folder on a host itself",
    description = "A link is deleted, not what it points to.",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id"), RemoveQuery),
    responses(
        (status = 204, description = "It is gone"),
        (status = 400, description = "Bad path", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host or file", body = ErrorResponse),
        (status = 409, description = "`not_empty`, or as for the list", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`); a part may be gone", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn remove_host(
    State(state): State<AppState>,
    Allow(caller, _): Allow<HostShell>,
    Path(host): Path<String>,
    query: Queried<RemoveQuery>,
) -> Result<StatusCode, ApiError> {
    let files = Files::of_host(state, caller, host).await?;
    files.remove(query).await
}

/// `POST /api/v1/hosts/{host}/files/folder` `{path}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/files/folder",
    operation_id = "createHostFolder",
    summary = "Make a folder on a host itself",
    description = "It belongs to the owner of the folder it is in.",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = FolderRequest,
    responses(
        (status = 204, description = "It is there"),
        (status = 400, description = "Bad path", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host or folder around it", body = ErrorResponse),
        (status = 409, description = "`file_exists`, or as for the list", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn create_folder_host(
    State(state): State<AppState>,
    Allow(caller, _): Allow<HostShell>,
    Path(host): Path<String>,
    body: Sent<FolderRequest>,
) -> Result<StatusCode, ApiError> {
    let files = Files::of_host(state, caller, host).await?;
    files.create_folder(body).await
}

/// `POST /api/v1/hosts/{host}/files/move` `{path, to}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/files/move",
    operation_id = "moveHostFile",
    summary = "Rename or move a file or folder on a host itself",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = MoveRequest,
    responses(
        (status = 204, description = "It is there under its new path"),
        (status = 400, description = "Bad path", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host or file", body = ErrorResponse),
        (status = 409, description = "`file_exists`, or as for the list", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`), such as a move to another disk", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn move_host(
    State(state): State<AppState>,
    Allow(caller, _): Allow<HostShell>,
    Path(host): Path<String>,
    body: Sent<MoveRequest>,
) -> Result<StatusCode, ApiError> {
    let files = Files::of_host(state, caller, host).await?;
    files.rename(body).await
}

/// `GET /api/v1/hosts/{host}/files/content?path=`: the file itself.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/files/content",
    operation_id = "downloadHostFile",
    summary = "Download a file from a host itself",
    description = "A regular file, or a link to one. The connection is cut if it can't be sent whole.",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id"), PathQuery),
    responses(
        (status = 200, description = "The file", content_type = "application/octet-stream", body = Vec<u8>),
        (status = 400, description = "Bad path", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host or file", body = ErrorResponse),
        (status = 409, description = "`not_a_file`, or as for the list", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn download_host(
    State(state): State<AppState>,
    Allow(caller, _): Allow<HostShell>,
    Path(host): Path<String>,
    headers: HeaderMap,
    query: Queried<PathQuery>,
) -> Result<Response, ApiError> {
    let files = Files::of_host(state, caller, host).await?;
    files.download(&headers, query).await
}

/// `PUT /api/v1/hosts/{host}/files/content?path=&overwrite=`: the body is the file.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/files/content",
    operation_id = "uploadHostFile",
    summary = "Upload a file to a host itself",
    description = "It appears under its name only once all of it is there.",
    tag = "files",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id"), UploadQuery),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = 204, description = "The file is there"),
        (status = 400, description = "Bad path", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "As for the list", body = ErrorResponse),
        (status = 404, description = "No such host or folder", body = ErrorResponse),
        (status = 409, description = "`file_exists`, `not_a_file`, or as for the list", body = ErrorResponse),
        (status = 408, description = "The upload stopped for a minute", body = ErrorResponse),
        (status = 411, description = "No Content-Length", body = ErrorResponse),
        (status = 502, description = "It failed there (`files_failed`)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
async fn upload_host(
    State(state): State<AppState>,
    Allow(caller, _): Allow<HostShell>,
    Path(host): Path<String>,
    headers: HeaderMap,
    query: Queried<UploadQuery>,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let files = Files::of_host(state, caller, host).await?;
    files.upload(&headers, query, body).await
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt;

    use super::*;

    #[tokio::test]
    async fn only_a_sender_that_says_so_ends_a_download_well() {
        for ends in ["well", "with an error", "in a panic"] {
            let res = attachment("x", |tx| async move {
                let _ = tx.send(Bytes::from_static(b"half")).await;
                match ends {
                    "well" => Ok(()),
                    "with an error" => Err("cut off".to_owned()),
                    _ => panic!("it gave up"),
                }
            });
            let read = res.into_body().collect().await;
            assert_eq!(read.is_ok(), ends == "well", "{ends}");
        }
    }
}
