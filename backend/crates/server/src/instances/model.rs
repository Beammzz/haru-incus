//! What the app sees of an instance, from Incus's `instances?recursion=2` records.

use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::instances::network::{self, InstanceNetwork};
use crate::oci::steps::{NEW_FOR, PREVIOUS_OF};
use crate::projects::Project;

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
    /// Its Incus project. Together with the host and the name it says which
    /// instance this is.
    #[schema(required = false)]
    pub project: String,
    pub name: String,
    pub kind: Kind,
    /// Incus's `status` as is, for example `Running` or `Stopped`.
    pub status: String,
    /// Global IPv4 addresses from the guest's network state (none when stopped).
    pub ipv4: Vec<String>,
    /// The same addresses, each with its interface and what it is for.
    #[schema(required = false)]
    pub networks: Vec<InstanceNetwork>,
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

/// What the record of an instance is.
pub fn kind_of(record: &Value) -> Kind {
    // An OCI instance is a container to Incus: its config tells.
    if record["config"]["image.type"] == "oci" {
        Kind::Oci
    } else if record["type"] == "virtual-machine" {
        Kind::Vm
    } else {
        Kind::Container
    }
}

/// One record as a summary; `None` without a name.
pub fn summary(host_id: &str, host_name: &str, record: &Value) -> Option<InstanceSummary> {
    let name = record["name"].as_str()?;
    let config = &record["config"];
    let kind = kind_of(record);
    let networks = network::ipv4(record);
    Some(InstanceSummary {
        host_id: host_id.to_owned(),
        host_name: host_name.to_owned(),
        project: Project::of(record).name().to_owned(),
        name: name.to_owned(),
        kind,
        status: record["status"].as_str().unwrap_or_default().to_owned(),
        ipv4: networks.iter().map(|n| n.address.clone()).collect(),
        networks,
        image: config["image.description"].as_str().map(str::to_owned),
        previous_of: config[PREVIOUS_OF].as_str().map(str::to_owned),
        new_for: config[NEW_FOR].as_str().map(str::to_owned),
        stale: false,
    })
}
