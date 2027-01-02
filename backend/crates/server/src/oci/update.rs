//! `/api/v1/hosts/{host}/instances/{name}/oci`: whether a container's tag has a
//! newer image, and updating to it, as a job.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use serde::Serialize;
use serde_json::{Map, Value};
use url::Url;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::incus;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::{Allow, ReadInstances, WriteInstances};
use crate::networks::is_true;
use crate::oci;
use crate::oci::exclusive::put_aside;
use crate::oci::image::ImageRef;
use crate::oci::lock::Claim;
use crate::oci::parking::parked;
use crate::oci::steps::{
    AUTOSTART, Change, DEFAULTS, DIGEST, IMAGE, NEW_FOR, PREVIOUS_OF, Target, config_value,
    in_the_way, is_disposable, is_kept_for, is_same, is_version, missing, uuid,
};
use crate::oci::swap::{StopBy, swap_from};
use crate::projects::{InProject, Project, ProjectQuery};

#[derive(Serialize, ToSchema)]
pub struct UpdateCheck {
    /// Such as `docker.io/library/redis:7`.
    pub image: String,
    /// The digest the container was made from; null if it isn't recorded.
    #[schema(required = true)]
    pub running_digest: Option<String>,
    /// What the tag points to now.
    pub latest_digest: String,
    pub update_available: bool,
}

/// Where a container's image comes from.
struct Source {
    image: ImageRef,
    /// The `registries.url`, as Incus gets it.
    server: String,
    url: Url,
}

/// Read the instance, which must be one made by the hub.
async fn read(
    state: &AppState,
    host: &str,
    project: &Project,
    name: &str,
) -> Result<(Value, Source), ApiError> {
    let path = project.path(&format!("/1.0/instances/{name}"));
    let record = incus::get(&state.registry, host, &path).await?;
    let image = ImageRef::parse(config_value(&record, IMAGE)).ok_or(ApiError::NOT_UPDATABLE)?;
    let server = oci::registry_url(state, &image.registry)
        .await?
        .ok_or(ApiError::NOT_UPDATABLE)?;
    let url = Url::parse(&server).map_err(ApiError::internal)?;
    Ok((record, Source { image, server, url }))
}

/// `GET .../{name}/oci/update-check` → [`UpdateCheck`], asked live.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/oci/update-check",
    operation_id = "checkUpdate",
    summary = "Look for a newer image of an OCI container",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "The digests", body = UpdateCheck),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host or instance, or the registry has no such image (`image_not_found`)", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or HaruIncus didn't make the container (`not_updatable`)", body = ErrorResponse),
        (status = 429, description = "The registry's rate limit is reached (`rate_limited`)", body = ErrorResponse),
        (status = 502, description = "No good answer from the registry (`registry_error`) or Incus (`incus_error`)", body = ErrorResponse),
    ),
)]
pub async fn check(
    State(state): State<AppState>,
    _caller: Allow<ReadInstances>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<impl IntoResponse, ApiError> {
    target::check(&state, &host, &project, &name).await?;
    let (record, source) = read(&state, &host, &project, &name).await?;
    let latest = state.oci.digest(&source.url, &source.image).await?;
    let running = record["config"][DIGEST].as_str();
    let check = UpdateCheck {
        image: source.image.to_string(),
        running_digest: running.map(str::to_owned),
        update_available: running != Some(latest.as_str()),
        latest_digest: latest,
    };
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(check),
    ))
}

/// Whether Incus deletes nothing of this instance, by its own config or a
/// profile's.
pub(crate) fn is_protected(record: &Value) -> bool {
    is_true(record["expanded_config"]["security.protection.delete"].as_str())
}

/// What a version was made by. Only an update, or a create from a registry,
/// marks the image.
pub(super) fn last_swap(record: &Value) -> &'static str {
    match config_value(record, IMAGE) {
        "" => "rebuild",
        _ => "update",
    }
}

