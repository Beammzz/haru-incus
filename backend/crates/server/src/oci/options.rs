//! `GET /api/v1/hosts/{host}/options`: what the create form can pick from,
//! read live.

use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus;
use crate::instances::target;

#[derive(Serialize, ToSchema)]
pub struct HostOptions {
    /// Storage pools, by name.
    pub pools: Vec<String>,
    /// Custom filesystem volumes, by pool then name.
    pub volumes: Vec<VolumeOption>,
}

#[derive(Serialize, ToSchema)]
pub struct VolumeOption {
    pub pool: String,
    pub name: String,
    /// The instances that have it.
    pub used_by: Vec<String>,
}

/// The instance names among `used_by` URLs, which also name profiles and
/// snapshots.
fn instances(used_by: &Value) -> Vec<String> {
    let mut names: Vec<String> = used_by
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|url| {
            let path = url.as_str()?.split('?').next()?;
            let name = path.strip_prefix("/1.0/instances/")?;
            (!name.contains('/')).then(|| name.to_owned())
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// `GET /api/v1/hosts/{host}/options` → `HostOptions`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/options",
    operation_id = "hostOptions",
    summary = "Storage pools and volumes a new container can use",
    tag = "hosts",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "The pools and volumes", body = HostOptions),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn options(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(host): Path<String>,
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
        let path = format!("/1.0/storage-pools/{pool}/volumes/custom?recursion=1");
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
                    used_by: instances(&record["used_by"]),
                });
            }
        }
    }
    volumes.sort_by(|a, b| (&a.pool, &a.name).cmp(&(&b.pool, &b.name)));
    Ok(Json(HostOptions { pools, volumes }))
}
