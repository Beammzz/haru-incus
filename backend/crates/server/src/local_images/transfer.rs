//! The files of an image, streamed through the host's agent: downloading one
//! (the names of its files, and one of them) and uploading one. Nothing is
//! kept on the way. All ask for a fresh code: an image that is taken out is a
//! whole disk, passwords too, and a crafted one that is put in looks able to
//! reach the host.

use std::time::Duration;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Version, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::timeout;
use utoipa::{IntoParams, ToSchema};

use super::publish::{check_free, failed};
use super::{check_fingerprint, check_new_alias, checked_path};
use crate::agents::registry::Registry;
use crate::agents::streams::{AgentStream, StreamEvent};
use crate::app::AppState;
use crate::auth::extract::FreshAuthUser;
use crate::auth::guard::SessionGuard;
use crate::error::{ApiError, ErrorResponse};
use crate::files::{self, Pieces, STALLED, content_length, send_upload};
use crate::incus::{self, INCUS_ERROR};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::steps::is_lost;
use crate::projects::{InProject, Project, ProjectQuery};

const KIND: &str = "image.download";
/// What the files of an image can be: `image` is its only one, the others are
/// of two.
const PARTS: [&str; 4] = ["image", "metadata", "rootfs", "rootfs.img"];
/// Of the line that names them.
const MAX_LIST: usize = 4096;
const NO_PART: &str = "the image has no such part";
/// Of an upload's description, in characters.
const MAX_DESCRIPTION: usize = 1024;

/// One file of an image.
#[derive(Deserialize, Serialize, ToSchema)]
pub struct ImageFile {
    /// `image` for an image of one file; else `metadata`, and `rootfs` or
    /// `rootfs.img`.
    pub part: String,
    /// What Incus calls the file.
    #[serde(alias = "file")]
    pub name: String,
}

#[derive(Serialize, ToSchema)]
pub struct ImageFiles {
    pub files: Vec<ImageFile>,
}

/// The arguments of the stream, for an image that may be asked for.
async fn arguments(
    state: &AppState,
    host: &str,
    project: &Project,
    fingerprint: &str,
) -> Result<Value, ApiError> {
    checked_path(state, host, project, fingerprint).await?;
    let mut args = json!({"fingerprint": fingerprint});
    if !project.is_default() {
        args["project"] = json!(project.name());
    }
    Ok(args)
}

/// The next bytes of `stream`, which may take `quiet`; `None` at its end, when
/// the agent had all.
pub(crate) async fn next(stream: &AgentStream, quiet: Duration) -> Result<Option<Bytes>, ApiError> {
    loop {
        match timeout(quiet, stream.next()).await {
            Err(_) => return Err(ApiError::HOST_TIMEOUT),
            Ok(StreamEvent::Opened) => {}
            Ok(StreamEvent::Data(bytes)) => return Ok(Some(bytes)),
            Ok(StreamEvent::Closed { error: None, .. }) => return Ok(None),
            Ok(StreamEvent::Closed { error: Some(e), .. }) => return Err(files::refused(e)),
        }
    }
}

/// The files of the image that `args` name.
async fn parts(state: &AppState, host: &str, args: Value) -> Result<Vec<ImageFile>, ApiError> {
    #[derive(Deserialize)]
    struct Line {
        parts: Vec<ImageFile>,
    }
    let stream = files::open(&state.registry, host, KIND, args).await?;
    let mut line = Vec::new();
    while let Some(bytes) = next(&stream, STALLED).await? {
        stream.ack(bytes.len());
        line.extend_from_slice(&bytes);
        if line.len() > MAX_LIST {
            return Err(ApiError::agent_error("its list of files is too long"));
        }
    }
    let line: Line = serde_json::from_slice(&line)
        .map_err(|e| ApiError::agent_error(format!("malformed image.download reply: {e}")))?;
    Ok(line.parts)
}

/// Pass on all that comes, `bytes` first.
pub(crate) async fn send(
    stream: AgentStream,
    mut bytes: Bytes,
    tx: &mpsc::Sender<Bytes>,
    quiet: Duration,
) -> Result<(), String> {
    loop {
        let len = bytes.len();
        tx.send_timeout(bytes, STALLED)
            .await
            .map_err(|_| "the client stopped reading")?;
        // There is room for one more piece here, no matter how slow the client.
        stream.ack(len);
        match next(&stream, quiet).await {
            Ok(Some(more)) => bytes = more,
            Ok(None) => return Ok(()),
            Err(e) => return Err(e.message.into_owned()),
        }
    }
}

/// Without chunks, a body of unknown size ends with its connection.
pub(crate) fn check_chunked(version: Version) -> Result<(), ApiError> {
    if version < Version::HTTP_11 {
        return Err(ApiError {
            status: StatusCode::HTTP_VERSION_NOT_SUPPORTED,
            code: "bad_request",
            message: "a download needs HTTP/1.1: set the proxy to use it".into(),
        });
    }
    Ok(())
}

