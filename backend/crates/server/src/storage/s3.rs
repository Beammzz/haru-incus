//! Where a host's S3 listens (`core.storage_buckets_address`), and for whom.

use std::net::{IpAddr, SocketAddr};

use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::networks;

/// The port Incus takes when the address has none.
const PORT: u16 = 8555;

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
        return Some((Some(ip), PORT));
    }
    let port = address.strip_prefix(':')?.parse().ok()?;
    Some((None, port))
}

/// The managed bridge that has `ip`.
fn bridge_of(networks: &Value, ip: IpAddr) -> Option<&str> {
    let has = |config: &Value, key: &str| {
        let subnet = networks::address(config, key);
        let own = subnet.and_then(|s| s.split('/').next()?.parse::<IpAddr>().ok());
        own == Some(ip)
    };
    let networks = networks.as_array().into_iter().flatten();
    networks
        .filter(|n| n["managed"] == true && n["type"] == "bridge")
        .find(|n| has(&n["config"], "ipv4.address") || has(&n["config"], "ipv6.address"))
        .and_then(|n| n["name"].as_str())
}

/// The S3 status from `GET /1.0` and the networks, and the start of a bucket's
/// URL if S3 can be reached.
pub fn status(server: &Value, networks: &Value) -> (S3Status, Option<String>) {
    let address = server["config"]["core.storage_buckets_address"]
        .as_str()
        .filter(|a| !a.is_empty());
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
