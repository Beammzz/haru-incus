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
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus;
use crate::instances::target::{self, ActionResponse};
use crate::oci;
use crate::oci::image::ImageRef;
use crate::oci::steps::{
    Change, DEFAULTS, DIGEST, IMAGE, NEW_FOR, PREVIOUS_OF, Target, config_value, in_the_way,
    is_disposable,
};
use crate::oci::swap::{self, Claim, swap};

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
async fn read(state: &AppState, host: &str, name: &str) -> Result<(Value, Source), ApiError> {
    let path = format!("/1.0/instances/{name}");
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
    ),
    responses(
        (status = 200, description = "The digests", body = UpdateCheck),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host or instance, or the registry has no such image (`image_not_found`)", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or incus-ui didn't make the container (`not_updatable`)", body = ErrorResponse),
        (status = 429, description = "The registry's rate limit is reached (`rate_limited`)", body = ErrorResponse),
        (status = 502, description = "No good answer from the registry (`registry_error`) or Incus (`incus_error`)", body = ErrorResponse),
    ),
)]
pub async fn check(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    target::check(&state, &host, &name).await?;
    let (record, source) = read(&state, &host, &name).await?;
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

/// Why the container can't be swapped, if so.
fn refusal(name: &str, record: &Value) -> Option<String> {
    let status = record["status"].as_str().unwrap_or_default();
    let kept_for = config_value(record, PREVIOUS_OF);
    if record["ephemeral"] == true {
        Some("an ephemeral container is deleted when it stops".into())
    } else if !matches!(status, "Running" | "Stopped") {
        Some(format!("it is {status}; start or stop it first"))
    } else if name.len() > 59 {
        Some("its name is over 59 characters".into())
    } else if !kept_for.is_empty() {
        Some(format!("it is the kept version of {kept_for}"))
    } else {
        None
    }
}

/// The config for the next version: without what belongs to this one
/// instance, and without what Incus copied from the image, so that the new
/// image's values apply.
fn next_config(record: &Value) -> Map<String, Value> {
    let defaults: Map<String, Value> =
        serde_json::from_str(config_value(record, DEFAULTS)).unwrap_or_default();
    let config = record["config"].as_object().into_iter().flatten();
    config
        .filter(|(key, value)| {
            let own = ["volatile.", "image.", "user.incusui."]
                .iter()
                .any(|prefix| key.starts_with(prefix));
            let from_image = key.starts_with("oci.") && defaults.get(*key) == Some(*value);
            !own && !from_image
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The `instance.update` job.
async fn run(
    mut target: Target,
    name: String,
    source: Source,
    _claim: Claim,
) -> Result<(), String> {
    let record = target
        .read(&name)
        .await?
        .ok_or_else(|| format!("there is no {name}"))?;
    if let Some(why) = refusal(&name, &record) {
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
    let (old, new) = (format!("{name}-old"), format!("{name}-new"));
    for (other, mark) in [(&old, PREVIOUS_OF), (&new, NEW_FOR)] {
        let found = target.read(other).await?;
        if found.is_some_and(|r| !is_disposable(&r, mark, &name)) {
            return Err(in_the_way(other));
        }
    }

    if let Some(config) = record["expanded_config"].as_object() {
        target.hide_env(config);
    }
    let delete_new = Change::Delete {
        name: new.clone(),
        mark: NEW_FOR,
        of: name.clone(),
    };
    target.ensure(&delete_new).await?;
    target.evict(&source.image, &source.server, &digest).await;
    let mut config = next_config(&record);
    config.insert(NEW_FOR.into(), name.as_str().into());
    target
        .create_stopped(
            &new,
            config,
            record["devices"].clone(),
            record["profiles"].clone(),
            record["description"].as_str().unwrap_or_default(),
            &source.image,
            &source.server,
            &digest,
        )
        .await
        .map_err(|e| e.to_string())?;

    let swapped = swap(&target, &name, &new, record["status"] == "Running").await;
    if swapped.is_err() {
        // Until `name` is unmarked again, the new one may still have its MACs,
        // which a repair needs.
        let current = target.read(&name).await;
        if matches!(current, Ok(Some(r)) if config_value(&r, PREVIOUS_OF).is_empty())
            && let Err(e) = target.ensure(&delete_new).await
        {
            tracing::warn!("cleaning up {new} on host {}: {e}", target.host);
        }
    }
    swapped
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
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), incus-ui didn't make the container (`not_updatable`), or an update of it is running (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    target::check(&state, &host, &name).await?;
    // First: during a swap there may be no instance of this name to read.
    let claim = swap::claim(&state, &host, &name)?;
    let (_, source) = read(&state, &host, &name).await?;
    let target = Target::new(state.clone(), host.clone());
    let job_id = state
        .jobs
        .spawn("instance.update", &host, run(target, name, source, claim));
    Ok((StatusCode::ACCEPTED, Json(ActionResponse { job_id })))
}
