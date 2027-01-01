//! `/api/v1/hosts/{host}/instances/{name}/copy`: a new instance like this one,
//! on the same host, as a job.
//!
//! Incus adds every device and key of the source that a copy's request lacks,
//! but the request's device of a name wins. So the create has a `none` in place
//! of each own device that the copy goes without, and the own network cards
//! without what clashes: nothing of that is the copy's, also should the job stop
//! there. The hub's marks, and the `none`s that hide nothing, are taken off once
//! it is made. Until then the copy's name is the job's alone.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::agents::registry::Registry;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::{gives_host_access, root_disk};
use crate::incus::{self, NotDone, segment};
use crate::instances::edit::api::{expanded, takes_a_host_card};
use crate::instances::edit::draft::Draft;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::networks::is_true;
use crate::oci::parking::{is_parked, own_limits};
use crate::oci::steps::{
    AUTOSTART, NEW_FOR, PREVIOUS_OF, Target, config_value, is_same, missing, uuid,
};
use crate::oci::update::{hide_secrets, is_protected};
use crate::projects::{InProject, Project, ProjectQuery, api};
use crate::storage;

#[derive(Deserialize, ToSchema)]
pub struct CopyInstance {
    /// The copy's name: 1 to 59 letters, digits or `-`, starting with a letter
    /// and not ending with `-`.
    to: String,
    /// Copy from this snapshot of the instance instead of the instance's
    /// current state.
    #[serde(default)]
    #[schema(nullable = false)]
    snapshot: Option<String>,
    /// The copy's project; the source's if it isn't given.
    #[schema(nullable = false)]
    project: Option<String>,
    /// The pool of the copy's root disk; if it isn't given, the one of the
    /// source's own root disk, else of the profile's.
    #[schema(nullable = false)]
    pool: Option<String>,
    /// Whether the snapshots go along. Must be false when copying from a
    /// snapshot.
    #[serde(default)]
    snapshots: bool,
    /// Those to keep of the source's own disks with a volume or a host path,
    /// its own proxies, and its own devices that hand over hardware of the
    /// host. The others are left out.
    #[serde(default)]
    keep: Vec<String>,
}

/// Disk sources that Incus makes anew for each instance.
const GENERATED: [&str; 4] = [
    "agent:config",
    "cloud-init:config",
    "tmpfs:",
    "tmpfs-overlay:",
];

/// The keys of a network card that two instances can't both have.
const CLASHING: [&str; 10] = [
    "hwaddr",
    "host_name",
    "ipv4.address",
    "ipv6.address",
    "ipv4.routes",
    "ipv6.routes",
    "ipv4.routes.external",
    "ipv6.routes.external",
    "ipv4.address.external",
    "ipv6.address.external",
];

/// Own devices that a copy would share or clash on: a disk with a `source`
/// (volume or host path), a proxy, and what hands over hardware of the host.
pub fn shared(devices: &Value) -> Vec<String> {
    let is_shared = |device: &Value| match device["type"].as_str() {
        Some(
            "proxy" | "unix-block" | "unix-char" | "unix-hotplug" | "usb" | "gpu" | "pci"
            | "infiniband",
        ) => true,
        Some("nic") => device["nictype"] == "physical",
        Some("disk") => device["source"]
            .as_str()
            .is_some_and(|source| !source.is_empty() && !GENERATED.contains(&source)),
        _ => false,
    };
    let devices = devices.as_object().into_iter().flatten();
    devices
        .filter(|(_, device)| is_shared(device))
        .map(|(name, _)| name.clone())
        .collect()
}

