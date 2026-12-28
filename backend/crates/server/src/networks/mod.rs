//! `/api/v1/hosts/{host}/networks`: the networks of a host, read live, and the
//! writes of its bridges. Every write is a job; what it may not do is checked
//! before the `202`.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, segment};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::projects::{InProject, ProjectQuery};
use crate::storage::{self, s3};

type Accepted = (StatusCode, Json<ActionResponse>);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hosts/{host}/networks", get(list).post(create))
        .route(
            "/api/v1/hosts/{host}/networks/{name}",
            patch(update).delete(remove),
        )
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

/// The bridge's own IP in the subnet at `key`. `None` for an IPv6 without a host
/// part, as Incus makes that part itself, and for `0.0.0.0` and `::`, which mean
/// every address to whoever listens there.
pub(crate) fn own_ip(config: &Value, key: &str) -> Option<IpAddr> {
    let family = match key {
        "ipv6.address" => Family::V6,
        _ => Family::V4,
    };
    let cidr = address(config, key)?;
    let (mask, number) = family.subnet(cidr)?;
    if number == 0 || (family == Family::V6 && number & mask == 0) {
        return None;
    }
    cidr.split('/').next()?.parse().ok()
}

/// Whether Incus reads the value as true.
pub(crate) fn is_true(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        ["true", "1", "yes", "on"]
            .iter()
            .any(|t| v.eq_ignore_ascii_case(t))
    })
}

/// Whether Incus reads the value as false; unset is neither.
fn is_false(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        ["false", "0", "no", "off"]
            .iter()
            .any(|f| v.eq_ignore_ascii_case(f))
    })
}

