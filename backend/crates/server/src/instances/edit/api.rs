//! Reading what can be changed of an instance, and writing it back for the
//! version that was read.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use utoipa::{IntoParams, ToSchema};

use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::host_openings;
use crate::incus::{self, segment};
use crate::instances::detail::{ConfigEntry, Device, entries};
use crate::instances::edit::devices::{DeviceSpec, adds_folder, remove_device, set_device};
use crate::instances::edit::draft::Draft;
use crate::instances::edit::settings::{Settings, apply_settings};
use crate::instances::edit::yaml::{INSTANCE, check_lines, from_yaml, to_yaml};
use crate::instances::model::{Kind, kind_of};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::steps::{NEW_FOR, PREVIOUS_OF, Target, config_value, is_version};
use crate::projects::{InProject, Project, ProjectQuery};
use crate::storage::missing;

type Accepted = (StatusCode, Json<ActionResponse>);

pub(crate) const CHANGED: &str = "it was changed meanwhile; read it again";

/// The `version` the hub hands out and compares: a digest of what can be edited.
/// Incus's ETag also covers what it keeps for itself (`volatile.*`), which a
/// start, a stop or a VM agent changes. The ETag of the read that a write is
/// made from still goes back as `If-Match`.
pub fn version(record: &Value) -> String {
    let draft = Draft::from_record(record);
    let parts = json!([
        draft.description,
        draft.ephemeral,
        draft.profiles,
        draft.config,
        draft.devices,
    ]);
    hex::encode(Sha256::digest(parts.to_string()))
}

/// The body, or an error without serde's text: that can quote what was sent, a
/// password too.
pub(crate) fn unquoted<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(body)| body)
        .map_err(|_| ApiError::bad_request("body: not what this endpoint takes"))
}

/// What of an instance can be changed. It can hold passwords.
#[derive(Serialize, ToSchema)]
pub struct Editable {
    /// Goes back with a change: one made meanwhile refuses it.
    pub version: String,
    /// `container`, `vm`, `oci` or `profile`.
    pub kind: String,
    pub running: bool,
    pub description: String,
    /// Incus deletes it when it stops.
    pub ephemeral: bool,
    /// In the order they apply.
    pub profiles: Vec<String>,
    /// The instance's own, by key, without what Incus and the hub keep.
    pub config: Vec<ConfigEntry>,
    /// The instance's own, by name.
    pub devices: Vec<Device>,
    /// What the profiles give, by name, also where an own device takes its
    /// place.
    pub inherited: Vec<Device>,
    /// The graphics cards of the host that are on PCI; empty if Incus can't tell.
    pub gpus: Vec<Gpu>,
    /// Those that aren't on PCI; omitted if Incus can't tell.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub built_in_gpus: Option<Vec<BuiltInGpu>>,
}

#[derive(Serialize, ToSchema)]
pub struct Gpu {
    /// The PCI address.
    pub pci: String,
    pub name: String,
}

/// A graphics card that isn't on PCI, such as that of a phone. No device can
/// name it: a container gets it with all GPUs, a VM can't have it.
#[derive(Serialize, ToSchema)]
pub struct BuiltInGpu {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub driver: Option<String>,
    /// Whether it can render; else it only shows a picture.
    pub renders: bool,
}

/// `PATCH .../settings`.
#[derive(Deserialize, ToSchema)]
pub struct SettingsUpdate {
    /// The `version` that was read.
    pub(crate) version: String,
    #[serde(flatten)]
    pub(crate) settings: Settings,
}

/// `PUT .../devices/{device}`.
#[derive(Deserialize, ToSchema)]
pub struct DeviceUpdate {
    /// The `version` that was read.
    pub(crate) version: String,
    pub(crate) device: DeviceSpec,
}

/// The instance's own, or a profile, as YAML, read or written back. It can
/// hold passwords.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct YamlDocument {
    /// The `version` that was read.
    pub(crate) version: String,
    /// Of an instance `description`, `ephemeral`, `profiles`, `config` and
    /// `devices`, all five; of a profile `description`, `config` and
    /// `devices`.
    pub(crate) yaml: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Version {
    /// The `version` that was read.
    pub(crate) version: String,
}

fn instance_path(project: &Project, name: &str) -> String {
    project.path(&format!("/1.0/instances/{name}"))
}