/// The networks that a card among `devices` names, each the devices of one
/// record, and that are managed ones of type `physical` in one of the
/// `projects`. A card on one is one of the host's, with no `nictype` to say so.
async fn physical_networks(
    registry: &Registry,
    host: &str,
    projects: [&Project; 2],
    devices: &[&Value],
) -> Result<BTreeSet<String>, ApiError> {
    let devices = devices.iter().flat_map(|own| own.as_object());
    let names: BTreeSet<&str> = devices
        .flat_map(Map::values)
        .filter(|device| device["type"] == "nic")
        .filter_map(|card| card["network"].as_str())
        .filter(|network| !network.is_empty())
        .collect();
    let mut physical = BTreeSet::new();
    for name in names {
        for project in BTreeSet::from(projects) {
            let path = project.path(&format!("/1.0/networks/{}", segment(name)));
            match incus::get(registry, host, &path).await {
                Ok(network) if network["type"] == "physical" => {
                    physical.insert(name.to_owned());
                }
                // Where the project sees none of the name, it is no card there.
                Err(e) if e.http != Some(404) => return Err(e.into()),
                _ => {}
            }
        }
    }
    Ok(physical)
}

/// The own devices that a copy goes without unless they are kept: the
/// [`shared`] ones, and the cards on a `physical` network.
fn left_unless_kept(devices: &Value, physical: &BTreeSet<String>) -> Vec<String> {
    let mut names = BTreeSet::from_iter(shared(devices));
    let own = devices.as_object().into_iter().flatten();
    let cards = own.filter(|(_, device)| {
        let network = device["network"].as_str();
        device["type"] == "nic" && network.is_some_and(|name| physical.contains(name))
    });
    names.extend(cards.map(|(name, _)| name.clone()));
    names.into_iter().collect()
}

/// The disks whose volumes are part of the instance, and are copied with it.
/// Incus can't copy it with a `none` in place of one, or with one left where it
/// is.
fn dependent(record: &Value) -> Vec<&str> {
    let devices = record["expanded_devices"].as_object().into_iter().flatten();
    let is_set = |value: &Value| value.as_str().is_some_and(|text| !text.is_empty());
    devices
        .filter(|(_, device)| {
            device["type"] == "disk"
                && is_true(device["dependent"].as_str())
                && is_set(&device["pool"])
                && device["path"] != "/"
        })
        .map(|(name, _)| name.as_str())
        .collect()
}

/// Take off a network card what two instances can't both have.
fn unclash(device: &mut Value) {
    if device["type"] != "nic" {
        return;
    }
    if let Some(card) = device.as_object_mut() {
        for family in ["ipv4", "ipv6"] {
            // A gateway goes with its CIDR address: Incus can't start the
            // instance with one of the two.
            let address = card.get(&format!("{family}.address"));
            let gateway = format!("{family}.gateway");
            if address
                .and_then(Value::as_str)
                .is_some_and(|a| a.contains('/'))
                && card.get(&gateway).is_some_and(|value| value != "none")
            {
                card.remove(&gateway);
            }
        }
        // `none` is no address: it keeps the card without one.
        card.retain(|key, value| !CLASHING.contains(&key.as_str()) || value == "none");
    }
}

/// What takes a device's place where the copy is to have none of that name.
fn mask() -> Value {
    json!({"type": "none"})
}

/// The `boot.autostart` that the instance has of its own. It is off on a version
/// of an updated container, whose own is in a mark.
fn own_autostart(record: &Value) -> &str {
    let is_version = [PREVIOUS_OF, NEW_FOR]
        .iter()
        .any(|mark| !config_value(record, mark).is_empty());
    match config_value(record, AUTOSTART) {
        "" if !is_version => config_value(record, "boot.autostart"),
        own => own,
    }
}

/// As a `PATCH` does it: an empty value removes the key.
fn set(config: &mut Map<String, Value>, key: &str, value: Value) {
    if value == "" {
        config.remove(key);
    } else {
        config.insert(key.to_owned(), value);
    }
}

