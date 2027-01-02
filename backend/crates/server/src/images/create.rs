//! Creating a container or VM from an image of the image server, or one that the
//! host keeps, as a job.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::Json;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::session::unix;
use crate::cloud_init;
use crate::error::ApiError;
use crate::images::SERVER;
use crate::images::catalog::server_arch;
use crate::incus;
use crate::instances::detail::ConfigEntry;
use crate::instances::edit::api::{merged as merge_records, takes_a_host_card};
use crate::instances::edit::draft::hidden;
use crate::instances::edit::yaml::{MORE_LINES, named};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::local_images::check_fingerprint;
use crate::oci::create::{PortProtocol, absolute, has_control, mount_path, valid_volume_name};
use crate::oci::options::vm_support;
use crate::oci::steps::{Target, is_lost};
use crate::projects::Project;

#[derive(Deserialize, Serialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImageType {
    Container,
    Vm,
}

/// An extra device attached to a new instance.
#[derive(Deserialize, ToSchema)]
pub struct CreateDevice {
    /// 1 to 63 letters, digits, `.`, `_` or `-`, starting with a letter or digit.
    pub name: String,
    pub device: CreateDeviceSpec,
}

/// What kind of extra device to attach on creation.
#[derive(Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CreateDeviceSpec {
    /// An existing custom filesystem volume in a storage pool.
    #[schema(title = "Volume")]
    Volume {
        pool: String,
        source: String,
        path: String,
        #[serde(default)]
        readonly: bool,
    },
    /// A folder of the host. Needs a fresh TOTP.
    #[schema(title = "HostPath")]
    HostPath {
        source: String,
        path: String,
        #[serde(default)]
        readonly: bool,
    },
    /// A network card.
    #[schema(title = "Nic")]
    Nic {
        network: String,
        managed: bool,
        #[schema(value_type = Option<String>, nullable = false)]
        ipv4: Option<Ipv4Addr>,
        #[schema(nullable = false)]
        mac: Option<String>,
    },
    /// A port of the host that leads to one of the instance.
    #[schema(title = "PortForward")]
    PortForward {
        protocol: PortProtocol,
        #[schema(value_type = String)]
        listen_address: IpAddr,
        listen_port: u16,
        connect_port: u16,
    },
    /// A GPU of the host. Needs a fresh TOTP.
    #[schema(title = "Gpu")]
    Gpu {
        /// The PCI address of one card; without it all of them.
        #[schema(nullable = false)]
        pci: Option<String>,
    },
}

fn is_mac(text: &str) -> bool {
    let pair = |part: &str| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit());
    text.split(':').count() == 6 && text.split(':').all(pair)
}

impl CreateDeviceSpec {
    fn check(&self) -> Result<(), String> {
        let why = match self {
            Self::Volume {
                pool, source, path, ..
            } => {
                if !valid_volume_name(pool) {
                    Some("pool: not a pool name")
                } else if !valid_volume_name(source) {
                    Some("source: not a volume name")
                } else if !mount_path(path) {
                    Some("path: not an absolute path below '/' without '..'")
                } else {
                    None
                }
            }
            Self::HostPath { source, path, .. } => {
                if has_control(source, false) || !absolute(source) {
                    Some("source: not an absolute path without '..'")
                } else if !mount_path(path) {
                    Some("path: not an absolute path below '/' without '..'")
                } else {
                    None
                }
            }
            Self::Nic {
                network,
                managed,
                ipv4,
                mac,
            } => {
                if network.is_empty() || has_control(network, false) {
                    Some("network: not a network name")
                } else if ipv4.is_some() && !managed {
                    Some("ipv4: only on a managed network")
                } else if mac.as_deref().is_some_and(|mac| !is_mac(mac)) {
                    Some("mac: not a MAC address")
                } else {
                    None
                }
            }
            Self::PortForward {
                listen_port,
                connect_port,
                ..
            } => {
                if *listen_port == 0 {
                    Some("listen_port: port 0 isn't allowed")
                } else if *connect_port == 0 {
                    Some("connect_port: port 0 isn't allowed")
                } else {
                    None
                }
            }
            Self::Gpu { pci } => {
                let valid = |pci: &str| {
                    !pci.is_empty()
                        && pci
                            .chars()
                            .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
                };
                if pci.as_deref().is_some_and(|pci| !valid(pci)) {
                    Some("pci: not a PCI address")
                } else {
                    None
                }
            }
        };
        why.map_or(Ok(()), |why| Err(why.into()))
    }

