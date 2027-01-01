//! An instance as one file: out of its host to the device, and from there into
//! a host, both streamed through the agent. Nothing is kept on the way. Both
//! ask for a fresh code: the file holds every file and setting of the
//! instance, passwords too, and one that is put in can carry any setting.

use std::collections::BTreeSet;
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Version};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use utoipa::IntoParams;

use crate::app::AppState;
use crate::auth::extract::FreshAuthUser;
use crate::auth::guard::SessionGuard;
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::files::{self, Pieces, content_length, send_upload};
use crate::incus::{self, INCUS_ERROR, NotDone};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::local_images::transfer::{check_chunked, next, send};
use crate::oci::lock::Claim;
use crate::oci::parking::{is_parked, own_limits};
use crate::oci::steps::{Target, missing};
use crate::projects::{InProject, Project, ProjectQuery, api};
use crate::storage::pool_path;

/// Incus may convert a disk before the first byte of it, or between two files.
pub(crate) const QUIET: Duration = Duration::from_secs(10 * 60);

/// `?snapshots=` of an export.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Export {
    /// Whether they go along; left out, they don't.
    #[param(nullable = false)]
    snapshots: Option<bool>,
}

/// `GET .../instances/{name}/export`. A plain `GET`, so a browser can save it
/// with its cookie.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/export",
    operation_id = "exportInstance",
    summary = "Export an instance to a file",
    description = "A `.tar.gz` that Incus can import. Its size isn't said beforehand. The connection is cut if it can't be sent whole. Attached volumes aren't in it. Needs a fresh TOTP code.",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
        Export,
    ),
    responses(
        (status = 200, description = "The file", content_type = "application/octet-stream", body = Vec<u8>),
        (status = 400, description = "Bad instance name, project or query", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No TOTP code in the last 10 minutes (`reauth_required`), or an API key (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or something has the instance to itself (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus failed (`incus_error`, with its message)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
        (status = 505, description = "HTTP/1.0, as from a proxy set up so: a cut file would look whole", body = ErrorResponse),
    ),
)]
#[allow(clippy::too_many_arguments)]
pub async fn export(
    State(state): State<AppState>,
    _user: FreshAuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    query: Result<Query<Export>, QueryRejection>,
    version: Version,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    check_chunked(version)?;
    let Query(query) = query.map_err(|_| ApiError::BAD_QUERY)?;
    target::check(&state, &host, &project, &name).await?;
    let mut guard = SessionGuard::new(&state, &headers)?;
    // Held as long as the download.
    let write = state.locks.write(&host, &project.key(&name))?;
    let mut args = json!({"name": name, "snapshots": query.snapshots.unwrap_or_default()});
    if !project.is_default() {
        args["project"] = json!(project.name());
    }
    let stream = files::open(&state.registry, &host, "backup.export", args).await?;
    // What fails before the first byte still gets a proper answer.
    let first = next(&stream, QUIET).await?;
    let first = first.ok_or_else(|| ApiError::agent_error("it sent nothing"))?;
    let now = OffsetDateTime::from_unix_timestamp(unix(state.clock.now()));
    let today = now.map_err(anyhow::Error::from)?.date();
    let (year, month, day) = (today.year(), u8::from(today.month()), today.day());
    let file = format!("{name}-{year:04}{month:02}{day:02}.tar.gz");
    Ok(files::attachment(&file, |tx| async move {
        let _write = write;
        tokio::select! {
            biased;
            () = guard.ended() => Err("access ended".to_owned()),
            () = tx.closed() => Err("the client is gone".to_owned()),
            sent = send(stream, first, &tx, QUIET) => sent,
        }
    }))
}

/// `?pool=` of an import.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Import {
    /// The storage pool it goes into.
    pool: String,
}