/// Why the instance can't be swapped, if so. `to` is what the swap is for.
pub(super) fn refusal(name: &str, record: &Value, to: &str) -> Option<String> {
    let status = record["status"].as_str().unwrap_or_default();
    let kept_for = config_value(record, PREVIOUS_OF);
    let new_for = config_value(record, NEW_FOR);
    let is_vm = record["type"] == "virtual-machine";
    if record["ephemeral"] == true {
        let what = if is_vm { "VM" } else { "container" };
        Some(format!("an ephemeral {what} is deleted when it stops"))
    } else if status == "Frozen" {
        Some("it is Frozen; resume or stop it first".into())
    } else if !matches!(status, "Running" | "Stopped") {
        Some(format!("it is {status}; start or stop it first"))
    } else if name.len() > 59 {
        Some("its name is over 59 characters".into())
    } else if is_version(record, name) {
        Some(format!(
            "its last {} was cut short; roll back first",
            last_swap(record)
        ))
    } else if !kept_for.is_empty() {
        Some(format!("it is the kept version of {kept_for}"))
    } else if !new_for.is_empty() {
        Some(format!("it is the unfinished new version of {new_for}"))
    } else if is_protected(record) {
        // An update deletes the last kept version, which a rollback would make
        // of this one.
        Some(format!("delete protection is on; turn it off to {to}"))
    } else {
        None
    }
}