fn ip_settings(config: &Value, family: &str) -> IpSettings {
    let value = |key: &str| config[format!("{family}.{key}")].as_str();
    IpSettings {
        address: address(config, &format!("{family}.address")).map(str::to_owned),
        nat: is_true(value("nat")),
        dhcp: !is_false(value("dhcp")),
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
    params(("host" = String, Path, description = "Host id"), ProjectQuery),
    responses(
        (status = 200, description = "By name, without loopback", body = Vec<Network>),
        (status = 400, description = "Bad project name", body = ErrorResponse),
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
    InProject(project): InProject,
) -> Result<Json<Vec<Network>>, ApiError> {
    target::check_host(&state, &host).await?;
    let path = project.path("/1.0/networks?recursion=1");
    let records = incus::get(&state.registry, &host, &path).await?;
    let records = records.as_array().into_iter().flatten();
    let mut all: Vec<Network> = records.filter_map(network).collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(all))
}

/// The IPv4 or IPv6 settings of a bridge to create or change.
#[derive(Deserialize, ToSchema)]
pub struct IpRequest {
    /// `auto` (a new subnet that Incus picks), `none`, or the bridge's address
    /// with the prefix length. With `none` the other fields count for nothing.
    address: String,
    nat: bool,
    dhcp: bool,
    /// DHCP ranges `FIRST-LAST`, with `,` between them, inside the subnet of an
    /// own address; none is the whole subnet.
    #[schema(nullable = false)]
    ranges: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct CreateNetwork {
    /// 2 to 15 of letters, digits, `.`, `_` and `-`, starting with a letter.
    name: String,
    #[schema(nullable = false)]
    description: Option<String>,
    ipv4: IpRequest,
    ipv6: IpRequest,
}

/// What is left out stays.
#[derive(Deserialize, ToSchema)]
pub struct UpdateNetwork {
    #[schema(nullable = false)]
    description: Option<String>,
    #[schema(nullable = false)]
    ipv4: Option<IpRequest>,
    #[schema(nullable = false)]
    ipv6: Option<IpRequest>,
}

/// A name for a new bridge: it becomes the name of its interface.
fn valid_bridge_name(name: &str) -> bool {
    (2..=15).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    V4,
    V6,
}

impl Family {
    fn key(self) -> &'static str {
        match self {
            Family::V4 => "ipv4",
            Family::V6 => "ipv6",
        }
    }

    /// The address as a number, if it is of this family.
    fn number(self, address: &str) -> Option<u128> {
        match (self, address.parse().ok()?) {
            (Family::V4, IpAddr::V4(a)) => Some(u32::from(a).into()),
            (Family::V6, IpAddr::V6(a)) => Some(a.into()),
            _ => None,
        }
    }

    /// The bits of a host within the subnet of `address/prefix`, and the
    /// address.
    fn subnet(self, cidr: &str) -> Option<(u128, u128)> {
        let (address, prefix) = cidr.split_once('/')?;
        let address = self.number(address)?;
        let bits: u32 = match self {
            Family::V4 => 32,
            Family::V6 => 128,
        };
        let host_bits = bits.checked_sub(prefix.parse().ok()?)?;
        let mask = 1u128.checked_shl(host_bits).map_or(u128::MAX, |m| m - 1);
        Some((mask, address))
    }

    /// Whether a bridge can have the address of this [`Family::subnet`]. For
    /// IPv4 it can't be the subnet's own or its broadcast address, which leaves
    /// none above `/30`; for IPv6, Incus takes the subnet's own and makes the
    /// host part itself, but `::` stands for every address.
    fn usable(self, (mask, address): (u128, u128)) -> bool {
        let host = address & mask;
        match self {
            Family::V4 => host != 0 && host != mask,
            Family::V6 => address != 0,
        }
    }
}

/// Whether what `ip` asks for can be, on a bridge that has the config `now`.
/// The message names the field. What the bridge already has isn't checked again:
/// set by hand, it would block every other edit.
fn check(family: Family, ip: &IpRequest, now: &Value) -> Result<(), ApiError> {
    let key = family.key();
    if ip.address == "none" {
        return Ok(());
    }
    let stays = has(now, &format!("{key}.address"), &ip.address);
    let subnet = family.subnet(&ip.address);
    let usable = subnet.is_some_and(|subnet| family.usable(subnet));
    if !(stays || usable || ip.address == "auto") {
        let (rule, example) = match family {
            Family::V4 => (
                ", up to /30 and not the subnet's first or last",
                "192.0.2.1/24",
            ),
            Family::V6 => (", not '::'", "2001:db8::1/64"),
        };
        return Err(ApiError::bad_request(format!(
            "{key}.address: 'auto', 'none' or an address of this family with its prefix length\
             {rule}, such as {example}"
        )));
    }
    let Some(ranges) = ip.ranges.as_deref().filter(|r| !r.is_empty()) else {
        return Ok(());
    };
    // In another subnet, the same range has to be looked at.
    if stays && has(now, &format!("{key}.dhcp.ranges"), ranges) {
        return Ok(());
    }
    let Some((mask, address)) = subnet else {
        return Err(ApiError::bad_request(format!(
            "{key}.ranges: only with an own address"
        )));
    };
    let inside = |end: &str| family.number(end).filter(|n| n | mask == address | mask);
    let good = ranges.split(',').all(|range| {
        // Incus trims around the ',', not around the '-'.
        range.trim().split_once('-').is_some_and(|(first, last)| {
            inside(first).zip(inside(last)).is_some_and(|(a, b)| a <= b)
        })
    });
    if !good {
        return Err(ApiError::bad_request(format!(
            "{key}.ranges: FIRST-LAST inside the subnet, more than one with ','"
        )));
    }
    Ok(())
}

/// The config keys that `ip` sets, as Incus takes them; `""` is no value.
fn settings(family: Family, ip: &IpRequest) -> Vec<(String, String)> {
    let key = family.key();
    let off = ip.address == "none";
    let ranges = ip.ranges.clone().filter(|_| !off).unwrap_or_default();
    let mut all = vec![("address", ip.address.clone()), ("dhcp.ranges", ranges)];
    if !off {
        all.push(("nat", ip.nat.to_string()));
        all.push(("dhcp", ip.dhcp.to_string()));
    }
    all.into_iter()
        .map(|(name, value)| (format!("{key}.{name}"), value))
        .collect()
}

/// Whether `config` already has `value` at `key`, by what Incus does with an
/// unset one. `auto` is never there: Incus then picks a new subnet.
fn has(config: &Value, key: &str, value: &str) -> bool {
    let now = config[key].as_str();
    match key.split_once('.').map_or(key, |(_, name)| name) {
        "address" => value != "auto" && value == address(config, key).unwrap_or("none"),
        "nat" => is_true(now) == (value == "true"),
        "dhcp" => !is_false(now) == (value == "true"),
        _ => now.unwrap_or_default() == value,
    }
}

/// IPv6 ranges only count with stateful DHCP, so writing them turns it on.
fn make_stateful(new: &mut Map<String, Value>, now: &Value) {
    let ranges = new.get("ipv6.dhcp.ranges").and_then(Value::as_str);
    if ranges.is_some_and(|r| !r.is_empty()) && !is_true(now["ipv6.dhcp.stateful"].as_str()) {
        new.insert("ipv6.dhcp.stateful".into(), "true".into());
    }
}

/// Who uses the network, as a sentence; `None` if nothing does.
fn in_use(network: &Value) -> Option<String> {
    let (instances, profiles) = storage::users(&network["used_by"]);
    let others = network["used_by"].as_array().into_iter().flatten();
    // Other networks, for example: they block a delete as well.
    let others = others
        .filter_map(Value::as_str)
        .filter(|url| storage::users(&json!([url])) == Default::default())
        .map(|url| format!("`{url}`"));
    let users: Vec<String> = instances
        .iter()
        .map(|name| format!("the instance `{name}`"))
        .chain(profiles.iter().map(|name| format!("the profile `{name}`")))
        .chain(others)
        .collect();
    (!users.is_empty()).then(|| format!("it is used by {}", users.join(" and ")))
}

fn network_path(name: &str) -> String {
    format!("/1.0/networks/{}", segment(name))
}

/// The network `name`, which Incus manages.
async fn managed(registry: &Registry, host: &str, name: &str) -> Result<Value, ApiError> {
    let record = incus::get(registry, host, &network_path(name))
        .await
        .map_err(storage::missing("no such network"))?;
    if record["managed"] != true {
        return Err(ApiError::conflict("Incus doesn't manage this network"));
    }
    Ok(record)
}

/// A write to a network that is there.
pub enum Change {
    /// The body of the `PATCH`.
    Update(Value),
    Delete,
}

/// Do `change` to the network `name`. A delete looks again right before whether
/// something has taken the network meanwhile.
///
/// Incus doesn't start when S3 is set to an address that is gone. So when S3 has
/// the address that this change takes away, it is off before, and comes on again
/// at the new one after. Whatever fails or gets lost in between leaves it off.
/// Incus may still be at a write that got no answer in time when the lock is free
/// again, so that an `s3.set` right after could read the address it takes away.
pub async fn apply(state: &AppState, host: &str, name: &str, change: Change) -> Result<(), String> {
    let turn = state.locks.host_wide(host);
    let _turn = turn.lock().await;
    let registry = &state.registry;
    let record = managed(registry, host, name)
        .await
        .map_err(|e| e.message.into_owned())?;
    let deletes = matches!(change, Change::Delete);
    if deletes && let Some(why) = in_use(&record) {
        return Err(why);
    }
    let moved = moved_s3(registry, host, &record, &change).await?;
    if moved.is_some() {
        s3::set_address(state, host, "")
            .await
            .map_err(|e| match e.http {
                Some(_) => format!(
                    "S3 has to be turned off first, which failed, so nothing was changed: {e}"
                ),
                None => s3::may_be_off(&format!("The network wasn't changed: {e}")),
            })?;
    }
    let (method, body) = match change {
        Change::Update(body) => ("PATCH", Some(body)),
        Change::Delete => ("DELETE", None),
    };
    let done = incus::call(registry, host, method, &network_path(name), body).await;
    let Some((key, port)) = moved else {
        return done.map(drop).map_err(|e| e.to_string());
    };
    done.map_err(|e| s3::stays_off(&e.message))?;
    if deletes {
        return Ok(());
    }
    // `auto` is an address by now.
    let record = managed(registry, host, name)
        .await
        .map_err(|e| s3::stays_off(&e.message))?;
    let config = &record["config"];
    if address(config, key).is_none() {
        return Ok(());
    }
    let ip = own_ip(config, key).ok_or_else(|| {
        s3::stays_off("The network was changed, but its new address has no host part for S3")
    })?;
    s3::turn_on(state, host, &SocketAddr::new(ip, port).to_string()).await
}

/// The key of the address in `record` that S3 listens at and `change` takes
/// away, and the port of S3.
async fn moved_s3(
    registry: &Registry,
    host: &str,
    record: &Value,
    change: &Change,
) -> Result<Option<(&'static str, u16)>, String> {
    let now = &record["config"];
    let keys: Vec<&str> = ["ipv4.address", "ipv6.address"]
        .into_iter()
        .filter(|key| own_ip(now, key).is_some())
        .filter(|key| match change {
            Change::Update(body) => {
                let new = body["config"][*key].as_str();
                new.is_some_and(|new| !has(now, key, new))
            }
            Change::Delete => true,
        })
        .collect();
    if keys.is_empty() {
        return Ok(None);
    }
    let server = incus::get(registry, host, "/1.0")
        .await
        .map_err(|e| e.to_string())?;
    let Some((ip, port)) = s3::own_address(&server) else {
        return Ok(None);
    };
    let key = keys.into_iter().find(|key| own_ip(now, key) == Some(ip));
    Ok(key.map(|key| (key, port)))
}

/// [`apply`] as a job of `kind`; without a change the job only succeeds.
fn change_job(
    state: &AppState,
    user: AuthUser,
    kind: &str,
    host: String,
    name: String,
    change: Option<Change>,
) -> Accepted {
    let job = NewJob::new(kind, &host).target(&name);
    let app = state.clone();
    target::spawn_host_job(state, &Caller::Person(user), job, async move {
        match change {
            Some(change) => apply(&app, &host, &name, change).await,
            None => Ok(()),
        }
    })
}

/// `POST /api/v1/hosts/{host}/networks` → `202 {job_id}`: a new bridge.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/networks",
    operation_id = "createNetwork",
    summary = "Create a bridge",
    tag = "networks",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = CreateNetwork,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Path(host): Path<String>,
    request: Result<Json<CreateNetwork>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = storage::volumes::body(request)?;
    if !valid_bridge_name(&req.name) {
        return Err(ApiError::bad_request(
            "name: 2 to 15 letters, digits, '.', '_' or '-', starting with a letter",
        ));
    }
    check(Family::V4, &req.ipv4, &Value::Null)?;
    check(Family::V6, &req.ipv6, &Value::Null)?;
    target::check_host(&state, &host).await?;
    let mut config: Map<String, Value> = settings(Family::V4, &req.ipv4)
        .into_iter()
        .chain(settings(Family::V6, &req.ipv6))
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| (key, value.into()))
        .collect();
    make_stateful(&mut config, &Value::Null);
    let new = json!({
        "name": req.name, "type": "bridge",
        "description": req.description.unwrap_or_default(), "config": config,
    });
    let registry = state.registry.clone();
    let turn = state.locks.host_wide(&host);
    let job = NewJob::new("network.create", &host).target(&req.name);
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        // Incus lists the bridge before it is set up, and removes it if that
        // fails: S3 must not be put on it meanwhile.
        let _turn = turn.lock().await;
        incus::call(&registry, &host, "POST", "/1.0/networks", Some(new))
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    }))
}

