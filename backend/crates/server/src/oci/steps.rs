//! The steps a job takes on a host's Incus, shared by create and update.

use std::collections::{BTreeSet, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::time::{Instant, sleep};

use crate::agents::rpc;
use crate::app::AppState;
use crate::hosts::status::HostStatus;
use crate::images::create::host_openings;
use crate::incus::{self, IncusError, NotDone};
use crate::instances::edit::api::{merged, takes_a_host_card};
use crate::instances::edit::draft::Draft;
use crate::networks::is_true;
use crate::oci::image::ImageRef;
use crate::oci::parking;
use crate::projects::{Project, project_path};
use crate::storage::{pool_path, records};

/// Config keys Incus copies from the image into a new instance.
const IMAGE_KEYS: [&str; 4] = ["oci.entrypoint", "oci.cwd", "oci.uid", "oci.gid"];

/// On every container made here: its image, and the digest it was made from.
pub const IMAGE: &str = "user.incusui.image";
pub const DIGEST: &str = "user.incusui.digest";
/// What Incus copied from the image, as a JSON object.
pub const DEFAULTS: &str = "user.incusui.defaults";
/// Incus gives every instance its own, for good.
const UUID: &str = "volatile.uuid";
/// On the kept version of a container: the name of that container.
pub const PREVIOUS_OF: &str = "user.incusui.previous_of";
/// On a kept version: the uuid of the instance that took its place.
pub const SUCCESSOR: &str = "user.incusui.successor";
/// On a container made to take the place of another: the name of that one.
pub const NEW_FOR: &str = "user.incusui.new_for";

/// On both, while their `boot.autostart` is off: their own value.
pub const AUTOSTART: &str = "user.incusui.autostart";

/// How long to wait for a host whose link is lost.
pub const LINK_WAIT: Duration = Duration::from_secs(120);
/// How long to wait for Incus to begin to clean up after a container that
/// crashed. After a power loss it looks the same for good.
pub const HOOK_WAIT: Duration = Duration::from_secs(15);
/// Between the first two looks whether the host is back; doubles each time, up
/// to a second.
const FIRST_PAUSE: Duration = Duration::from_millis(10);

/// A change to an instance. Whether it is already made can be read from Incus,
/// so [`Target::ensure`] can repeat it. Someone may have put another instance
/// under the name meanwhile: that one is refused, going by its `uuid` or by
/// the marks that say it is a version of `of`.
#[derive(Debug, Clone)]
pub enum Change {
    /// Config keys and their values; an empty one removes the key. Each of the
    /// devices takes the place of the instance's own one of that name.
    Set {
        name: String,
        uuid: String,
        config: Map<String, Value>,
        devices: Map<String, Value>,
    },
    Rename {
        from: String,
        to: String,
        of: String,
    },
    Start {
        name: String,
        uuid: String,
    },
    Stop {
        name: String,
        of: String,
        force: bool,
    },
    /// Stop one that isn't marked yet. It gets `seconds` and is never forced.
    /// If it still runs then, Incus keeps it locked until it does stop: nothing
    /// can be written to it, so nothing may be left to undo on it.
    StopClean {
        name: String,
        uuid: String,
        seconds: u32,
    },
    /// Refused unless it is stopped and its config has `mark` = `of`.
    Delete {
        name: String,
        mark: &'static str,
        of: String,
    },
}

impl Change {
    fn request(&self) -> (&'static str, String, Option<Value>) {
        let path = |name: &str| format!("/1.0/instances/{name}");
        match self {
            Change::Set {
                name,
                config,
                devices,
                ..
            } => {
                let mut body = json!({ "config": config });
                if !devices.is_empty() {
                    body["devices"] = devices.clone().into();
                }
                ("PATCH", path(name), Some(body))
            }
            Change::Rename { from, to, .. } => ("POST", path(from), Some(json!({ "name": to }))),
            Change::Start { name, .. } => {
                let body = json!({"action": "start", "timeout": 30});
                ("PUT", path(name) + "/state", Some(body))
            }
            Change::Stop { name, force, .. } => {
                let body = json!({"action": "stop", "timeout": 30, "force": force});
                ("PUT", path(name) + "/state", Some(body))
            }
            Change::StopClean { name, seconds, .. } => {
                let body = json!({"action": "stop", "timeout": seconds, "force": false});
                ("PUT", path(name) + "/state", Some(body))
            }
            Change::Delete { name, .. } => ("DELETE", path(name), None),
        }
    }

    /// Whether a late stop hook of the instance would harm it: under a name it
    /// no longer has, or while it starts.
    fn needs_clean(&self) -> bool {
        matches!(
            self,
            Change::Rename { .. } | Change::Delete { .. } | Change::Start { .. }
        )
    }

    /// The instances it touches.
    fn names(&self) -> Vec<&str> {
        match self {
            Change::Rename { from, to, .. } => vec![from, to],
            Change::Set { name, .. }
            | Change::Start { name, .. }
            | Change::Stop { name, .. }
            | Change::StopClean { name, .. }
            | Change::Delete { name, .. } => vec![name],
        }
    }
}

/// A key of the instance's own config; empty if it isn't there, as in a `PATCH`.
pub fn config_value<'a>(record: &'a Value, key: &str) -> &'a str {
    record["config"][key].as_str().unwrap_or_default()
}