    fn to_incus(&self, is_vm: bool) -> Value {
        let mut device = Map::new();
        match self {
            Self::Volume {
                pool,
                source,
                path,
                readonly,
            } => {
                device.insert("type".into(), "disk".into());
                device.insert("pool".into(), pool.as_str().into());
                device.insert("source".into(), source.as_str().into());
                device.insert("path".into(), path.as_str().into());
                if *readonly {
                    device.insert("readonly".into(), "true".into());
                }
            }
            Self::HostPath {
                source,
                path,
                readonly,
            } => {
                device.insert("type".into(), "disk".into());
                device.insert("source".into(), source.as_str().into());
                device.insert("path".into(), path.as_str().into());
                if *readonly {
                    device.insert("readonly".into(), "true".into());
                }
                if !is_vm {
                    device.insert("shift".into(), "true".into());
                }
            }
            Self::Nic {
                network,
                managed,
                ipv4,
                mac,
            } => {
                device.insert("type".into(), "nic".into());
                if *managed {
                    device.insert("network".into(), network.as_str().into());
                } else {
                    device.insert("nictype".into(), "bridged".into());
                    device.insert("parent".into(), network.as_str().into());
                }
                if let Some(ip) = ipv4 {
                    device.insert("ipv4.address".into(), ip.to_string().into());
                }
                if let Some(mac) = mac {
                    device.insert("hwaddr".into(), mac.as_str().into());
                }
            }
            Self::PortForward {
                protocol,
                listen_address,
                listen_port,
                connect_port,
            } => {
                let protocol = match protocol {
                    PortProtocol::Tcp => "tcp",
                    PortProtocol::Udp => "udp",
                };
                let listen = SocketAddr::new(*listen_address, *listen_port);
                device.insert("type".into(), "proxy".into());
                device.insert("listen".into(), format!("{protocol}:{listen}").into());
                device.insert(
                    "connect".into(),
                    format!("{protocol}:127.0.0.1:{connect_port}").into(),
                );
            }
            Self::Gpu { pci } => {
                device.insert("type".into(), "gpu".into());
                if let Some(pci) = pci {
                    device.insert("pci".into(), pci.as_str().into());
                }
            }
        }
        Value::Object(device)
    }
}

pub(crate) fn check_description(description: Option<&str>) -> Result<(), String> {
    if let Some(text) = description
        && text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err("description: has control characters".into());
    }
    Ok(())
}

/// Resolve the ordered profile list, checking for empty lists, control
/// characters and duplicates.
pub(crate) fn check_profiles(
    profiles: Option<&[String]>,
    fallback: &str,
) -> Result<Vec<String>, String> {
    let list: Vec<String> = match profiles {
        Some(list) => {
            if list.is_empty() {
                return Err("profiles: pick at least one profile".into());
            }
            list.to_vec()
        }
        None => vec![fallback.to_owned()],
    };
    let mut seen = HashSet::new();
    for name in &list {
        if name.is_empty() || has_control(name, false) {
            return Err("profiles: not a profile name".into());
        }
        if !seen.insert(name.as_str()) {
            return Err("profiles: given twice".into());
        }
    }
    Ok(list)
}

