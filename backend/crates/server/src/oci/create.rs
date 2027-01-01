//! `POST /api/v1/hosts/{host}/instances`: a new instance, as a job. The one of
//! an OCI container is here, the others are [`images::create`] and
//! [`images::from_iso`].

use std::collections::HashSet;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use url::Url;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::images;
use crate::images::create::{CreateDevice, CreateImage};
use crate::images::from_iso::CreateIso;
use crate::incus;
use crate::instances::detail::ConfigEntry;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::{Allow, WriteInstances};
use crate::oci;
use crate::oci::image::ImageRef;
use crate::oci::steps::Target;
use crate::projects::{InProject, ProjectQuery};

/// A new instance: what it is made from.
#[derive(Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CreateInstance {
    #[schema(title = "Oci")]
    #[serde(deserialize_with = "naming_the_field")]
    Oci(CreateOci),
    #[schema(title = "Image")]
    #[serde(deserialize_with = "naming_the_field")]
    Image(CreateImage),
    #[schema(title = "Iso")]
    #[serde(deserialize_with = "naming_the_field")]
    Iso(CreateIso),
}

/// Inside a tagged enum, serde's errors don't say which field is wrong.
fn naming_the_field<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    serde_path_to_error::deserialize(deserializer).map_err(|e| {
        let path = e.path().to_string();
        let e = e.into_inner();
        // The path of the whole body: a field is missing.
        D::Error::custom(if path == "." {
            format!("for this `kind`: {e}")
        } else {
            format!("{path}: {e}")
        })
    })
}

/// An OCI container from a registry.
#[derive(Deserialize, ToSchema)]
pub struct CreateOci {
    /// 1 to 59 letters, digits or `-`; starts with a letter, no `-` at the end.
    name: String,
    /// Optional human description of the instance.
    #[serde(default)]
    #[schema(nullable = false)]
    description: Option<String>,
    /// A name from `GET /api/v1/registries`.
    registry: String,
    /// The repository, such as `nginx` or `owner/app`.
    image: String,
    tag: String,
    env: Vec<ConfigEntry>,
    ports: Vec<PortMap>,
    volumes: Vec<VolumeMount>,
    /// Replaces the image's entrypoint; blank counts as none.
    #[schema(nullable = false)]
    entrypoint: Option<String>,
    /// 1 to 256. Without it the profile decides, as for the memory.
    #[schema(nullable = false)]
    cpus: Option<u16>,
    /// 64 to 1048576.
    #[schema(nullable = false)]
    memory_mib: Option<u32>,
    /// Ordered list of profiles. When omitted, `["default"]` is used.
    #[serde(default)]
    #[schema(nullable = false)]
    profiles: Option<Vec<String>>,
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

#[derive(Deserialize, ToSchema, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum PortProtocol {
    Tcp,
    Udp,
}

/// A port of the host that leads to one of the container.
#[derive(Deserialize, ToSchema)]
pub struct PortMap {
    protocol: PortProtocol,
    host: u16,
    container: u16,
}

#[derive(Deserialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VolumeKind {
    /// A volume to make.
    New,
    /// A volume the pool has.
    Existing,
    /// A directory of the host. Needs a fresh TOTP.
    Path,
}

#[derive(Deserialize, ToSchema)]
pub struct VolumeMount {
    kind: VolumeKind,
    /// Of a `new` or `existing` volume.
    #[schema(nullable = false)]
    pool: Option<String>,
    /// The volume's name, or the absolute host path.
    source: String,
    /// Where it is mounted in the container.
    path: String,
}

