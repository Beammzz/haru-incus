//! `/api/v1/hosts/{host}/instances/{name}/rebuild`: a fresh system for a Linux
//! container or VM with the settings it has, as a job. It is a swap, as an
//! update is: the old system stays as `<name>-old`.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::{Image, ImageType, Pick, pick_image};
use crate::incus;
use crate::instances::model::{Kind, kind_of};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::oci::exclusive::put_aside;
use crate::oci::lock::Claim;
use crate::oci::parking::parked;
use crate::oci::steps::Target;
use crate::oci::swap::StopBy;
use crate::oci::update::{check_places, delete_new, hide_secrets, next_config, refusal, swap_in};
use crate::projects::{InProject, ProjectQuery};
use crate::storage;
use crate::transfers::copy::dependent;

/// How long the old system gets to shut down, in seconds. It is never cut off:
/// its disk may be all there is to go back to.
const STOP_SECS: u32 = 60;

/// The image for the new system.
#[derive(Deserialize, ToSchema)]
pub struct RebuildInstance {
    /// An `alias` or `cloud_alias` from `GET /api/v1/hosts/{host}/images`. With
    /// `local`, the fingerprint (12 to 64 hex digits) of an image of the
    /// project, from `GET /api/v1/hosts/{host}/local-images`.
    alias: String,
    /// The image is one that the host keeps, not an app image.
    #[serde(default)]
    local: bool,
}

/// What kind of image the instance takes, or why it can't be rebuilt.
fn check(name: &str, record: &Value) -> Result<ImageType, String> {
    let kind = match kind_of(record) {
        Kind::Oci => return Err("it is an app container; use Update instead".into()),
        Kind::Vm => ImageType::Vm,
        Kind::Container => ImageType::Container,
    };
    if let Some(why) = refusal(name, record, "rebuild") {
        return Err(why);
    }
    match dependent(record).as_slice() {
        [] => Ok(kind),
        part_of_it => Err(format!(
            "it has volumes that are part of it ({}), which can't move to a new system",
            part_of_it.join(", ")
        )),
    }
}

/// Add what a VM of the image can't do without.
fn add_needs(
    record: &Value,
    image: &Image,
    config: &mut Map<String, Value>,
    devices: &mut Map<String, Value>,
) {
    if image.no_secure_boot {
        config.insert("security.secureboot".into(), "false".into());
    }
    let all = record["expanded_devices"].as_object();
    let mut sources = all.into_iter().flatten().map(|(_, d)| &d["source"]);
    if image.agent_disk && !sources.any(|source| source == "agent:config") {
        let is_free = |name: &&str| all.is_none_or(|all| !all.contains_key(*name));
        let name = ["agent", "agent-config"].into_iter().find(is_free);
        let agent = json!({"type": "disk", "source": "agent:config"});
        devices.insert(name.unwrap_or("agent").into(), agent);
    }
}

/// The `instance.rebuild` job, for the instance of `record`.
async fn run(
    mut target: Target,
    name: String,
    record: Value,
    kind: ImageType,
    image: Image,
    claim: Claim,
) -> Result<(), String> {
    hide_secrets(&mut target, &record);
    check_places(&target, &name, &record, "a rebuild").await?;
    target.ensure(&delete_new(&name)).await?;

    let mut config = next_config(&name, &record);
    if target.is_capped().await? {
        config.extend(parked(&record));
    }
    // Its own only once the old system has given them up.
    let (aside, bare) = put_aside(&record, &target.unshared_blocks(&record).await?);
    config.extend(aside);
    let mut devices = record["devices"].as_object().cloned().unwrap_or_default();
    devices.extend(bare);
    if kind == ImageType::Vm {
        add_needs(&record, &image, &mut config, &mut devices);
    }
    let body = json!({
        "name": format!("{name}-new"),
        "type": record["type"],
        "description": record["description"],
        "profiles": record["profiles"],
        "config": config,
        "devices": devices,
        "source": image.source,
    });
    // Not cleaned up if this fails: the name may be someone else's.
    target
        .call("POST", "/1.0/instances", Some(body))
        .await
        .map_err(|e| e.to_string())?;
    swap_in(
        target,
        &claim,
        &name,
        &record,
        StopBy::CleanWithin(STOP_SECS),
    )
    .await
}

/// `POST .../{name}/rebuild {alias, local}` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/rebuild",
    operation_id = "rebuildInstance",
    summary = "Give an instance a fresh system from an image",
    description = "Settings, devices, attached volumes and addresses stay. The old system, with its files and snapshots, stays as the stopped `<name>-old`; the rollback goes back to it. An older `<name>-old` is deleted.",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = RebuildInstance,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name or body, or no such image for this host and type", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), the instance can't be rebuilt as it is, or something else is running on it or one of its versions (`conflict`)", body = ErrorResponse),
        (status = 502, description = "No good answer from the image server (`registry_error`) or Incus (`incus_error`)", body = ErrorResponse),
    ),
)]
pub async fn rebuild(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<RebuildInstance>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let request = storage::volumes::body(request)?;
    target::check(&state, &host, &project, &name).await?;
    // First: during a swap there may be no instance of this name to read.
    let claim = state.locks.claim_update(&host, &project.key(&name))?;
    let path = project.path(&format!("/1.0/instances/{name}"));
    let record = incus::get(&state.registry, &host, &path).await?;
    let kind = check(&name, &record).map_err(ApiError::conflict)?;
    let pick = Pick {
        kind,
        alias: &request.alias,
        local: request.local,
    };
    let image = pick_image(&state, &host, &project, pick).await?;
    let target = Target::new(state.clone(), host.clone(), project.clone());
    let job = NewJob::new("instance.rebuild", &host)
        .target(&name)
        .project(&project);
    let job_id = state
        .jobs
        .spawn(job, run(target, name, record, kind, image, claim));
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}
