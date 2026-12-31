//! A virtual machine that is made empty and installs from an ISO, as a job.

use std::collections::HashSet;

use axum::Json;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::error::ApiError;
use crate::images::create::{self, CreateDevice};
use crate::incus;
use crate::instances::detail::ConfigEntry;
use crate::instances::target::{self, ActionResponse};
use crate::keys::extract::Caller;
use crate::oci::options::vm_support;
use crate::projects::Project;
use crate::storage::volume_path;

/// A virtual machine that installs from an ISO of the host.
#[derive(Deserialize, ToSchema)]
pub struct CreateIso {
    /// 1 to 59 letters, digits or `-`; starts with a letter, no `-` at the end.
    name: String,
    /// Optional human description of the instance.
    #[serde(default)]
    #[schema(nullable = false)]
    description: Option<String>,
    /// The pool of the ISO.
    pool: String,
    /// The ISO's volume name.
    iso: String,
    /// 1 to 256. Without it the profile decides, as for the memory.
    #[schema(nullable = false)]
    cpus: Option<u16>,
    /// 64 to 1048576.
    #[schema(nullable = false)]
    memory_mib: Option<u32>,
    /// 1 to 65536, of the profile's root disk, which starts empty.
    disk_gib: u32,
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
    secure_boot: bool,
    /// Tells Incus that the system is Windows, and adds a TPM.
    windows: bool,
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

impl CreateIso {
    /// What needs no host.
    fn check(&self) -> Result<Vec<String>, String> {
        if !target::valid_new_name(&self.name) {
            return Err(target::BAD_NEW_NAME.into());
        }
        create::check_description(self.description.as_deref())?;
        create::check_limits(self.cpus, self.memory_mib, Some(self.disk_gib))?;
        if self.pool.is_empty() || self.iso.is_empty() {
            return Err("pool and iso: a name each".into());
        }
        let profiles = create::check_profiles(self.profiles.as_deref(), &self.profile)?;
        if let Some(config) = &self.config {
            create::check_extra_config(config)?;
        }
        if let Some(devices) = &self.extra_devices {
            create::check_extra_devices(devices)?;
        }
        Ok(profiles)
    }

    /// The first of the profile's devices that one of the VM's own would
    /// replace. A TPM in the place of a TPM loses nothing.
    fn taken(&self, profile: &Value) -> Option<&'static str> {
        let devices = &profile["devices"];
        if devices.get("iso").is_some() {
            return Some("iso");
        }
        let tpm = devices.get("tpm");
        (self.windows && tpm.is_some_and(|d| d["type"] != "tpm")).then_some("tpm")
    }

    /// The body of Incus's create. `root` is the name and device of the
    /// merged profiles' root disk; `nic` is the device key of its `eth0` NIC.
    fn body(
        &self,
        profiles: &[String],
        root: (&String, &Value),
        nic: &str,
    ) -> Result<Value, String> {
        let mut config = Map::new();
        create::apply_extra_config(&mut config, self.config.as_deref());
        config.extend(create::limit_config(self.cpus, self.memory_mib));
        if !self.secure_boot {
            config.insert("security.secureboot".into(), "false".into());
        }
        // Booted before the root disk, which Incus gives the priority 1.
        let mut iso = json!({
            "type": "disk", "pool": self.pool, "source": self.iso, "boot.priority": "10",
        });
        // Windows Setup has no driver for virtio-scsi, the bus Incus gives it.
        if self.windows {
            iso["io.bus"] = "usb".into();
        }
        let mut devices = Map::new();
        devices.insert("iso".into(), iso);
        devices.insert(root.0.clone(), create::sized(root.1, self.disk_gib));
        if let Some(network) = &self.network {
            devices.insert(nic.into(), create::eth0(network));
        }
        if self.windows {
            config.insert("image.os".into(), "Windows".into());
            devices.insert("tpm".into(), json!({"type": "tpm"}));
        }
        let extra = create::extra_devices_json(self.extra_devices.as_deref(), true);
        create::merge_extra_devices(&mut devices, extra, &HashSet::new())?;
        let mut body = json!({
            "name": self.name,
            "type": "virtual-machine",
            "profiles": profiles,
            "config": config,
            "devices": devices,
            "source": {"type": "none"},
        });
        if let Some(desc) = self.description.as_deref().filter(|d| !d.is_empty()) {
            body["description"] = desc.into();
        }
        Ok(body)
    }
}

/// Whether the project has the ISO.
async fn check_iso(
    state: &AppState,
    host: &str,
    project: &Project,
    pool: &str,
    name: &str,
) -> Result<(), ApiError> {
    let path = project.path(&volume_path(pool, name));
    let volume = match incus::get(&state.registry, host, &path).await {
        Ok(volume) => volume,
        Err(e) if e.http == Some(404) => {
            return Err(ApiError::bad_request("iso: no such ISO on this host"));
        }
        Err(e) => return Err(e.into()),
    };
    if volume["content_type"] != "iso" {
        return Err(ApiError::bad_request("iso: this volume isn't an ISO"));
    }
    Ok(())
}

/// `POST /api/v1/hosts/{host}/instances` with `kind: iso`. Not for API keys.
pub async fn create(
    state: &AppState,
    caller: &Caller,
    host: &str,
    project: &Project,
    req: CreateIso,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    // First, so that a key learns nothing about the host's ISOs.
    if caller.key().is_some() {
        return Err(ApiError::KEY_FORBIDDEN.with_message("this key may not: VMs from an ISO"));
    }
    let profile_names = req.check().map_err(ApiError::bad_request)?;
    target::check_host(state, host).await?;
    target::check_project(state, host, project)?;
    check_iso(state, host, project, &req.pool, &req.iso).await?;
    if let Err(why) = vm_support(&state.registry, host).await? {
        return Err(ApiError::bad_request(format!("kind: {why}")));
    }
    let profiles = create::profiles_named(state, host, project, &profile_names).await?;
    let merged = create::merged_profiles(&profiles);
    let root = create::root_disk(&merged)
        .ok_or_else(|| ApiError::bad_request("disk_gib: the profile has no root disk"))?;
    if let Some(name) = req.taken(&merged) {
        return Err(ApiError::bad_request(format!(
            "profile: its device `{name}` would be replaced"
        )));
    }
    let body = req
        .body(&profile_names, root, create::nic_key(&merged))
        .map_err(ApiError::bad_request)?;
    let access = create::CreateAccess {
        profiles: &profiles,
        config: req.config.as_deref(),
        extra_devices: req.extra_devices.as_deref(),
        nic: (req.network.as_deref()).map(|net| (create::nic_key(&merged), net)),
        is_vm: true,
    };
    create::spawn(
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