pub fn uuid(record: &Value) -> &str {
    config_value(record, UUID)
}

/// Whether it is the instance with that uuid, as far as the uuid is known.
pub fn is_same(record: &Value, wanted: &str) -> bool {
    wanted.is_empty() || uuid(record) == wanted
}

/// Whether it is marked as one of `of`'s two versions.
pub fn is_version(record: &Value, of: &str) -> bool {
    [PREVIOUS_OF, NEW_FOR]
        .iter()
        .any(|mark| config_value(record, mark) == of)
}

/// The last thing Incus did with its power. The first thing a stop hook does is
/// to set it to `STOPPED`; a crash alone leaves `RUNNING`.
const POWER: &str = "volatile.last_state.power";

/// Whether it runs, as far as its record tells.
fn is_up(record: &Value) -> bool {
    record["status"] == "Running" && config_value(record, POWER) != "STOPPED"
}

/// Whether it is stopped and none of its stop hooks is still to come or at work.
fn is_clean(record: &Value) -> bool {
    record["status"] == "Stopped" && config_value(record, POWER) != "RUNNING"
}

/// Whether a stop hook is seen at work on it. A power loss doesn't leave this.
fn is_in_cleanup(record: &Value) -> bool {
    record["status"] == "Running" && config_value(record, POWER) == "STOPPED"
}

/// Whether `<name>-old` or `<name>-new` may be deleted: it is stopped and its
/// `mark` says it belongs to `of`.
pub fn is_disposable(record: &Value, mark: &str, of: &str) -> bool {
    record["status"] == "Stopped" && config_value(record, mark) == of
}

/// Whether `kept` was put aside for `current`, and not for an earlier container
/// of that name. Kept versions from before 1.0.4 don't say: those are told by
/// the image, which an update copies.
pub fn is_kept_for(kept: &Value, current: &Value) -> bool {
    match config_value(kept, SUCCESSOR) {
        "" => {
            let image = config_value(current, IMAGE);
            !image.is_empty() && config_value(kept, IMAGE) == image
        }
        successor => successor == uuid(current),
    }
}

pub fn missing(name: &str) -> String {
    format!("there is no {name}")
}

pub fn in_the_way(name: &str) -> String {
    format!("{name} is in the way; rename or delete it first")
}

/// Incus itself didn't answer, so what was asked may or may not have happened.
/// Nor does it with a `503`: it is starting up or shutting down.
pub fn is_lost(e: &IncusError) -> bool {
    e.http == Some(503)
        || matches!(
            e.code.as_str(),
            rpc::HOST_OFFLINE | rpc::TIMEOUT | rpc::BUSY | "incus_unavailable"
        )
}

/// Incus has locked the instance for something else, such as a stop hook, which
/// no operation shows. Or it had when it was read, and it has stopped since.
fn is_busy_error(e: &IncusError) -> bool {
    e.code == INSTANCE_BUSY
}

/// The `code` that [`Target::call`] gives such an error. Its text can't tell
/// later on: a word of it may be hidden.
const INSTANCE_BUSY: &str = "instance_busy";
const BUSY_TEXTS: [&str; 2] = [
    "Instance is busy running a",
    "The instance is already stopped",
];

/// For all tries of one change: when to give up, and the next pause.
struct Patience {
    deadline: Option<Instant>,
    pause: Duration,
}

