//! Where a host's S3 listens (`core.storage_buckets_address`), and for whom.
//!
//! Incus doesn't start when it can't open this address, and then none of the
//! host's instances can be managed. So the hub only sets one that is there for
//! sure: the IPv4 of a managed bridge, which `networks::apply` keeps right, or
//! all of them.

use std::net::{IpAddr, SocketAddr};

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::routing::put;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::volumes::{Accepted, body};
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, IncusError};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::networks;

const NETWORKS: &str = "/1.0/networks?recursion=1";
const KEY: &str = "core.storage_buckets_address";

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/hosts/{host}/s3", put(set))
}

/// The port that the hub gives S3.
const PORT: u16 = 8555;
/// The port Incus takes when the address has none.
const INCUS_PORT: u16 = 9000;
/// An address that Incus can always open, at any free port, and that only the
/// host itself reaches.
const LOOPBACK: &str = "127.0.0.1:0";

/// Who the S3 address lets in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum S3Mode {
    /// No address: nobody.
    Off,
    /// The address of a managed bridge: the instances on it.
    Bridge,
    /// Every address of the host.
    Everywhere,
    /// An address that no managed bridge has.
    Broken,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct S3Status {
    pub mode: S3Mode,
    /// As Incus has it; null when off.
    #[schema(required = true)]
    pub address: Option<String>,
    /// The bridge that has the address, with `bridge`.
    #[schema(required = true)]
    pub network: Option<String>,
    /// Incus's certificate, which S3 clients have to trust.
    #[schema(required = true)]
    pub certificate: Option<String>,
    /// The host's name in that certificate.
    pub server_name: String,
}

/// The IP and port of `address`; no IP is all of them. `None` if it can't be
/// told.
fn parse(address: &str) -> Option<(Option<IpAddr>, u16)> {
    if let Ok(socket) = address.parse::<SocketAddr>() {
        return Some((Some(socket.ip()), socket.port()));
    }
    let bare = address.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse() {
        return Some((Some(ip), INCUS_PORT));
    }
    let port = address.strip_prefix(':')?.parse().ok()?;
    Some((None, port))
}

fn bridges(networks: &Value) -> impl Iterator<Item = &Value> {
    let networks = networks.as_array().into_iter().flatten();
    networks.filter(|n| n["managed"] == true && n["type"] == "bridge")
}

/// The managed bridge that has `ip`.
fn bridge_of(networks: &Value, ip: IpAddr) -> Option<&str> {
    let has = |n: &Value, key: &str| networks::own_ip(&n["config"], key) == Some(ip);
    bridges(networks)
        .find(|n| has(n, "ipv4.address") || has(n, "ipv6.address"))
        .and_then(|n| n["name"].as_str())
}

/// The address in `GET /1.0`, as Incus has it; `None` when off.
fn address(server: &Value) -> Option<&str> {
    server["config"][KEY].as_str().filter(|a| !a.is_empty())
}

/// The one IP that S3 listens at, and its port, from `GET /1.0`; `None` when it
/// is off or everywhere.
pub(crate) fn own_address(server: &Value) -> Option<(IpAddr, u16)> {
    let (ip, port) = parse(address(server)?)?;
    Some((ip.filter(|ip| !ip.is_unspecified())?, port))
}

/// The S3 status from `GET /1.0` and the networks, and the start of a bucket's
/// URL if S3 can be reached.
pub fn status(server: &Value, networks: &Value) -> (S3Status, Option<String>) {
    let address = address(server);
    let environment = &server["environment"];
    let server_name = environment["server_name"].as_str().unwrap_or_default();
    let mut network = None;
    let (mode, base) = match address.map(parse) {
        None => (S3Mode::Off, None),
        Some(Some((ip, port))) => match ip.filter(|ip| !ip.is_unspecified()) {
            None => {
                let base = format!("https://{server_name}:{port}");
                (S3Mode::Everywhere, Some(base))
            }
            Some(ip) => match bridge_of(networks, ip) {
                Some(bridge) => {
                    network = Some(bridge.to_owned());
                    let base = format!("https://{}", SocketAddr::new(ip, port));
                    (S3Mode::Bridge, Some(base))
                }
                None => (S3Mode::Broken, None),
            },
        },
        Some(None) => (S3Mode::Broken, None),
    };
    let status = S3Status {
        mode,
        address: address.map(str::to_owned),
        network,
        certificate: environment["certificate"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(str::to_owned),
        server_name: server_name.to_owned(),
    };
    (status, base)
}

/// Have S3 listen at `address`; empty is off. Only a job that holds
/// [`Locks::host_wide`](crate::oci::lock::Locks::host_wide) may do it.
pub async fn set_address(state: &AppState, host: &str, address: &str) -> Result<(), IncusError> {
    let body = json!({"config": {KEY: address}});
    incus::call(&state.registry, host, "PATCH", "/1.0", Some(body))
        .await
        .map(drop)
}

/// The message of a job that failed after it had turned S3 off.
pub(crate) fn stays_off(why: &str) -> String {
    format!("{why}, and S3 is off: turn it on again under Storage")
}

/// The message of a job that got no answer when it turned S3 on or off: Incus may
/// have done it.
pub(crate) fn may_be_off(why: &str) -> String {
    format!("{why}, and S3 may be off: look under Storage")
}

/// From off to [`LOOPBACK`], after which nobody else gets in, whatever fails.
///
/// Incus that can't open a new address goes back to the one before. If that was
/// none, it takes it for every address, at port 9000, though its setting says off
/// (seen with 7.0.2). So "off" can be open: from a refusal of this step, or of an
/// address that someone set by hand. Only a change of the setting closes that.
async fn to_loopback(state: &AppState, host: &str) -> Result<(), String> {
    set_address(state, host, LOOPBACK).await.map_err(|e| {
        format!("{e}, and S3 may be open on every address: turn it on and off again under Storage")
    })
}

/// Take away the address that S3 has.
async fn clear(state: &AppState, host: &str) -> Result<(), String> {
    let done = set_address(state, host, "").await;
    done.map_err(|e| match e.http {
        Some(_) => e.message,
        None => may_be_off(&e.message),
    })
}

/// Turn S3 off, also when it is open though its setting says off: to set that
/// again changes nothing in Incus, so it goes over [`LOOPBACK`].
async fn turn_off(state: &AppState, host: &str) -> Result<(), String> {
    let server = incus::get(&state.registry, host, "/1.0").await;
    if address(&server.map_err(|e| e.to_string())?).is_some() {
        return clear(state, host).await;
    }
    to_loopback(state, host).await?;
    let done = set_address(state, host, "").await;
    done.map_err(|e| may_be_off(&e.message))
}

/// [`set_address`] from off, where S3 is again if Incus can't open the address:
/// it then goes back to [`LOOPBACK`], and is turned off.
pub(crate) async fn turn_on(state: &AppState, host: &str, address: &str) -> Result<(), String> {
    to_loopback(state, host).await?;
    let Err(e) = set_address(state, host, address).await else {
        return Ok(());
    };
    if e.http.is_none() {
        // It may be on, at an address that is there.
        return Err(may_be_off(&e.message));
    }
    match set_address(state, host, "").await {
        Ok(()) => Err(stays_off(&e.message)),
        Err(_) => Err(may_be_off(&e.message)),
    }
}

/// Who may reach S3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum NewS3Mode {
    /// Nobody.
    Off,
    /// The instances on a managed bridge, at its IPv4.
    Bridge,
    /// Whoever the firewall lets in. Needs a fresh code.
    Everywhere,
}

