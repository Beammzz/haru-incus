//! `/api/v1/hosts/{host}/networks`: the networks of a host, read live.

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus;
use crate::instances::target;
use crate::storage;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/hosts/{host}/networks", get(list))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Network {
    pub name: String,
    /// The type Incus gives it, such as `bridge` or `physical`.
    pub kind: String,
    /// Whether Incus manages it.
    pub managed: bool,
    pub description: String,
    pub ipv4: IpSettings,
    pub ipv6: IpSettings,
    /// The settings that are in neither of those.
    pub other: BTreeMap<String, String>,
    /// The instances on it.
    pub instances: Vec<String>,
    /// The profiles that have it.
    pub profiles: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct IpSettings {
    /// The bridge's address with the prefix length; null when off or unset.
    #[schema(required = true)]
    pub address: Option<String>,
    pub nat: bool,
    pub dhcp: bool,
    /// The DHCP ranges; null is the whole subnet.
    #[schema(required = true)]
    pub ranges: Option<String>,
}

/// The keys of `ipv4.` and `ipv6.` that [`IpSettings`] shows.
const SHOWN: [&str; 4] = ["address", "nat", "dhcp", "dhcp.ranges"];

/// The subnet at `key`, `ipv4.address` or `ipv6.address`; `None` for `none` or
/// unset.
pub(crate) fn address<'a>(config: &'a Value, key: &str) -> Option<&'a str> {
    config[key]
        .as_str()
        .filter(|a| !a.is_empty() && *a != "none")
}

fn ip_settings(config: &Value, family: &str) -> IpSettings {
    let value = |key: &str| config[format!("{family}.{key}")].as_str();
    IpSettings {
        address: address(config, &format!("{family}.address")).map(str::to_owned),
        nat: value("nat") == Some("true"),
        dhcp: value("dhcp") != Some("false"),
        ranges: value("dhcp.ranges")
            .filter(|r| !r.is_empty())
            .map(str::to_owned),
    }
}

fn shown(key: &str) -> bool {
    let rest = key
        .strip_prefix("ipv4.")
        .or_else(|| key.strip_prefix("ipv6."));
    rest.is_some_and(|rest| SHOWN.contains(&rest))
}

fn network(record: &Value) -> Option<Network> {
    let kind = record["type"].as_str()?;
    if kind == "loopback" {
        return None;
    }
    let config = &record["config"];
    let other = config
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| !shown(key))
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect();
    let (instances, profiles) = storage::users(&record["used_by"]);
    Some(Network {
        name: record["name"].as_str()?.to_owned(),
        kind: kind.to_owned(),
        managed: record["managed"] == true,
        description: record["description"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        ipv4: ip_settings(config, "ipv4"),
        ipv6: ip_settings(config, "ipv6"),
        other,
        instances,
        profiles,
    })
}

/// `GET /api/v1/hosts/{host}/networks` → `[Network]`.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/networks",
    operation_id = "listNetworks",
    summary = "The networks of a host",
    tag = "networks",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    responses(
        (status = 200, description = "By name, without loopback", body = Vec<Network>),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API keys may not use it (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(host): Path<String>,
) -> Result<Json<Vec<Network>>, ApiError> {
    target::check_host(&state, &host).await?;
    let path = "/1.0/networks?recursion=1";
    let records = incus::get(&state.registry, &host, path).await?;
    let records = records.as_array().into_iter().flatten();
    let mut all: Vec<Network> = records.filter_map(network).collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(all))
}