/// The config for the next version: without what belongs to this one
/// instance, and without what Incus copied from the image, so that the new
/// image's values apply. It is marked as unfinished and doesn't start at boot:
/// a leftover would run beside this one, on the same volumes.
pub(super) fn next_config(name: &str, record: &Value) -> Map<String, Value> {
    let defaults: Map<String, Value> =
        serde_json::from_str(config_value(record, DEFAULTS)).unwrap_or_default();
    let config = record["config"].as_object().into_iter().flatten();
    let mut next: Map<String, Value> = config
        .filter(|(key, value)| {
            let own = ["volatile.", "image.", "user.incusui."]
                .iter()
                .any(|prefix| key.starts_with(prefix));
            let from_image = key.starts_with("oci.") && defaults.get(*key) == Some(*value);
            !own && !from_image
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    next.insert(NEW_FOR.into(), name.into());
    if let Some(own) = next.insert("boot.autostart".into(), "false".into()) {
        next.insert(AUTOSTART.into(), own);
    }
    next
}

/// Whether `now` is the instance `before` with nothing changed that the new
/// version was made from.
fn is_unchanged(before: &Value, now: &Value) -> bool {
    let config = |record: &Value| {
        let mut config = record["config"].as_object().cloned().unwrap_or_default();
        config.retain(|key, _| !key.starts_with("volatile."));
        config
    };
    is_same(now, uuid(before))
        && config(before) == config(now)
        && ["devices", "profiles", "description"]
            .iter()
            .all(|key| before[key] == now[key])
}

/// Read `name` again, as the download may have taken minutes: the new version
/// was made from the record `before`. From here on nothing else writes to it,
/// and what still does is waited for: also what the hub has no job for.
async fn read_again(
    target: &Target,
    claim: &Claim,
    name: &str,
    before: &Value,
) -> Result<Value, String> {
    if !claim.lock_container(target.state.link_wait).await {
        return Err(ApiError::WRITE_RUNNING.message.into());
    }
    let (old, new) = (format!("{name}-old"), format!("{name}-new"));
    target.wait_idle(&[name, &old, &new]).await?;
    let now = target.read(name).await?;
    now.filter(|now| refusal(name, now, "update").is_none() && is_unchanged(before, now))
        .ok_or_else(|| "it was changed during the download; try again".into())
}

/// Delete a leftover `<name>-new`.
pub(super) fn delete_new(name: &str) -> Change {
    Change::Delete {
        name: format!("{name}-new"),
        mark: NEW_FOR,
        of: name.to_owned(),
    }
}

/// Delete something of this job's own; a failure is only logged.
pub(super) async fn clean_up(target: &Target, delete: &Change) {
    if let Err(e) = target.ensure(delete).await {
        tracing::warn!("cleaning up on host {}: {delete:?}: {e}", target.host);
    }
}

/// Keep the values of the instance's env and its cloud-init text out of errors,
/// those of its profiles too.
pub(crate) fn hide_secrets(target: &mut Target, record: &Value) {
    if let Some(config) = record["expanded_config"].as_object() {
        target.hide_secrets(config);
    }
}

/// Whether `<name>-old` and `<name>-new` are free or may be deleted. `what` is
/// "an update" or "a rebuild", which does that.
pub(super) async fn check_places(
    target: &Target,
    name: &str,
    record: &Value,
    what: &str,
) -> Result<(), String> {
    let (old, new) = (format!("{name}-old"), format!("{name}-new"));
    for (other, mark) in [(&old, PREVIOUS_OF), (&new, NEW_FOR)] {
        let found = target.read(other).await?;
        if found
            .as_ref()
            .is_some_and(|r| !is_disposable(r, mark, name))
        {
            return Err(in_the_way(other));
        }
        let Some(found) = found.filter(|_| mark == PREVIOUS_OF) else {
            continue;
        };
        // Kept for a container that is gone: it may be all that is left of it.
        if !is_kept_for(&found, record) {
            return Err(in_the_way(other));
        }
        // Else the swap would stop the container before Incus refuses.
        if is_protected(&found) {
            return Err(format!(
                "delete protection is on for {other}, which {what} deletes; turn it off first"
            ));
        }
    }
    Ok(())
}

/// Swap in `<name>-new`, made from the record `before` of `name`. It is deleted
/// if that fails.
pub(super) async fn swap_in(
    mut target: Target,
    claim: &Claim,
    name: &str,
    before: &Value,
    stop_by: StopBy,
) -> Result<(), String> {
    let new = format!("{name}-new");
    let record = match read_again(&target, claim, name, before).await {
        Ok(record) => record,
        Err(why) => {
            clean_up(&target, &delete_new(name)).await;
            return Err(why);
        }
    };
    hide_secrets(&mut target, &record);

    let start = record["status"] == "Running";
    let swapped = swap_from(&target, name, &record, &new, start, stop_by).await;
    if swapped.is_err() {
        // Only once the old version is `name` again and unmarked: until then
        // the swap is half undone, and what is left of it is for a repair.
        let current = target.read(name).await;
        if matches!(current, Ok(Some(r)) if is_same(&r, uuid(&record)) && !is_version(&r, name)) {
            clean_up(&target, &delete_new(name)).await;
        }
    }
    swapped
}

/// The `instance.update` job.
async fn run(mut target: Target, name: String, source: Source, claim: Claim) -> Result<(), String> {
    let record = target.read(&name).await?.ok_or_else(|| missing(&name))?;
    if let Some(why) = refusal(&name, &record, "update") {
        return Err(why);
    }
    let digest = target
        .state
        .oci
        .digest(&source.url, &source.image)
        .await
        .map_err(|e| e.to_string())?;
    if config_value(&record, DIGEST) == digest {
        return Err("already up to date".into());
    }
    check_places(&target, &name, &record, "an update").await?;

    hide_secrets(&mut target, &record);
    target.ensure(&delete_new(&name)).await?;
    target.evict(&source.image, &source.server, &digest).await;
    let mut config = next_config(&name, &record);
    if target.is_capped().await? {
        config.extend(parked(&record));
    }
    // Its own only once the current version has given them up.
    let (aside, bare) = put_aside(&record, &target.unshared_blocks(&record).await?);
    config.extend(aside);
    let mut devices = record["devices"].as_object().cloned().unwrap_or_default();
    devices.extend(bare);
    target
        .create_stopped(
            &format!("{name}-new"),
            config,
            devices.into(),
            record["profiles"].clone(),
            record["description"].as_str().unwrap_or_default(),
            &source.image,
            &source.server,
            &digest,
        )
        .await
        .map_err(|e| e.to_string())?;

    swap_in(target, &claim, &name, &record, StopBy::OrForce).await
}

/// `POST .../{name}/oci/update` → `202 {job_id}`: swap in a container of the
/// tag's newest image and keep the current one as `<name>-old`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/oci/update",
    operation_id = "updateInstance",
    summary = "Update an OCI container to the newest image of its tag",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), HaruIncus didn't make the container (`not_updatable`), or an update or rollback of it, or another write on its kept or unfinished version, is running (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    caller: Allow<WriteInstances>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    target::check(&state, &host, &project, &name).await?;
    // First: during a swap there may be no instance of this name to read.
    let claim = state.locks.claim_update(&host, &project.key(&name))?;
    let (_, source) = read(&state, &host, &project, &name).await?;
    let target = Target::new(state.clone(), host.clone(), project.clone());
    let job = NewJob::new("instance.update", &host)
        .target(&name)
        .project(&project)
        .by(&caller);
    let job_id = state.jobs.spawn(job, run(target, name, source, claim));
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}