/// The body of the `PUT` that makes `record`, the copy, an instance of its own:
/// no marks of the hub, none of the devices `left_out` (a `none` stays for those
/// `masked`, which the profiles have too), nothing that clashes on a network
/// card, the given `boot.autostart`, and the limits it had before it was parked.
/// Of the source it shows what the copy will be.
fn cleaned(record: &Value, left_out: &[String], masked: &[String], autostart: &str) -> Value {
    let mut config = record["config"].as_object().cloned().unwrap_or_default();
    config.retain(|key, _| !key.starts_with("user.incusui."));
    if is_parked(record) {
        for (key, value) in own_limits(record) {
            set(&mut config, &key, value);
        }
    }
    set(&mut config, "boot.autostart", autostart.into());

    let mut devices = record["devices"].as_object().cloned().unwrap_or_default();
    for name in left_out {
        if masked.contains(name) {
            devices.insert(name.clone(), mask());
        } else {
            devices.remove(name);
        }
    }
    devices.values_mut().for_each(unclash);

    json!({
        "architecture": record["architecture"],
        "config": config,
        "description": record["description"],
        "devices": devices,
        "ephemeral": record["ephemeral"],
        "profiles": record["profiles"],
        "stateful": record["stateful"],
    })
}

/// The devices for the create: a `none` for each one `left_out`, the other own
/// network cards without what clashes, and the root disk if it goes to a pool.
fn requested(source: &Value, left_out: &[String], root: Option<(String, Value)>) -> Value {
    let own = source["devices"].as_object().into_iter().flatten();
    let mut devices: Map<String, Value> = own
        .filter_map(|(name, device)| {
            if left_out.contains(name) {
                return Some((name.clone(), mask()));
            }
            let mut card = (device["type"] == "nic").then(|| device.clone())?;
            unclash(&mut card);
            Some((name.clone(), card))
        })
        .collect();
    devices.extend(root);
    Value::Object(devices)
}

/// Refuse snapshots with a device that the copy goes without: Incus can't change
/// a snapshot's devices, so restoring one on the copy would bring it back.
async fn check_snapshots(
    registry: &Registry,
    host: &str,
    projects: [&Project; 2],
    from: &Target,
    name: &str,
    keep: &[String],
    left_out: &[String],
) -> Result<(), ApiError> {
    let path = format!("/1.0/instances/{name}/snapshots?recursion=1");
    let snapshots = from.call("GET", &path, None).await?;
    let snapshots = snapshots.as_array().into_iter().flatten();
    let devices: Vec<&Value> = snapshots.map(|snapshot| &snapshot["devices"]).collect();
    let physical = physical_networks(registry, host, projects, &devices).await?;
    let held: BTreeSet<String> = devices
        .into_iter()
        .flat_map(|own| left_unless_kept(own, &physical))
        .filter(|device| !keep.contains(device))
        .collect();
    if held.is_empty() {
        return Ok(());
    }
    // One that the instance doesn't have any more can't be kept.
    let how = match held.iter().all(|device| left_out.contains(device)) {
        true => "keep them, or copy without snapshots",
        false => "copy without snapshots",
    };
    let held = Vec::from_iter(held).join(", ");
    Err(ApiError::bad_request(format!(
        "snapshots have {held}, which the copy goes without: {how}"
    )))
}

/// The project whose custom volumes the project `name`, as `record`, sees.
fn volumes_of<'a>(record: &Value, name: &'a str) -> &'a str {
    match is_true(record["config"]["features.storage.volumes"].as_str()) {
        true => name,
        false => "default",
    }
}

/// A copy that was checked.
struct Copying {
    to: String,
    /// The body of Incus's create.
    create: Value,
    /// The own devices of the source that the copy goes without.
    left_out: Vec<String>,
    /// Those of them that the profiles of the copy's project have too.
    masked: Vec<String>,
    autostart: String,
}

impl Copying {
    fn path(&self) -> String {
        format!("/1.0/instances/{}", self.to)
    }

    /// The message where Incus says that the create failed. What has the name
    /// now may be anyone's, so it stays.
    async fn failed(&self, there: &Target, why: &str) -> String {
        let to = &self.to;
        match there.find(to).await {
            Ok(None) => why.to_owned(),
            Ok(Some(_)) => format!(
                "{why}; there is an instance {to}: it was not cleaned up, \
                 so if it is this copy, delete it"
            ),
            Err(_) => format!("{why}; {to} may be there: if it is this copy, delete it"),
        }
    }