/// `PUT /api/v1/hosts/{host}/instance-imports/{name}` → `202 {job_id}` once
/// Incus has all of the file. Ends with the session.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/instance-imports/{name}",
    operation_id = "importInstance",
    summary = "Import an instance from a file",
    description = "The body is an exported instance. The answer comes once Incus has all of it; the job is what Incus then does with it. The instance isn't started, has its autostart off, none of HaruIncus's marks and no MAC address that another instance of the host has. Needs a fresh TOTP code.",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Name of the new instance"),
        ProjectQuery,
        Import,
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = 202, description = "Incus has it and works on it", body = ActionResponse),
        (status = 400, description = "Bad name, project or pool, an empty file, or no room for it", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "No TOTP code in the last 10 minutes (`reauth_required`), an API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, project or pool", body = ErrorResponse),
        (status = 408, description = "The upload stopped for a minute", body = ErrorResponse),
        (status = 409, description = "The name is taken or in use (`conflict`), the host is not online (`host_offline`) or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 411, description = "No Content-Length", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
        (status = 503, description = "`busy`: too much is open on this host", body = ErrorResponse),
        (status = 504, description = "`timeout`: no answer in time", body = ErrorResponse),
    ),
)]
#[allow(clippy::too_many_arguments)]
pub async fn import(
    State(state): State<AppState>,
    FreshAuthUser(user): FreshAuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    query: Result<Query<Import>, QueryRejection>,
    headers: HeaderMap,
    file: Body,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let mut guard = SessionGuard::new(&state, &headers)?;
    let mut file = Pieces::new(file);
    let sent = tokio::select! {
        biased;
        () = guard.ended() => return Err(ApiError::UNAUTHORIZED),
        sent = pass_on(&state, &host, &project, &name, query, &headers, &mut file) => sent,
    };
    let (operation, claim) = match sent {
        Ok(sent) => sent,
        Err(e) => {
            file.drain().await;
            return Err(e);
        }
    };
    let job = NewJob::new("instance.import", &host)
        .target(&name)
        .project(&project);
    let there = Target::new(state.clone(), host, project);
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let _claim = claim;
        made(&there, &name, &operation).await
    }))
}

/// Pass the file on to Incus: the operation that makes the instance of it, and
/// the claim on its name.
async fn pass_on(
    state: &AppState,
    host: &str,
    project: &Project,
    name: &str,
    query: Result<Query<Import>, QueryRejection>,
    headers: &HeaderMap,
    file: &mut Pieces,
) -> Result<(String, Claim), ApiError> {
    if !target::valid_new_name(name) {
        return Err(ApiError::bad_request(target::BAD_NEW_NAME));
    }
    let pool = query.map(|Query(query)| query.pool).unwrap_or_default();
    if pool.is_empty() {
        return Err(ApiError::bad_request("pool: not a pool name"));
    }
    let size = content_length(headers)?;
    if size == 0 {
        return Err(ApiError::bad_request("the file is empty"));
    }
    target::check_host(state, host).await?;
    target::check_project(state, host, project)?;
    if !project.is_default() {
        api::read(&state.registry, host, project.name()).await?;
    }
    let claim = state.locks.claim_import(host, &project.key(name))?;
    let there = Target::new(state.clone(), host.to_owned(), project.clone());
    if there.find(name).await?.is_some() {
        return Err(ApiError::conflict(format!(
            "there is already an instance named {name}"
        )));
    }
    let resources = format!("{}/resources", pool_path(&pool));
    let resources = incus::get(&state.registry, host, &resources).await;
    let resources = resources.map_err(|e| match e.http {
        Some(404) => ApiError::not_found("no such pool"),
        _ => e.into(),
    })?;
    let space = &resources["space"];
    // Some drivers give a total of 0.
    if let Some(total) = space["total"].as_u64().filter(|total| *total > 0) {
        let free = total.saturating_sub(space["used"].as_u64().unwrap_or_default());
        if size > free {
            return Err(ApiError::bad_request(format!(
                "the pool has only {} MiB free, the file has {} MiB",
                free >> 20,
                size >> 20
            )));
        }
    }

    let mut args = json!({"name": name, "pool": pool, "size": size});
    if !project.is_default() {
        args["project"] = json!(project.name());
    }
    // The agent looks for room before it starts.
    let stream = files::open(&state.registry, host, "backup.import", args).await?;
    let sent = async {
        #[derive(Deserialize)]
        struct Line {
            operation: String,
        }
        let said = send_upload(&stream, file, size).await?;
        let line: Line = serde_json::from_slice(&said)
            .map_err(|e| ApiError::agent_error(format!("malformed backup.import reply: {e}")))?;
        Ok::<_, ApiError>(line.operation)
    };
    let operation = sent.await.map_err(|mut e| {
        let refused = matches!(e.code, INCUS_ERROR | "not_found" | "bad_request");
        e.message = without_settings(&e.message).into();
        // Incus may have had all of it then, and unless it said no, kept it.
        if file.taken() >= size && !refused {
            e.message = format!(
                "{} ({name} may have been made: if it is there, it was not cleaned up; \
                     delete it)",
                e.message
            )
            .into();
        }
        e
    })?;
    Ok((operation, claim))
}

