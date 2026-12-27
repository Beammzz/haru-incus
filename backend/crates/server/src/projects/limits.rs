//! `/api/v1/hosts/{host}/projects/{project}/limits` and
//! `/api/v1/hosts/{host}/instances/{name}/limits`: what a project may give out,
//! and what each instance gets.
//!
//! Incus refuses every step that is over a cap, or that leaves an instance of a
//! capped project without a limit. So all of it is checked before the `202`,
//! and the job makes the steps in an order that fits: what goes down or is new,
//! the caps, what goes up or away.

use std::collections::HashSet;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch};
use axum::{Json, Router};
use futures_util::future::try_join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use super::{InProject, Project, ProjectQuery, api, project_path};
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::incus::{self, IncusError, Tagged};
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
use crate::oci::parking::{CPU, MEMORY, SPARE, parked};
use crate::oci::steps::{NEW_FOR, PREVIOUS_OF, Target, config_value};
use crate::oci::swap::set_config;
use crate::storage::{self, bytes};

type Accepted = (StatusCode, Json<ActionResponse>);

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/hosts/{host}/projects/{project}/limits",
            get(show).put(set_project),
        )
        .route(
            "/api/v1/hosts/{host}/instances/{name}/limits",
            patch(set_instance),
        )
}

const DISK: &str = "limits.disk";
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
/// What Incus adds to the disk of a VM that doesn't say otherwise.
const VM_STATE: u64 = 500 * MIB;

/// The limits of a project and of what is in it. Null is none.
#[derive(Debug, Serialize, ToSchema)]
pub struct ProjectLimits {
    #[schema(required = true)]
    pub memory_mib: Option<u64>,
    #[schema(required = true)]
    pub cpus: Option<u64>,
    #[schema(required = true)]
    pub disk_gib: Option<u64>,
    /// CPUs that versions kept by an update take from a cap, one each. Another
    /// one is needed while an update runs.
    pub kept_cpus: u64,
    /// What else counts for a cap on the disk: the project's own volumes, the
    /// disks of kept versions, and the state of VMs.
    pub other_disk_mib: u64,
    /// Without versions kept or left by an update.
    pub instances: Vec<InstanceLimits>,
}

/// The limits an instance has, of its own or from a profile. Null is none, or
/// one that isn't a plain number.
#[derive(Debug, Serialize, ToSchema)]
pub struct InstanceLimits {
    pub name: String,
    /// Whether it is a virtual machine, whose disk can't get smaller.
    pub vm: bool,
    #[schema(required = true)]
    pub memory_mib: Option<u64>,
    #[schema(required = true)]
    pub cpus: Option<u64>,
    /// The size of its root disk.
    #[schema(required = true)]
    pub disk_gib: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub struct SetProjectLimits {
    /// 64 to 16777216; none takes the cap away, as for the other two.
    memory_mib: Option<u64>,
    /// 1 to 4096.
    cpus: Option<u64>,
    /// 1 to 1048576.
    disk_gib: Option<u64>,
    /// The instances to change; the others stay as they are.
    instances: Vec<ChangeInstance>,
}

/// New limits of an instance of the project; what is left out stays.
#[derive(Deserialize, ToSchema)]
pub struct ChangeInstance {
    name: String,
    /// 64 to 1048576; 0 takes it away.
    memory_mib: Option<u64>,
    /// 1 to 256; 0 takes it away.
    cpus: Option<u64>,
    /// 1 to 65536. A VM's can't get smaller.
    disk_gib: Option<u64>,
}

/// New limits of an instance; what is left out stays.
#[derive(Deserialize, ToSchema)]
pub struct SetInstanceLimits {
    /// 64 to 1048576; 0 takes it away.
    memory_mib: Option<u64>,
    /// 1 to 256; 0 takes it away.
    cpus: Option<u64>,
}

/// One amount for each of memory (bytes), CPUs and disk (bytes).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Amounts {
    memory: Option<u64>,
    cpus: Option<u64>,
    disk: Option<u64>,
}

struct Instance {
    name: String,
    vm: bool,
    record: Value,
    has: Amounts,
    /// The name and device of its root disk.
    root: Option<(String, Value)>,
}