/// Check raw config entries: no hidden keys, no duplicates, and no line breaks
/// outside keys Incus accepts multiple lines for. Never quotes values.
pub(crate) fn check_extra_config(config: &[ConfigEntry]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for entry in config {
        if entry.key.is_empty() || has_control(&entry.key, false) {
            return Err("config: not a key name".into());
        }
        if hidden(&entry.key) {
            return Err(format!("config: {}: can't be set here", named(&entry.key)));
        }
        if !seen.insert(entry.key.as_str()) {
            return Err(format!("config: {}: given twice", named(&entry.key)));
        }
        let more = MORE_LINES
            .iter()
            .any(|prefix| entry.key.starts_with(prefix));
        let bad_value = if more {
            entry
                .value
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        } else {
            has_control(&entry.value, true)
        };
        if bad_value {
            return Err(format!(
                "config: {}: has control characters",
                named(&entry.key)
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_extra_devices(devices: &[CreateDevice]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for dev in devices {
        if !valid_volume_name(&dev.name) {
            return Err("extra_devices: not a device name".into());
        }
        if !seen.insert(dev.name.as_str()) {
            return Err(format!("extra_devices: `{}`: given twice", dev.name));
        }
        dev.device
            .check()
            .map_err(|e| format!("extra_devices.{}: {e}", dev.name))?;
    }
    Ok(())
}

pub(crate) fn apply_extra_config(target: &mut Map<String, Value>, config: Option<&[ConfigEntry]>) {
    for entry in config.into_iter().flatten() {
        target.insert(entry.key.clone(), entry.value.as_str().into());
    }
}

pub(crate) fn extra_devices_json(
    devices: Option<&[CreateDevice]>,
    is_vm: bool,
) -> Map<String, Value> {
    devices
        .into_iter()
        .flatten()
        .map(|dev| (dev.name.clone(), dev.device.to_incus(is_vm)))
        .collect()
}

/// Insert `extra` into `target`, refusing names already taken by `target` or
/// listed in `reserved`.
pub(crate) fn merge_extra_devices(
    target: &mut Map<String, Value>,
    extra: Map<String, Value>,
    reserved: &HashSet<String>,
) -> Result<(), String> {
    for (name, device) in extra {
        if target.contains_key(&name) || reserved.contains(&name) {
            return Err(format!(
                "extra_devices: `{name}` conflicts with another device"
            ));
        }
        target.insert(name, device);
    }
    Ok(())
}

/// A container or virtual machine from an image of the image server, or of the
/// host.
#[derive(Deserialize, ToSchema)]
pub struct CreateImage {
    /// 1 to 59 letters, digits or `-`; starts with a letter, no `-` at the end.
    name: String,
    /// Optional human description of the instance.
    #[serde(default)]
    #[schema(nullable = false)]
    description: Option<String>,
    #[serde(rename = "type")]
    kind: ImageType,
    /// An `alias` or `cloud_alias` from `GET /api/v1/hosts/{host}/images`. With
    /// `local`, the fingerprint (12 to 64 hex digits) of an image of the
    /// project, from `GET /api/v1/hosts/{host}/local-images`.
    alias: String,
    /// The image is one that the host keeps, not an app image. API keys may not.
    #[serde(default)]
    local: bool,
    /// 1 to 256. Without it the profile decides, as for the other two limits.
    #[schema(nullable = false)]
    cpus: Option<u16>,
    /// 64 to 1048576.
    #[schema(nullable = false)]
    memory_mib: Option<u32>,
    /// 1 to 65536.
    #[schema(nullable = false)]
    disk_gib: Option<u32>,
    /// A profile of the host. One that gives access to the host needs a fresh
    /// TOTP. Ignored when `profiles` is given.
    profile: String,
    /// Ordered list of profiles. When omitted, `[profile]` is used.
    #[serde(default)]
    #[schema(nullable = false)]
    profiles: Option<Vec<String>>,
    /// The network of `eth0`, instead of the profile's.
    #[schema(nullable = false)]
    network: Option<String>,
    /// Cloud-init's user data, at most 64 KiB. Needs a cloud variant, but not
    /// with `local`.
    #[schema(nullable = false)]
    user_data: Option<String>,
    /// Extra devices to attach on creation. Devices that reach the host need a
    /// fresh TOTP.
    #[serde(default)]
    #[schema(nullable = false)]
    extra_devices: Option<Vec<CreateDevice>>,
    /// Extra Incus config keys (boot, security, raw). Keys that reach the host
    /// need a fresh TOTP.
    #[serde(default)]
    #[schema(nullable = false)]
    config: Option<Vec<ConfigEntry>>,
}

impl CreateImage {
    /// What needs neither the host nor the image list. The messages never quote
    /// `user_data` or raw config values.
    fn check(&self) -> Result<Vec<String>, String> {
        if !target::valid_new_name(&self.name) {
            return Err(target::BAD_NEW_NAME.into());
        }
        check_description(self.description.as_deref())?;
        check_limits(self.cpus, self.memory_mib, self.disk_gib)?;
        if self.local {
            check_fingerprint("alias", &self.alias)?;
        }
        if let Some(text) = &self.user_data {
            cloud_init::check(text).map_err(|e| format!("user_data: {e}"))?;
        }
        let profiles = check_profiles(self.profiles.as_deref(), &self.profile)?;
        if let Some(config) = &self.config {
            check_extra_config(config)?;
        }
        if let Some(devices) = &self.extra_devices {
            check_extra_devices(devices)?;
        }
        Ok(profiles)
    }

    /// The body of Incus's create. `root` is the name and device of the
    /// merged profiles' root disk; `nic` is the device key of its `eth0` NIC.
    fn body(
        &self,
        profiles: &[String],
        root: Option<(&String, &Value)>,
        nic: &str,
        image: Image,
    ) -> Result<Value, String> {
        let mut config = Map::new();
        if self.kind == ImageType::Vm && image.no_secure_boot {
            config.insert("security.secureboot".into(), "false".into());
        }
        apply_extra_config(&mut config, self.config.as_deref());
        config.extend(limit_config(self.cpus, self.memory_mib));
        if let Some(text) = &self.user_data {
            config.insert("cloud-init.user-data".into(), text.as_str().into());
        }
        let mut devices = Map::new();
        // Now and not later: the disk of a VM can't shrink.
        if let (Some(gib), Some((name, root))) = (self.disk_gib, root) {
            devices.insert(name.clone(), sized(root, gib));
        }
        if let Some(network) = &self.network {
            devices.insert(nic.into(), eth0(network));
        }
        if self.kind == ImageType::Vm && image.agent_disk {
            let agent = json!({"type": "disk", "source": "agent:config"});
            devices.insert("agent".into(), agent);
        }
        let extra = extra_devices_json(self.extra_devices.as_deref(), self.kind == ImageType::Vm);
        merge_extra_devices(&mut devices, extra, &HashSet::new())?;
        let mut body = json!({
            "name": self.name,
            "type": match self.kind {
                ImageType::Container => "container",
                ImageType::Vm => "virtual-machine",
            },
            "profiles": profiles,
            "config": config,
            "devices": devices,
            "source": image.source,
        });
        if let Some(desc) = self.description.as_deref().filter(|d| !d.is_empty()) {
            body["description"] = desc.into();
        }
        Ok(body)
    }
}

/// The image that a request asks for.
pub(crate) struct Pick<'a> {
    pub kind: ImageType,
    /// As in [`CreateImage`]; with `local`, the start of a fingerprint.
    pub alias: &'a str,
    pub local: bool,
}

/// What an instance takes of its image.
pub(crate) struct Image {
    /// Incus's `source` of it.
    pub source: Value,
    /// A VM of it can't boot with secure boot.
    pub no_secure_boot: bool,
    /// A VM of it needs the disk of Incus's agent.
    pub agent_disk: bool,
    /// Whether it is known to have no cloud-init.
    no_cloud_init: bool,
}

/// The image, if it is there and fits the type and the host.
pub(crate) async fn pick_image(
    state: &AppState,
    host: &str,
    project: &Project,
    pick: Pick<'_>,
) -> Result<Image, ApiError> {
    if pick.local {
        check_fingerprint("alias", pick.alias).map_err(ApiError::bad_request)?;
    }
    // An online host has said hello.
    let hello = state.registry.host(host).and_then(|h| h.hello);
    let arch = hello.ok_or(ApiError::HOST_OFFLINE)?.arch;
    if pick.local {
        from_host(state, host, project, &arch, &pick).await
    } else {
        from_server(state, &arch, &pick).await
    }
}

/// The image server's image for a host of `arch`.
async fn from_server(state: &AppState, arch: &str, pick: &Pick<'_>) -> Result<Image, ApiError> {
    let catalog = state.images.catalog().await?;
    let is_vm = pick.kind == ImageType::Vm;
    let image = catalog
        .find(arch, pick.alias)
        .filter(|image| if is_vm { image.vm } else { image.container })
        .ok_or_else(|| ApiError::bad_request("alias: no such image for this host and type"))?;
    let says = |key: &str, value: &str| image.requirements.get(key).is_some_and(|v| v == value);
    Ok(Image {
        source: json!({
            "type": "image", "mode": "pull", "protocol": "simplestreams",
            "server": SERVER, "alias": pick.alias,
        }),
        no_secure_boot: says("secureboot", "false"),
        agent_disk: says("cdrom_agent", "true"),
        no_cloud_init: !image.cloud,
    })
}

/// The image that the project has, if it fits the request and a host of `arch`.
/// Whether it has cloud-init is not asked: the app warns.
async fn from_host(
    state: &AppState,
    host: &str,
    project: &Project,
    arch: &str,
    pick: &Pick<'_>,
) -> Result<Image, ApiError> {
    // `pick_image` saw that it is hex digits.
    let path = project.path(&format!("/1.0/images/{}", pick.alias));
    let record = match incus::get(&state.registry, host, &path).await {
        Ok(record) => record,
        Err(e) if e.http == Some(404) => {
            return Err(ApiError::bad_request(
                "alias: no such image in this project",
            ));
        }
        Err(e) => return Err(e.into()),
    };
    let property = |key: &str| record["properties"][key].as_str().unwrap_or_default();
    if property("type") == "oci" {
        return Err(ApiError::bad_request(
            "alias: an app image; the OCI form makes those",
        ));
    }
    let (kind, is) = match record["type"].as_str() {
        Some("virtual-machine") => (ImageType::Vm, "a virtual machine"),
        _ => (ImageType::Container, "a container"),
    };
    if pick.kind != kind {
        return Err(ApiError::bad_request(format!("type: the image is {is}")));
    }
    let made_for = record["architecture"].as_str().unwrap_or_default();
    // An agent on 32-bit ARM says `arm` where Incus says `armv7l`.
    let same = server_arch(arch).is_some_and(|a| server_arch(made_for) == Some(a));
    if made_for != arch && !same {
        return Err(ApiError::bad_request(format!(
            "alias: the image is for {made_for}, the host is {arch}"
        )));
    }
    // Incus takes the start of a fingerprint.
    let fingerprint = record["fingerprint"].as_str().unwrap_or(pick.alias);
    Ok(Image {
        source: json!({"type": "image", "fingerprint": fingerprint}),
        // Read as Incus reads them: without, it would refuse to start the VM.
        no_secure_boot: is_false(property("requirements.secureboot")),
        agent_disk: is_true(property("requirements.cdrom_agent")),
        no_cloud_init: false,
    })
}

/// What Incus takes for true.
fn is_true(value: &str) -> bool {
    let value = value.to_lowercase();
    matches!(value.as_str(), "true" | "1" | "yes" | "on")
}

/// What Incus takes for false.
fn is_false(value: &str) -> bool {
    let value = value.to_lowercase();
    matches!(value.as_str(), "false" | "0" | "no" | "off")
}

/// The limits of a new instance, those that are given.
pub(crate) fn check_limits(
    cpus: Option<u16>,
    memory_mib: Option<u32>,
    disk_gib: Option<u32>,
) -> Result<(), String> {
    for (field, value, min, max) in [
        ("cpus", cpus.map(u32::from), 1, 256),
        ("memory_mib", memory_mib, 64, 1_048_576),
        ("disk_gib", disk_gib, 1, 65_536),
    ] {
        if value.is_some_and(|value| !(min..=max).contains(&value)) {
            return Err(format!("{field}: {min} to {max}"));
        }
    }
    Ok(())
}

/// The config that sets the limits; without one the profile decides.
pub(crate) fn limit_config(cpus: Option<u16>, memory_mib: Option<u32>) -> Map<String, Value> {
    let mut config = Map::new();
    if let Some(cpus) = cpus {
        config.insert("limits.cpu".into(), cpus.to_string().into());
    }
    if let Some(mib) = memory_mib {
        config.insert("limits.memory".into(), format!("{mib}MiB").into());
    }
    config
}

/// The profile's root disk with the size of the new instance's.
pub(super) fn sized(root: &Value, gib: u32) -> Value {
    let mut disk = root.clone();
    disk["size"] = format!("{gib}GiB").into();
    disk
}

/// `eth0` on `network`.
pub(super) fn eth0(network: &str) -> Value {
    json!({"type": "nic", "name": "eth0", "network": network})
}

/// The project's profiles of these names, in order, from the list, so no name
/// gets into a path.
pub(crate) async fn profiles_named(
    state: &AppState,
    host: &str,
    project: &Project,
    names: &[String],
) -> Result<Vec<Value>, ApiError> {
    let profiles = incus::get(
        &state.registry,
        host,
        &project.path("/1.0/profiles?recursion=1"),
    )
    .await?;
    let all: Vec<&Value> = profiles.as_array().into_iter().flatten().collect();
    let mut resolved = Vec::with_capacity(names.len());
    for name in names {
        let profile = all
            .iter()
            .find(|profile| profile["name"] == *name)
            .ok_or_else(|| ApiError::bad_request("profile: not on this host"))?;
        resolved.push((*profile).clone());
    }
    Ok(resolved)
}

/// Effective profile record with merged config and devices of `profiles` in
/// order, as Incus applies them.
pub(crate) fn merged_profiles(profiles: &[Value]) -> Value {
    let (config, devices) = merge_records(profiles, &BTreeMap::new(), &BTreeMap::new());
    json!({"config": config, "devices": devices})
}

/// The name and device of the root disk of a profile, or of any record with
/// `devices`.
pub(crate) fn root_disk(profile: &Value) -> Option<(&String, &Value)> {
    let mut devices = profile["devices"].as_object().into_iter().flatten();
    devices.find(|(_, device)| device["type"] == "disk" && device["path"] == "/")
}

/// The key of the profile's `eth0` NIC, so overriding its network replaces
/// that device instead of adding a second one.
pub(super) fn nic_key(profile: &Value) -> &str {
    let devices = profile["devices"].as_object().into_iter().flatten();
    devices
        .filter(|(_, device)| device["type"] == "nic")
        .find(|(key, device)| *key == "eth0" || device["name"] == "eth0")
        .map(|(key, _)| key.as_str())
        .unwrap_or("eth0")
}

/// Whether an instance with this config and devices can reach into the host,
/// which is as strong as a host shell.
pub fn gives_host_access(config: &Value, devices: &Value) -> bool {
    !host_openings(config, devices).is_empty()
}

/// Inputs checked for host-level access when creating an instance.
pub(crate) struct CreateAccess<'a> {
    pub profiles: &'a [Value],
    pub config: Option<&'a [ConfigEntry]>,
    pub extra_devices: Option<&'a [CreateDevice]>,
    /// The device key and the network of the NIC that the request sets, which
    /// takes the place of a profile's.
    pub nic: Option<(&'a str, &'a str)>,
    pub is_vm: bool,
}

/// Check whether `access` gives access to the host, and require
/// `caller.host_access` if so.
pub(crate) async fn check_create_host_access(
    state: &AppState,
    caller: &Caller,
    host: &str,
    project: &Project,
    access: &CreateAccess<'_>,
) -> Result<(), ApiError> {
    let config_map: BTreeMap<String, String> = access
        .config
        .into_iter()
        .flatten()
        .map(|e| (e.key.clone(), e.value.clone()))
        .collect();
    let mut own = extra_devices_json(access.extra_devices, access.is_vm);
    if let Some((key, network)) = access.nic {
        own.insert(key.to_owned(), eth0(network));
    }
    let devices_map: BTreeMap<String, BTreeMap<String, String>> = own
        .iter()
        .map(|(name, dev)| {
            let props = dev
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect();
            (name.clone(), props)
        })
        .collect();
    let (all_config, all_devices) = merge_records(access.profiles, &config_map, &devices_map);
    // A NIC doesn't say that its network hands out a card of the host, so the
    // network of each is asked about, also of those that the profiles give.
    let none = json!({});
    let needs = gives_host_access(&all_config, &all_devices)
        || takes_a_host_card(&state.registry, host, [(project, &none, &all_devices)]).await?;
    if needs {
        caller.host_access(host, unix(state.clock.now()))?;
    }
    Ok(())
}

/// What of this config and these devices reaches into the host:
/// `("config.<key>", value)` or `("device.<name>", the device as JSON)`, so a
/// changed value is another entry. Devices that aren't known to be harmless
/// count.
pub fn host_openings(config: &Value, devices: &Value) -> BTreeSet<(String, String)> {
    let config = config.as_object().into_iter().flatten();
    let devices = devices.as_object().into_iter().flatten();
    let config = config
        .filter(|(key, value)| opens_host(key, value))
        .map(|(key, value)| {
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            (format!("config.{key}"), value)
        });
    let devices = devices
        .filter(|(_, device)| !is_harmless(device))
        // The keys of serde_json's maps are sorted: one device, one text.
        .map(|(name, device)| (format!("device.{name}"), device.to_string()));
    config.chain(devices).collect()
}

/// Whether the config key, with this value, can open the host.
fn opens_host(key: &str, value: &Value) -> bool {
    if key == "security.privileged" {
        return is_true(value.as_str().unwrap_or_default());
    }
    // These whatever their value. An `idmap.base` of 0 makes the container's
    // root the host's.
    matches!(key, "linux.kernel_modules" | "security.idmap.base")
        || [
            "raw.",
            "security.syscalls.intercept.",
            "security.bpffs.delegate_",
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix))
}

fn is_harmless(device: &Value) -> bool {
    let text = |key: &str| device[key].as_str().unwrap_or_default();
    match text("type") {
        // These two take a network card of the host.
        "nic" => !matches!(text("nictype"), "physical" | "sriov"),
        "none" => true,
        "disk" => !text("source").starts_with('/'),
        // Listening on the host's side: from inside (`instance`, or its old
        // names `guest` and `container`) it reaches ports only the host sees.
        // And not a unix socket, which can be that of Incus.
        "proxy" => {
            matches!(text("bind"), "" | "host")
                && ["listen", "connect"]
                    .iter()
                    .all(|end| text(end).starts_with("tcp:") || text(end).starts_with("udp:"))
        }
        _ => false,
    }
}

/// The `instance.create` job.
async fn run(
    target: Target,
    name: String,
    profiles: Vec<Value>,
    body: Value,
) -> Result<(), String> {
    // Not cleaned up if this fails: the name may be someone else's.
    target
        .call("POST", "/1.0/instances", Some(body))
        .await
        .map_err(|e| {
            if is_lost(&e) {
                format!("{e} (the instance may still have been created)")
            } else {
                e.to_string()
            }
        })?;
    target.first_start(&name, &profiles).await
}

/// Start the `instance.create` job that sends `body`. Anything that gives
/// access to the host needs a fresh code, and profile/instance configs stay out
/// of errors.
pub(super) async fn spawn(
    state: &AppState,
    caller: &Caller,
    host: &str,
    project: &Project,
    name: String,
    access: &CreateAccess<'_>,
    body: Value,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    check_create_host_access(state, caller, host, project, access).await?;
    let mut target = Target::new(state.clone(), host.to_owned(), project.clone());
    for profile in access.profiles {
        if let Some(config) = profile["config"].as_object() {
            target.hide_secrets(config);
        }
    }
    if let Some(config) = body["config"].as_object() {
        target.hide_secrets(config);
    }
    let job = run(target, name.clone(), access.profiles.to_vec(), body);
    let new = NewJob::new("instance.create", host);
    target::spawn_write(state, caller, new, host, project, &name, job)
}

/// `POST /api/v1/hosts/{host}/instances` with `kind: image`.
pub async fn create(
    state: &AppState,
    caller: &Caller,
    host: &str,
    project: &Project,
    req: CreateImage,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    // First, so that a key learns nothing about the host's images.
    if req.local && caller.key().is_some() {
        return Err(ApiError::KEY_FORBIDDEN.with_message("this key may not: images of the host"));
    }
    let profile_names = req.check().map_err(ApiError::bad_request)?;
    target::check_host(state, host).await?;
    target::check_project(state, host, project)?;
    let is_vm = req.kind == ImageType::Vm;

    let pick = Pick {
        kind: req.kind,
        alias: &req.alias,
        local: req.local,
    };
    let image = pick_image(state, host, project, pick).await?;
    if req.user_data.is_some() && image.no_cloud_init {
        return Err(ApiError::bad_request(
            "user_data: this image has no cloud-init",
        ));
    }
    if is_vm && let Err(why) = vm_support(&state.registry, host).await? {
        return Err(ApiError::bad_request(format!("type: {why}")));
    }
    let profiles = profiles_named(state, host, project, &profile_names).await?;
    let merged = merged_profiles(&profiles);
    let root = root_disk(&merged);
    if req.disk_gib.is_some() && root.is_none() {
        return Err(ApiError::bad_request(
            "disk_gib: the profile has no root disk",
        ));
    }
    let body = req
        .body(&profile_names, root, nic_key(&merged), image)
        .map_err(ApiError::bad_request)?;
    let access = CreateAccess {
        profiles: &profiles,
        config: req.config.as_deref(),
        extra_devices: req.extra_devices.as_deref(),
        nic: req.network.as_deref().map(|net| (nic_key(&merged), net)),
        is_vm,
    };
    spawn(
        state,
        caller,
        host,
        project,
        req.name.clone(),
        &access,
        body,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of what reaches the host.
    fn openings(config: Value, devices: Value) -> Vec<String> {
        let openings = host_openings(&config, &devices);
        openings.into_iter().map(|(name, _)| name).collect()
    }

    #[test]
    fn each_opening_is_listed() {
        for (key, value) in [("security.privileged", "yes"), ("raw.lxc", "a=b")] {
            let found = openings(json!({key: value, "limits.cpu": "2"}), json!({}));
            assert_eq!(found, [format!("config.{key}")]);
        }

        let proxy = |bind: &str| {
            json!({"type": "proxy", "bind": bind,
                   "listen": "tcp:127.0.0.1:80", "connect": "tcp:127.0.0.1:80"})
        };
        for device in [
            json!({"type": "disk", "source": "/srv", "path": "/srv"}),
            json!({"type": "gpu"}),
            json!({"type": "nic", "nictype": "physical", "parent": "eth1"}),
            json!({"type": "nic", "nictype": "sriov", "parent": "eth1"}),
            proxy("instance"),
            // Incus's old names for `instance`.
            proxy("guest"),
            proxy("container"),
        ] {
            let found = openings(json!({}), json!({"x": device}));
            assert_eq!(found, ["device.x"], "{device}");
        }

        let harmless = json!({
            "eth0": {"type": "nic", "network": "incusbr0"},
            "data": {"type": "disk", "source": "data", "pool": "default", "path": "/data"},
            "web": {"type": "proxy", "listen": "tcp:0.0.0.0:80", "connect": "tcp:127.0.0.1:80"},
            "on-host": proxy("host"),
        });
        let config = json!({"security.privileged": "false", "security.nesting": "true"});
        assert_eq!(openings(config, harmless), [""; 0]);
    }

    #[test]
    fn an_entry_names_its_value() {
        let disk = |source: &str| json!({"x": {"type": "disk", "source": source, "path": "/a"}});
        let entries = |source: &str| host_openings(&json!({}), &disk(source));
        assert_eq!(entries("/srv"), entries("/srv"));
        assert_ne!(entries("/srv"), entries("/etc"));

        let entries = |value: &str| host_openings(&json!({"raw.lxc": value}), &json!({}));
        let expected = [("config.raw.lxc".to_owned(), "a=b".to_owned())];
        assert_eq!(entries("a=b"), expected.into());
        assert_ne!(entries("a=b"), entries("a=c"));
    }
}
