//! Downloading an image of a host: the names of its files, and one of them,
//! streamed through the host's agent. Nothing is kept on the way. Both ask for
//! a fresh code, as an image is a whole disk, passwords too.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Version, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::timeout;
use utoipa::ToSchema;

use super::checked_path;
use crate::agents::streams::{AgentStream, StreamEvent};
use crate::app::AppState;
use crate::auth::extract::FreshAuthUser;
use crate::auth::guard::SessionGuard;
use crate::error::{ApiError, ErrorResponse};
use crate::files::{self, STALLED};
use crate::projects::{InProject, Project, ProjectQuery};

const KIND: &str = "image.download";
/// What the files of an image can be: `image` is its only one, the others are
/// of two.
const PARTS: [&str; 4] = ["image", "metadata", "rootfs", "rootfs.img"];
/// Of the line that names them.
const MAX_LIST: usize = 4096;
const NO_PART: &str = "the image has no such part";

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

/// The next bytes of `stream`; `None` at its end, when the agent had all.
async fn next(stream: &AgentStream) -> Result<Option<Bytes>, ApiError> {
    loop {
        match timeout(STALLED, stream.next()).await {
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
    while let Some(bytes) = next(&stream).await? {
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
async fn send(
    stream: AgentStream,
    mut bytes: Bytes,
    tx: &mpsc::Sender<Result<Bytes, String>>,
) -> Result<(), String> {
    loop {
        let len = bytes.len();
        tx.send_timeout(Ok(bytes), STALLED)
            .await
            .map_err(|_| "the client stopped reading")?;
        // There is room for one more piece here, no matter how slow the client.
        stream.ack(len);
        match next(&stream).await {
            Ok(Some(more)) => bytes = more,
            Ok(None) => return Ok(()),
            Err(e) => return Err(e.message.into_owned()),
        }
    }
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
    // Without chunks, a body of unknown size ends with its connection.
    if version < Version::HTTP_11 {
        return Err(ApiError {
            status: StatusCode::HTTP_VERSION_NOT_SUPPORTED,
            code: "bad_request",
            message: "a download needs HTTP/1.1: set the proxy to use it".into(),
        });
    }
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
    let first = next(&stream).await?;
    let first = first.ok_or_else(|| ApiError::agent_error("it sent nothing"))?;
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(async move {
        let ended = tokio::select! {
            biased;
            () = guard.ended() => Err("access ended".to_owned()),
            sent = send(stream, first, &tx) => sent,
        };
        if let Err(why) = ended {
            // Cuts the connection, so half a file doesn't look like all.
            let _ = tx.send_timeout(Err(why), STALLED).await;
        }
    });
    Ok(files::attachment(&name, rx))
}