async fn profile(
    registry: &Registry,
    host: &str,
    project: &Project,
    name: &str,
) -> Result<Value, ApiError> {
    let path = project.path(&format!("/1.0/profiles/{}", segment(name)));
    let record = incus::get(registry, host, &path).await;
    record.map_err(missing("no such profile"))
}

/// The members of a JSON object.
fn members(map: &Value) -> impl Iterator<Item = (String, Value)> {
    let map = map.as_object().into_iter().flatten();
    map.map(|(key, value)| (key.clone(), value.clone()))
}

/// Expanded config and devices as Incus makes them: those of the profiles'
/// records in order, then the own.
pub(crate) fn merged<'a>(
    profiles: impl IntoIterator<Item = &'a Value>,
    config: &BTreeMap<String, String>,
    devices: &BTreeMap<String, BTreeMap<String, String>>,
) -> (Value, Value) {
    let mut all_config = Map::new();
    let mut all_devices = Map::new();
    for given in profiles {
        // Incus stores no empty value.
        let set = members(&given["config"]).filter(|(_, value)| value != "");
        all_config.extend(set);
        all_devices.extend(members(&given["devices"]));
    }
    // Nor one of its own: the profile's applies then.
    let own = config.iter().filter(|(_, value)| !value.is_empty());
    all_config.extend(own.map(|(key, value)| (key.clone(), value.clone().into())));
    let own = devices.iter();
    all_devices.extend(own.map(|(name, device)| (name.clone(), json!(device))));
    (all_config.into(), all_devices.into())
}

/// [`merged`] of a draft, with its profiles as the host has them.
pub async fn expanded(
    registry: &Registry,
    host: &str,
    project: &Project,
    draft: &Draft,
) -> Result<(Value, Value), ApiError> {
    let mut profiles = Vec::new();
    for name in &draft.profiles {
        profiles.push(profile(registry, host, project, name).await?);
    }
    Ok(merged(&profiles, &draft.config, &draft.devices))
}

/// What the profiles give, each device with the profile it comes from.
async fn inherited(
    registry: &Registry,
    host: &str,
    project: &Project,
    profiles: &[String],
) -> Result<Vec<Device>, ApiError> {
    let mut devices = BTreeMap::new();
    for name in profiles {
        let given = profile(registry, host, project, name).await?;
        for (device, props) in members(&given["devices"]) {
            let found = Device {
                name: device.clone(),
                profile: Some(name.clone()),
                props: entries(&props),
            };
            devices.insert(device, found);
        }
    }
    Ok(devices.into_values().collect())
}

/// The graphics cards of a host.
#[derive(Default)]
pub(crate) struct Cards {
    /// Those a `gpu` device can name.
    pub on_pci: Vec<Gpu>,
    /// The others; `None` if Incus can't tell.
    pub built_in: Option<Vec<BuiltInGpu>>,
}

pub(crate) async fn cards(registry: &Registry, host: &str) -> Cards {
    // Without them the editor still loads.
    let resources = incus::get(registry, host, "/1.0/resources").await;
    let resources = resources.unwrap_or_default();
    let Some(cards) = resources["gpu"]["cards"].as_array() else {
        return Cards::default();
    };
    let mut on_pci = Vec::new();
    let mut built_in = Vec::new();
    for card in cards {
        let text = |value: &Value| value.as_str().filter(|t| !t.is_empty()).map(str::to_owned);
        if let Some(pci) = text(&card["pci_address"]) {
            let name = text(&card["product"]).or_else(|| text(&card["vendor"]));
            // The app shows the address beside the name.
            let name = name.unwrap_or_else(|| "Unknown GPU".into());
            on_pci.push(Gpu { pci, name });
        } else {
            built_in.push(BuiltInGpu {
                driver: text(&card["driver"]),
                renders: text(&card["drm"]["render_name"]).is_some(),
            });
        }
    }
    Cards {
        on_pci,
        built_in: Some(built_in),
    }
}

/// What the editor gets of the instance or profile `record`, given what its
/// profiles give.
pub(crate) async fn editable_of(
    registry: &Registry,
    host: &str,
    record: &Value,
    kind: &str,
    inherited: Vec<Device>,
) -> Editable {
    let draft = Draft::from_record(record);
    let config = draft.config.into_iter();
    let devices = draft.devices.iter().map(|(name, props)| Device {
        name: name.clone(),
        profile: None,
        props: entries(&json!(props)),
    });
    let cards = cards(registry, host).await;
    Editable {
        version: version(record),
        kind: kind.into(),
        running: record["status"] == "Running",
        description: draft.description,
        ephemeral: draft.ephemeral,
        profiles: draft.profiles,
        config: config
            .map(|(key, value)| ConfigEntry { key, value })
            .collect(),
        devices: devices.collect(),
        inherited,
        gpus: cards.on_pci,
        built_in_gpus: cards.built_in,
    }
}