    /// The message where nothing says how the create ended, once nothing runs on
    /// the name any more. Nothing shows that what has it is this copy, so it
    /// stays as it is.
    async fn unknown(&self, there: &Target, why: &str) -> String {
        let to = &self.to;
        // The name is held meanwhile. Where this gives up, the message holds too.
        let _ = there.wait_idle(&[to]).await;
        match there.find(to).await {
            Ok(Some(_)) => format!(
                "{why}; there is an instance {to} now that may be this copy: it was not \
                 cleaned up; delete it and copy again"
            ),
            _ => format!(
                "{why}; {to} may have been made: if it is there, it was not cleaned up; \
                 delete it"
            ),
        }
    }

    /// [`cleaned`], as this copy is to be.
    fn cleaned(&self, record: &Value) -> Value {
        cleaned(record, &self.left_out, &self.masked, &self.autostart)
    }

    /// Whether the host shows that the copy `made` is cleaned up.
    async fn is_cleaned(&self, there: &Target, made: &str) -> bool {
        if there.wait_idle(&[&self.to]).await.is_err() {
            return false;
        }
        let Ok(Some(record)) = there.read(&self.to).await else {
            return false;
        };
        let wanted = self.cleaned(&record);
        is_same(&record, made)
            && ["config", "devices"]
                .iter()
                .all(|part| record[part] == wanted[part])
    }

    /// Delete the copy `made`, which could not be cleaned up after `why`, and
    /// give the job's message.
    async fn discard(&self, there: &Target, made: &str, why: &str) -> String {
        let to = &self.to;
        let left = |e: &str| {
            format!("{why}; deleting the copy failed: {e}; {to} is not cleaned up: delete it")
        };
        let record = match there.read(to).await {
            Ok(Some(record)) if is_same(&record, made) => record,
            Ok(Some(_)) => {
                return format!("{why}; {to} is another instance by now, and was left as it is");
            }
            Ok(None) => return why.to_owned(),
            Err(e) => return left(&e),
        };
        let path = self.path();
        // The source's protection came along.
        if is_protected(&record) {
            let off = json!({"config": {"security.protection.delete": "false"}});
            let patched = there.send_and_follow("PATCH", &path, Some(off)).await;
            if let Err(NotDone::Failed(e) | NotDone::Unknown(e)) = patched {
                return left(&e.message);
            }
        }
        let deleted = format!("{why}; the copy was deleted");
        match there.send_and_follow("DELETE", &path, None).await {
            Ok(()) => deleted,
            Err(NotDone::Failed(e)) => left(&e.message),
            Err(NotDone::Unknown(e)) => {
                let idle = there.wait_idle(&[to]).await;
                match (idle, there.read(to).await) {
                    (Ok(()), Ok(None)) => deleted,
                    _ => left(&e.message),
                }
            }
        }
    }
}

/// The `instance.copy` job, in the copy's project: make it, then clean it up.
/// It is never started.
async fn run(there: &Target, copy: &Copying) -> Result<(), String> {
    let create = Some(copy.create.clone());
    match there
        .send_and_follow("POST", "/1.0/instances", create)
        .await
    {
        Ok(()) => {}
        Err(NotDone::Failed(e)) => return Err(copy.failed(there, &e.message).await),
        Err(NotDone::Unknown(e)) => return Err(copy.unknown(there, &e.message).await),
    }
    let to = &copy.to;
    let record = there
        .read(to)
        .await
        .map_err(|e| format!("{e}; {to} was made but not cleaned up: delete it"))?;
    let record = record.ok_or_else(|| missing(to))?;
    let made = uuid(&record);
    let body = copy.cleaned(&record);
    let why = match there.send_and_follow("PUT", &copy.path(), Some(body)).await {
        Ok(()) => return Ok(()),
        Err(NotDone::Failed(e)) => e.message,
        // It may have been written all the same.
        Err(NotDone::Unknown(e)) => {
            if copy.is_cleaned(there, made).await {
                return Ok(());
            }
            e.message
        }
    };
    Err(copy.discard(there, made, &why).await)
}

