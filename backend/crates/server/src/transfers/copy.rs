//! `/api/v1/hosts/{host}/instances/{name}/copy`: a new instance like this one,
//! on the same host, as a job.
//!
//! Incus adds every device and key of the source that a copy's request lacks,
//! so what the copy must not keep is taken off it once it is made. Until then
//! its name is the job's alone.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::auth::session::unix;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::{gives_host_access, root_disk};
use crate::incus::NotDone;
use crate::instances::edit::api::{expanded, takes_a_host_card};
use crate::instances::edit::draft::Draft;
use crate::instances::target::{self, ActionResponse};
use crate::jobs::NewJob;
use crate::keys::extract::Caller;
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
    /// The copy's project; the source's if it isn't given.
    #[schema(nullable = false)]
    project: Option<String>,
    /// The pool of the copy's root disk; if it isn't given, the one of the
    /// source's own root disk, else of the profile's.
    #[schema(nullable = false)]
    pool: Option<String>,
    /// Whether the snapshots go along.
    snapshots: bool,
    /// Those to keep of the source's own disks with a volume or a host path,
    /// and of its own proxies. The others are left out.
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
const ADDRESSES: [&str; 3] = ["hwaddr", "ipv4.address", "ipv6.address"];

/// Own devices that a copy would share or clash on: a disk with a `source`
/// (volume or host path), and a proxy.
pub fn shared(devices: &Value) -> Vec<String> {
    let is_shared = |device: &Value| match device["type"].as_str() {
        Some("proxy") => true,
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
/// no marks of the hub, of the shared devices only those to `keep`, no address
/// on an own network card, the given `boot.autostart`, and the limits it had
/// before it was parked. Of the source it shows what the copy will be.
fn cleaned(record: &Value, keep: &[String], autostart: &str) -> Value {
    let mut config = record["config"].as_object().cloned().unwrap_or_default();
    config.retain(|key, _| !key.starts_with("user.incusui."));
    if is_parked(record) {
        for (key, value) in own_limits(record) {
            set(&mut config, &key, value);
        }
    }
    set(&mut config, "boot.autostart", autostart.into());

    let mut devices = record["devices"].as_object().cloned().unwrap_or_default();
    for name in shared(&record["devices"]) {
        if !keep.contains(&name) {
            devices.remove(&name);
        }
    }
    let cards = devices
        .values_mut()
        .filter(|device| device["type"] == "nic");
    for card in cards.filter_map(Value::as_object_mut) {
        // `none` is no address: it keeps the card without one.
        card.retain(|key, value| !ADDRESSES.contains(&key.as_str()) || value == "none");
    }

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

/// A copy that was checked.
struct Copying {
    name: String,
    to: String,
    /// The body of Incus's create.
    create: Value,
    keep: Vec<String>,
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
        let Copying { name, to, .. } = self;
        // The name is held meanwhile. Where this gives up, the message holds too.
        let _ = there.wait_idle(&[to]).await;
        match there.find(to).await {
            Ok(Some(_)) => format!(
                "{why}; there is an instance {to} now that may be this copy: it was not \
                 cleaned up and may share what {name} has; delete it and copy again"
            ),
            _ => format!(
                "{why}; {to} may have been made: if it is there, it was not cleaned up and \
                 may share what {name} has; delete it"
            ),
        }
    }

    /// Whether the host shows that the copy `made` is cleaned up.
    async fn is_cleaned(&self, there: &Target, made: &str) -> bool {
        if there.wait_idle(&[&self.to]).await.is_err() {
            return false;
        }
        let Ok(Some(record)) = there.read(&self.to).await else {
            return false;
        };
        let wanted = cleaned(&record, &self.keep, &self.autostart);
        is_same(&record, made)
            && ["config", "devices"]
                .iter()
                .all(|part| record[part] == wanted[part])
    }

    /// Delete the copy `made`, which could not be cleaned up after `why`, and
    /// give the job's message.
    async fn discard(&self, there: &Target, made: &str, why: &str) -> String {
        let Copying { name, to, .. } = self;
        let left = |e: &str| {
            format!(
                "{why}; deleting the copy failed: {e}; {to} is not cleaned up and may share \
                 what {name} has: delete it"
            )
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
    let Copying { name, to, .. } = copy;
    let record = there.read(to).await.map_err(|e| {
        format!("{e}; {to} was made but not cleaned up: it may share what {name} has; delete it")
    })?;
    let record = record.ok_or_else(|| missing(to))?;
    let made = uuid(&record);
    let body = cleaned(&record, &copy.keep, &copy.autostart);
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
    description = "The copy isn't started, gets new MAC addresses and none of incus-ui's marks. Own disks with a volume or a host path and own proxies are left out unless `keep` names them. What a profile gives comes along.",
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
        (status = 400, description = "Bad instance name, project or new name, or `keep` names no shared device of its own", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "An API key (`key_forbidden`), a copy that reaches the host without a fresh TOTP (`reauth_required`), or a cookie request without the CSRF header or the right Origin", body = ErrorResponse),
        (status = 404, description = "No such host, instance or project, or the copy's project lacks a profile or network that it gets", body = ErrorResponse),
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
    let into = match &request.project {
        Some(name) => Project::named(name)
            .ok_or_else(|| ApiError::bad_request("project: not the name of a project"))?,
        None => project.clone(),
    };
    target::check(&state, &host, &project, &name).await?;
    target::check_project(&state, &host, &into)?;
    if into != project {
        api::read(&state.registry, &host, into.name()).await?;
    }
    // Before the reads, so that what was read is still there when the job runs.
    let source_write = state.locks.write(&host, &project.key(&name))?;
    let claim = state
        .locks
        .claim_copy(&host, &into.key(&to), &project.key(&name))?;
    let from = Target::new(state.clone(), host.clone(), project.clone());
    let mut there = Target::new(state.clone(), host.clone(), into.clone());
    let source = from.find(&name).await?;
    let source = source.ok_or(ApiError::INSTANCE_NOT_FOUND)?;
    hide_secrets(&mut there, &source);
    if there.find(&to).await?.is_some() {
        return Err(ApiError::conflict(format!(
            "there is already an instance named {to}"
        )));
    }

    let keep = request.keep;
    let left_out = shared(&source["devices"]);
    if let Some(unknown) = keep.iter().find(|device| !left_out.contains(device)) {
        return Err(ApiError::bad_request(format!(
            "keep: {name} has no volume, host path or proxy of its own named {unknown}"
        )));
    }
    let autostart = own_autostart(&source).to_owned();
    // What the copy gets, with the profiles that its project has.
    let draft = Draft::from_record(&cleaned(&source, &keep, &autostart));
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

    let mut create = json!({
        "name": to,
        "description": source["description"],
        "source": {
            "type": "copy",
            "source": name,
            "project": project.name(),
            "instance_only": !request.snapshots,
        },
        "config": {"boot.autostart": "false"},
    });
    if let Some(pool) = request.pool {
        // Under the name of the root disk it has, so that it takes its place:
        // its own, else the one that the profiles give.
        let given = json!({"devices": devices});
        let found = root_disk(&source).or_else(|| root_disk(&given));
        let (disk, mut root) = found.map_or_else(
            || ("root".to_owned(), json!({"type": "disk", "path": "/"})),
            |(disk, root)| (disk.clone(), root.clone()),
        );
        root["pool"] = pool.into();
        create["devices"] = Value::Object(Map::from_iter([(disk, root)]));
    }
    let copy = Copying {
        name: name.clone(),
        to,
        create,
        keep,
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
    fn only_disks_with_a_source_and_proxies_are_shared() {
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
            "gpu": {"type": "gpu"},
        });
        assert_eq!(shared(&devices), ["ceph", "host", "port", "volume"]);
        assert_eq!(shared(&Value::Null), [""; 0]);
    }
}