/// `GET .../local-images/{fingerprint}/files` → [`ImageFiles`].
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/local-images/{fingerprint}/files",
    operation_id = "listLocalImageFiles",
    summary = "The files of an image",
    description = "One, or two for an image that is kept as two. Needs a fresh TOTP code, as the download does.",
    tag = "images",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("fingerprint" = String, Path, description = "Of the image: 12 to 64 hex digits"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "Its files", body = ImageFiles),
        (status = 400, description = "Bad fingerprint or project", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No TOTP code in the last 10 minutes (`reauth_required`), or an API key (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host or image", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus failed (`incus_error`, with its message)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
pub async fn files(
    State(state): State<AppState>,
    _user: FreshAuthUser,
    Path((host, fingerprint)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<Response, ApiError> {
    let args = arguments(&state, &host, &project, &fingerprint).await?;
    let files = parts(&state, &host, args).await?;
    let headers = [(header::CACHE_CONTROL, "no-store")];
    Ok((headers, Json(ImageFiles { files })).into_response())
}

/// `GET .../local-images/{fingerprint}/files/{part}`: the file itself. A plain
/// `GET`, so a browser can save it with its cookie.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/local-images/{fingerprint}/files/{part}",
    operation_id = "downloadLocalImage",
    summary = "Download a file of an image",
    description = "Its size isn't said beforehand. The connection is cut if it can't be sent whole. Needs a fresh TOTP code.",
    tag = "images",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("fingerprint" = String, Path, description = "Of the image: 12 to 64 hex digits"),
        ("part" = String, Path, description = "`image`, `metadata`, `rootfs` or `rootfs.img`, as the list of files has it"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "The file", content_type = "application/octet-stream", body = Vec<u8>),
        (status = 400, description = "Bad fingerprint or project", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No TOTP code in the last 10 minutes (`reauth_required`), or an API key (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host, image or part of it", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus failed (`incus_error`, with its message)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
        (status = 505, description = "HTTP/1.0, as from a proxy set up so: a cut file would look whole", body = ErrorResponse),
    ),
)]
pub async fn download(
    State(state): State<AppState>,
    _user: FreshAuthUser,
    Path((host, fingerprint, part)): Path<(String, String, String)>,
    InProject(project): InProject,
    version: Version,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    check_chunked(version)?;
    if !PARTS.contains(&part.as_str()) {
        return Err(ApiError::not_found(NO_PART));
    }
    let mut args = arguments(&state, &host, &project, &fingerprint).await?;
    let mut guard = SessionGuard::new(&state, &headers)?;
    // For the file's name, which the stream of its bytes doesn't say.
    let files = parts(&state, &host, args.clone()).await?;
    let file = files.into_iter().find(|file| file.part == part);
    let name = file.ok_or_else(|| ApiError::not_found(NO_PART))?.name;

    args["part"] = part.into();
    let stream = files::open(&state.registry, &host, KIND, args).await?;
    // What fails before the first byte still gets a proper answer.
    let first = next(&stream, STALLED).await?;
    let first = first.ok_or_else(|| ApiError::agent_error("it sent nothing"))?;
    Ok(files::attachment(&name, |tx| async move {
        tokio::select! {
            biased;
            () = guard.ended() => Err("access ended".to_owned()),
            sent = send(stream, first, &tx, STALLED) => sent,
        }
    }))
}

/// `?description=&vm=&metadata_size=` of an upload.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Upload {
    /// At most 1024 characters, none of them a control character. Written once
    /// the image is there; left out or empty, it keeps what its metadata says.
    #[param(nullable = false)]
    description: Option<String>,
    /// Of two files, the second is a VM's disk, not a container's root file
    /// system. Says nothing of one file.
    #[param(nullable = false)]
    vm: Option<bool>,
    /// The body is two files joined, the metadata and then the root file system
    /// or VM disk: the length of the first. Left out, it is one file.
    #[param(nullable = false)]
    metadata_size: Option<u64>,
}

/// `PUT /api/v1/hosts/{host}/local-image-uploads/{alias}` → `202 {job_id}` once
/// Incus has all of it. Ends with the session.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/local-image-uploads/{alias}",
    operation_id = "uploadLocalImage",
    summary = "Upload an image",
    description = "The body is the unified file, or the metadata file and the disk file joined. The answer comes once Incus has all of it; the job is what Incus then does with it, and then writes the description. A part leaves nothing behind. Needs a fresh TOTP code.",
    tag = "images",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("alias" = String, Path, description = "Name of the new image, as for a publish; a `/` in it is sent as `%2F`"),
        ProjectQuery,
        Upload,
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = 202, description = "Incus has it and works on it", body = ActionResponse),
        (status = 400, description = "Bad name, project or query, an empty file, or no room for it; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No TOTP code in the last 10 minutes (`reauth_required`), an API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or project", body = ErrorResponse),
        (status = 408, description = "The upload stopped for a minute", body = ErrorResponse),
        (status = 409, description = "The image name is taken (`conflict`), the host is not online (`host_offline`) or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 411, description = "No Content-Length", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
#[allow(clippy::too_many_arguments)]
pub async fn upload(
    State(state): State<AppState>,
    FreshAuthUser(user): FreshAuthUser,
    Path((host, alias)): Path<(String, String)>,
    InProject(project): InProject,
    query: Result<Query<Upload>, QueryRejection>,
    headers: HeaderMap,
    file: Body,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let mut guard = SessionGuard::new(&state, &headers)?;
    let mut file = Pieces::new(file);
    let sent = tokio::select! {
        biased;
        () = guard.ended() => return Err(ApiError::UNAUTHORIZED),
        sent = import(&state, &host, &project, &alias, query, &headers, &mut file) => sent,
    };
    let (operation, description) = match sent {
        Ok(sent) => sent,
        Err(e) => {
            file.drain().await;
            return Err(e);
        }
    };
    let job = NewJob::new("image.upload", &host)
        .target(&alias)
        .project(&project);
    let registry = state.registry.clone();
    let write = async move {
        let made = incus::wait_for(&registry, &host, &operation).await;
        let made = made.map_err(|e| explained(failed(&e, true)))?;
        match description.is_empty() {
            true => Ok(()),
            false => describe(&registry, &host, &project, &made, &description).await,
        }
    };
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, write))
}