#[derive(Deserialize, ToSchema)]
pub struct SetS3 {
    mode: NewS3Mode,
    /// The bridge, with `bridge`. Not needed if only one can be it.
    #[schema(nullable = false)]
    network: Option<String>,
}

/// The IPv4 of the managed bridge `wanted`, or of the only one that has one.
fn bridge_ip(networks: &Value, wanted: Option<&str>) -> Result<IpAddr, String> {
    let all: Vec<(&str, IpAddr)> = bridges(networks)
        .filter_map(|n| {
            let ip = networks::own_ip(&n["config"], "ipv4.address")?;
            Some((n["name"].as_str()?, ip))
        })
        .collect();
    if let Some(wanted) = wanted {
        let found = all.iter().find(|(name, _)| *name == wanted);
        return found.map(|(_, ip)| *ip).ok_or_else(|| {
            format!("network: `{wanted}` is not a managed bridge with an IPv4 address")
        });
    }
    match all.as_slice() {
        [(_, ip)] => Ok(*ip),
        [] => Err("network: the host has no managed bridge with an IPv4 address".into()),
        _ => {
            let names: Vec<String> = all.iter().map(|(name, _)| format!("`{name}`")).collect();
            Err(format!("network: choose one of {}", names.join(", ")))
        }
    }
}

/// The `s3.set` job.
async fn run(state: &AppState, host: &str, req: SetS3) -> Result<(), String> {
    let turn = state.locks.host_wide(host);
    let _turn = turn.lock().await;
    let read = |path| incus::get(&state.registry, host, path);
    let text = |e: IncusError| e.to_string();
    let address = match req.mode {
        NewS3Mode::Off => return turn_off(state, host).await,
        // Read now: before, it could still have changed.
        NewS3Mode::Bridge => {
            let networks = read(NETWORKS).await.map_err(text)?;
            let ip = bridge_ip(&networks, req.network.as_deref())?;
            SocketAddr::new(ip, PORT).to_string()
        }
        NewS3Mode::Everywhere => format!(":{PORT}"),
    };
    let server = read("/1.0").await.map_err(text)?;
    match self::address(&server) {
        Some(now) if now == address => return Ok(()),
        // If Incus can't open the new one, it goes back to the old one, which
        // may be gone.
        Some(_) => clear(state, host).await?,
        None => {}
    }
    turn_on(state, host, &address).await
}

/// `PUT /api/v1/hosts/{host}/s3` → `202 {job_id}`.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/s3",
    operation_id = "setS3",
    summary = "Set who may reach the host's S3",
    tag = "storage",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id")),
    request_body = SetS3,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body, or no bridge to take or more than one", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "`everywhere` without a fresh code (`reauth_required`), an API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn set(
    State(state): State<AppState>,
    user: AuthUser,
    Path(host): Path<String>,
    request: Result<Json<SetS3>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = body(request)?;
    if req.mode == NewS3Mode::Everywhere && !user.fresh {
        return Err(ApiError::REAUTH_REQUIRED);
    }
    if req.mode != NewS3Mode::Bridge && req.network.is_some() {
        return Err(ApiError::bad_request("network: only with the mode bridge"));
    }
    target::check_host(&state, &host).await?;
    if req.mode == NewS3Mode::Bridge {
        let networks = incus::get(&state.registry, &host, NETWORKS).await?;
        bridge_ip(&networks, req.network.as_deref()).map_err(ApiError::bad_request)?;
    }
    let job = NewJob::new("s3.set", &host);
    let app = state.clone();
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        run(&app, &host, req).await
    }))
}