/// `PATCH /api/v1/hosts/{host}/networks/{name}` → `202 {job_id}`. Only what
/// differs from the host's settings is sent; with no difference the job succeeds
/// and Incus gets nothing.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/networks/{name}",
    operation_id = "updateNetwork",
    summary = "Change a bridge",
    tag = "networks",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Network name"),
    ),
    request_body = UpdateNetwork,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or the network is unmanaged or no bridge (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    request: Result<Json<UpdateNetwork>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = storage::volumes::body(request)?;
    let families = [(Family::V4, req.ipv4), (Family::V6, req.ipv6)];
    target::check_host(&state, &host).await?;
    let record = managed(&state.registry, &host, &name).await?;
    if record["type"] != "bridge" {
        return Err(ApiError::conflict("only a bridge can be changed here"));
    }
    let now = &record["config"];
    for (family, ip) in &families {
        if let Some(ip) = ip {
            check(*family, ip, now)?;
        }
    }
    let mut config: Map<String, Value> = families
        .iter()
        .filter_map(|(family, ip)| Some(settings(*family, ip.as_ref()?)))
        .flatten()
        .filter(|(key, value)| !has(now, key, value))
        .map(|(key, value)| (key, value.into()))
        .collect();
    make_stateful(&mut config, now);
    let old = record["description"].as_str().unwrap_or_default();
    let description = req.description.as_deref().unwrap_or(old);
    // Incus would clear a description that the request leaves out.
    let change = (description != old || !config.is_empty())
        .then(|| Change::Update(json!({"description": description, "config": config})));
    let kind = "network.update";
    Ok(change_job(&state, user, kind, host, name, change))
}

/// `DELETE /api/v1/hosts/{host}/networks/{name}` → `202 {job_id}`. Only a
/// managed network that nothing uses.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/networks/{name}",
    operation_id = "deleteNetwork",
    summary = "Delete a network that nothing uses",
    tag = "networks",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Network name"),
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or the network is unmanaged or in use (`conflict`, naming the user)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn remove(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
) -> Result<Accepted, ApiError> {
    target::check_host(&state, &host).await?;
    let record = managed(&state.registry, &host, &name).await?;
    if let Some(why) = in_use(&record) {
        return Err(ApiError::conflict(why));
    }
    let change = Some(Change::Delete);
    Ok(change_job(
        &state,
        user,
        "network.delete",
        host,
        name,
        change,
    ))
}