/// The names of volumes, pools and devices.
pub(crate) fn valid_volume_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub(crate) fn valid_env_key(key: &str) -> bool {
    key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Incus writes these strings into the container's LXC config, which liblxc
/// reads line by line: a line break would add directives, hooks included.
pub(crate) fn has_control(text: &str, tab_ok: bool) -> bool {
    text.chars()
        .any(|c| c.is_control() && !(tab_ok && c == '\t'))
}

pub(crate) fn absolute(path: &str) -> bool {
    path.starts_with('/') && !path.split('/').any(|part| part == "..")
}

/// Whether a volume can be mounted at `path` in a container: absolute, below
/// `/`, without `..` or control characters.
pub(crate) fn mount_path(path: &str) -> bool {
    let root = path.split('/').all(|part| matches!(part, "" | "."));
    !has_control(path, false) && absolute(path) && !root
}

impl CreateOci {
    /// Everything but the registry, which needs the database. The messages
    /// never quote an env or raw config value.
    fn check(&self) -> Result<(ImageRef, Vec<String>), String> {
        if !target::valid_new_name(&self.name) {
            return Err(target::BAD_NEW_NAME.into());
        }
        images::create::check_description(self.description.as_deref())?;
        images::create::check_limits(self.cpus, self.memory_mib, None)?;
        // A tag that is always good tells a bad image from a bad tag.
        if ImageRef::new(&self.registry, &self.image, "latest").is_none() {
            return Err("image: not a repository name".into());
        }
        let image =
            ImageRef::new(&self.registry, &self.image, &self.tag).ok_or("tag: not a tag name")?;
        let mut keys = HashSet::new();
        for (i, entry) in self.env.iter().enumerate() {
            if !valid_env_key(&entry.key) {
                return Err(format!("env[{i}].key: not a variable name"));
            }
            if !keys.insert(&entry.key) {
                return Err(format!("env[{i}].key: given twice"));
            }
            if has_control(&entry.value, true) {
                return Err(format!("env[{i}].value: has control characters"));
            }
        }
        if self
            .entrypoint
            .as_deref()
            .is_some_and(|e| has_control(e, true))
        {
            return Err("entrypoint: has control characters".into());
        }
        let mut ports = HashSet::new();
        for (i, port) in self.ports.iter().enumerate() {
            if port.host == 0 || port.container == 0 {
                return Err(format!("ports[{i}]: port 0 isn't allowed"));
            }
            if !ports.insert((port.protocol, port.host)) {
                return Err(format!("ports[{i}].host: given twice"));
            }
        }
        let mut paths = HashSet::new();
        for (i, volume) in self.volumes.iter().enumerate() {
            for (field, text) in [("source", &volume.source), ("path", &volume.path)] {
                if has_control(text, false) {
                    return Err(format!("volumes[{i}].{field}: has control characters"));
                }
            }
            if volume.kind == VolumeKind::Path {
                if !absolute(&volume.source) {
                    return Err(format!(
                        "volumes[{i}].source: not an absolute path without '..'"
                    ));
                }
            } else if !valid_volume_name(&volume.source) {
                return Err(format!("volumes[{i}].source: not a volume name"));
            } else if !volume.pool.as_deref().is_some_and(valid_volume_name) {
                return Err(format!("volumes[{i}].pool: not a pool name"));
            }
            if !mount_path(&volume.path) {
                return Err(format!(
                    "volumes[{i}].path: not an absolute path below '/' without '..'"
                ));
            }
            if !paths.insert(&volume.path) {
                return Err(format!("volumes[{i}].path: given twice"));
            }
        }
        let profiles = images::create::check_profiles(self.profiles.as_deref(), "default")?;
        if let Some(config) = &self.config {
            images::create::check_extra_config(config)?;
        }
        if let Some(devices) = &self.extra_devices {
            images::create::check_extra_devices(devices)?;
        }
        self.initial_devices()?;
        Ok((image, profiles))
    }

    fn config(&self) -> Map<String, Value> {
        let mut config = Map::new();
        images::create::apply_extra_config(&mut config, self.config.as_deref());
        config.extend(images::create::limit_config(self.cpus, self.memory_mib));
        config.extend(
            self.env
                .iter()
                .map(|e| (format!("environment.{}", e.key), e.value.as_str().into())),
        );
        if let Some(entrypoint) = self.entrypoint.as_deref().filter(|e| !e.trim().is_empty()) {
            config.insert("oci.entrypoint".into(), entrypoint.into());
        }
        config
    }

    fn initial_devices(&self) -> Result<Value, String> {
        let mut devices: Map<String, Value> = self
            .ports
            .iter()
            .map(|port| {
                let protocol = match port.protocol {
                    PortProtocol::Tcp => "tcp",
                    PortProtocol::Udp => "udp",
                };
                let device = json!({
                    "type": "proxy",
                    "listen": format!("{protocol}:0.0.0.0:{}", port.host),
                    "connect": format!("{protocol}:127.0.0.1:{}", port.container),
                });
                (format!("port-{protocol}-{}", port.host), device)
            })
            .collect();
        let reserved: HashSet<String> = (0..self.volumes.len())
            .map(|i| format!("vol-{i}"))
            .collect();
        let extra = images::create::extra_devices_json(self.extra_devices.as_deref(), false);
        images::create::merge_extra_devices(&mut devices, extra, &reserved)?;
        Ok(Value::Object(devices))
    }

    fn volume_devices(&self) -> Value {
        let devices = self.volumes.iter().enumerate().map(|(i, volume)| {
            let (source, path) = (&volume.source, &volume.path);
            let device = if volume.kind == VolumeKind::Path {
                // Shifted, so the container's users own what they write.
                json!({"type": "disk", "source": source, "path": path, "shift": "true"})
            } else {
                json!({"type": "disk", "pool": volume.pool, "source": source, "path": path})
            };
            (format!("vol-{i}"), device)
        });
        Value::Object(devices.collect())
    }
}

/// Make the new volumes, owned by the image's user, and mount them all. Each
/// volume made is added to `made`.
async fn add_volumes(
    target: &Target,
    req: &CreateOci,
    record: &Value,
    made: &mut Vec<String>,
) -> Result<(), String> {
    let owner: Map<String, Value> = ["uid", "gid"]
        .into_iter()
        .filter_map(|id| {
            let value = record["config"].get(format!("oci.{id}"))?;
            Some((format!("initial.{id}"), value.clone()))
        })
        .collect();
    for volume in req.volumes.iter().filter(|v| v.kind == VolumeKind::New) {
        let pool = volume.pool.as_deref().unwrap_or_default();
        let volumes = format!("/1.0/storage-pools/{pool}/volumes/custom");
        let body = json!({
            "name": volume.source, "type": "custom", "content_type": "filesystem",
            "config": owner,
        });
        target
            .call("POST", &volumes, Some(body))
            .await
            .map_err(|e| e.to_string())?;
        made.push(format!("{volumes}/{}", volume.source));
    }
    if !req.volumes.is_empty() {
        let body = json!({"devices": req.volume_devices()});
        target
            .call("PATCH", &format!("/1.0/instances/{}", req.name), Some(body))
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The `instance.create` job. A failure before the start removes what it made.
#[allow(clippy::too_many_arguments)]
async fn run(
    mut target: Target,
    req: CreateOci,
    image: ImageRef,
    server: String,
    url: Url,
    profile_names: Vec<String>,
    profiles: Vec<Value>,
    devices: Value,
) -> Result<(), String> {
    let digest = target
        .state
        .oci
        .digest(&url, &image)
        .await
        .map_err(|e| e.to_string())?;
    let config = req.config();
    target.hide_secrets(&config);
    for profile in &profiles {
        if let Some(config) = profile["config"].as_object() {
            target.hide_secrets(config);
        }
    }
    target.evict(&image, &server, &digest).await;
    let record = target
        .create_stopped(
            &req.name,
            config,
            devices,
            json!(profile_names),
            req.description.as_deref().unwrap_or(""),
            &image,
            &server,
            &digest,
        )
        .await
        .map_err(|e| e.to_string())?;
    let instance = format!("/1.0/instances/{}", req.name);
    let mut made = Vec::new();
    if let Err(e) = add_volumes(&target, &req, &record, &mut made).await {
        // The instance first: it holds the volumes.
        target.discard(&instance).await;
        for volume in made {
            target.discard(&volume).await;
        }
        return Err(e);
    }
    target.first_start(&req.name, &profiles).await
}

/// `POST /api/v1/hosts/{host}/instances` → `202 {job_id}`. A mounted host path
/// is as strong as a host shell, so it needs a fresh TOTP, and so does a profile
/// or setting that gives access to the host. API keys may not create a VM from
/// an ISO, nor from an image of the host.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances",
    operation_id = "createInstance",
    summary = "Create an instance",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id"), ProjectQuery),
    request_body = CreateInstance,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body; the message names the field", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "A host path, or a profile, device or setting that gives access to the host, without a fresh TOTP (`reauth_required`), an API key with `kind: iso` or with `local: true` (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or an update or rollback needs that name (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message), or, for an image, its list can't be read (`registry_error`)", body = ErrorResponse),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    caller: Allow<WriteInstances>,
    Path(host): Path<String>,
    InProject(project): InProject,
    body: Result<Json<CreateInstance>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    // The rejection says which field it is.
    let Json(req) = body.map_err(|e| ApiError::bad_request(e.body_text()))?;
    let req = match req {
        CreateInstance::Oci(req) => req,
        CreateInstance::Image(req) => {
            return images::create::create(&state, &caller, &host, &project, req).await;
        }
        CreateInstance::Iso(req) => {
            return images::from_iso::create(&state, &caller, &host, &project, req).await;
        }
    };
    let (image, profile_names) = req.check().map_err(ApiError::bad_request)?;
    let devices = req.initial_devices().map_err(ApiError::bad_request)?;
    let server = oci::registry_url(&state, &image.registry)
        .await?
        .ok_or_else(|| ApiError::bad_request("registry: unknown registry"))?;
    let url = Url::parse(&server).map_err(ApiError::internal)?;
    if req.volumes.iter().any(|v| v.kind == VolumeKind::Path) {
        caller.host_access(&host, unix(state.clock.now()))?;
    }
    target::check_host(&state, &host).await?;
    target::check_project(&state, &host, &project)?;
    let profiles = if profile_names == ["default"] {
        vec![
            incus::get(
                &state.registry,
                &host,
                &project.path("/1.0/profiles/default"),
            )
            .await?,
        ]
    } else {
        images::create::profiles_named(&state, &host, &project, &profile_names).await?
    };
    images::create::check_create_host_access(
        &state,
        &caller,
        &host,
        &project,
        &images::create::CreateAccess {
            profiles: &profiles,
            config: req.config.as_deref(),
            extra_devices: req.extra_devices.as_deref(),
            nic: None,
            is_vm: false,
        },
    )
    .await?;

    let target = Target::new(state.clone(), host.clone(), project.clone());
    let name = req.name.clone();
    let job = run(
        target,
        req,
        image,
        server,
        url,
        profile_names,
        profiles,
        devices,
    );
    let new = NewJob::new("instance.create", &host);
    target::spawn_write(&state, &caller, new, &host, &project, &name, job)
}
