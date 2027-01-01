//! One instance in full: `GET /api/v1/hosts/{host}/instances/{name}`. Read
//! live from Incus on every call; nothing here is cached.

use std::time::UNIX_EPOCH;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::instances::model::{InstanceSummary, summary};
use crate::instances::network::{self, Address};
use crate::instances::{read, target};
use crate::keys::access::{Area, Level};
use crate::keys::extract::{Allow, ReadInstances};
use crate::oci::steps::IMAGE;
use crate::projects::{InProject, ProjectQuery};
use crate::storage::volumes;

#[derive(Debug, Serialize, ToSchema)]
pub struct InstanceDetail {
    pub summary: InstanceSummary,
    pub description: String,
    pub architecture: String,
    /// Incus deletes it when it stops.
    pub ephemeral: bool,
    pub profiles: Vec<String>,
    /// Unix seconds.
    #[schema(required = true)]
    pub created_at: Option<i64>,
    /// Unix seconds; null if it never ran.
    #[schema(required = true)]
    pub last_used_at: Option<i64>,
    /// Global addresses of every interface but `lo`.
    pub addresses: Vec<Address>,
    pub disks: Vec<DiskUsage>,
    /// The image an OCI container made by HaruIncus follows, such as
    /// `docker.io/library/redis:7`.
    #[schema(required = true)]
    pub oci_image: Option<String>,
    /// Null unless it is running.
    #[schema(required = true)]
    pub running: Option<RunState>,
    /// Profiles included, by key, without Incus's internal `volatile.*`.
    pub config: Vec<ConfigEntry>,
    /// Profiles included, by name.
    pub devices: Vec<Device>,
    /// True when an API key without `settings: read` asked for the detail;
    /// `config` and `devices` are then empty.
    pub settings_hidden: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DiskUsage {
    pub name: String,
    /// Bytes.
    pub used: u64,
    /// Bytes; null when it has no limit of its own.
    #[schema(required = true)]
    pub total: Option<u64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RunState {
    /// Unix seconds.
    #[schema(required = true)]
    pub started_at: Option<i64>,
    #[schema(required = true)]
    pub processes: Option<u64>,
    /// CPU time used since it started, in nanoseconds.
    pub cpu_ns: u64,
    /// CPU time it may use per second, in nanoseconds.
    #[schema(required = true)]
    pub cpu_allocated: Option<u64>,
    /// Bytes.
    pub memory_used: u64,
    /// Bytes; null when unknown.
    #[schema(required = true)]
    pub memory_total: Option<u64>,
    /// When the hub got these numbers, in unix milliseconds. Two samples give
    /// the CPU load.
    pub sampled_at_ms: i64,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ConfigEntry {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Device {
    pub name: String,
    /// The profile it comes from; left out for the instance's own, and by hubs
    /// that don't tell it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub profile: Option<String>,
    pub props: Vec<ConfigEntry>,
}

/// An RFC 3339 time as unix seconds; `None` for Incus's "never" (year 1).
pub fn unix_seconds(value: &Value) -> Option<i64> {
    let time = OffsetDateTime::parse(value.as_str()?, &Rfc3339).ok()?;
    Some(time.unix_timestamp()).filter(|t| *t > 0)
}

/// A count where Incus says `0` for "unknown" or "no limit".
fn nonzero(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n > 0)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// A JSON object of strings, by key.
pub(super) fn entries(map: &Value) -> Vec<ConfigEntry> {
    let mut all: Vec<ConfigEntry> = map
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| ConfigEntry {
            key: key.clone(),
            value: text(value),
        })
        .collect();
    all.sort_by(|a, b| a.key.cmp(&b.key));
    all
}

fn disks(state: &Value) -> Vec<DiskUsage> {
    let mut all: Vec<DiskUsage> = state["disk"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, disk)| DiskUsage {
            name: name.clone(),
            used: disk["usage"].as_u64().unwrap_or(0),
            total: nonzero(&disk["total"]),
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// The record of `GET /1.0/instances/{name}?recursion=1`; `None` without a name.
fn from_record(
    host_id: &str,
    host_name: &str,
    record: &Value,
    sampled_at_ms: i64,
) -> Option<InstanceDetail> {
    let summary = summary(host_id, host_name, record)?;
    let state = &record["state"];
    let running = (summary.status == "Running").then(|| RunState {
        started_at: unix_seconds(&state["started_at"]),
        processes: state["processes"].as_u64(),
        cpu_ns: state["cpu"]["usage"].as_u64().unwrap_or(0),
        cpu_allocated: nonzero(&state["cpu"]["allocated_time"]),
        memory_used: state["memory"]["usage"].as_u64().unwrap_or(0),
        memory_total: nonzero(&state["memory"]["total"]),
        sampled_at_ms,
    });
    let mut config = entries(&record["expanded_config"]);
    config.retain(|e| !e.key.starts_with("volatile."));
    let mut devices: Vec<Device> = record["expanded_devices"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, props)| Device {
            name: name.clone(),
            // Filled in by [`detail`], which reads the profiles.
            profile: None,
            props: entries(props),
        })
        .collect();
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    Some(InstanceDetail {
        summary,
        description: text(&record["description"]),
        architecture: text(&record["architecture"]),
        ephemeral: record["ephemeral"].as_bool().unwrap_or(false),
        profiles: record["profiles"]
            .as_array()
            .into_iter()
            .flatten()
            .map(text)
            .collect(),
        created_at: unix_seconds(&record["created_at"]),
        last_used_at: unix_seconds(&record["last_used_at"]),
        addresses: network::addresses(record),
        disks: disks(state),
        oci_image: record["config"][IMAGE].as_str().map(str::to_owned),
        running,
        config,
        devices,
        settings_hidden: false,
    })
}

/// `GET /api/v1/hosts/{host}/instances/{name}` → [`InstanceDetail`], read live.
/// Not cached by browsers: the config can hold passwords.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}",
    operation_id = "getInstance",
    summary = "Show an instance with its live state",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "The instance", body = InstanceDetail),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
        (status = 503, description = "The host has too many requests (`busy`)", body = ErrorResponse),
        (status = 504, description = "The host did not answer in time (`timeout`)", body = ErrorResponse),
    ),
)]
pub async fn detail(
    State(state): State<AppState>,
    caller: Allow<ReadInstances>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<impl IntoResponse, ApiError> {
    let host_name = target::check(&state, &host, &project, &name).await?;
    let record = read::one(&state.registry, &host, &project, &name).await?;
    let now_time = state.clock.now();
    let now = now_time.duration_since(UNIX_EPOCH);
    let now_ms = now.map_or(0, |d| d.as_millis() as i64);
    let mut detail = from_record(&host, &host_name, &record, now_ms)
        .ok_or_else(|| ApiError::internal("an instance record without a name"))?;
    if caller
        .key()
        .is_some_and(|k| !k.may(Area::Settings, Level::Read, unix(now_time)))
    {
        detail.config.clear();
        detail.devices.clear();
        detail.settings_hidden = true;
    }
    let inherited = detail
        .devices
        .iter()
        .filter(|d| record["devices"].get(&d.name).is_none())
        .map(|d| d.name.clone())
        .collect();
    // A profile that can't be read now mustn't take the page away: its devices
    // then look like the instance's own, and a detach is still refused.
    if let Ok(mut from) =
        volumes::profiles_of(&state.registry, &host, &project, &record, inherited).await
    {
        for device in &mut detail.devices {
            device.profile = from.remove(&device.name);
        }
    }
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(detail),
    ))
}