impl Default for Patience {
    fn default() -> Patience {
        Patience {
            deadline: None,
            pause: FIRST_PAUSE,
        }
    }
}

fn next_pause(pause: Duration) -> Duration {
    (pause * 2).min(Duration::from_secs(1))
}

/// The project of a host that a job works in.
pub struct Target {
    pub state: AppState,
    pub host: String,
    pub project: Project,
    /// Env values, cloud-init text and credentials to take out of Incus's
    /// error texts.
    secrets: Vec<String>,
    /// The uuids of instances whose cleanup was waited for in vain.
    unclean: Mutex<HashSet<String>>,
}

impl Target {
    pub fn new(state: AppState, host: String, project: Project) -> Target {
        Target {
            state,
            host,
            project,
            secrets: Vec::new(),
            unclean: Mutex::default(),
        }
    }

    /// From here on, errors show `***` for the values of the `environment.*`,
    /// `systemd.credential*` and `smbios11.*` keys of `config` and for its
    /// cloud-init text: Incus quotes them in some, and they must not reach a job
    /// message or the log.
    pub fn hide_secrets(&mut self, config: &Map<String, Value>) {
        for (key, value) in config {
            let Some(value) = value.as_str() else {
                continue;
            };
            if key.starts_with("environment.") {
                self.hide(value);
            } else if is_cloud_init(key) {
                self.hide_text(value);
            } else if key.starts_with("systemd.credential") || key.starts_with("smbios11.") {
                // Whole, also a short one, and by line.
                self.hide(value);
                self.hide_text(value);
            }
        }
    }

    /// From here on, errors show `***` for the YAML or script, for each of its
    /// lines, and for the values in a line, also without the quotes, brackets or
    /// comment around them. Less than 4 characters stay: they are in too many
    /// other words.
    pub fn hide_text(&mut self, text: &str) {
        let mut parts = vec![text];
        for line in text.lines().map(str::trim) {
            parts.push(line);
            for value in values(line) {
                let code = value.split(" #").next().unwrap_or_default();
                parts.extend([value, bare(value), bare(code)]);
            }
            if line.contains(BRACKETS) {
                for item in line.split(|c| c == ',' || BRACKETS.contains(&c)) {
                    parts.push(bare(item));
                    parts.extend(values(item).map(bare));
                }
            }
        }
        for part in parts {
            if part.chars().count() >= 4 {
                self.hide(part);
            }
        }
    }

    fn hide(&mut self, secret: &str) {
        if !secret.is_empty() {
            self.secrets.push(secret.to_owned());
        }
    }

    /// `text` of Incus with `***` for what was hidden.
    pub fn hide_in(&self, text: &str) -> String {
        redact(text, &self.secrets)
    }

    /// One request to the host's Incus, in the project, waiting for the
    /// operation if it starts one.
    pub async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, IncusError> {
        let path = self.project.path(path);
        incus::call(&self.state.registry, &self.host, method, &path, body)
            .await
            .map_err(|mut e| {
                if BUSY_TEXTS.iter().any(|text| e.message.contains(text)) {
                    e.code = INSTANCE_BUSY.to_owned();
                }
                e.message = self.hide_in(&e.message);
                e
            })
    }