/// The project as the host has it.
struct Found {
    /// The caps, as they are in Incus.
    caps: Amounts,
    instances: Vec<Instance>,
    /// Kept by an update, or left by one.
    versions: Vec<Instance>,
    /// Its own volumes, with their size.
    volumes: Vec<(String, Option<u64>)>,
}

/// A plain number of CPUs: not some that are pinned.
fn count(cpus: &str) -> Option<u64> {
    cpus.parse().ok()
}

fn instance(record: &Value) -> Instance {
    let expanded = |key: &str| &record["expanded_config"][key];
    let devices = record["expanded_devices"].as_object();
    let root = devices.into_iter().flatten().find(|(_, device)| {
        // As Incus knows it.
        device["type"] == "disk" && device["path"] == "/" && device["pool"].is_string()
    });
    Instance {
        name: record["name"].as_str().unwrap_or_default().to_owned(),
        vm: record["type"] == "virtual-machine",
        has: Amounts {
            memory: bytes(expanded(MEMORY)),
            cpus: expanded(CPU).as_str().and_then(count),
            disk: root.and_then(|(_, device)| bytes(&device["size"])),
        },
        root: root.map(|(name, device)| (name.clone(), device.clone())),
        record: record.clone(),
    }
}

fn is_version(instance: &Instance) -> bool {
    [PREVIOUS_OF, NEW_FOR]
        .iter()
        .any(|mark| !config_value(&instance.record, mark).is_empty())
}

impl Found {
    async fn read(
        state: &AppState,
        host: &str,
        project: &Project,
        record: &Value,
    ) -> Result<Found, ApiError> {
        let reg = &state.registry;
        let path = project.path("/1.0/instances?recursion=1");
        let list = incus::get(reg, host, &path).await?;
        let all = list.as_array().into_iter().flatten().map(instance);
        let (versions, mut instances): (Vec<_>, Vec<_>) = all.partition(is_version);
        instances.sort_by(|a, b| a.name.cmp(&b.name));
        let has_volumes =
            project.is_default() || config_value(record, "features.storage.volumes") == "true";
        let volumes = if has_volumes {
            volumes(state, host, project).await?
        } else {
            Vec::new()
        };
        let cap = |key: &str| &record["config"][key];
        Ok(Found {
            caps: Amounts {
                memory: bytes(cap(MEMORY)),
                cpus: cap(CPU).as_str().and_then(count),
                disk: bytes(cap(DISK)),
            },
            instances,
            versions,
            volumes,
        })
    }

    /// The names that an update may work on: also a container that has the mark
    /// of a kept version, as in the middle of a swap.
    fn containers(&self) -> HashSet<&str> {
        let marks = self.versions.iter().flat_map(|version| {
            [PREVIOUS_OF, NEW_FOR].map(|mark| config_value(&version.record, mark))
        });
        let names = self.instances.iter().map(|i| i.name.as_str());
        names.chain(marks.filter(|name| !name.is_empty())).collect()
    }

    /// Bytes of disk that a cap counts besides the disks of the instances;
    /// what has no size counts as nothing.
    fn other_disk(&self) -> u64 {
        let states = self.instances.iter().chain(&self.versions).map(vm_state);
        let kept = self.versions.iter().filter_map(|v| v.has.disk);
        let volumes = self.volumes.iter().filter_map(|(_, size)| *size);
        states.chain(kept).chain(volumes).sum()
    }

