//! Creating a container or VM from an image of the image server, or one that the
//! host keeps, as a job.

use std::collections::BTreeSet;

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
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::local_images::check_fingerprint;
use crate::oci::options::vm_support;
use crate::oci::steps::{Target, is_lost};
use crate::projects::Project;

#[derive(Deserialize, Serialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImageType {
    Container,
    Vm,
}

/// A container or virtual machine from an image of the image server, or of the
/// host.
#[derive(Deserialize, ToSchema)]
pub struct CreateImage {
    /// 1 to 59 letters, digits or `-`; starts with a letter, no `-` at the end.
    name: String,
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
    /// TOTP.
    profile: String,
    /// The network of `eth0`, instead of the profile's.
    #[schema(nullable = false)]
    network: Option<String>,
    /// Cloud-init's user data, at most 64 KiB. Needs a cloud variant, but not
    /// with `local`.
    #[schema(nullable = false)]
    user_data: Option<String>,
}

impl CreateImage {
    /// What needs neither the host nor the image list. The messages never quote
    /// `user_data`.
    fn check(&self) -> Result<(), String> {
        if !target::valid_new_name(&self.name) {
            return Err(target::BAD_NEW_NAME.into());
        }
        check_limits(self.cpus, self.memory_mib, self.disk_gib)?;
        if self.local {
            check_fingerprint("alias", &self.alias)?;
        }
        if let Some(text) = &self.user_data {
            cloud_init::check(text).map_err(|e| format!("user_data: {e}"))?;
        }
        Ok(())
    }

    /// The body of Incus's create. `root` is the name and device of the
    /// profile's root disk; `nic` is the device key of its `eth0` NIC.
    fn body(&self, root: Option<(&String, &Value)>, nic: &str, image: Image) -> Value {
        let mut config = limit_config(self.cpus, self.memory_mib);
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
        if self.kind == ImageType::Vm {
            if image.no_secure_boot {
                config.insert("security.secureboot".into(), "false".into());
            }
            if image.agent_disk {
                let agent = json!({"type": "disk", "source": "agent:config"});
                devices.insert("agent".into(), agent);
            }
        }
        json!({
            "name": self.name,
            "type": match self.kind {
                ImageType::Container => "container",
                ImageType::Vm => "virtual-machine",
            },
            "profiles": [self.profile],
            "config": config,
            "devices": devices,
            "source": image.source,
        })
    }
}

/// What the create takes of the image.
struct Image {
    /// Incus's `source` of it.
    source: Value,
    /// A VM of it can't boot with secure boot.
    no_secure_boot: bool,
    /// A VM of it needs the disk of Incus's agent.
    agent_disk: bool,
}

/// The image server's image for a host of `arch`.
async fn from_server(state: &AppState, arch: &str, req: &CreateImage) -> Result<Image, ApiError> {
    let catalog = state.images.catalog().await?;
    let is_vm = req.kind == ImageType::Vm;
    let image = catalog
        .find(arch, &req.alias)
        .filter(|image| if is_vm { image.vm } else { image.container })
        .ok_or_else(|| ApiError::bad_request("alias: no such image for this host and type"))?;
    if req.user_data.is_some() && !image.cloud {
        return Err(ApiError::bad_request(
            "user_data: this image has no cloud-init",
        ));
    }
    let says = |key: &str, value: &str| image.requirements.get(key).is_some_and(|v| v == value);
    Ok(Image {
        source: json!({
            "type": "image", "mode": "pull", "protocol": "simplestreams",
            "server": SERVER, "alias": req.alias,
        }),
        no_secure_boot: says("secureboot", "false"),
        agent_disk: says("cdrom_agent", "true"),
    })
}

/// The image that the project has, if it fits the request and a host of `arch`.
/// Whether it has cloud-init is not asked: the app warns.
async fn from_host(
    state: &AppState,
    host: &str,
    project: &Project,
    arch: &str,
    req: &CreateImage,
) -> Result<Image, ApiError> {
    // `check` saw that it is hex digits.
    let path = project.path(&format!("/1.0/images/{}", req.alias));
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
    if req.kind != kind {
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
    let fingerprint = record["fingerprint"].as_str().unwrap_or(&req.alias);
    Ok(Image {
        source: json!({"type": "image", "fingerprint": fingerprint}),
        // Read as Incus reads them: without, it would refuse to start the VM.
        no_secure_boot: is_false(property("requirements.secureboot")),
        agent_disk: is_true(property("requirements.cdrom_agent")),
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

/// The project's profile of that name, from the list, so the name never gets into
/// a path.
pub(super) async fn profile_named(
    state: &AppState,
    host: &str,
    project: &Project,
    name: &str,
) -> Result<Value, ApiError> {
    let profiles = incus::get(
        &state.registry,
        host,
        &project.path("/1.0/profiles?recursion=1"),
    )
    .await?;
    let mut profiles = profiles.as_array().into_iter().flatten();
    let profile = profiles.find(|profile| profile["name"] == *name);
    profile
        .cloned()
        .ok_or_else(|| ApiError::bad_request("profile: not on this host"))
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
async fn run(target: Target, name: String, body: Value) -> Result<(), String> {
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
    target.first_start(&name).await
}

/// Start the `instance.create` job that sends `body`. A profile that gives
/// access to the host needs a fresh code, and its config stays out of errors.
pub(super) fn spawn(
    state: &AppState,
    caller: &Caller,
    host: &str,
    project: &Project,
    name: String,
    profile: &Value,
    body: Value,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    if gives_host_access(&profile["config"], &profile["devices"]) {
        caller.host_access(host, unix(state.clock.now()))?;
    }
    let mut target = Target::new(state.clone(), host.to_owned(), project.clone());
    for config in [&profile["config"], &body["config"]] {
        if let Some(config) = config.as_object() {
            target.hide_secrets(config);
        }
    }
    let job = run(target, name.clone(), body);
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
    req.check().map_err(ApiError::bad_request)?;
    target::check_host(state, host).await?;
    target::check_project(state, host, project)?;
    let is_vm = req.kind == ImageType::Vm;

    // An online host has said hello.
    let hello = state.registry.host(host).and_then(|h| h.hello);
    let arch = hello.ok_or(ApiError::HOST_OFFLINE)?.arch;
    let image = if req.local {
        from_host(state, host, project, &arch, &req).await?
    } else {
        from_server(state, &arch, &req).await?
    };
    if is_vm && let Err(why) = vm_support(&state.registry, host).await? {
        return Err(ApiError::bad_request(format!("type: {why}")));
    }
    let profile = profile_named(state, host, project, &req.profile).await?;
    let root = root_disk(&profile);
    if req.disk_gib.is_some() && root.is_none() {
        return Err(ApiError::bad_request(
            "disk_gib: the profile has no root disk",
        ));
    }
    let body = req.body(root, nic_key(&profile), image);
    spawn(
        state,
        caller,
        host,
        project,
        req.name.clone(),
        &profile,
        body,
    )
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