/// Incus's `text` about a file, unless it may quote what the file sets: env
/// values, cloud-init text and credentials must not reach a job or an error.
pub(crate) fn without_settings(text: &str) -> String {
    const QUOTES: [&str; 6] = [
        "yaml",
        "environment.",
        "cloud-init.",
        "user-data",
        "systemd.credential",
        "smbios11.",
    ];
    let lower = text.to_lowercase();
    match QUOTES.iter().any(|word| lower.contains(word)) {
        true => "Incus refused a setting in the file; the host's Incus log says which".to_owned(),
        false => text.to_owned(),
    }
}

/// The `instance.import` job: wait for Incus, then clean up what it made. It is
/// never started, and never deleted here.
pub(crate) async fn made(there: &Target, name: &str, operation: &str) -> Result<(), String> {
    let registry = &there.state.registry;
    match incus::follow_end(registry, &there.host, operation).await {
        Ok(()) => {}
        Err(NotDone::Failed(e)) => {
            let why = without_settings(&e.message);
            return Err(match there.find(name).await {
                Ok(None) => why,
                _ => format!(
                    "{why}; {name} may be there: if it is this import, it was not cleaned up; \
                     delete it"
                ),
            });
        }
        Err(NotDone::Unknown(e)) => {
            // The name is held meanwhile.
            let _ = there.wait_idle(&[name]).await;
            return Err(format!(
                "{}; {name} may have been made: if it is there, it was not cleaned up; delete it",
                without_settings(&e.message)
            ));
        }
    }
    clean(there, name).await.map_err(|why| {
        format!(
            "{why}; {name} was imported but not cleaned up, and may start when the host does: \
             delete it and import again"
        )
    })
}

/// Take HaruIncus's marks off the instance `name`, and each MAC address that
/// another instance of the host has, and keep it from starting by itself.
///
/// Snapshot configs keep their marks, MACs and `boot.autostart` (restoring
/// one brings them back), and fixed `ipv4.address` / `ipv6.address` values on
/// network cards are left as imported.
async fn clean(there: &Target, name: &str) -> Result<(), String> {
    let record = there.read(name).await?.ok_or_else(|| missing(name))?;
    let all = "/1.0/instances?recursion=1&all-projects=true";
    let all = incus::call(&there.state.registry, &there.host, "GET", all, None).await;
    let all = all.map_err(|e| e.to_string())?;
    let others = all.as_array().into_iter().flatten().filter(|other| {
        let project = other["project"].as_str().unwrap_or("default");
        other["name"] != name || project != there.project.name()
    });
    let taken: BTreeSet<String> = others.flat_map(macs).collect();

    let mut config = Map::new();
    if is_parked(&record) {
        config.extend(own_limits(&record));
    }
    let own = record["config"].as_object().into_iter().flatten();
    for (key, value) in own {
        let is_taken = is_mac_key(key)
            && value
                .as_str()
                .is_some_and(|mac| taken.contains(&mac.to_lowercase()));
        if key.starts_with("user.incusui.") || is_taken {
            config.insert(key.clone(), "".into());
        }
    }
    // Else one that ran when it was exported starts at the host's next boot.
    config.insert("boot.autostart".into(), "false".into());
    let path = format!("/1.0/instances/{name}");
    // A card may also name its MAC address itself; it is sent without it, and
    // Incus makes one up.
    let mut cards = Map::new();
    for (card, device) in record["devices"].as_object().into_iter().flatten() {
        let mac = device["hwaddr"].as_str();
        if mac.is_some_and(|mac| taken.contains(&mac.to_lowercase())) {
            let mut device = device.clone();
            if let Some(device) = device.as_object_mut() {
                device.remove("hwaddr");
            }
            cards.insert(card.clone(), device);
        }
    }
    let mut body = json!({ "config": config });
    if !cards.is_empty() {
        body["devices"] = cards.into();
    }
    match there.send_and_follow("PATCH", &path, Some(body)).await {
        Ok(()) => Ok(()),
        Err(NotDone::Failed(e) | NotDone::Unknown(e)) => Err(without_settings(&e.message)),
    }
}

fn is_mac_key(key: &str) -> bool {
    key.starts_with("volatile.") && key.ends_with(".hwaddr")
}

/// The MAC addresses of an instance's network cards.
fn macs(record: &Value) -> Vec<String> {
    let config = record["config"].as_object().into_iter().flatten();
    let own = config
        .filter(|(key, _)| is_mac_key(key))
        .map(|(_, mac)| mac);
    let devices = record["expanded_devices"].as_object().into_iter().flatten();
    let set = devices.map(|(_, device)| &device["hwaddr"]);
    own.chain(set)
        .filter_map(|mac| mac.as_str())
        .map(str::to_lowercase)
        .collect()
}