    /// Why the project can't have these caps while its instances have `given`,
    /// in the order of [`Found::instances`]. The message names the field.
    fn check(&self, caps: &Amounts, given: &[Amounts]) -> Result<(), String> {
        let sum = |field: &str, of: fn(&Amounts) -> Option<u64>| {
            let with = || self.instances.iter().zip(given);
            let without = with().filter(|(_, given)| of(given).is_none());
            let without: Vec<_> = without.map(|(i, _)| i.name.as_str()).collect();
            if let [first @ .., last] = without.as_slice() {
                let (names, have) = match first {
                    [] => ((*last).to_owned(), "has"),
                    _ => (format!("{} and {last}", first.join(", ")), "have"),
                };
                return Err(format!(
                    "{field}: {names} {have} no limit; with one for the project, each instance \
                     needs its own"
                ));
            }
            Ok(with().filter_map(|(_, given)| of(given)).sum::<u64>())
        };
        if let Some(cap) = caps.memory {
            // Kept versions fit in what the hub adds to the cap.
            let sum = sum("memory", |given| given.memory)?;
            if sum > cap {
                return Err(format!(
                    "memory: the instances get {} MiB, but the project has {} MiB",
                    sum.div_ceil(MIB),
                    cap / MIB
                ));
            }
        }
        if let Some(cap) = caps.cpus {
            let sum = sum("cpus", |given| given.cpus)?;
            let kept = self.versions.len() as u64;
            if sum + kept > cap {
                let and = match kept {
                    0 => String::new(),
                    _ => format!(" and versions kept by updates {kept}"),
                };
                return Err(format!(
                    "cpus: the instances get {sum}{and}, but the project has {cap}"
                ));
            }
        }
        if let Some(cap) = caps.disk {
            let volumes = self.volumes.iter().filter(|(_, size)| size.is_none());
            let volumes = volumes.map(|(name, _)| format!("the volume {name}"));
            let kept = self.versions.iter().filter(|v| v.has.disk.is_none());
            let kept = kept.map(|v| v.name.clone());
            if let Some(what) = volumes.chain(kept).next() {
                return Err(format!(
                    "disk: {what} has no size limit; with one for the project, each needs its own"
                ));
            }
            let sum = sum("disk", |given| given.disk)?;
            let other = self.other_disk();
            if sum + other > cap {
                let and = match other {
                    0 => String::new(),
                    _ => format!(
                        ", and volumes, kept versions and the state of VMs {} MiB",
                        other.div_ceil(MIB)
                    ),
                };
                return Err(format!(
                    "disk: the instances get {} MiB{and}, but the project has {} MiB",
                    sum.div_ceil(MIB),
                    cap / MIB
                ));
            }
        }
        Ok(())
    }
}

/// What Incus counts besides the disk of a VM. Only once that has a size, but with
/// a cap every one has.
fn vm_state(instance: &Instance) -> u64 {
    if !instance.vm {
        return 0;
    }
    let root = instance.root.as_ref();
    root.and_then(|(_, device)| bytes(&device["size.state"]))
        .unwrap_or(VM_STATE)
}

async fn volumes(
    state: &AppState,
    host: &str,
    project: &Project,
) -> Result<Vec<(String, Option<u64>)>, IncusError> {
    let reg = &state.registry;
    let pools = incus::get(reg, host, "/1.0/storage-pools?recursion=1").await?;
    let of_pools = storage::records(&pools).map(|(pool, _)| {
        let path = format!("{}/volumes/custom?recursion=1", storage::pool_path(pool));
        async move { incus::get(reg, host, &project.path(&path)).await }
    });
    let lists = try_join_all(of_pools).await?;
    let volumes = lists.iter().flat_map(storage::records);
    Ok(volumes
        // A snapshot isn't counted.
        .filter(|(name, _)| !name.contains('/'))
        .map(|(name, record)| (name.to_owned(), bytes(&record["config"]["size"])))
        .collect())
}

