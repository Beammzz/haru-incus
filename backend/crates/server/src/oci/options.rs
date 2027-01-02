//! `GET /api/v1/hosts/{host}/options`: what the create form can pick from,
//! read live.

use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, IncusError};
use crate::instances::edit::api::{self as edit_api, BuiltInGpu, Gpu};
use crate::instances::target;
use crate::keys::extract::{Allow, ReadInstances};
use crate::projects::{InProject, ProjectQuery};
use crate::storage;

#[derive(Serialize, ToSchema)]
pub struct HostOptions {
    /// Storage pools, by name.
    pub pools: Vec<String>,
    /// Custom filesystem volumes, by pool then name.
    pub volumes: Vec<VolumeOption>,
    /// Whether the host can run VMs.
    pub vms: bool,
    /// Why it can't; only with `vms: false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub no_vms_reason: Option<String>,
    /// Profiles, `default` first, then by name.
    pub profiles: Vec<String>,
    /// Networks that Incus manages, by name.
    pub networks: Vec<String>,
    /// Graphics cards of the host that are on PCI; omitted when there are none or Incus can't tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub gpus: Option<Vec<Gpu>>,
    /// Those that aren't on PCI; omitted if Incus can't tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub built_in_gpus: Option<Vec<BuiltInGpu>>,
}

#[derive(Serialize, ToSchema)]
pub struct VolumeOption {
    pub pool: String,
    pub name: String,
    /// The instances that have it.
    pub used_by: Vec<String>,
}

const NO_VMS: &str = "This host can't run VMs";

/// Whether the host can run VMs; the inner error says why not.
pub async fn vm_support(registry: &Registry, host: &str) -> Result<Result<(), String>, IncusError> {
    let server = incus::get(registry, host, "/1.0").await?;
    // Such as `lxc | qemu`: what Incus found to work when it started.
    let drivers = server["environment"]["driver"].as_str().unwrap_or("");
    if drivers.split('|').any(|driver| driver.trim() == "qemu") {
        return Ok(Ok(()));
    }
    // Only for a better text, so a failure here doesn't matter.
    let warnings = incus::get(registry, host, "/1.0/warnings?recursion=1")
        .await
        .unwrap_or_default();
    let reason = warnings
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["type"] == "Instance type not operational")
        .filter_map(|w| w["last_message"].as_str())
        // The same type of warning is used for containers.
        .find(|m| !m.is_empty() && !m.to_lowercase().contains("lxc"));
    Ok(Err(reason.unwrap_or(NO_VMS).to_owned()))
}

/// The names of the records at `path` that `keep` accepts, sorted.
async fn names(
    registry: &Registry,
    host: &str,
    path: &str,
    keep: impl Fn(&Value) -> bool,
) -> Result<Vec<String>, IncusError> {
    let records = incus::get(registry, host, path).await?;
    let mut names: Vec<String> = records
        .as_array()
        .into_iter()
        .flatten()
        .filter(|record| keep(record))
        .filter_map(|record| Some(record["name"].as_str()?.to_owned()))
        .collect();
    names.sort();
    Ok(names)
}

/// `GET /api/v1/hosts/{host}/options` → `HostOptions`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/options",
    operation_id = "hostOptions",
    summary = "What a new instance on the host can use",
    tag = "hosts",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id"), ProjectQuery),
    responses(
        (status = 200, description = "What there is to pick", body = HostOptions),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn options(
    State(state): State<AppState>,
    _caller: Allow<ReadInstances>,
    Path(host): Path<String>,
    InProject(project): InProject,
) -> Result<Json<HostOptions>, ApiError> {
    target::check_host(&state, &host).await?;
    let urls = incus::get(&state.registry, &host, "/1.0/storage-pools").await?;
    let mut pools: Vec<String> = urls
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|url| Some(url.as_str()?.rsplit('/').next()?.to_owned()))
        .collect();
    pools.sort();
    let mut volumes = Vec::new();
    for pool in &pools {
        let path = project.path(&format!(
            "/1.0/storage-pools/{pool}/volumes/custom?recursion=1"
        ));
        let records = incus::get(&state.registry, &host, &path).await?;
        for record in records.as_array().into_iter().flatten() {
            let Some(name) = record["name"].as_str() else {
                continue;
            };
            // Snapshots are listed too, as `<volume>/<snapshot>`.
            if record["content_type"] == "filesystem" && !name.contains('/') {
                volumes.push(VolumeOption {
                    pool: pool.clone(),
                    name: name.to_owned(),
                    used_by: storage::users(&record["used_by"]).0,
                });
            }
        }
    }
    volumes.sort_by(|a, b| (&a.pool, &a.name).cmp(&(&b.pool, &b.name)));
    let support = vm_support(&state.registry, &host).await?;
    let path = project.path("/1.0/profiles?recursion=1");
    let mut profiles = names(&state.registry, &host, &path, |_| true).await?;
    // Stable, so the others stay by name.
    profiles.sort_by_key(|name| name != "default");
    let path = project.path("/1.0/networks?recursion=1");
    let networks = names(&state.registry, &host, &path, |n| n["managed"] == true).await?;
    let cards = edit_api::cards(&state.registry, &host).await;
    Ok(Json(HostOptions {
        pools,
        volumes,
        vms: support.is_ok(),
        no_vms_reason: support.err(),
        profiles,
        networks,
        gpus: (!cards.on_pci.is_empty()).then_some(cards.on_pci),
        built_in_gpus: cards.built_in,
    }))
}