/// `POST .../{name}/copy` → `202 {job_id}`.
#[utoipa::path(
    post,
    path = "/api/v1/hosts/{host}/instances/{name}/copy",
    operation_id = "copyInstance",
    summary = "Copy an instance",
    description = "The copy isn't started, gets new MAC addresses and none of HaruIncus's marks. Own disks with a volume or a host path, own proxies and own devices that hand over hardware of the host are left out unless `keep` names them. What a profile gives comes along.",
    tag = "instances",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = CopyInstance,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad instance name, snapshot, project or new name; `snapshots: true` with a `snapshot`; `keep` names no device that can be left out, or a volume that the copy's project doesn't see; snapshots hold a device that is left out; or the instance has dependent volumes", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a copy that reaches the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance, snapshot or project, or the copy's project lacks a profile or network that it gets", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is from before projects (`agent_too_old`), the new name is taken, or something else is running on the instance or on the new name (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn copy(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<CopyInstance>, JsonRejection>,
) -> Result<(StatusCode, Json<ActionResponse>), ApiError> {
    let request = storage::volumes::body(request)?;
    let to = request.to;
    if !target::valid_new_name(&to) {
        let message = target::BAD_NEW_NAME.replacen("name:", "to:", 1);
        return Err(ApiError::bad_request(message));
    }
    let snapshot = request.snapshot;
    if let Some(snap) = &snapshot {
        if !crate::instances::snapshots::valid_existing_name(snap) {
            return Err(ApiError::BAD_SNAPSHOT_NAME);
        }
        if request.snapshots {
            return Err(ApiError::bad_request(
                "snapshots: a snapshot has no snapshots of its own",
            ));
        }
    }
    let into = match &request.project {
        Some(name) => Project::named(name)
            .ok_or_else(|| ApiError::bad_request("project: not the name of a project"))?,
        None => project.clone(),
    };
    target::check(&state, &host, &project, &name).await?;
    target::check_project(&state, &host, &into)?;
    let other = match into != project {
        true => Some(api::read(&state.registry, &host, into.name()).await?),
        false => None,
    };
    // Before the reads, so that what was read is still there when the job runs.
    let source_write = state.locks.write(&host, &project.key(&name))?;
    let claim = state
        .locks
        .claim_copy(&host, &into.key(&to), &project.key(&name))?;
    let from = Target::new(state.clone(), host.clone(), project.clone());
    let mut there = Target::new(state.clone(), host.clone(), into.clone());
    let source = match &snapshot {
        Some(snap) => {
            let path = format!("/1.0/instances/{name}/snapshots/{}", segment(snap));
            from.call("GET", &path, None).await?
        }
        None => from
            .find(&name)
            .await?
            .ok_or(ApiError::INSTANCE_NOT_FOUND)?,
    };
    hide_secrets(&mut there, &source);
    if there.find(&to).await?.is_some() {
        return Err(ApiError::conflict(format!(
            "there is already an instance named {to}"
        )));
    }

    let part_of_it = dependent(&source);
    if !part_of_it.is_empty() {
        return Err(ApiError::bad_request(format!(
            "{name} has volumes that are part of it ({}), which HaruIncus can't copy",
            part_of_it.join(", ")
        )));
    }
    let keep = request.keep;
    let projects = [&project, &into];
    let own = &source["devices"];
    let physical = physical_networks(&state.registry, &host, projects, &[own]).await?;
    let mut left_out = left_unless_kept(own, &physical);
    if let Some(unknown) = keep.iter().find(|device| !left_out.contains(device)) {
        return Err(ApiError::bad_request(format!(
            "keep: {name} has no device of its own that can be left out named {unknown}"
        )));
    }
    left_out.retain(|device| !keep.contains(device));
    // Each project may have its own volumes under the same names.
    let is_volume = |device: &&String| {
        let device = &source["devices"][device.as_str()];
        device["type"] == "disk" && device["pool"].as_str().is_some_and(|p| !p.is_empty())
    };
    if let (Some(other), Some(volume)) = (&other, keep.iter().find(is_volume)) {
        let own = api::read(&state.registry, &host, project.name()).await?;
        let (from, to) = (project.name(), into.name());
        if volumes_of(&own, from) != volumes_of(other, to) {
            return Err(ApiError::bad_request(format!(
                "keep: {volume} can't go along: {from} and {to} don't share their volumes, \
                 so in {to} it would be another one"
            )));
        }
    }
    if request.snapshots {
        let registry = &state.registry;
        check_snapshots(registry, &host, projects, &from, &name, &keep, &left_out).await?;
    }
    let autostart = own_autostart(&source).to_owned();
    // What the copy gets, with the profiles that its project has.
    let profiles = Draft::from_record(&json!({"profiles": source["profiles"]}));
    let (_, given) = expanded(&state.registry, &host, &into, &profiles).await?;
    let mut masked = left_out.clone();
    masked.retain(|device| given.get(device).is_some());
    let draft = Draft::from_record(&cleaned(&source, &left_out, &masked, &autostart));
    let (config, devices) = expanded(&state.registry, &host, &into, &draft).await?;
    if let Some(config) = config.as_object() {
        there.hide_secrets(config);
    }
    let caller = Caller::Person(user);
    let none = json!({});
    if gives_host_access(&config, &devices)
        || takes_a_host_card(&state.registry, &host, [(&into, &none, &devices)]).await?
    {
        caller.host_access(&host, unix(state.clock.now()))?;
    }

    // Under the name of the root disk it has, so that it takes its place: its
    // own, else the one that the profiles give.
    let root = request.pool.map(|pool| {
        let given = json!({"devices": devices});
        let found = root_disk(&source).or_else(|| root_disk(&given));
        let (disk, mut root) = found.map_or_else(
            || ("root".to_owned(), json!({"type": "disk", "path": "/"})),
            |(disk, root)| (disk.clone(), root.clone()),
        );
        root["pool"] = pool.into();
        (disk, root)
    });
    let copy_source = match &snapshot {
        Some(snap) => format!("{name}/{snap}"),
        None => name.clone(),
    };
    let mut create = json!({
        "name": to,
        "description": source["description"],
        "source": {
            "type": "copy",
            "source": copy_source,
            "project": project.name(),
            "instance_only": snapshot.is_some() || !request.snapshots,
        },
        "config": {"boot.autostart": "false"},
    });
    let own = requested(&source, &left_out, root);
    if own.as_object().is_some_and(|own| !own.is_empty()) {
        create["devices"] = own;
    }
    let copy = Copying {
        to,
        create,
        left_out,
        masked,
        autostart,
    };
    let job = NewJob::new("instance.copy", &host)
        .target(&name)
        .project(&project);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let _held = (source_write, claim);
        run(&there, &copy).await
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_two_instances_or_the_host_would_share() {
        let disk = |source: &str| json!({"type": "disk", "source": source, "path": "/a"});
        let devices = json!({
            "volume": {"type": "disk", "pool": "default", "source": "data", "path": "/data"},
            "host": disk("/srv"),
            "ceph": disk("cephfs:fs/dir"),
            "port": {"type": "proxy", "listen": "tcp:0.0.0.0:80", "connect": "tcp:127.0.0.1:80"},
            "root": {"type": "disk", "pool": "default", "path": "/"},
            "agent": disk("agent:config"),
            "seed": disk("cloud-init:config"),
            "ram": disk("tmpfs:"),
            "overlay": disk("tmpfs-overlay:"),
            "eth0": {"type": "nic", "network": "incusbr0"},
            "eth1": {"type": "nic", "nictype": "bridged", "parent": "br0"},
            "lan": {"type": "nic", "nictype": "physical", "parent": "eth1"},
            "tpm": {"type": "tpm"},
            "masked": {"type": "none"},
            "block": {"type": "unix-block"},
            "char": {"type": "unix-char"},
            "hotplug": {"type": "unix-hotplug"},
            "usb": {"type": "usb"},
            "gpu": {"type": "gpu"},
            "pci": {"type": "pci"},
            "ib": {"type": "infiniband"},
        });
        assert_eq!(
            shared(&devices),
            [
                "block", "ceph", "char", "gpu", "host", "hotplug", "ib", "lan", "pci", "port",
                "usb", "volume"
            ]
        );
        assert_eq!(shared(&Value::Null), [""; 0]);
    }
}
