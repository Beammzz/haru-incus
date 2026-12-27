//! A virtual machine that is made empty and installs from an ISO, as a job.

use axum::Json;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::error::ApiError;
use crate::images::create;
use crate::incus;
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
    /// TOTP.
    profile: String,
    /// The network of `eth0`, instead of the profile's.
    #[schema(nullable = false)]
    network: Option<String>,
    secure_boot: bool,
    /// Tells Incus that the system is Windows, and adds a TPM.
    windows: bool,
}

impl CreateIso {
    /// What needs no host.
    fn check(&self) -> Result<(), String> {
        if !target::valid_new_name(&self.name) {
            return Err(target::BAD_NEW_NAME.into());
        }
        create::check_limits(self.cpus, self.memory_mib, Some(self.disk_gib))?;
        if self.pool.is_empty() || self.iso.is_empty() {
            return Err("pool and iso: a name each".into());
        }
        Ok(())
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
    /// profile's root disk; `nic` is the device key of its `eth0` NIC.
    fn body(&self, root: (&String, &Value), nic: &str) -> Value {
        let mut config = create::limit_config(self.cpus, self.memory_mib);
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
        let mut devices = json!({"iso": iso});
        devices[root.0] = create::sized(root.1, self.disk_gib);
        if let Some(network) = &self.network {
            devices[nic] = create::eth0(network);
        }
        if self.windows {
            config.insert("image.os".into(), "Windows".into());
            devices["tpm"] = json!({"type": "tpm"});
        }
        json!({
            "name": self.name,
            "type": "virtual-machine",
            "profiles": [self.profile],
            "config": config,
            "devices": devices,
            "source": {"type": "none"},
        })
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
    req.check().map_err(ApiError::bad_request)?;
    target::check_host(state, host).await?;
    target::check_project(state, host, project)?;
    check_iso(state, host, project, &req.pool, &req.iso).await?;
    if let Err(why) = vm_support(&state.registry, host).await? {
        return Err(ApiError::bad_request(format!("kind: {why}")));
    }
    let profile = create::profile_named(state, host, project, &req.profile).await?;
    let root = create::root_disk(&profile)
        .ok_or_else(|| ApiError::bad_request("disk_gib: the profile has no root disk"))?;
    if let Some(name) = req.taken(&profile) {
        return Err(ApiError::bad_request(format!(
            "profile: its device `{name}` would be replaced"
        )));
    }
    let body = req.body(root, create::nic_key(&profile));
    create::spawn(
        state,
        caller,
        host,
        project,
        req.name.clone(),
        &profile,
        body,
    )
}