/// Why the instance of `record` isn't changed: it is a version of an updated
/// container, whose marks a rollback or repair goes by.
fn refusal(name: &str, record: &Value) -> Option<String> {
    let kept_for = config_value(record, PREVIOUS_OF);
    let new_for = config_value(record, NEW_FOR);
    if is_version(record, name) {
        Some("its last update was cut short; roll back first".into())
    } else if !kept_for.is_empty() {
        Some(format!("it is the kept version of {kept_for}"))
    } else if !new_for.is_empty() {
        Some(format!("it is the unfinished new version of {new_for}"))
    } else {
        None
    }
}

/// Whether a network card that is new or altered is on a network of Incus that
/// hands a card of the host to the instance, which the device doesn't say.
/// `changes` are devices before and after, each with the project its networks
/// are asked for in.
pub(crate) async fn takes_a_host_card<'a>(
    registry: &Registry,
    host: &str,
    changes: impl IntoIterator<Item = (&'a Project, &'a Value, &'a Value)>,
) -> Result<bool, ApiError> {
    let mut networks = BTreeSet::new();
    for (project, before, after) in changes {
        for (name, device) in after.as_object().into_iter().flatten() {
            if device["type"] != "nic" || before.get(name) == Some(device) {
                continue;
            }
            let network = device["network"].as_str().filter(|n| !n.is_empty());
            networks.extend(network.map(|network| (project, network)));
        }
    }
    for (project, network) in networks {
        let path = project.path(&format!("/1.0/networks/{}", segment(network)));
        let record = incus::get(registry, host, &path)
            .await
            .map_err(missing("no such network"))?;
        if matches!(record["type"].as_str(), Some("physical" | "sriov")) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Read, check, change, check again, write with If-Match, as a job. `change`
/// gets the draft and the devices that its profiles give, by name.
#[allow(clippy::too_many_arguments)]
pub async fn save(
    state: &AppState,
    caller: &Caller,
    host: &str,
    project: &Project,
    name: &str,
    version: &str,
    change: impl FnOnce(&mut Draft, &Map<String, Value>) -> Result<(), ApiError>,
) -> Result<Accepted, ApiError> {
    let change =
        |draft: &mut Draft, inherited: &Map<String, Value>, _: &Value| change(draft, inherited);
    save_with(state, caller, host, project, name, version, change).await
}

/// [`save`] of a change that also looks at the record that was read.
///
/// The host's turn is held from the first read to the end of the job, as for a
/// save of a profile: what a change reaches depends on the profiles, and what a
/// change of a profile reaches depends on this instance.
#[allow(clippy::too_many_arguments)]
async fn save_with(
    state: &AppState,
    caller: &Caller,
    host: &str,
    project: &Project,
    name: &str,
    expected: &str,
    change: impl FnOnce(&mut Draft, &Map<String, Value>, &Value) -> Result<(), ApiError>,
) -> Result<Accepted, ApiError> {
    target::check(state, host, project, name).await?;
    let guard = state.locks.write(host, &project.key(name))?;
    // Last, as `Locks::host_wide` asks.
    let turn = state.locks.host_turn(host, state.turn_wait).await?;
    let registry = &state.registry;
    let path = instance_path(project, name);
    let read = incus::get_tagged(registry, host, &path).await?;
    let record = read.value;
    if let Some(why) = refusal(name, &record) {
        return Err(ApiError::conflict(why));
    }
    if expected != self::version(&record) {
        return Err(ApiError::conflict(CHANGED));
    }

    let mut draft = Draft::from_record(&record);
    let profiles_only = Draft {
        profiles: draft.profiles.clone(),
        ..Draft::default()
    };
    let (_, given) = expanded(registry, host, project, &profiles_only).await?;
    let given = given.as_object().cloned().unwrap_or_default();
    change(&mut draft, &given, &record)?;

    let (config, devices) = expanded(registry, host, project, &draft).await?;
    let before = &record["expanded_devices"];
    let openings = host_openings(&record["expanded_config"], before);
    let opens_more = !host_openings(&config, &devices).is_subset(&openings)
        || takes_a_host_card(registry, host, [(project, before, &devices)]).await?;
    if opens_more {
        caller.host_access(host, unix(state.clock.now()))?;
    }

    // Incus quotes values in some errors, the old ones and the new.
    let mut target = Target::new(state.clone(), host.to_owned(), project.clone());
    for config in [&record["expanded_config"], &config] {
        if let Some(config) = config.as_object() {
            target.hide_secrets(config);
        }
    }
    let put = draft.into_put(&record);
    let job = async move {
        let _held = (guard, turn);
        incus::put_tagged(&target.state.registry, &target.host, &path, put, &read.etag)
            .await
            .map_err(|e| match e.http {
                Some(412) => CHANGED.into(),
                _ => target.hide_in(&e.message),
            })
    };
    let new = NewJob::new("instance.config", host)
        .target(name)
        .project(project);
    Ok(target::spawn_host_job(state, caller, new, job))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct EditableQuery {
    /// When set, read this snapshot's own settings and devices instead of the
    /// instance's current ones.
    snapshot: Option<String>,
}

/// `GET /api/v1/hosts/{host}/instances/{name}/editable` → [`Editable`], read
/// live. Not cached by browsers: the config can hold passwords.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/editable",
    operation_id = "getEditableInstance",
    summary = "Show what of an instance can be changed",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
        EditableQuery,
    ),
    responses(
        (status = 200, description = "The instance's own settings and devices", body = Editable),
        (status = 400, description = "Bad instance or snapshot name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host, instance, snapshot or profile", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn editable(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    query: Result<Query<EditableQuery>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::BAD_QUERY)?;
    let path = match &query.snapshot {
        Some(snap) => {
            if !crate::instances::snapshots::valid_existing_name(snap) {
                return Err(ApiError::BAD_SNAPSHOT_NAME);
            }
            project.path(&format!(
                "/1.0/instances/{name}/snapshots/{}",
                segment(snap)
            ))
        }
        None => instance_path(&project, &name),
    };
    target::check(&state, &host, &project, &name).await?;
    let registry = &state.registry;
    let read = incus::get_tagged(registry, &host, &path).await?;
    let record = read.value;
    let kind = match record.get("type").and_then(Value::as_str) {
        Some(_) => match kind_of(&record) {
            Kind::Container => "container",
            Kind::Vm => "vm",
            Kind::Oci => "oci",
        },
        None => match state
            .instances
            .list(Some(&host))
            .into_iter()
            .find(|i| i.project == project.name() && i.name == name)
            .map(|i| i.kind)
            .unwrap_or_else(|| kind_of(&record))
        {
            Kind::Container => "container",
            Kind::Vm => "vm",
            Kind::Oci => "oci",
        },
    };
    let profiles = Draft::from_record(&record).profiles;
    let inherited = inherited(registry, &host, &project, &profiles).await?;
    let editable = editable_of(registry, &host, &record, kind, inherited).await;
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(editable),
    ))
}

/// `PATCH .../{name}/settings` → `202 {job_id}`.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/instances/{name}/settings",
    operation_id = "updateInstanceSettings",
    summary = "Change an instance's description, profiles and settings",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = SettingsUpdate,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or body. The message names a refused field or key; for a body of the wrong shape it says only that", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a change that gives more access to the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance, profile or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or `conflict`: it was changed meanwhile, it is a kept or unfinished version, an update or rollback of it is running, or something else is being changed on this host", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn update_settings(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<SettingsUpdate>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = unquoted(request)?;
    let caller = Caller::Person(user);
    let change = |draft: &mut Draft, _: &Map<String, Value>| {
        apply_settings(draft, &req.settings).map_err(ApiError::bad_request)
    };
    let version = &req.version;
    save(&state, &caller, &host, &project, &name, version, change).await
}

/// `PUT .../{name}/devices/{device}` → `202 {job_id}`: the instance's own
/// device of that name is what the body says.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/instances/{name}/devices/{device}",
    operation_id = "setInstanceDevice",
    summary = "Add or change a device of an instance",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ("device" = String, Path, description = "Device name"),
        ProjectQuery,
    ),
    request_body = DeviceUpdate,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or body. The message names a refused field; for a body of the wrong shape it says only that", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a change that gives more access to the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance, profile or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or `conflict`: it was changed meanwhile, it is a kept or unfinished version, an update or rollback of it is running, or something else is being changed on this host", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn set_instance_device(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name, device)): Path<(String, String, String)>,
    InProject(project): InProject,
    request: Result<Json<DeviceUpdate>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = unquoted(request)?;
    let caller = Caller::Person(user);
    let change = |draft: &mut Draft, given: &Map<String, Value>, record: &Value| {
        if matches!(req.device, DeviceSpec::AgentDisk) && record["type"] != "virtual-machine" {
            return Err(ApiError::bad_request("agent drive is only for VMs"));
        }
        let new_folder = adds_folder(draft, &device, &req.device, given);
        set_device(draft, &device, &req.device, given).map_err(ApiError::bad_request)?;
        // As for an OCI create: in a container the files keep their owners.
        if new_folder
            && record["type"] != "virtual-machine"
            && let Some(folder) = draft.devices.get_mut(&device)
        {
            folder.insert("shift".into(), "true".into());
        }
        Ok(())
    };
    let version = &req.version;
    save_with(&state, &caller, &host, &project, &name, version, change).await
}