    /// [`Target::call`] for a write whose operation is [followed] to its end,
    /// also through a lost link.
    ///
    /// [followed]: incus::follow
    pub async fn send_and_follow(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<(), NotDone> {
        let path = self.project.path(path);
        let registry = &self.state.registry;
        let hide = |mut e: IncusError| {
            e.message = self.hide_in(&e.message);
            e
        };
        incus::send_and_follow(registry, &self.host, method, &path, body)
            .await
            .map_err(|not| match not {
                NotDone::Failed(e) => NotDone::Failed(hide(e)),
                NotDone::Unknown(e) => NotDone::Unknown(hide(e)),
            })
    }

    /// The instance's record, `None` if there is none.
    pub async fn find(&self, name: &str) -> Result<Option<Value>, IncusError> {
        let path = format!("/1.0/instances/{name}");
        match self.call("GET", &path, None).await {
            Ok(record) => Ok(Some(record)),
            Err(e) if e.http == Some(404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The instance's record, `None` if there is none. A lost link is waited out.
    pub async fn read(&self, name: &str) -> Result<Option<Value>, String> {
        let mut patience = Patience::default();
        loop {
            match self.find(name).await {
                Err(e) if is_lost(&e) => self.outlast(&e, &[name], &mut patience).await?,
                result => return result.map_err(|e| e.to_string()),
            }
        }
    }

    /// Whether the project has a cap on memory or CPUs, so that a version that
    /// isn't in use has to be parked. A lost link is waited out.
    pub async fn is_capped(&self) -> Result<bool, String> {
        let path = project_path(self.project.name());
        let mut patience = Patience::default();
        loop {
            match self.call("GET", &path, None).await {
                Err(e) if is_lost(&e) => self.outlast(&e, &[], &mut patience).await?,
                result => {
                    return result
                        .map(|project| parking::is_capped(&project))
                        .map_err(|e| e.to_string());
                }
            }
        }
    }

    /// The own disks of this VM whose volume only one instance can have. A lost
    /// link is waited out.
    pub async fn unshared_blocks(&self, record: &Value) -> Result<Vec<String>, String> {
        if record["type"] != "virtual-machine" {
            // Incus gives a container none.
            return Ok(Vec::new());
        }
        let own = record["devices"].as_object().into_iter().flatten();
        let disks: Vec<(&String, &str, &str)> = own
            .filter(|(_, device)| device["type"] == "disk")
            .filter_map(|(name, device)| {
                Some((name, device["pool"].as_str()?, device["source"].as_str()?))
            })
            .collect();
        let pools: BTreeSet<&str> = disks.iter().map(|(_, pool, _)| *pool).collect();
        let mut blocks = Vec::new();
        for pool in pools {
            let path = format!("{}/volumes/custom?recursion=1", pool_path(pool));
            let mut patience = Patience::default();
            let volumes = loop {
                match self.call("GET", &path, None).await {
                    Err(e) if is_lost(&e) => self.outlast(&e, &[], &mut patience).await?,
                    result => break result.map_err(|e| e.to_string())?,
                }
            };
            let is_unshared = |source: &str| {
                records(&volumes).any(|(name, volume)| {
                    name == source
                        && volume["content_type"] == "block"
                        && !is_true(volume["config"]["security.shared"].as_str())
                })
            };
            let of_pool = disks.iter().filter(|(_, of, _)| *of == pool);
            let unshared = of_pool.filter(|(.., source)| is_unshared(source));
            blocks.extend(unshared.map(|(name, ..)| (*name).clone()));
        }
        Ok(blocks)
    }

    /// Make `change`, unless Incus shows that it is made, and give whether it
    /// was asked to. A lost link and a busy instance are waited out: then Incus
    /// is asked again, and the change is made if it still isn't.
    ///
    /// A rename that failed may be made all the same: Incus can still fail after
    /// its database has the new name. 7.0 does when something reads the instance
    /// meanwhile, which makes the log directory again that it just deleted.
    ///
    /// A start that failed is given time first: if its stop hooks came before
    /// it had ended, they go on without a lock, and nothing shows it.
    pub async fn ensure(&self, change: &Change) -> Result<bool, String> {
        let mut patience = Patience::default();
        let mut asked = false;
        loop {
            let Err(e) = self.make(change, &mut asked).await else {
                return Ok(asked);
            };
            let again = if is_lost(&e) || is_busy_error(&e) {
                self.outlast(&e, &change.names(), &mut patience).await
            } else if asked
                && matches!(change, Change::Rename { .. })
                && self.is_made(change).await?
            {
                tracing::warn!("host {} reported for a rename that is done: {e}", self.host);
                return Ok(asked);
            } else {
                Err(e.to_string())
            };
            if asked && matches!(change, Change::Start { .. }) {
                sleep(self.state.swap_settle).await;
            }
            again?;
        }
    }

    /// Whether Incus shows that `change` is made. Waits as [`Target::ensure`].
    pub async fn is_made(&self, change: &Change) -> Result<bool, String> {
        let mut patience = Patience::default();
        loop {
            match self.pending(change).await {
                Err(e) if is_lost(&e) || is_busy_error(&e) => {
                    self.outlast(&e, &change.names(), &mut patience).await?
                }
                result => return result.map(|r| r.is_none()).map_err(|e| e.to_string()),
            }
        }
    }

    async fn make(&self, change: &Change, asked: &mut bool) -> Result<(), IncusError> {
        let Some(record) = self.pending(change).await? else {
            return Ok(());
        };
        if change.needs_clean() && !self.wait_clean(change, record).await? {
            return Ok(());
        }
        *asked = true;
        let (method, path, body) = change.request();
        self.call(method, &path, body).await.map(drop)
    }

    /// Wait until Incus has cleaned up after the instance `change` is to be made
    /// on, whose record is `record`. False if the change is made by then.
    ///
    /// A crashed container's stop hooks come late, and by the name it had when
    /// it started: they lock and clean up what has that name then.
    async fn wait_clean(&self, change: &Change, mut record: Value) -> Result<bool, IncusError> {
        let began = Instant::now();
        let mut pause = FIRST_PAUSE;
        while !is_clean(&record) {
            if self.gives_up(&record, began) {
                break;
            }
            sleep(pause).await;
            pause = next_pause(pause);
            match self.pending(change).await? {
                Some(now) => record = now,
                None => return Ok(false),
            }
        }
        match change {
            Change::Delete { name, mark, of } if !is_disposable(&record, mark, of) => {
                return Err(IncusError::incus(in_the_way(name)));
            }
            // From here on its hooks can come again.
            Change::Start { .. } => {
                self.unclean.lock().unwrap().remove(uuid(&record));
            }
            _ => {}
        }
        Ok(true)
    }

    /// [`Target::wait_clean`] for a write that is no [`Change`]: it only waits,
    /// whatever the instance `name` is like after that.
    pub async fn wait_cleanup(&self, name: &str) -> Result<(), String> {
        let began = Instant::now();
        let mut pause = FIRST_PAUSE;
        while let Some(record) = self.read(name).await? {
            if is_clean(&record) || self.gives_up(&record, began) {
                break;
            }
            sleep(pause).await;
            pause = next_pause(pause);
        }
        Ok(())
    }

    /// Whether the instance of `record`, which isn't clean, has been waited for
    /// long enough since `began`.
    fn gives_up(&self, record: &Value, began: Instant) -> bool {
        let give_up = if is_in_cleanup(record) {
            began.elapsed() >= self.state.link_wait
        } else {
            // Once is enough for one that stays like that, as after a power
            // loss.
            let known = self.unclean.lock().unwrap().contains(uuid(record));
            known || began.elapsed() >= self.state.hook_wait
        };
        if give_up {
            self.unclean.lock().unwrap().insert(uuid(record).into());
        }
        give_up
    }

    /// The record of the instance `change` is still to be made on, `None` if it
    /// is made. An error if it is about someone else's instance.
    async fn pending(&self, change: &Change) -> Result<Option<Value>, IncusError> {
        let (record, made) = match change {
            Change::Set {
                name,
                uuid,
                config,
                devices,
            } => {
                let record = self.expect(name, |r| is_same(r, uuid)).await?;
                let own = &record["devices"];
                let made = (config.iter()).all(|(key, value)| config_value(&record, key) == value)
                    && devices.iter().all(|(name, device)| own[name] == *device);
                (record, made)
            }
            Change::Rename { from, to, of } => {
                let done = self.find(to).await?.is_some_and(|r| is_version(&r, of));
                match self.find(from).await? {
                    Some(record) if is_version(&record, of) => (record, false),
                    _ if done => return Ok(None),
                    Some(_) => return Err(IncusError::incus(in_the_way(from))),
                    None => return Err(IncusError::incus(missing(from))),
                }
            }
            Change::Start { name, uuid } => {
                let ours = |r: &Value| is_same(r, uuid);
                let mut record = self.expect(name, ours).await?;
                if is_up(&record) {
                    // A crashed one reads `Running` too while its stop hooks
                    // have it locked. Incus takes this, which changes nothing,
                    // only when they are done.
                    let path = format!("/1.0/instances/{name}");
                    let nothing = json!({"config": {}});
                    self.call("PATCH", &path, Some(nothing)).await?;
                    record = self.expect(name, ours).await?;
                }
                let made = is_up(&record);
                (record, made)
            }
            Change::Stop { name, of, .. } => {
                let record = self.expect(name, |r| is_version(r, of)).await?;
                let made = record["status"] == "Stopped";
                (record, made)
            }
            Change::StopClean { name, uuid, .. } => {
                let record = self.expect(name, |r| is_same(r, uuid)).await?;
                let made = record["status"] == "Stopped";
                (record, made)
            }
            Change::Delete { name, mark, of } => match self.find(name).await? {
                Some(record) if config_value(&record, mark) == of => (record, false),
                Some(_) => return Err(IncusError::incus(in_the_way(name))),
                None => return Ok(None),
            },
        };
        Ok((!made).then_some(record))
    }

    /// The record of `name`, which must be `ours`.
    async fn expect(&self, name: &str, ours: impl Fn(&Value) -> bool) -> Result<Value, IncusError> {
        match self.find(name).await? {
            Some(record) if ours(&record) => Ok(record),
            Some(_) => Err(IncusError::incus(in_the_way(name))),
            None => Err(IncusError::incus(missing(name))),
        }
    }

    /// After `lost`: wait until the host is online and no operation on the
    /// instances `names` still runs there, since until then their state says
    /// nothing. The `patience`, `link_wait` after the first loss, is for all
    /// losses of one change; `lost` is the error once it has passed.
    async fn outlast(
        &self,
        lost: &IncusError,
        names: &[&str],
        patience: &mut Patience,
    ) -> Result<(), String> {
        let deadline = *patience.deadline.get_or_insert_with(|| {
            let names = names.join(", ");
            tracing::warn!("waiting for {names} on host {}: {lost}", self.host);
            Instant::now() + self.state.link_wait
        });
        if self.is_idle_by(names, deadline, &mut patience.pause).await {
            return Ok(());
        }
        Err(lost.to_string())
    }

    /// Wait until no operation runs on the instances `names`: a hub that died
    /// may have left one.
    pub async fn wait_idle(&self, names: &[&str]) -> Result<(), String> {
        let deadline = Instant::now() + self.state.link_wait;
        let mut pause = FIRST_PAUSE;
        if self.is_idle(names).await || self.is_idle_by(names, deadline, &mut pause).await {
            return Ok(());
        }
        Err("the host is offline or still busy with it; try again later".into())
    }

    async fn is_idle_by(&self, names: &[&str], deadline: Instant, pause: &mut Duration) -> bool {
        while Instant::now() < deadline {
            sleep(*pause).await;
            *pause = next_pause(*pause);
            if self.is_idle(names).await {
                return true;
            }
        }
        false
    }

    /// Whether the host is online and runs no operation on the instances `names`.
    async fn is_idle(&self, names: &[&str]) -> bool {
        let host = self.state.registry.host(&self.host);
        if host.is_none_or(|h| h.status != HostStatus::Online) {
            return false;
        }
        match self.call("GET", "/1.0/operations?recursion=1", None).await {
            Ok(operations) => !is_busy(&operations, names),
            Err(e) => !is_lost(&e),
        }
    }

    /// Start the instance `name`, just made with `profiles`, the records that
    /// its request was checked against. It is kept if that fails, which the app
    /// knows by this text.
    pub async fn first_start(&self, name: &str, profiles: &[Value]) -> Result<(), String> {
        if self.gets_more(name, profiles).await? {
            return Err(
                "created, but it didn't start: a profile was changed meanwhile, and now \
                 gives it access to the host; start it if that is wanted"
                    .into(),
            );
        }
        let start = json!({"action": "start", "timeout": 30});
        self.call("PUT", &format!("/1.0/instances/{name}/state"), Some(start))
            .await
            .map(drop)
            .map_err(|e| format!("created, but it didn't start: {e}"))
    }

    /// Whether the instance reaches more of the host than it and `profiles` do:
    /// Incus looked up the profiles by name after they were read.
    async fn gets_more(&self, name: &str, profiles: &[Value]) -> Result<bool, String> {
        let unknown = |e: &dyn std::fmt::Display| format!("created, but it didn't start: {e}");
        let path = format!("/1.0/instances/{name}");
        let record = self.call("GET", &path, None).await;
        let record = record.map_err(|e| unknown(&e))?;
        let own = Draft::from_record(&record);
        let (config, devices) = merged(profiles, &own.config, &own.devices);
        let now = (&record["expanded_config"], &record["expanded_devices"]);
        if !host_openings(now.0, now.1).is_subset(&host_openings(&config, &devices)) {
            return Ok(true);
        }
        let cards = [(&self.project, &devices, now.1)];
        takes_a_host_card(&self.state.registry, &self.host, cards)
            .await
            .map_err(|e| unknown(&e.message))
    }

    /// Delete something while cleaning up: a failure is only logged.
    pub async fn discard(&self, path: &str) {
        if let Err(e) = self.call("DELETE", path, None).await {
            tracing::warn!("cleaning up: DELETE {path} on host {}: {e}", self.host);
        }
    }

    /// Delete the cached images of `image`'s repo at another digest. Incus
    /// takes an image with the same layers for the one it has, even when its
    /// entrypoint or env changed. A failure is only logged.
    pub async fn evict(&self, image: &ImageRef, server: &str, digest: &str) {
        let images = match self.call("GET", "/1.0/images?recursion=1", None).await {
            Ok(images) => images,
            Err(e) => {
                tracing::warn!("listing images on host {}: {e}", self.host);
                return;
            }
        };
        for record in images.as_array().into_iter().flatten() {
            let Some(fingerprint) = record["fingerprint"].as_str() else {
                continue;
            };
            if is_stale(record, image, server, digest) {
                self.discard(&format!("/1.0/images/{fingerprint}")).await;
            }
        }
    }

    /// Create the instance `name` from `image` at `digest`, stopped, with the
    /// `user.incusui.*` keys, and give its record. On an error nothing of it is
    /// left (as far as the host allows).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_stopped(
        &self,
        name: &str,
        mut config: Map<String, Value>,
        devices: Value,
        profiles: Value,
        description: &str,
        image: &ImageRef,
        server: &str,
        digest: &str,
    ) -> Result<Value, IncusError> {
        config.insert(IMAGE.into(), image.to_string().into());
        config.insert(DIGEST.into(), digest.into());
        let body = json!({
            "name": name,
            "description": description,
            "profiles": profiles,
            "config": config,
            "devices": devices,
            "source": {
                "type": "image", "mode": "pull", "protocol": "oci",
                "server": server, "alias": image.alias(digest),
            },
        });
        // Not cleaned up if this fails: the name may be someone else's.
        self.call("POST", "/1.0/instances", Some(body)).await?;
        match self.record_defaults(name, &config).await {
            Ok(record) => Ok(record),
            Err(e) => {
                self.discard(&format!("/1.0/instances/{name}")).await;
                Err(e)
            }
        }
    }

    /// Write `user.incusui.defaults`: what Incus filled in from the image.
    async fn record_defaults(
        &self,
        name: &str,
        sent: &Map<String, Value>,
    ) -> Result<Value, IncusError> {
        let path = format!("/1.0/instances/{name}");
        let record = self.call("GET", &path, None).await?;
        let defaults: Map<String, Value> = IMAGE_KEYS
            .into_iter()
            .filter(|key| !sent.contains_key(*key))
            .filter_map(|key| Some((key.to_owned(), record["config"].get(key)?.clone())))
            .collect();
        let body = json!({"config": {DEFAULTS: Value::Object(defaults).to_string()}});
        self.call("PATCH", &path, Some(body)).await?;
        Ok(record)
    }
}

const BRACKETS: [char; 4] = ['[', ']', '{', '}'];

/// What follows the first of each mark in a line of YAML. `":` needs no space.
fn values(line: &str) -> impl Iterator<Item = &str> {
    let marks = [": ", "- ", "\":"].into_iter();
    marks.filter_map(|mark| Some(line.split_once(mark)?.1.trim()))
}

/// A value without its quotes and brackets.
fn bare(value: &str) -> &str {
    value.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'') || BRACKETS.contains(&c)
    })
}

