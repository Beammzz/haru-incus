//! What the app sees of an instance, from Incus's `instances?recursion=2` records.

use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::oci::steps::{NEW_FOR, PREVIOUS_OF};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Container,
    Vm,
    /// An application container from an OCI image.
    Oci,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct InstanceSummary {
    pub host_id: String,
    pub host_name: String,
    pub name: String,
    pub kind: Kind,
    /// Incus's `status` as is, for example `Running` or `Stopped`.
    pub status: String,
    /// Global IPv4 addresses from the guest's network state (none when stopped).
    pub ipv4: Vec<String>,
    /// The image's description, if it has one.
    #[schema(required = true)]
    pub image: Option<String>,
    /// Set on the version of a container that an update kept: the container's name.
    #[schema(required = true)]
    pub previous_of: Option<String>,
    /// Set on an update's new version until the update is done: the
    /// container's name.
    #[schema(required = true)]
    pub new_for: Option<String>,
    /// The host is offline or its last refresh failed: this may be out of date.
    pub stale: bool,
}

/// The summaries in the metadata of `GET /1.0/instances?recursion=2`. Records
/// without a name are skipped.
pub fn summaries(host_id: &str, host_name: &str, metadata: &Value) -> Vec<InstanceSummary> {
    let Some(records) = metadata.as_array() else {
        return Vec::new();
    };
    records
        .iter()
        .filter_map(|r| summary(host_id, host_name, r))
        .collect()
}

/// One record as a summary; `None` without a name.
pub fn summary(host_id: &str, host_name: &str, record: &Value) -> Option<InstanceSummary> {
    let name = record["name"].as_str()?;
    let config = &record["config"];
    // An OCI instance is a container to Incus: its config tells.
    let kind = if config["image.type"] == "oci" {
        Kind::Oci
    } else if record["type"] == "virtual-machine" {
        Kind::Vm
    } else {
        Kind::Container
    };
    Some(InstanceSummary {
        host_id: host_id.to_owned(),
        host_name: host_name.to_owned(),
        name: name.to_owned(),
        kind,
        status: record["status"].as_str().unwrap_or_default().to_owned(),
        ipv4: ipv4(&record["state"]),
        image: config["image.description"].as_str().map(str::to_owned),
        previous_of: config[PREVIOUS_OF].as_str().map(str::to_owned),
        new_for: config[NEW_FOR].as_str().map(str::to_owned),
        stale: false,
    })
}

/// Global-scope `inet` addresses of every interface but `lo`.
fn ipv4(state: &Value) -> Vec<String> {
    let Some(network) = state["network"].as_object() else {
        return Vec::new();
    };
    network
        .iter()
        .filter(|(nic, _)| nic.as_str() != "lo")
        .flat_map(|(_, nic)| nic["addresses"].as_array().into_iter().flatten())
        .filter(|a| a["family"] == "inet" && a["scope"] == "global")
        .filter_map(|a| a["address"].as_str().map(str::to_owned))
        .collect()
}