/// `DELETE .../{name}/devices/{device}?version=` → `202 {job_id}`: the
/// instance's own device goes; one of that name from a profile is back.
#[utoipa::path(
    delete,
    path = "/api/v1/hosts/{host}/instances/{name}/devices/{device}",
    operation_id = "removeInstanceDevice",
    summary = "Remove a device of an instance's own",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ("device" = String, Path, description = "Device name"),
        Version,
        ProjectQuery,
    ),
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name or query, or not a device of the instance itself", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a removal that gives more access to the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance, profile or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or `conflict`: it was changed meanwhile, it is a kept or unfinished version, an update or rollback of it is running, or something else is being changed on this host", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn remove_instance_device(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name, device)): Path<(String, String, String)>,
    InProject(project): InProject,
    query: Result<Query<Version>, QueryRejection>,
) -> Result<Accepted, ApiError> {
    let Ok(Query(Version { version })) = query else {
        return Err(ApiError::BAD_QUERY);
    };
    let caller = Caller::Person(user);
    let change = |draft: &mut Draft, _: &Map<String, Value>| {
        remove_device(draft, &device).map_err(ApiError::bad_request)
    };
    save(&state, &caller, &host, &project, &name, &version, change).await
}

/// `GET /api/v1/hosts/{host}/instances/{name}/yaml` → [`YamlDocument`], read
/// live. Not cached by browsers: it can hold passwords.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/yaml",
    operation_id = "getInstanceYaml",
    summary = "Show what of an instance can be changed, as YAML",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    responses(
        (status = 200, description = "The instance's own settings and devices", body = YamlDocument),
        (status = 400, description = "Bad instance name", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), or its agent is too old (`agent_too_old`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn get_instance_yaml(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
) -> Result<impl IntoResponse, ApiError> {
    target::check(&state, &host, &project, &name).await?;
    let path = instance_path(&project, &name);
    let read = incus::get_tagged(&state.registry, &host, &path).await?;
    let document = YamlDocument {
        version: version(&read.value),
        yaml: to_yaml(&Draft::from_record(&read.value), INSTANCE),
    };
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(document),
    ))
}

/// `PUT .../{name}/yaml` → `202 {job_id}`: what is the instance's own is what
/// the YAML says.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/instances/{name}/yaml",
    operation_id = "setInstanceYaml",
    summary = "Change an instance by its YAML",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = YamlDocument,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad name, body or YAML. The message has the line of the YAML, or the key, and never a value; for a body of the wrong shape or over 2 MiB it says only that", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a change that gives more access to the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance, profile or network", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is too old (`agent_too_old`), or `conflict`: it was changed meanwhile, it is a kept or unfinished version, an update or rollback of it is running, or something else is being changed on this host", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn set_instance_yaml(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<YamlDocument>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = unquoted(request)?;
    let caller = Caller::Person(user);
    let change = |draft: &mut Draft, _: &Map<String, Value>| {
        let new = from_yaml(&req.yaml, INSTANCE).map_err(ApiError::bad_request)?;
        check_lines(draft, &new).map_err(ApiError::bad_request)?;
        *draft = new;
        Ok(())
    };
    let version = &req.version;
    save(&state, &caller, &host, &project, &name, version, change).await
}