/// Whether the config key holds text for cloud-init, by its name of today or
/// the one from before.
fn is_cloud_init(key: &str) -> bool {
    key.starts_with("cloud-init.") || matches!(key, "user.user-data" | "user.vendor-data")
}

/// Whether a task (not a shell) runs on one of the instances. `operations` are
/// lists by status.
fn is_busy(operations: &Value, names: &[&str]) -> bool {
    let all = operations.as_object().into_iter().flatten();
    all.flat_map(|(_, list)| list.as_array().into_iter().flatten())
        // 1xx: it hasn't ended.
        .filter(|op| op["class"] == "task" && op["status_code"].as_u64().is_some_and(|c| c < 200))
        .flat_map(|op| {
            op["resources"]["instances"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .filter_map(|url| url.as_str()?.split('?').next()?.rsplit('/').next())
        .any(|name| names.contains(&name))
}

/// A cached OCI image of the same repo on the same server, at another digest.
fn is_stale(record: &Value, image: &ImageRef, server: &str, digest: &str) -> bool {
    let Some(id) = record["properties"]["id"].as_str() else {
        return false;
    };
    // An image pulled from the command line may have a short name.
    let repo = id
        .split([':', '@'])
        .next()
        .and_then(|repo| ImageRef::new(&image.registry, repo, &image.tag));
    record["cached"] == true
        && record["properties"]["type"] == "oci"
        && record["update_source"]["server"] == server
        && repo.is_some_and(|other| other.repo == image.repo)
        && !id.ends_with(digest)
}

/// `text` with `***` for the secrets, as they are and as Go's `%q` writes them,
/// which is how Incus quotes a value. What overlaps or touches is one `***`.
fn redact(text: &str, secrets: &[String]) -> String {
    let (plain, from) = unquote(text);
    let mut hidden = vec![false; text.len()];
    for secret in secrets {
        for (at, found) in text.match_indices(secret.as_str()) {
            hidden[at..at + found.len()].fill(true);
        }
        for (at, found) in plain.match_indices(secret.as_str()) {
            hidden[from[at]..from[at + found.len()]].fill(true);
        }
    }
    let mut out = String::new();
    let mut before = false;
    for (at, c) in text.char_indices() {
        if !hidden[at] {
            out.push(c);
        } else if !before {
            out += "***";
        }
        before = hidden[at];
    }
    out
}

/// `text` with Go's escapes undone, and for each byte of that, and for its end,
/// where in `text` it comes from.
fn unquote(text: &str) -> (String, Vec<usize>) {
    let mut plain = String::new();
    let mut from = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let (c, length) = escape(&text[at..]).unwrap_or((c, c.len_utf8()));
        plain.push(c);
        from.resize(plain.len(), at);
        at += length;
    }
    from.push(text.len());
    (plain, from)
}

/// The character of the escape that `text` starts with, and the escape's length.
fn escape(text: &str) -> Option<(char, usize)> {
    let hex = |digits: usize| {
        let code = text.get(2..2 + digits)?;
        if !code.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let code = u32::from_str_radix(code, 16).ok()?;
        Some((char::from_u32(code)?, 2 + digits))
    };
    let c = match text.strip_prefix('\\')?.chars().next()? {
        'a' => '\u{7}',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{b}',
        c @ ('\\' | '"') => c,
        // Above ASCII, `\x` is a byte of text that isn't UTF-8.
        'x' => return hex(2).filter(|(c, _)| c.is_ascii()),
        'u' => return hex(4),
        'U' => return hex(8),
        _ => return None,
    };
    Some((c, 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Incus quotes values with Go's `%q`, which escapes more than JSON does.
    #[test]
    fn a_secret_is_hidden_however_go_quotes_it() {
        for (secret, quoted) in [
            (r#"pa"ss\word"#, r#"pa\"ss\\word"#),
            ("li\nne\r\tx", r"li\nne\r\tx"),
            ("a\u{7}\u{8}\u{b}\u{c}b", r"a\a\b\v\fb"),
            ("esc\u{1b}del\u{7f}", r"esc\x1bdel\x7f"),
            ("nb\u{a0}sp\u{2028}\u{feff}", r"nb\u00a0sp\u2028\ufeff"),
            ("tag\u{e0001}é", r"tag\U000e0001é"),
        ] {
            let secrets = [secret.to_owned()];
            let text = format!("bad \"{quoted}\": no {secret}.");
            assert_eq!(redact(&text, &secrets), r#"bad "***": no ***."#, "{quoted}");
        }
    }

    #[test]
    fn what_is_no_secret_stays_as_it_was() {
        let secrets = [r"a\nb".to_owned(), "hunter2".to_owned(), "ter2x".to_owned()];
        // Escapes that are none, and one cut short.
        let text = r#"é "q\"q" \q \x4 \u12 \ud800 end\"#;
        assert_eq!(redact(text, &secrets), text);
        // As typed, and two that overlap.
        assert_eq!(redact(r"é a\nb é hunter2x é", &secrets), "é *** é *** é");
        assert_eq!(redact("hunter2 hunter2", &[]), "hunter2 hunter2");
    }
}