/// `GET /api/v1/hosts/{host}/projects/{project}/limits` → [`ProjectLimits`].
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/projects/{project}/limits",
    operation_id = "getProjectLimits",
    summary = "The limits of an Incus project and its instances",
    tag = "projects",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("project" = String, Path, description = "Project name"),
    ),
    responses(
        (status = 200, description = "The limits", body = ProjectLimits),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "API keys may not use it (`key_forbidden`)", body = ErrorResponse),
        (status = 404, description = "No such host or project", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`)", body = ErrorResponse),
        (status = 502, description = "Incus refused (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn show(
    State(state): State<AppState>,
    _user: AuthUser,
    Path((host, name)): Path<(String, String)>,
) -> Result<Json<ProjectLimits>, ApiError> {
    target::check_host(&state, &host).await?;
    let record = api::read(&state.registry, &host, &name).await?;
    let found = Found::read(&state, &host, &Project(name), &record).await?;
    let in_mib = |bytes: Option<u64>| bytes.map(|bytes| bytes / MIB);
    let in_gib = |bytes: Option<u64>| bytes.map(|bytes| bytes / GIB);
    Ok(Json(ProjectLimits {
        memory_mib: in_mib(found.caps.memory),
        cpus: found.caps.cpus,
        disk_gib: in_gib(found.caps.disk),
        kept_cpus: found.versions.len() as u64,
        other_disk_mib: found.other_disk().div_ceil(MIB),
        instances: found
            .instances
            .into_iter()
            .map(|i| InstanceLimits {
                memory_mib: in_mib(i.has.memory),
                cpus: i.has.cpus,
                disk_gib: in_gib(i.has.disk),
                name: i.name,
                vm: i.vm,
            })
            .collect(),
    }))
}

/// `value` is in the range; with `or_none` 0 is too.
fn check_range(
    field: &str,
    value: Option<u64>,
    (min, max): (u64, u64),
    or_none: bool,
) -> Result<(), String> {
    let good = value.is_none_or(|v| (min..=max).contains(&v) || (or_none && v == 0));
    let hint = if or_none { ", or 0 for none" } else { "" };
    good.then_some(())
        .ok_or_else(|| format!("{field}: {min} to {max}{hint}"))
}

const MEMORY_RANGE: (u64, u64) = (64, 1_048_576);
const CPU_RANGE: (u64, u64) = (1, 256);

/// A change of one limit of an instance: what it is then, and its config.
struct Step {
    /// The number in [`Found::instances`].
    at: usize,
    config: Map<String, Value>,
    /// The root disk of its own.
    devices: Map<String, Value>,
}

/// What the job does, in this order.
#[derive(Default)]
struct Plan {
    /// Go down, or are new.
    before: Vec<Step>,
    caps: Map<String, Value>,
    /// Go up, or away.
    after: Vec<Step>,
}

/// The limits an instance gets with `change`, and its steps before and after
/// the caps are set.
fn change_instance(at: usize, found: &Instance, change: &ChangeInstance) -> (Amounts, [Step; 2]) {
    let mut gets = found.has;
    let mut steps = [(); 2].map(|()| Step {
        at,
        config: Map::new(),
        devices: Map::new(),
    });
    // Whether it is one of those after the caps.
    let is_later = |had: Option<u64>, gets: Option<u64>| match (had, gets) {
        (_, None) => true,
        (None, _) => false,
        (Some(had), Some(gets)) => gets > had,
    };
    if let Some(mib) = change.memory_mib {
        gets.memory = (mib > 0).then_some(mib * MIB);
        let value = gets.memory.map(|_| format!("{mib}MiB")).unwrap_or_default();
        if gets.memory != found.has.memory || gets.memory.is_none() {
            let step = usize::from(is_later(found.has.memory, gets.memory));
            steps[step].config.insert(MEMORY.into(), value.into());
        }
    }
    if let Some(cpus) = change.cpus {
        gets.cpus = (cpus > 0).then_some(cpus);
        let value = gets.cpus.map(|cpus| cpus.to_string()).unwrap_or_default();
        if gets.cpus != found.has.cpus || gets.cpus.is_none() {
            let step = usize::from(is_later(found.has.cpus, gets.cpus));
            steps[step].config.insert(CPU.into(), value.into());
        }
    }
    if let (Some(gib), Some((name, root))) = (change.disk_gib, &found.root) {
        gets.disk = Some(gib * GIB);
        if gets.disk != found.has.disk {
            let step = usize::from(is_later(found.has.disk, gets.disk));
            let mut device = root.clone();
            device["size"] = format!("{gib}GiB").into();
            steps[step].devices.insert(name.clone(), device);
        }
    }
    // Nothing to take away.
    for step in &mut steps {
        step.config
            .retain(|key, value| config_value(&found.record, key) != value);
    }
    (gets, steps)
}

/// The config of the caps that aren't as wanted.
fn change_caps(had: &Amounts, wanted: &Amounts) -> Map<String, Value> {
    let text = |value: Option<u64>| value.map(|v| v.to_string()).unwrap_or_default();
    let disk = wanted.disk.map(|bytes| format!("{}GiB", bytes / GIB));
    [
        (MEMORY, had.memory, wanted.memory, text(wanted.memory)),
        (CPU, had.cpus, wanted.cpus, text(wanted.cpus)),
        (DISK, had.disk, wanted.disk, disk.unwrap_or_default()),
    ]
    .into_iter()
    .filter(|(_, had, wanted, _)| had != wanted)
    .map(|(key, _, _, value)| (key.to_owned(), value.into()))
    .collect()
}

impl Found {
    /// How to get to `caps` and `changes`, or why that can't be. `field` names
    /// one of an instance's in the request.
    fn plan(
        &self,
        caps: &Amounts,
        changes: &[ChangeInstance],
        field: impl Fn(usize, &str) -> String,
    ) -> Result<Plan, String> {
        let mut plan = Plan::default();
        let mut given: Vec<Amounts> = self.instances.iter().map(|i| i.has).collect();
        let mut seen = HashSet::new();
        for (i, change) in changes.iter().enumerate() {
            check_range(
                &field(i, "memory_mib"),
                change.memory_mib,
                MEMORY_RANGE,
                true,
            )?;
            check_range(&field(i, "cpus"), change.cpus, CPU_RANGE, true)?;
            check_range(&field(i, "disk_gib"), change.disk_gib, (1, 65_536), false)?;
            let mut all = self.instances.iter();
            let at = all
                .position(|instance| instance.name == change.name)
                .ok_or_else(|| format!("{}: no such instance in the project", field(i, "name")))?;
            if !seen.insert(at) {
                return Err(format!("{}: given twice", field(i, "name")));
            }
            let found = &self.instances[at];
            let (gets, [before, after]) = change_instance(at, found, change);
            if change.disk_gib.is_some() && found.root.is_none() {
                return Err(format!("{}: it has no root disk", field(i, "disk_gib")));
            }
            if found.vm && gets.disk < found.has.disk {
                let field = field(i, "disk_gib");
                return Err(format!("{field}: the disk of a VM can't get smaller"));
            }
            given[at] = gets;
            let has_any = |step: &Step| !step.config.is_empty() || !step.devices.is_empty();
            plan.before.extend(Some(before).filter(has_any));
            plan.after.extend(Some(after).filter(has_any));
        }
        self.check(caps, &given)?;
        plan.caps = change_caps(&self.caps, caps);
        Ok(plan)
    }
}

/// What was asked for.
struct Wanted {
    /// The caps; `None` leaves them, and the versions that aren't in use.
    caps: Option<Amounts>,
    changes: Vec<ChangeInstance>,
}

impl Wanted {
    fn field(&self, i: usize, field: &str) -> String {
        match self.caps {
            Some(_) => format!("instances[{i}].{field}"),
            None => field.trim_end_matches("_mib").to_owned(),
        }
    }
}

/// What there is, and how to get from it to what is wanted.
struct Ready {
    /// The project, to write it back.
    project: Tagged,
    found: Found,
    caps: Amounts,
    plan: Plan,
}

/// `wanted`, or the cap as it is if the app shows both alike: it was set by hand
/// then, and nobody changed it.
fn untouched(had: Option<u64>, wanted: Option<u64>, unit: u64) -> Option<u64> {
    let same = had.map(|had| had / unit) == wanted.map(|wanted| wanted / unit);
    match had {
        Some(had) if same && had % unit != 0 => Some(had),
        _ => wanted,
    }
}

async fn prepare(
    state: &AppState,
    host: &str,
    project: &Project,
    wanted: &Wanted,
) -> Result<Ready, ApiError> {
    let path = project_path(project.name());
    let record = incus::get_tagged(&state.registry, host, &path).await?;
    let found = Found::read(state, host, project, &record.value).await?;
    let caps = match wanted.caps {
        None => found.caps,
        Some(caps) => Amounts {
            memory: untouched(found.caps.memory, caps.memory, MIB),
            cpus: caps.cpus,
            disk: untouched(found.caps.disk, caps.disk, GIB),
        },
    };
    if wanted.caps.is_some()
        && (caps.memory.is_some() || caps.cpus.is_some())
        && let Some(running) = found
            .versions
            .iter()
            .find(|version| version.record["status"] != "Stopped")
    {
        let name = &running.name;
        let of = [PREVIOUS_OF, NEW_FOR]
            .map(|mark| config_value(&running.record, mark))
            .into_iter()
            .find(|of| !of.is_empty())
            .unwrap_or_default();
        return Err(ApiError::conflict(format!(
            "{name} is a version of {of} and runs: roll {of} back or stop {name} first"
        )));
    }
    let plan = found
        .plan(&caps, &wanted.changes, |i, field| wanted.field(i, field))
        .map_err(ApiError::bad_request)?;
    Ok(Ready {
        project: record,
        found,
        caps,
        plan,
    })
}

/// Do what is wanted. There is no undo: each step leaves a state that is allowed,
/// and the message says how far it came.
async fn run(target: Target, wanted: Wanted) -> Result<(), String> {
    // One at a time on a host, and by what there is now: another one may have
    // changed it since the request was checked.
    let host_wide = target.state.locks.host_wide(&target.host);
    let _one = host_wide.lock().await;
    let ready = prepare(&target.state, &target.host, &target.project, &wanted);
    let Ready {
        project,
        found,
        caps,
        plan,
    } = ready.await.map_err(|e| e.message.into_owned())?;
    let parks = wanted.caps.is_some();
    let mut done: Vec<String> = Vec::new();
    let failed = |what: &str, why: String, done: &[String]| {
        let stays = match done {
            [] => String::new(),
            _ => format!(". What was changed before it stays: {}", done.join(", ")),
        };
        format!("{what}: {why}{stays}")
    };
    if parks && (caps.memory.is_some() || caps.cpus.is_some()) {
        for version in &found.versions {
            let least = parked(&version.record);
            if least.is_empty() {
                continue;
            }
            let park = set_config(&version.name, &version.record, least);
            if let Err(e) = target.ensure(&park).await {
                return Err(failed(&version.name, e, &done));
            }
            done.push(version.name.clone());
        }
    }
    for step in &plan.before {
        let instance = &found.instances[step.at];
        if let Err(e) = change(&target, instance, step).await {
            return Err(failed(&instance.name, e, &done));
        }
        done.push(instance.name.clone());
    }
    if !plan.caps.is_empty() {
        let path = project_path(target.project.name());
        // All of it: Incus doesn't merge a config that is sent into the one
        // there is, not even with a `PATCH`, so its features would be gone.
        let mut config = project.value["config"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        config.extend(plan.caps);
        config.retain(|_, value| value != "");
        let body = json!({"description": project.value["description"], "config": config});
        // Not `target.call`: the path of a project isn't in one.
        let reg = &target.state.registry;
        let put = incus::put_tagged(reg, &target.host, &path, body, &project.etag);
        if let Err(e) = put.await {
            let why = match e.http {
                Some(412) => "it was changed meanwhile; try again".to_owned(),
                _ => e.to_string(),
            };
            return Err(failed("the project", why, &done));
        }
        done.push("the project".to_owned());
    }
    for step in &plan.after {
        let instance = &found.instances[step.at];
        if let Err(e) = change(&target, instance, step).await {
            return Err(failed(&instance.name, e, &done));
        }
        done.push(instance.name.clone());
    }
    Ok(())
}

async fn change(target: &Target, instance: &Instance, step: &Step) -> Result<(), String> {
    if !step.config.is_empty() {
        let set = set_config(&instance.name, &instance.record, step.config.clone());
        target.ensure(&set).await?;
    }
    if !step.devices.is_empty() {
        let path = format!("/1.0/instances/{}", instance.name);
        let body = json!({"devices": step.devices});
        target
            .call("PATCH", &path, Some(body))
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `PUT /api/v1/hosts/{host}/projects/{project}/limits` → `202 {job_id}`.
#[utoipa::path(
    put,
    path = "/api/v1/hosts/{host}/projects/{project}/limits",
    operation_id = "setProjectLimits",
    summary = "Set the limits of an Incus project and its instances",
    description = "Incus adds up the limits given to the instances, not what they use. With a \
        limit for the project, each instance needs its own.",
    tag = "projects",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("project" = String, Path, description = "Project name"),
    ),
    request_body = SetProjectLimits,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body, an instance without a limit, or more given than there is; the message says which", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or project", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is from before projects (`agent_too_old`), or an update or rollback runs in the project (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn set_project(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    request: Result<Json<SetProjectLimits>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = storage::volumes::body(request)?;
    for (field, value, range) in [
        ("memory_mib", req.memory_mib, (64, 16_777_216)),
        ("cpus", req.cpus, (1, 4096)),
        ("disk_gib", req.disk_gib, (1, 1_048_576)),
    ] {
        check_range(field, value, range, false).map_err(ApiError::bad_request)?;
    }
    target::check_host(&state, &host).await?;
    let record = api::read(&state.registry, &host, &name).await?;
    let project = Project(name);
    target::check_project(&state, &host, &project)?;
    let found = Found::read(&state, &host, &project, &record).await?;
    // No update may begin or go on: its new version would be made without
    // knowing of the cap.
    let mut guards = Vec::new();
    for container in found.containers() {
        for suffix in ["", "-old", "-new"] {
            let name = project.key(&format!("{container}{suffix}"));
            guards.push(state.locks.write(&host, &name)?);
        }
    }
    let wanted = Wanted {
        caps: Some(Amounts {
            memory: req.memory_mib.map(|mib| mib * MIB + SPARE),
            cpus: req.cpus,
            disk: req.disk_gib.map(|gib| gib * GIB),
        }),
        changes: req.instances,
    };
    // Now that nothing else writes, and again in the job.
    prepare(&state, &host, &project, &wanted).await?;
    let job = NewJob::new("project.limits", &host).target(project.name());
    let target = Target::new(state.clone(), host.clone(), project);
    let caller = Caller::Person(user);
    Ok(target::spawn_host_job(&state, &caller, job, async move {
        let _guards = guards;
        run(target, wanted).await
    }))
}

/// `PATCH /api/v1/hosts/{host}/instances/{name}/limits` → `202 {job_id}`.
#[utoipa::path(
    patch,
    path = "/api/v1/hosts/{host}/instances/{name}/limits",
    operation_id = "setInstanceLimits",
    summary = "Set the memory and CPU limits of an instance",
    tag = "projects",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
    ),
    request_body = SetInstanceLimits,
    responses(
        (status = 202, description = "Started", body = ActionResponse),
        (status = 400, description = "Bad body, or it doesn't fit in the limit of its project; the message says why", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host or instance", body = ErrorResponse),
        (status = 409, description = "The host is not online (`host_offline`), its agent is from before projects (`agent_too_old`), or it is a version kept or left by an update, or one runs (`conflict`)", body = ErrorResponse),
        (status = 502, description = "Incus refused a read (`incus_error`, with its message)", body = ErrorResponse),
    ),
)]
pub async fn set_instance(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    request: Result<Json<SetInstanceLimits>, JsonRejection>,
) -> Result<Accepted, ApiError> {
    let req = storage::volumes::body(request)?;
    target::check(&state, &host, &project, &name).await?;
    let record = api::read(&state.registry, &host, project.name()).await?;
    let found = Found::read(&state, &host, &project, &record).await?;
    if found.versions.iter().any(|version| version.name == name) {
        return Err(ApiError::conflict(
            "it is a version kept or left by an update; it gets the limits of its container",
        ));
    }
    if !found.instances.iter().any(|i| i.name == name) {
        return Err(ApiError::INSTANCE_NOT_FOUND);
    }
    let wanted = Wanted {
        caps: None,
        changes: vec![ChangeInstance {
            name: name.clone(),
            memory_mib: req.memory_mib,
            cpus: req.cpus,
            disk_gib: None,
        }],
    };
    prepare(&state, &host, &project, &wanted).await?;
    let job = NewJob::new("instance.limits", &host);
    let target = Target::new(state.clone(), host.clone(), project.clone());
    let caller = Caller::Person(user);
    let write = run(target, wanted);
    target::spawn_write(&state, &caller, job, &host, &project, &name, write)
}

/// A cap on memory without what the hub adds to it.
pub(super) fn as_asked(memory: u64) -> u64 {
    if memory % MIB == SPARE {
        memory - SPARE
    } else {
        memory
    }
}