/// The job's message, with what is missing where Incus's text doesn't say it:
/// metadata alone has no type.
fn explained(why: String) -> String {
    match why == "Invalid instance type" {
        true => {
            format!("{why}: the file has no root file system; an image of two files needs both")
        }
        false => why,
    }
}

/// Give the image that the operation `made` its description. Not with the
/// upload: Incus 7.0.2 panics on that if the image's metadata has no
/// properties. Its `PATCH` merges them and keeps the rest.
async fn describe(
    registry: &Registry,
    host: &str,
    project: &Project,
    made: &Value,
    description: &str,
) -> Result<(), String> {
    const WITHOUT: &str = "the image was stored without its description";
    let fingerprint = made["metadata"]["fingerprint"].as_str();
    // It goes into a path.
    let fingerprint = fingerprint.filter(|f| check_fingerprint("fingerprint", f).is_ok());
    let Some(fingerprint) = fingerprint else {
        return Err(format!("Incus gave no fingerprint ({WITHOUT})"));
    };
    let path = project.path(&format!("/1.0/images/{fingerprint}"));
    let body = json!({"properties": {"description": description}});
    let wrote = incus::call(registry, host, "PATCH", &path, Some(body)).await;
    wrote.map(drop).map_err(|e| match is_lost(&e) {
        true => format!(
            "{} (the image was stored; its description may not have been saved)",
            e.message
        ),
        false => format!("{} ({WITHOUT})", e.message),
    })
}

/// Pass the file on to Incus: the operation that makes the image of it, and the
/// description that it is to get.
async fn import(
    state: &AppState,
    host: &str,
    project: &Project,
    alias: &str,
    query: Result<Query<Upload>, QueryRejection>,
    headers: &HeaderMap,
    file: &mut Pieces,
) -> Result<(String, String), ApiError> {
    // All of it before it goes into a header, a path or a body of Incus's.
    check_new_alias("alias", alias)?;
    let Query(query) = query.map_err(|_| {
        ApiError::BAD_QUERY
            .with_message("bad query parameters: vm is true or false, metadata_size a number")
    })?;
    let description = query.description.unwrap_or_default();
    if description.chars().count() > MAX_DESCRIPTION || description.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "description: at most 1024 characters, none of them a control character",
        ));
    }
    let size = content_length(headers)?;
    if size == 0 {
        return Err(ApiError::bad_request("the file is empty"));
    }
    let first = query.metadata_size;
    if first.is_some_and(|first| first == 0 || first >= size) {
        return Err(ApiError::bad_request(
            "metadata_size: the length of the first of two files, so less than the whole",
        ));
    }
    target::check_host(state, host).await?;
    target::check_project(state, host, project)?;
    check_free(&state.registry, host, project, alias).await?;

    let vm = query.vm.unwrap_or_default();
    let mut args = json!({"alias": alias, "vm": vm, "size": size});
    if let Some(first) = first {
        args["metadata_size"] = first.into();
    }
    if !project.is_default() {
        args["project"] = json!(project.name());
    }
    // The agent looks for room before it starts.
    let stream = files::open(&state.registry, host, "image.upload", args).await?;
    let sent = operation(&stream, file, size).await;
    let operation = sent.map_err(|mut e| {
        // Incus may have had all of it then, and unless it said no, kept it.
        let refused = matches!(e.code, INCUS_ERROR | "not_found" | "bad_request");
        if file.taken() >= size && !refused {
            e.message = format!("{} (the image may exist)", e.message).into();
        }
        e
    })?;
    Ok((operation, description))
}

/// Send the whole file: the operation that the agent gives for it.
async fn operation(stream: &AgentStream, file: &mut Pieces, size: u64) -> Result<String, ApiError> {
    #[derive(Deserialize)]
    struct Line {
        operation: String,
    }
    let said = send_upload(stream, file, size).await?;
    let line: Line = serde_json::from_slice(&said)
        .map_err(|e| ApiError::agent_error(format!("malformed image.upload reply: {e}")))?;
    Ok(line.operation)
}
