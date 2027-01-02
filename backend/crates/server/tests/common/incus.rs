//! A fake Incus behind a hand-rolled agent, and a hub with one host on it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use futures_util::StreamExt;
use protocol::{AgentMsg, HubMsg, RpcError};
use serde_json::{Value, json};
use server::clock::Clock;
use server::hosts::status::HostStatus;
use server::instances::cache;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::hub::{Hub, TestAgent, wait_until};
use super::tls::AgentCert;

pub const FIXTURE: &str = include_str!("../fixtures/instances_recursion2.json");
/// A refresh period too long to matter, so tests see only the refreshes they cause.
pub const NEVER: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone)]
pub struct Call {
    pub method: String,
    pub path: String,
    pub body: Value,
    /// Asked for as text, not JSON.
    pub text: bool,
    /// The version a write is for; null when it isn't for one.
    pub if_match: Value,
}

/// The status of a handler's reply that drops the link instead of answering.
pub const LINK_LOST: u16 = 0;
/// The status of a reply that is more than the agent passes on.
pub const TOO_LARGE: u16 = 1;
/// The status of a request that the agent gave up on.
pub const TIMED_OUT: u16 = 2;

/// The agent end, answering every `incus.request` from `handler` (which gives
/// the HTTP status and Incus's body) and pushing events given to it. An `etag`
/// beside the body's `type` is given as the reply's, as an agent does.
pub struct Fake {
    pub calls: Arc<Mutex<Vec<Call>>>,
    pub events: mpsc::UnboundedSender<Value>,
}

impl Fake {
    pub fn new(
        agent: TestAgent,
        handler: impl FnMut(&Call) -> (u16, Value) + Send + 'static,
    ) -> Fake {
        Fake::with_calls(agent, handler, Arc::default())
    }

    /// [`Fake::new`], adding to the `calls` of an earlier link.
    fn with_calls(
        mut agent: TestAgent,
        mut handler: impl FnMut(&Call) -> (u16, Value) + Send + 'static,
        calls: Arc<Mutex<Vec<Call>>>,
    ) -> Fake {
        let (events, mut event_rx) = mpsc::unbounded_channel::<Value>();
        let log = calls.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    msg = agent.ws.next() => {
                        let Some(Ok(Message::Text(text))) = msg else {
                            match msg {
                                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                                _ => return,
                            }
                        };
                        let HubMsg::Req { id, op, args } = serde_json::from_str(&text).unwrap()
                        else {
                            continue;
                        };
                        assert_eq!(op, "incus.request");
                        let call = Call {
                            method: args["method"].as_str().unwrap().to_owned(),
                            path: args["path"].as_str().unwrap().to_owned(),
                            body: args["body"].clone(),
                            text: args["text"] == true,
                            if_match: args["if_match"].clone(),
                        };
                        let (status, mut body) = handler(&call);
                        let etag = body.as_object_mut().and_then(|b| b.remove("etag"));
                        // A real `wait` takes a while. Without this, a fake that
                        // says "still running" is polled 120 times in a few ms
                        // and the job gives up before a slow machine (or the
                        // Nix sandbox) lets a test react.
                        if body["metadata"]["status_code"] == 103 {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        log.lock().unwrap().push(call);
                        if status == LINK_LOST {
                            return;
                        }
                        let code = match status {
                            TOO_LARGE => Some(("too_large", "the reply is over 4 MiB")),
                            TIMED_OUT => Some(("timeout", "Incus did not answer within 30 s")),
                            _ => None,
                        };
                        let error = code.map(|(code, message)| RpcError {
                            code: code.into(),
                            message: message.into(),
                        });
                        let mut data = json!({"status": status, "body": body});
                        if let Some(etag) = etag {
                            data["etag"] = etag;
                        }
                        let res = AgentMsg::Res {
                            id,
                            ok: error.is_none(),
                            data: Some(data),
                            error,
                        };
                        agent.send(&res).await;
                    }
                    Some(data) = event_rx.recv() => agent.send(&AgentMsg::Event { data }).await,
                }
            }
        });
        Fake { calls, events }
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    pub fn count(&self, method: &str, path: &str) -> usize {
        self.calls()
            .iter()
            .filter(|c| c.method == method && c.path == path)
            .count()
    }

    pub fn lifecycle(&self, action: &str) {
        let data = json!({"type": "lifecycle", "metadata": {"action": action}});
        self.events.send(data).unwrap();
    }
}

pub const LIST: &str = "/1.0/instances?recursion=2&all-projects=true";

pub fn sync(metadata: Value) -> (u16, Value) {
    (
        200,
        json!({"type": "sync", "status_code": 200, "metadata": metadata}),
    )
}

/// The `etag` of a project: of its description and config, as Incus has it.
fn version(project: &Value) -> Value {
    format!("{}{}", project["description"], project["config"]).into()
}

pub fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

/// An Incus that lists the fixture and answers `rest` for anything else.
pub fn incus(
    rest: impl Fn(&Call) -> (u16, Value) + Send + 'static,
) -> impl FnMut(&Call) -> (u16, Value) + Send + 'static {
    move |call| {
        if call.method == "GET" && call.path == LIST {
            sync(fixture())
        } else {
            rest(call)
        }
    }
}

pub fn operation(status_code: u16, err: &str) -> (u16, Value) {
    sync(json!({"id": "op1", "status_code": status_code, "err": err}))
}

pub struct Env {
    pub hub: Hub,
    pub host: String,
    pub cert: AgentCert,
    pub fake: Fake,
}

/// A hub with the cache worker and one connected host named `web-1`.
pub async fn env(handler: impl FnMut(&Call) -> (u16, Value) + Send + 'static) -> Env {
    let hub = Hub::new().await;
    cache::spawn_every(hub.state.clone(), NEVER);
    connected(hub, handler).await
}

/// [`env`] without the cache worker, for a test that saves `.rdp` files of
/// instances that don't exist: the worker ends those, and has their names
/// locked while it asks the host about them.
pub async fn env_without_cache(handler: impl FnMut(&Call) -> (u16, Value) + Send + 'static) -> Env {
    connected(Hub::new().await, handler).await
}

async fn connected(hub: Hub, handler: impl FnMut(&Call) -> (u16, Value) + Send + 'static) -> Env {
    let cert = AgentCert::new();
    let host = hub.host("web-1", Some(&cert)).await;
    let agent = hub.agent(&host, &cert).await;
    Env {
        hub,
        host,
        cert,
        fake: Fake::new(agent, handler),
    }
}

impl Env {
    /// Connect the agent again, once the hub has seen the old link end.
    pub async fn reconnect(&mut self, handler: impl FnMut(&Call) -> (u16, Value) + Send + 'static) {
        wait_until(|| self.is_offline()).await;
        let agent = self.hub.agent(&self.host, &self.cert).await;
        self.fake = Fake::with_calls(agent, handler, self.fake.calls.clone());
    }

    /// Make the session fresh again.
    pub async fn reauth(&self) {
        let secret = totp_rs::Secret::try_from_base32("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap();
        let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
        let now = self.hub.clock.now();
        let now = now.duration_since(std::time::UNIX_EPOCH).unwrap();
        let code = totp.generate(now.as_secs()).to_string();
        let body = json!({"totp": code});
        let (status, reply) = self.hub.post("/api/v1/auth/reauth", body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{reply}");
    }

    pub fn is_offline(&self) -> bool {
        matches!(
            self.hub.status(&self.host),
            Some(HostStatus::Offline { .. })
        )
    }

    pub async fn instances(&self, query: &str) -> Vec<Value> {
        let (status, body) = self.hub.get(&format!("/api/v1/instances{query}")).await;
        assert_eq!(status, StatusCode::OK);
        body.as_array().unwrap().clone()
    }

    /// Wait until the list has `n` entries.
    pub async fn wait_instances(&self, n: usize) -> Vec<Value> {
        for _ in 0..500 {
            let list = self.instances("?all_projects=true").await;
            if list.len() == n {
                return list;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the list never reached {n} instances");
    }

    pub async fn action(&self, name: &str, body: Value) -> (StatusCode, Value) {
        self.hub
            .post(
                &format!("/api/v1/hosts/{}/instances/{name}/actions", self.host),
                body,
            )
            .await
    }

    /// Poll the job until it is not running.
    pub async fn finished(&self, job_id: &str) -> Value {
        for _ in 0..500 {
            let (status, job) = self.hub.get(&format!("/api/v1/jobs/{job_id}")).await;
            assert_eq!(status, StatusCode::OK);
            if job["state"] != "running" {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the job never finished");
    }
}

/// Poll the async condition until it holds, for up to 5 s.
pub async fn wait_until_async<F, Fut>(mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        while !f().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("condition not reached within 5 s");
}

/// What a new container gets from the profile of every [`FakeIncus`] instance.
pub const PROFILE_SECRET: &str = "from-the-profile";
const POWER: &str = "volatile.last_state.power";
/// In the last write of a create, see [`FakeIncus::fault_after_create`].
const CREATED: &str = "user.incusui.defaults";

/// What to do to a call, see [`FakeIncus::fault_at`].
#[derive(Debug, Clone, Copy)]
pub enum Fault {
    /// Answer an error. A failed `wait` still leaves the operation done.
    Refuse,
    /// Drop the link without doing it.
    DropBefore,
    /// Do it, then drop the link instead of answering.
    DropAfter,
    /// Do it, then [`FakeIncus::reboot`], which drops the link too.
    Reboot,
    /// [`Fault::Reboot`], and Incus answers `503` to the first calls after it.
    SlowReboot,
    /// Do it, then `web` crashes if it runs. From then on its image exits
    /// right after it starts.
    Crash,
}

/// How many calls find Incus still starting up after a [`Fault::SlowReboot`].
const STARTING_CALLS: usize = 2;

/// The stop hooks of a container that crashed or failed to start. They come
/// late, and by the name it had when it started: whatever has that name then is
/// locked and cleaned up.
struct Hook {
    name: String,
    phase: Phase,
    /// The requests left in this phase, and in the ones after it.
    left: HookTiming,
}

/// How many requests a crashed container's hooks take to come, then from
/// `stopns` to `stop`, then to the end of the cleanup.
pub type HookTiming = [usize; 3];

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Coming,
    /// From here on they hold the lock, and Incus says that it is `Running`.
    StopNs,
    /// The last power state is `STOPPED`.
    Stop,
}

/// An Incus that keeps state and refuses what the real one refuses. Give
/// [`FakeIncus::handler`] to [`env`]; it can serve one link after another.
#[derive(Clone)]
pub struct FakeIncus(Arc<Mutex<World>>);

impl Default for FakeIncus {
    fn default() -> FakeIncus {
        let world = World {
            hook_timing: Some([1, 1, 1]),
            ..World::default()
        };
        FakeIncus(Arc::new(Mutex::new(world)))
    }
}

type Effect = Box<dyn FnOnce(&mut World) -> Result<(), String> + Send>;

/// Where a move to another pool stops short, see [`FakeIncus::cut_move`].
#[derive(Clone, Copy, PartialEq)]
pub enum MoveCut {
    /// The copy is made and the source isn't deleted: both are there.
    AfterCopy,
    /// The source is deleted and the copy keeps its temporary name.
    AfterDelete,
}

/// The name Incus gives the copy while it moves an instance to another pool,
/// made from the uuid (7.0.2, `MoveTemporaryName`).
pub fn temporary_name(uuid: &str) -> String {
    let digits = uuid.rsplit('-').next().unwrap().trim_start_matches('0');
    format!("move-of-{digits}")
}

/// How the fake keeps the instance `name` of `project`: as `name`, or as
/// `media_name`. Incus allows `_` in neither.
pub fn kept_as(project: &str, name: &str) -> String {
    match project {
        "default" => name.to_owned(),
        _ => format!("{project}_{name}"),
    }
}

/// The project and the name of what is [`kept_as`] `key`.
fn split(key: &str) -> (&str, &str) {
    key.split_once('_').unwrap_or(("default", key))
}

/// The `project` that the path asks for.
fn project_of(path: &str) -> &str {
    let (_, query) = path.split_once('?').unwrap_or((path, ""));
    let mut fields = query.split('&');
    fields
        .find_map(|field| field.strip_prefix("project="))
        .unwrap_or("default")
}

#[derive(Default)]
struct World {
    /// By [`kept_as`].
    instances: BTreeMap<String, Value>,
    /// The projects besides `default`, as `GET /1.0/projects` lists them, and
    /// the `default` profile of a separate one.
    projects: BTreeMap<String, Value>,
    profiles: BTreeMap<String, Value>,
    /// The type of a network, by the project that is asked and its name; one
    /// that isn't here is a bridge.
    networks: BTreeMap<(String, String), String>,
    /// The volumes: of which project, and the record.
    volumes: Vec<(String, Value)>,
    /// Cached images, as `GET /1.0/images` lists them, with their `project`
    /// outside of `default`.
    images: Vec<Value>,
    /// The storage pools besides `default`.
    pools: Vec<String>,
    /// The next move to another pool of the instance stops short.
    move_cut: Option<(String, MoveCut)>,
    /// The fingerprint and `oci.*` config of the image at a digest.
    known: BTreeMap<String, (String, Value)>,
    /// Ended operations; `None` still runs.
    operations: BTreeMap<String, Option<Result<(), String>>>,
    held: Vec<(String, String, Effect)>,
    hold: Option<String>,
    fail: Vec<(String, String, String)>,
    /// Operations that are done and then fail all the same, see
    /// [`FakeIncus::fail_after`].
    fail_after: Vec<(String, String)>,
    drop_after: Option<(String, String)>,
    fault: Option<(usize, Fault)>,
    /// Becomes `fault` once that one has come up.
    next_fault: Option<(usize, Fault)>,
    /// Becomes `fault` when the next create ends.
    fault_after_create: Option<(usize, Fault)>,
    exits: Option<String>,
    ignores_shutdown: Option<String>,
    /// Locked by such a stop.
    stuck: Option<String>,
    never_starts: Option<String>,
    hooks: Vec<Hook>,
    /// `None`: they never come, as after a power loss.
    hook_timing: Option<HookTiming>,
    /// Set: the hooks of a start that fails come before it has ended. They take
    /// over its lock, so its end leaves this much of their cleanup without one.
    early_hooks: Option<Duration>,
    /// Such cleanups: whose, and when they are done.
    unlocked: Vec<(String, Instant)>,
    /// The calls Incus still answers with `503`.
    starting: usize,
    /// The config and devices each snapshot has, by the instance's uuid and its
    /// own name.
    snapshots: BTreeMap<(String, String), Value>,
    /// Numbers MACs and operations.
    next: usize,
}

/// Whether the image belongs to the project.
fn is_in(image: &Value, project: &str) -> bool {
    image["project"].as_str().unwrap_or("default") == project
}

/// A size in MiB or GiB, or a plain number.
fn size_of(value: &Value) -> Option<u64> {
    let value = value.as_str()?;
    let (number, unit) = match value.strip_suffix("MiB") {
        Some(mib) => (mib, 1 << 20),
        None => match value.strip_suffix("GiB") {
            Some(gib) => (gib, 1 << 30),
            None => (value, 1),
        },
    };
    Some(number.parse::<u64>().ok()? * unit)
}

fn refused(status: u16, text: &str) -> (u16, Value) {
    (
        status,
        json!({"type": "error", "error": text, "error_code": status}),
    )
}

/// The `oci.*` keys Incus copies from the image at `digest`.
pub fn image_config(digest: &str) -> Value {
    let id = &digest[7..11];
    json!({"oci.entrypoint": format!("run {id}"), "oci.cwd": "/", "oci.uid": "101", "oci.gid": "101"})
}

fn hwaddrs(instance: &Value) -> Vec<String> {
    let config = instance["config"].as_object().unwrap();
    config
        .iter()
        .filter(|(key, _)| key.starts_with("volatile.") && key.ends_with(".hwaddr"))
        .map(|(_, mac)| mac.as_str().unwrap().to_owned())
        .collect()
}

/// The fixed addresses of its own cards: what Incus calls each, and the value.
fn fixed(devices: &Value) -> Vec<(&'static str, &str)> {
    let nics = devices.as_object().into_iter().flatten();
    nics.filter(|(_, device)| device["type"] == "nic")
        .flat_map(|(_, nic)| {
            [
                ("IP", "ipv4.address"),
                ("IP", "ipv6.address"),
                ("MAC", "hwaddr"),
            ]
            .map(|(what, key)| (what, nic[key].as_str().unwrap_or("none")))
        })
        .filter(|(_, value)| *value != "none")
        .collect()
}

fn listens(instance: &Value) -> Vec<&str> {
    let devices = instance["devices"].as_object().unwrap().values();
    devices.filter_map(|d| d["listen"].as_str()).collect()
}

impl FakeIncus {
    pub fn handler(&self) -> impl FnMut(&Call) -> (u16, Value) + Send + 'static {
        let world = self.0.clone();
        move |call| world.lock().unwrap().answer(call)
    }

    /// Put in a running container as the hub makes them, from
    /// `docker.io/library/nginx:alpine` at `digest`.
    pub fn add_oci(&self, name: &str, digest: &str) {
        let image = image_config(digest);
        let mut config = json!({
            "boot.autostart": "true",
            "environment.TOKEN": "hush",
            "image.description": "docker.io/library/nginx (OCI)",
            "image.type": "oci",
            "user.incusui.image": "docker.io/library/nginx:alpine",
            "user.incusui.digest": digest,
            "user.incusui.defaults": image.to_string(),
            "volatile.base_image": "abc",
            "volatile.last_state.power": "RUNNING",
        });
        merge(&mut config, &image);
        let mut world = self.0.lock().unwrap();
        config["volatile.eth0.hwaddr"] = world.mac().into();
        config["volatile.uuid"] = world.uuid().into();
        let instance = json!({
            "name": split(name).1, "description": "my site", "type": "container", "status": "Running",
            "ephemeral": false, "profiles": ["default"], "config": config,
            "devices": {
                "port-tcp-8080": {"type": "proxy", "listen": "tcp:0.0.0.0:8080", "connect": "tcp:127.0.0.1:80"},
                "vol-0": {"type": "disk", "pool": "default", "source": "web-data", "path": "/data"},
            },
            "snapshots": [],
        });
        world.instances.insert(name.to_owned(), instance);
        world.snapshot(name, "snap0");
    }

    /// Put in a running Linux container made from an older image, with a
    /// snapshot.
    pub fn add_linux(&self, name: &str) {
        self.add_system(name, "container");
    }

    /// [`FakeIncus::add_linux`], but a virtual machine.
    pub fn add_vm(&self, name: &str) {
        self.add_system(name, "virtual-machine");
    }

    fn add_system(&self, name: &str, kind: &str) {
        let mut world = self.0.lock().unwrap();
        let instance = json!({
            "name": split(name).1, "description": "my site", "type": kind, "status": "Running",
            "architecture": "aarch64", "ephemeral": false, "profiles": ["default"],
            "config": {
                "boot.autostart": "true",
                "cloud-init.user-data": "#cloud-config\npackages: [git]\n",
                "image.os": "Debian",
                "image.serial": "first",
                "limits.cpu": "2",
                "volatile.base_image": "abc",
                "volatile.eth0.hwaddr": world.mac(),
                "volatile.last_state.power": "RUNNING",
                "volatile.uuid": world.uuid(),
            },
            "devices": {
                "vol-0": {"type": "disk", "pool": "default", "source": "web-data", "path": "/data"},
            },
            "snapshots": [],
        });
        world.instances.insert(name.to_owned(), instance);
        world.snapshot(name, "snap0");
    }

    /// A stop of `name` that isn't forced does nothing, until it times out. As
    /// in 7.0.2 its lock then stays until the instance stops.
    pub fn ignores_shutdown(&self, name: &str) {
        self.0.lock().unwrap().ignores_shutdown = Some(name.to_owned());
    }

    pub fn take_snapshot(&self, name: &str, snap: &str) {
        self.0.lock().unwrap().snapshot(name, snap);
    }

    /// Put in the project `name`: with its own profiles, images and volumes, or
    /// with those of `default`.
    pub fn add_project(&self, name: &str, separate: bool) {
        let mut world = self.0.lock().unwrap();
        world.add_project(name, "", features(separate));
    }

    /// Limit the project, also `default`. `config` is as Incus has it.
    pub fn set_cap(&self, name: &str, config: Value) {
        let mut world = self.0.lock().unwrap();
        let mut project = world.project(name);
        merge(&mut project["config"], &config);
        world.projects.insert(name.to_owned(), project);
        assert_eq!(world.over_cap(name), None);
    }

    /// Null if there is none.
    pub fn project(&self, name: &str) -> Value {
        let world = self.0.lock().unwrap();
        world.projects.get(name).cloned().unwrap_or_default()
    }

    /// The `default` profile of a separate project.
    pub fn profile(&self, project: &str) -> Value {
        let world = self.0.lock().unwrap();
        world.profiles.get(project).cloned().unwrap_or_default()
    }

    /// Set a config key in the project's `default` profile, which every
    /// instance here has.
    pub fn set_in_profile(&self, project: &str, key: &str, value: &str) {
        let mut world = self.0.lock().unwrap();
        let empty = || json!({"name": "default", "config": {}, "devices": {}});
        let profile = world
            .profiles
            .entry(project.to_owned())
            .or_insert_with(empty);
        profile["config"][key] = value.into();
    }

    /// Add a device to the project's `default` profile.
    pub fn add_to_profile(&self, project: &str, name: &str, device: Value) {
        let mut world = self.0.lock().unwrap();
        let empty = || json!({"name": "default", "config": {}, "devices": {}});
        let profile = world
            .profiles
            .entry(project.to_owned())
            .or_insert_with(empty);
        profile["devices"][name] = device;
    }

    /// Make the network `name`, as `project` sees it, one of that type; with an
    /// empty one, it sees none.
    pub fn set_network(&self, project: &str, name: &str, kind: &str) {
        let key = (project.to_owned(), name.to_owned());
        self.0.lock().unwrap().networks.insert(key, kind.into());
    }

    /// Put an image in the project.
    pub fn add_image(&self, project: &str, fingerprint: &str, cached: bool) {
        self.0.lock().unwrap().images.push(json!({
            "project": project, "cached": cached, "fingerprint": fingerprint,
            "type": "container", "architecture": "aarch64", "properties": {"os": "Debian"},
        }));
    }

    /// Put a custom volume in the project, in the pool `default`.
    pub fn add_volume(&self, project: &str, name: &str, size: Option<&str>) {
        let mut config = json!({});
        if let Some(size) = size {
            config["size"] = size.into();
        }
        let volume = json!({
            "name": name, "type": "custom", "content_type": "filesystem", "config": config,
            "used_by": [],
        });
        let mut world = self.0.lock().unwrap();
        world.volumes.push((project.to_owned(), volume));
    }

    /// [`FakeIncus::add_volume`] with a disk for VMs, which only one may have
    /// unless it is `shared`.
    pub fn add_block_volume(&self, project: &str, name: &str, shared: bool) {
        self.add_volume(project, name, Some("1GiB"));
        let mut world = self.0.lock().unwrap();
        let volume = &mut world.volumes.last_mut().unwrap().1;
        volume["content_type"] = "block".into();
        if shared {
            volume["config"]["security.shared"] = "true".into();
        }
    }

    /// Put in one more storage pool.
    pub fn add_pool(&self, name: &str) {
        self.0.lock().unwrap().pools.push(name.to_owned());
    }

    /// The next move of `name` to another pool fails at `cut`, and leaves what
    /// it has done, as Incus does when its delete or rename fails.
    pub fn cut_move(&self, name: &str, cut: MoveCut) {
        self.0.lock().unwrap().move_cut = Some((name.to_owned(), cut));
    }

    /// The host reboots: everything stops, then Incus starts what it would.
    pub fn reboot(&self) {
        self.0.lock().unwrap().reboot();
    }

    /// A new status brings its last power state along, as if Incus had
    /// started or stopped it.
    pub fn edit(&self, name: &str, f: impl FnOnce(&mut Value)) {
        let mut world = self.0.lock().unwrap();
        let instance = world.instances.get_mut(name).unwrap();
        let before = instance["status"].clone();
        f(instance);
        let status = instance["status"].as_str().unwrap().to_uppercase();
        if instance["status"] != before && matches!(status.as_str(), "RUNNING" | "STOPPED") {
            instance["config"][POWER] = status.into();
        }
    }

    /// Null if there is none.
    pub fn instance(&self, name: &str) -> Value {
        let world = self.0.lock().unwrap();
        world.instances.get(name).cloned().unwrap_or_default()
    }

    pub fn instances(&self) -> BTreeMap<String, Value> {
        self.0.lock().unwrap().instances.clone()
    }

    pub fn set_instances(&self, instances: BTreeMap<String, Value>) {
        let mut world = self.0.lock().unwrap();
        world.instances = instances;
        world.hooks.clear();
        world.unlocked.clear();
    }

    /// From here on, the hooks of a failed start come before it has ended, and
    /// clean up for `cleanup` after it, which nothing shows.
    pub fn set_early_hooks(&self, cleanup: Duration) {
        self.0.lock().unwrap().early_hooks = Some(cleanup);
    }

    /// When the hooks of a container that crashes come; `None` is never.
    pub fn set_hook_timing(&self, timing: Option<HookTiming>) {
        self.0.lock().unwrap().hook_timing = timing;
    }

    /// The container `name` exits now.
    pub fn crash(&self, name: &str) {
        self.0.lock().unwrap().crash(name);
    }

    /// Let the hooks that are still to come do their work.
    pub fn end_hooks(&self) {
        let mut world = self.0.lock().unwrap();
        while !world.hooks.is_empty() {
            world.advance_hooks();
        }
    }

    /// The image at `digest` has these layers, by which Incus knows images.
    pub fn set_layers(&self, digest: &str, layers: &str) {
        let image = (layers.to_owned(), image_config(digest));
        self.0.lock().unwrap().known.insert(digest.into(), image);
    }

    /// Have the image at `digest` in the cache, pulled from `server`.
    pub fn cache_image(&self, server: &str, digest: &str) {
        self.0.lock().unwrap().pull(server, "library/nginx", digest);
    }

    /// Refuse the next `method` call whose path has `path_part`, with `text`.
    /// `("GET", "start:web:", ..)`, the `wait` of an operation, makes the next
    /// start of `web` fail without starting it.
    pub fn fail_next(&self, method: &str, path_part: &str, text: &str) {
        let fail = (method.to_owned(), path_part.to_owned(), text.to_owned());
        self.0.lock().unwrap().fail.push(fail);
    }

    /// The next operation with this in its id is done, and then fails with
    /// `text`: Incus renames an instance in its database, and can still fail
    /// after that.
    pub fn fail_after(&self, operation: &str, text: &str) {
        let fail = (operation.to_owned(), text.to_owned());
        self.0.lock().unwrap().fail_after.push(fail);
    }

    /// Whether a [`FakeIncus::fail_after`] hasn't come up yet.
    pub fn fails_later(&self) -> bool {
        !self.0.lock().unwrap().fail_after.is_empty()
    }

    /// Forget what [`FakeIncus::fail_next`] asked for and never came up.
    pub fn forget_failures(&self) {
        self.0.lock().unwrap().fail.clear();
    }

    /// Containers of the image at `digest` stop right after they start.
    pub fn exits_after_start(&self, digest: &str) {
        self.0.lock().unwrap().exits = Some(digest.to_owned());
    }

    /// Every start of a container of the image at `digest` fails.
    pub fn never_starts(&self, digest: &str) {
        self.0.lock().unwrap().never_starts = Some(digest.to_owned());
    }

    /// Do the next such call, then drop the link instead of answering.
    pub fn drop_link_after(&self, method: &str, path_part: &str) {
        self.0.lock().unwrap().drop_after = Some((method.to_owned(), path_part.to_owned()));
    }

    /// Do `fault` to the `n`th call from here.
    pub fn fault_at(&self, n: usize, fault: Fault) {
        self.0.lock().unwrap().fault = Some((n, fault));
    }

    /// Do `fault` to the `n`th call after the one of [`FakeIncus::fault_at`].
    pub fn then_fault_at(&self, n: usize, fault: Fault) {
        self.0.lock().unwrap().next_fault = Some((n, fault));
    }

    /// Do `fault` to the `n`th call after the next create.
    pub fn fault_after_create(&self, n: usize, fault: Fault) {
        self.0.lock().unwrap().fault_after_create = Some((n, fault));
    }

    /// Whether the fault never came up; it is forgotten.
    pub fn take_fault(&self) -> bool {
        self.0.lock().unwrap().fault.take().is_some()
    }

    /// The next operation with this in its id, such as `stop:web:`, keeps
    /// running until [`FakeIncus::release`].
    pub fn hold_next(&self, operation: &str) {
        self.0.lock().unwrap().hold = Some(operation.to_owned());
    }

    pub fn is_holding(&self) -> bool {
        self.holds("")
    }

    pub fn holds(&self, operation: &str) -> bool {
        let world = self.0.lock().unwrap();
        world.held.iter().any(|(id, ..)| id.contains(operation))
    }

    pub fn release(&self) {
        self.release_only("");
    }

    /// Release only the held operations with this in their id.
    pub fn release_only(&self, operation: &str) {
        let mut world = self.0.lock().unwrap();
        for (id, name, effect) in std::mem::take(&mut world.held) {
            if id.contains(operation) {
                let result = world.finish(&id, effect);
                world.operations.insert(id, Some(result));
            } else {
                world.held.push((id, name, effect));
            }
        }
    }
}

/// The config of a project as the hub makes it.
pub fn features(separate: bool) -> Value {
    let own = separate.to_string();
    json!({
        "features.images": own, "features.profiles": own,
        "features.storage.buckets": own, "features.storage.volumes": own,
    })
}

/// As `PATCH` does it: by key, and an empty value removes the key.
fn merge(config: &mut Value, changes: &Value) {
    let config = config.as_object_mut().unwrap();
    for (key, value) in changes.as_object().into_iter().flatten() {
        if value == "" {
            config.remove(key);
        } else {
            config.insert(key.clone(), value.clone());
        }
    }
}

impl World {
    fn answer(&mut self, call: &Call) -> (u16, Value) {
        if self.starting > 0 {
            // The cache's reads come at any time, so they don't count.
            self.starting -= usize::from(call.path != LIST);
            return refused(503, "Daemon is starting up");
        }
        // The instance cache's own reads.
        if call.path != LIST {
            self.advance_hooks();
        } else {
            return sync(
                self.instances
                    .keys()
                    .map(|name| self.record(name))
                    .collect(),
            );
        }
        let fault = match &mut self.fault {
            Some((0, fault)) => {
                let fault = *fault;
                self.fault = self.next_fault.take();
                Some(fault)
            }
            Some((n, _)) => {
                *n -= 1;
                None
            }
            None => None,
        };
        let is = |(method, part): (&String, &String)| {
            *method == call.method && call.path.contains(part.as_str())
        };
        let lost = matches!(
            fault,
            Some(Fault::DropAfter | Fault::Reboot | Fault::SlowReboot)
        ) || self.drop_after.take_if(|(m, p)| is((m, p))).is_some();
        if matches!(fault, Some(Fault::DropBefore)) {
            return (LINK_LOST, Value::Null);
        }
        let reply = if matches!(fault, Some(Fault::Refuse)) {
            refused(500, "injected failure")
        } else if let Some(i) = self.fail.iter().position(|(m, p, _)| is((m, p)))
            // Those of an operation are used up when it starts.
            && !call.path.contains("/wait")
        {
            refused(400, &self.fail.remove(i).2)
        } else {
            self.perform(call)
        };
        if matches!(fault, Some(Fault::Reboot | Fault::SlowReboot)) {
            self.reboot();
        }
        if matches!(fault, Some(Fault::SlowReboot)) {
            self.starting = STARTING_CALLS;
        }
        if matches!(fault, Some(Fault::Crash))
            && let Some(web) = self.instances.get("web")
            && web["status"] == "Running"
        {
            let digest = web["config"]["user.incusui.digest"].as_str();
            self.exits = digest.map(str::to_owned);
            self.crash("web");
        }
        if lost {
            return (LINK_LOST, Value::Null);
        }
        reply
    }

    fn perform(&mut self, call: &Call) -> (u16, Value) {
        let (path, _) = call.path.split_once('?').unwrap_or((&call.path, ""));
        let project = project_of(&call.path);
        let mut parts: Vec<&str> = path.split('/').skip(2).collect();
        let key = |name: &str| kept_as(project, name);
        let instance = match parts.as_slice() {
            ["instances", name, ..] => key(name),
            _ => String::new(),
        };
        if !instance.is_empty() {
            parts[1] = &instance;
        }
        let body = call.body.clone();
        match (call.method.as_str(), parts.as_slice()) {
            ("GET", ["operations"]) => {
                let running = |(id, key, _): &(String, String, Effect)| {
                    let name = split(key).1;
                    json!({
                        "id": id, "class": "task", "status": "Running", "status_code": 103,
                        "resources": {"instances": [format!("/1.0/instances/{name}")]},
                    })
                };
                let held = self.held.iter();
                let held = held.filter(|(_, key, _)| split(key).0 == project);
                let running: Vec<Value> = held.map(running).collect();
                sync(json!({"running": running}))
            }
            ("GET", ["operations", id, "wait"]) => match self.operations.get(*id) {
                None => refused(404, "Operation not found"),
                Some(None) => operation(103, ""),
                Some(Some(Ok(()))) => operation(200, ""),
                Some(Some(Err(text))) => operation(400, text),
            },
            ("GET", ["projects"]) => {
                let others = self.projects.keys().map(String::as_str);
                let others = others.filter(|name| *name != "default");
                let all = ["default"].into_iter().chain(others);
                sync(all.map(|name| self.project(name)).collect())
            }
            ("POST", ["projects"]) => {
                let name = body["name"].as_str().unwrap();
                if self.projects.contains_key(name) {
                    return refused(409, "This \"project\" entry already exists");
                }
                let description = body["description"].as_str().unwrap();
                self.add_project(name, description, body["config"].clone());
                sync(json!({}))
            }
            (_, ["projects", name, ..])
                if *name != "default" && !self.projects.contains_key(*name) =>
            {
                refused(404, "Project not found")
            }
            ("GET", ["projects", name]) => {
                let project = self.project(name);
                let (status, mut reply) = sync(project.clone());
                reply["etag"] = version(&project);
                (status, reply)
            }
            ("GET", ["projects", name, "state"]) => sync(self.project_state(name)),
            // A `PATCH` with a config isn't merged into the one there is, so what
            // it leaves out is gone, as with a `PUT` (7.0.2, `projectPatch`).
            ("PATCH" | "PUT", ["projects", name]) => {
                let mut project = self.project(name);
                if !call.if_match.is_null() && call.if_match != version(&project) {
                    return refused(412, "Precondition failed");
                }
                if call.method == "PUT" || body.get("description").is_some() {
                    project["description"] = body["description"].as_str().unwrap_or("").into();
                }
                if call.method == "PUT" || body.get("config").is_some() {
                    let mut config = body["config"].clone();
                    if config.is_null() {
                        config = json!({});
                    }
                    for feature in features(true).as_object().unwrap().keys() {
                        if config.get(feature) == project["config"].get(feature) {
                            continue;
                        }
                        if *name == "default" {
                            let text = "You can't change the features of the default project";
                            return refused(400, text);
                        }
                        let profile = format!("/1.0/profiles/default?project={name}");
                        let mut used_by = project["used_by"].as_array().unwrap().iter();
                        if used_by.any(|url| *url != *profile) {
                            let text = format!(
                                "Project feature {feature:?} cannot be disabled on non-empty projects"
                            );
                            return refused(400, &text);
                        }
                    }
                    project["config"] = config;
                }
                let before = self.projects.insert(name.to_string(), project);
                if let Some(text) = self.over_cap(name) {
                    match before {
                        Some(before) => self.projects.insert(name.to_string(), before),
                        None => self.projects.remove(*name),
                    };
                    return refused(400, &text);
                }
                sync(json!({}))
            }
            ("DELETE", ["projects", name]) => {
                let used_by = self.project(name)["used_by"].clone();
                let profile = format!("/1.0/profiles/default?project={name}");
                let mut used_by = used_by.as_array().unwrap().iter();
                if used_by.any(|url| *url != *profile) {
                    return refused(400, "Only empty projects can be removed.");
                }
                self.projects.remove(*name);
                self.profiles.remove(*name);
                sync(json!({}))
            }
            ("GET", ["profiles", "default"]) => {
                let own = self.profiles.get(project).cloned();
                sync(own.unwrap_or_else(|| {
                    json!({
                        "name": "default", "description": "the usual",
                        "config": {"environment.SHARED": PROFILE_SECRET},
                        "devices": {"root": {"type": "disk", "path": "/", "pool": "default"}},
                    })
                }))
            }
            ("GET", ["profiles", _]) => refused(404, "Profile not found"),
            ("PUT", ["profiles", "default"]) => {
                self.profiles.insert(project.to_owned(), body);
                sync(json!({}))
            }
            ("GET", ["images"]) => {
                let owner = self.images_of(project);
                let images = self.images.iter().filter(|i| is_in(i, owner));
                sync(images.cloned().collect())
            }
            ("GET", ["images", print]) => {
                let owner = self.images_of(project);
                let has = |i: &&Value| i["fingerprint"].as_str().unwrap().starts_with(print);
                match self.images.iter().filter(|i| is_in(i, owner)).find(has) {
                    Some(image) => sync(image.clone()),
                    None => refused(404, "Image not found"),
                }
            }
            ("DELETE", ["images", fingerprint]) => {
                let owner = self.images_of(project).to_owned();
                self.images
                    .retain(|i| i["fingerprint"] != *fingerprint || !is_in(i, &owner));
                sync(json!({}))
            }
            ("GET", ["networks", name]) => {
                let key = (project.to_owned(), name.to_string());
                match self.networks.get(&key).map_or("bridge", String::as_str) {
                    "" => refused(404, "Network not found"),
                    kind => sync(json!({"name": name, "type": kind, "managed": true})),
                }
            }
            ("GET", ["storage-pools"]) => {
                let all = ["default"].into_iter();
                let all = all.chain(self.pools.iter().map(String::as_str));
                sync(
                    all.map(|name| json!({"name": name, "driver": "dir"}))
                        .collect(),
                )
            }
            ("GET", ["storage-pools", _, "volumes", "custom"]) => {
                let own = self.volumes.iter().filter(|(of, _)| of == project);
                sync(own.map(|(_, volume)| volume.clone()).collect())
            }
            ("GET", ["instances"]) => {
                let own = self.instances.keys().filter(|key| split(key).0 == project);
                sync(own.map(|key| self.record(key)).collect())
            }
            ("POST", ["instances"]) if body["source"]["type"] == "copy" => {
                let name = key(body["name"].as_str().unwrap());
                if self.instances.contains_key(&name) {
                    let taken = format!("Instance {:?} already exists", split(&name).1);
                    return refused(409, &taken);
                }
                let source = &body["source"];
                let from = kept_as(
                    source["project"].as_str().unwrap(),
                    source["source"].as_str().unwrap(),
                );
                if !self.instances.contains_key(&from) {
                    return refused(404, "Instance not found");
                }
                self.start_operation("copy", &name.clone(), move |w| w.copy(&from, &name, body))
            }
            ("POST", ["instances"]) => {
                let name = key(body["name"].as_str().unwrap());
                if let Some(text) = self.over_cap_with(&name, &body) {
                    return refused(400, &text);
                }
                self.start_operation("create", &name.clone(), move |w| w.create(&name, body))
            }
            (_, ["instances", name, ..]) if !self.instances.contains_key(*name) => {
                refused(404, "Instance not found")
            }
            ("GET", ["instances", name]) => sync(self.record(name)),
            ("PATCH", ["instances", name]) => {
                if self.is_locked(name) {
                    let text = "Failed to create instance update operation: \
                                Instance is busy running a \"stop\" operation";
                    return refused(400, text);
                }
                if body["config"].get(CREATED).is_some()
                    && let Some(fault) = self.fault_after_create.take()
                {
                    self.fault = Some(fault);
                }
                let mut instance = self.instances[*name].clone();
                merge(&mut instance["config"], &body["config"]);
                merge(&mut instance["devices"], &body["devices"]);
                if let Some(text) = self.over_cap_with(name, &instance) {
                    return refused(400, &text);
                }
                if let Some(text) = self.taken_by_another(name, &instance["devices"]) {
                    return refused(400, &text);
                }
                self.instances.insert(name.to_string(), instance);
                sync(json!({}))
            }
            ("POST", ["instances", name])
                if body["migration"] == true && body["pool"].is_string() =>
            {
                if self.status(name) != "Stopped" {
                    let text = "Live storage pool changes aren't supported for containers";
                    return refused(400, text);
                }
                let (from, to) = (name.to_string(), body["pool"].as_str().unwrap().to_owned());
                self.start_operation("pool", name, move |w| w.move_pool(&from, &to))
            }
            ("POST", ["instances", name]) if body["migration"] == true => {
                let from = name.to_string();
                let to = body["project"].as_str().unwrap().to_owned();
                if self.status(name) != "Stopped" {
                    let text = "Instance must be stopped for a stateless move across projects";
                    return refused(400, text);
                }
                let there = kept_as(&to, split(name).1);
                let moved = self.instances[*name].clone();
                if let Some(text) = self.over_cap_with(&there, &moved) {
                    return refused(400, &text);
                }
                self.start_operation("move", name, move |w| w.move_to(&from, &to))
            }
            ("POST", ["instances", name]) => {
                let (from, to) = (name.to_string(), key(body["name"].as_str().unwrap()));
                self.start_operation("rename", name, move |w| w.rename(&from, &to))
            }
            ("PUT", ["instances", name, "state"]) => {
                if let Some((id, ..)) = self.held.iter().find(|(_, of, _)| of == name) {
                    let kind = id.split(':').next().unwrap();
                    let text = format!("Instance is busy running a {kind:?} operation");
                    return refused(400, &text);
                }
                let action = body["action"].as_str().unwrap().to_owned();
                let name = name.to_string();
                let forced = body["force"] == true;
                self.start_operation(&action.clone(), &name.clone(), move |w| {
                    if action == "stop" && !forced && w.ignores_shutdown.as_ref() == Some(&name) {
                        let text = "Failed shutting down instance, status is \"Running\": \
                                    context deadline exceeded";
                        w.stuck = Some(name);
                        return Err(text.into());
                    }
                    w.set_state(&name, &action)
                })
            }
            // The whole instance, as an edit or the clean up of a copy sends it.
            ("PUT", ["instances", name]) if body["restore"].is_null() => {
                let name = name.to_string();
                self.start_operation("update", &name.clone(), move |w| w.put(&name, body))
            }
            ("PUT", ["instances", name]) => {
                let snap = body["restore"].as_str().unwrap().to_owned();
                let name = name.to_string();
                self.start_operation("restore", &name.clone(), move |w| w.restore(&name, &snap))
            }
            ("GET", ["instances", name, "snapshots"]) => {
                let instance = &self.instances[*name];
                let uuid = instance["config"]["volatile.uuid"]
                    .as_str()
                    .unwrap_or_default();
                let snapshots = instance["snapshots"].as_array().unwrap();
                let records = snapshots.iter().map(|snap| {
                    let key = (uuid.to_owned(), snap.as_str().unwrap().to_owned());
                    let kept = self.snapshots.get(&key);
                    let devices = kept.map_or_else(|| json!({}), |kept| kept["devices"].clone());
                    json!({"name": snap, "devices": devices})
                });
                sync(records.collect())
            }
            ("GET", ["instances", name, "snapshots", snap]) => {
                let uuid = self.instances[*name]["config"]["volatile.uuid"]
                    .as_str()
                    .unwrap_or_default();
                let kept = self.snapshots.get(&(uuid.to_owned(), snap.to_string()));
                let kept = kept.cloned().unwrap_or_else(|| json!({}));
                sync(json!({
                    "name": snap, "expanded_config": kept["config"],
                    "expanded_devices": kept["devices"],
                }))
            }
            ("POST", ["instances", name, "snapshots"]) => {
                let snap = match body["name"].as_str().unwrap() {
                    "" => "snap1".to_owned(),
                    snap => snap.to_owned(),
                };
                let name = name.to_string();
                self.start_operation("snapshot", &name.clone(), move |w| {
                    w.snapshot(&name, &snap);
                    Ok(())
                })
            }
            ("DELETE", ["instances", name, "snapshots", snap]) => {
                let (name, snap) = (name.to_string(), snap.to_string());
                self.start_operation("unsnapshot", &name.clone(), move |w| {
                    let instance = w.instances.get_mut(&name).unwrap();
                    let snapshots = instance["snapshots"].as_array_mut().unwrap();
                    snapshots.retain(|s| *s != *snap);
                    Ok(())
                })
            }
            ("DELETE", ["instances", name]) => {
                let name = name.to_string();
                self.start_operation("delete", &name.clone(), move |w| {
                    if w.status(&name) != "Stopped" {
                        return Err("Instance is running".into());
                    }
                    if w.record(&name)["expanded_config"]["security.protection.delete"] == "true" {
                        return Err("Instance is protected".into());
                    }
                    if w.is_in_unlocked_cleanup(&name) {
                        return Err("Failed to unmount: device or resource busy".into());
                    }
                    w.instances.remove(&name);
                    Ok(())
                })
            }
            _ => panic!("unexpected {} {}", call.method, call.path),
        }
    }

    fn add_project(&mut self, name: &str, description: &str, config: Value) {
        if config["features.profiles"] == "true" {
            let empty = json!({"name": "default", "config": {}, "devices": {}});
            self.profiles.insert(name.to_owned(), empty);
        }
        let project = json!({"name": name, "description": description, "config": config});
        self.projects.insert(name.to_owned(), project);
    }

    /// Whose images `project` has.
    fn images_of<'a>(&self, project: &'a str) -> &'a str {
        let own = |project: &Value| project["config"]["features.images"] == "true";
        match self.projects.get(project) {
            Some(record) if own(record) => project,
            _ => "default",
        }
    }

    /// The project as Incus lists it.
    fn project(&self, name: &str) -> Value {
        let default = json!({"name": "default", "description": "", "config": features(true)});
        let mut record = self.projects.get(name).cloned().unwrap_or(default);
        let suffix = match name {
            "default" => String::new(),
            _ => format!("?project={name}"),
        };
        let instances = self.instances.keys().map(|key| split(key));
        let instances = instances.filter(|(project, _)| *project == name);
        let images = self.images.iter().filter(|i| is_in(i, name));
        let has_profile = name == "default" || self.profiles.contains_key(name);
        let used_by: Vec<String> = instances
            .map(|(_, instance)| format!("/1.0/instances/{instance}{suffix}"))
            .chain(images.map(|i| {
                let fingerprint = i["fingerprint"].as_str().unwrap();
                format!("/1.0/images/{fingerprint}{suffix}")
            }))
            .chain(has_profile.then(|| format!("/1.0/profiles/default{suffix}")))
            .collect();
        record["used_by"] = used_by.into();
        record
    }

    /// What the instances of the project have been given, and its limits.
    fn project_state(&self, name: &str) -> Value {
        let config = self.project(name)["config"].clone();
        let of = |key: &str| {
            let given: u64 = (self.instances.iter())
                .filter(|(instance, _)| split(instance).0 == name)
                .filter_map(|(_, i)| size_of(&i["config"][key]))
                .sum();
            let limit = size_of(&config[key]).map_or(-1, |limit| limit as i64);
            json!({"limit": limit, "usage": given})
        };
        json!({"resources": {
            "memory": of("limits.memory"), "cpu": of("limits.cpu"), "disk": of("limits.disk"),
        }})
    }

    /// Why Incus refuses to have `instance` at `name`, by its project's limits.
    fn over_cap_with(&mut self, name: &str, instance: &Value) -> Option<String> {
        let before = self.instances.insert(name.to_owned(), instance.clone());
        let why = self.over_cap(split(name).0);
        match before {
            Some(before) => self.instances.insert(name.to_owned(), before),
            None => self.instances.remove(name),
        };
        why
    }

    /// Incus's check of the limits of a project, in its words.
    fn over_cap(&self, project: &str) -> Option<String> {
        let config = self.project(project)["config"].clone();
        for key in ["limits.memory", "limits.cpu"] {
            let Some(limit) = size_of(&config[key]) else {
                continue;
            };
            let mut sum = 0;
            for (name, instance) in &self.instances {
                if split(name).0 != project {
                    continue;
                }
                let Some(given) = size_of(&instance["config"][key]) else {
                    return Some(format!(
                        "Failed getting usage of project entities: Instance {:?} in project \
                         {project:?} has no {key:?} config, either directly or via a profile",
                        split(name).1
                    ));
                };
                sum += given;
            }
            if sum > limit {
                return Some(format!(
                    "Reached maximum aggregate value {} for {key:?} in project {project:?}",
                    config[key]
                ));
            }
        }
        None
    }

    fn move_to(&mut self, from: &str, project: &str) -> Result<(), String> {
        let to = kept_as(project, split(from).1);
        self.free(&to)?;
        let instance = self.instances.remove(from).unwrap();
        self.instances.insert(to, instance);
        Ok(())
    }

    /// As `migrateInstance` of 7.0.2 moves a stopped instance to another pool:
    /// a copy under a temporary name, with a root disk of its own on that
    /// pool, then the source is deleted and the copy gets its name.
    fn move_pool(&mut self, from: &str, pool: &str) -> Result<(), String> {
        if self.status(from) != "Stopped" {
            return Err("Live storage pool changes aren't supported for containers".into());
        }
        let record = self.record(from);
        let devices = record["expanded_devices"].as_object().unwrap().iter();
        let mut root = devices.filter(|(_, d)| d["type"] == "disk" && d["path"] == "/");
        let (disk, root) = root.next().unwrap();
        if root["pool"] == pool {
            return Err("Requested storage pool is the same as current pool".into());
        }
        if pool != "default" && !self.pools.iter().any(|p| p == pool) {
            return Err(format!(
                "Can't find a storage pool '{pool}' for the instance to use"
            ));
        }
        let uuid = record["config"]["volatile.uuid"].as_str().unwrap();
        let name = split(from).1;
        let temp = kept_as(split(from).0, &temporary_name(uuid));
        self.free(&temp)?;
        let mut copy = self.instances[from].clone();
        copy["name"] = split(&temp).1.into();
        copy["devices"][disk] = root.clone();
        copy["devices"][disk]["pool"] = pool.into();
        copy["config"]["volatile.apply_template"] = "copy".into();
        self.instances.insert(temp.clone(), copy);
        let cut = self.move_cut.take_if(|(of, _)| of == from).map(|c| c.1);
        if cut == Some(MoveCut::AfterCopy) {
            return Err("Failed to delete the source".into());
        }
        self.instances.remove(from);
        if cut == Some(MoveCut::AfterDelete) {
            return Err("Failed to rename the copy".into());
        }
        let mut moved = self.instances.remove(&temp).unwrap();
        moved["name"] = name.into();
        moved["config"]["volatile.apply_template"] = "rename".into();
        self.instances.insert(from.to_owned(), moved);
        Ok(())
    }

    /// The operation is done (or failed) by the time its `wait` is asked for.
    fn start_operation(
        &mut self,
        kind: &str,
        name: &str,
        effect: impl FnOnce(&mut World) -> Result<(), String> + Send + 'static,
    ) -> (u16, Value) {
        self.next += 1;
        let id = format!("{kind}:{name}:{}", self.next);
        let fails = |(_, part, _): &(String, String, String)| id.contains(part.as_str());
        let result = if let Some(i) = self.fail.iter().position(fails) {
            let text = self.fail.remove(i).2;
            // One that is busy isn't started at all.
            if kind == "start" && !text.contains("busy") {
                self.fail_start(name);
            }
            Some(Err(text))
        } else if self
            .hold
            .take_if(|hold| id.contains(hold.as_str()))
            .is_some()
        {
            self.held
                .push((id.clone(), name.to_owned(), Box::new(effect)));
            None
        } else {
            Some(self.finish(&id, effect))
        };
        self.operations.insert(id.clone(), result);
        (
            202,
            json!({"type": "async", "operation": format!("/1.0/operations/{id}"), "metadata": {}}),
        )
    }

    /// Do what the operation `id` does, and give how it ends.
    fn finish(
        &mut self,
        id: &str,
        effect: impl FnOnce(&mut World) -> Result<(), String>,
    ) -> Result<(), String> {
        effect(self)?;
        let fails = |(part, _): &(String, String)| id.contains(part.as_str());
        match self.fail_after.iter().position(fails) {
            Some(i) => Err(self.fail_after.remove(i).1),
            None => Ok(()),
        }
    }

    /// It fails to start once its hooks are set up.
    fn fail_start(&mut self, name: &str) {
        let Some(cleanup) = self.early_hooks else {
            return self.crash(name);
        };
        let instance = self.instances.get_mut(name).unwrap();
        instance["status"] = "Stopped".into();
        instance["config"][POWER] = "STOPPED".into();
        let done = Instant::now() + cleanup;
        self.unlocked.push((name.to_owned(), done));
    }

    fn is_in_unlocked_cleanup(&self, name: &str) -> bool {
        let now = Instant::now();
        self.unlocked
            .iter()
            .any(|(n, done)| n == name && now < *done)
    }

    /// It exits.
    fn crash(&mut self, name: &str) {
        let instance = self.instances.get_mut(name).unwrap();
        instance["status"] = "Stopped".into();
        instance["config"][POWER] = "RUNNING".into();
        if let Some(left) = self.hook_timing {
            self.hooks.push(Hook {
                name: name.to_owned(),
                phase: Phase::Coming,
                left,
            });
        }
    }

    /// One request passes.
    fn advance_hooks(&mut self) {
        for mut hook in std::mem::take(&mut self.hooks) {
            if self.advance(&mut hook) {
                self.hooks.push(hook);
            }
        }
    }

    /// False if the hook is done.
    fn advance(&mut self, hook: &mut Hook) -> bool {
        let left = &mut hook.left[hook.phase as usize];
        if *left > 0 {
            *left -= 1;
            return true;
        }
        let Some(instance) = self.instances.get_mut(&hook.name) else {
            return false;
        };
        hook.phase = match hook.phase {
            Phase::Coming => {
                if instance["status"] == "Running" {
                    // Its devices are gone from under it.
                    instance["status"] = "Error".into();
                }
                Phase::StopNs
            }
            Phase::StopNs => {
                instance["config"][POWER] = "STOPPED".into();
                Phase::Stop
            }
            Phase::Stop => return false,
        };
        true
    }

    fn is_locked(&self, name: &str) -> bool {
        let locks = |hook: &Hook| hook.name == name && hook.phase != Phase::Coming;
        self.hooks.iter().any(locks) || self.stuck.as_deref() == Some(name)
    }

    /// As Incus gives it: an instance with a stop lock is `Running`.
    fn status(&self, name: &str) -> Value {
        if self.is_locked(name) {
            return "Running".into();
        }
        self.instances[name]["status"].clone()
    }

    fn mac(&mut self) -> String {
        self.next += 1;
        format!("00:16:3e:00:00:{:02x}", self.next)
    }

    fn uuid(&mut self) -> String {
        self.next += 1;
        format!("00000000-0000-0000-0000-{:012}", self.next)
    }

    fn snapshot(&mut self, name: &str, snap: &str) {
        let instance = self.instances.get_mut(name).unwrap();
        let snapshots = instance["snapshots"].as_array_mut().unwrap();
        snapshots.push(snap.into());
        let kept = json!({"config": instance["config"], "devices": instance["devices"]});
        let uuid = instance["config"]["volatile.uuid"].as_str().unwrap();
        self.snapshots
            .insert((uuid.to_owned(), snap.to_owned()), kept);
    }

    /// The whole config becomes the snapshot's, marks and MACs included.
    fn restore(&mut self, name: &str, snap: &str) -> Result<(), String> {
        let instance = self.instances.get_mut(name).unwrap();
        let uuid = instance["config"]["volatile.uuid"].as_str().unwrap();
        let kept = self
            .snapshots
            .get(&(uuid.to_owned(), snap.to_owned()))
            .ok_or("Instance snapshot not found")?;
        instance["config"] = kept["config"].clone();
        Ok(())
    }

    fn reboot(&mut self) {
        self.held.clear();
        self.operations.clear();
        self.hooks.clear();
        self.unlocked.clear();
        let mut starts = Vec::new();
        for (name, instance) in &mut self.instances {
            instance["status"] = "Stopped".into();
            let config = &instance["config"];
            let was_running = config[POWER] == "RUNNING";
            let start = match config["boot.autostart"].as_str() {
                None | Some("last-state") => was_running,
                Some(autostart) => autostart == "true",
            };
            if start {
                starts.push(name.clone());
            }
        }
        for name in starts {
            // One that can't start stays stopped.
            let _ = self.set_state(&name, "start");
        }
    }

    /// The instance with what its profile adds.
    fn record(&self, name: &str) -> Value {
        let mut record = self.instances[name].clone();
        record["status"] = self.status(name);
        record["project"] = split(name).0.into();
        let mut config = json!({"environment.SHARED": PROFILE_SECRET});
        if let Some(profile) = self.profiles.get(split(name).0) {
            merge(&mut config, &profile["config"]);
        }
        merge(&mut config, &record["config"]);
        record["expanded_config"] = config;
        let mut devices = json!({
            "eth0": {"type": "nic", "name": "eth0", "network": "incusbr0"},
            "root": {"type": "disk", "path": "/", "pool": "default"},
        });
        merge(&mut devices, &record["devices"]);
        record["expanded_devices"] = devices;
        record
    }

    /// The config of the image at `digest`, from the cache if one with the
    /// same layers is there.
    fn pull(&mut self, server: &str, repo: &str, digest: &str) -> Value {
        let new = || (digest.to_owned(), image_config(digest));
        let (fingerprint, config) = self.known.get(digest).cloned().unwrap_or_else(new);
        let cached = self.images.iter().find(|i| i["fingerprint"] == fingerprint);
        if let Some(cached) = cached {
            let id = cached["properties"]["id"].as_str().unwrap();
            return image_config(id.split_once('@').unwrap().1);
        }
        self.images.push(json!({
            "cached": true, "fingerprint": fingerprint,
            "properties": {"id": format!("{repo}@{digest}"), "type": "oci"},
            "update_source": {"protocol": "oci", "server": server},
        }));
        config
    }

    fn free(&self, name: &str) -> Result<(), String> {
        if self.instances.contains_key(name) {
            return Err(format!("Instance {name:?} already exists"));
        }
        Ok(())
    }

    /// Why these devices can't be on `name`: another instance has one of them,
    /// even if it is stopped.
    fn taken_by_another(&self, name: &str, devices: &Value) -> Option<String> {
        let blocks: Vec<&Value> = (self.volumes.iter())
            .map(|(_, volume)| volume)
            .filter(|v| v["content_type"] == "block" && v["config"]["security.shared"] != "true")
            .map(|volume| &volume["name"])
            .collect();
        let sources = |devices: &Value| -> Vec<Value> {
            let own = devices.as_object().into_iter().flatten();
            own.map(|(_, device)| device["source"].clone())
                .filter(|source| blocks.contains(&source))
                .collect()
        };
        let ours = (fixed(devices), sources(devices));
        for (_, other) in self.instances.iter().filter(|(other, _)| *other != name) {
            let theirs = fixed(&other["devices"]);
            if let Some((what, value)) = ours.0.iter().find(|one| theirs.contains(one)) {
                let kind = if *what == "IP" {
                    "IP address"
                } else {
                    "MAC address"
                };
                return Some(format!(
                    "Invalid devices: Device validation failed for \"eth0\": {kind} {value:?} \
                     already defined on another NIC"
                ));
            }
            let theirs = sources(&other["devices"]);
            if ours.1.iter().any(|source| theirs.contains(source)) {
                let text = "Cannot add un-shared custom storage block volume to more than one \
                            instance";
                return Some(text.into());
            }
        }
        None
    }

    fn create(&mut self, name: &str, body: Value) -> Result<(), String> {
        self.free(name)?;
        if let Some(text) = self.taken_by_another(name, &body["devices"]) {
            return Err(text);
        }
        let source = &body["source"];
        if source["protocol"] != "oci" {
            return self.create_system(name, &body);
        }
        let (image, digest) = source["alias"].as_str().unwrap().split_once('@').unwrap();
        let repo = image.split_once(':').unwrap().0;
        let mut config = self.pull(source["server"].as_str().unwrap(), repo, digest);
        merge(&mut config, &body["config"]);
        config["image.type"] = "oci".into();
        config["volatile.eth0.hwaddr"] = self.mac().into();
        config["volatile.uuid"] = self.uuid().into();
        let instance = json!({
            "name": split(name).1, "description": body["description"], "type": "container",
            "status": "Stopped", "ephemeral": false, "profiles": body["profiles"],
            "config": config, "devices": body["devices"], "snapshots": [],
        });
        self.instances.insert(name.to_owned(), instance);
        Ok(())
    }

    /// From an image of the image server, or of the host.
    fn create_system(&mut self, name: &str, body: &Value) -> Result<(), String> {
        let source = &body["source"];
        let image = [&source["alias"], &source["fingerprint"]];
        let image = image.into_iter().find_map(Value::as_str).unwrap();
        let mut config = json!({
            "image.os": "Debian", "image.serial": image, "volatile.base_image": image,
            "volatile.uuid": self.uuid(), "volatile.eth0.hwaddr": self.mac(),
        });
        merge(&mut config, &body["config"]);
        let instance = json!({
            "name": split(name).1, "description": body["description"], "type": body["type"],
            "status": "Stopped", "architecture": "aarch64", "ephemeral": false,
            "profiles": body["profiles"], "config": config, "devices": body["devices"],
            "snapshots": [],
        });
        self.instances.insert(name.to_owned(), instance);
        // There is no write after this one that ends the create.
        if let Some(fault) = self.fault_after_create.take() {
            self.fault = Some(fault);
        }
        Ok(())
    }

    /// As `createFromCopy` of 7.0.2 does it: every device and every key of
    /// `from` that the request lacks, but of the `volatile` ones only the image
    /// it was made from.
    fn copy(&mut self, from: &str, name: &str, body: Value) -> Result<(), String> {
        self.free(name)?;
        let source = self.instances[from].clone();
        let mut config = source["config"].clone();
        config.as_object_mut().unwrap().retain(|key, _| {
            !key.starts_with("volatile.")
                || ["volatile.base_image", "volatile.last_state.idmap"].contains(&key.as_str())
        });
        merge(&mut config, &body["config"]);
        config["volatile.uuid"] = self.uuid().into();
        let mut devices = source["devices"].clone();
        merge(&mut devices, &body["devices"]);
        let only = body["source"]["instance_only"] == true;
        let instance = json!({
            "name": split(name).1, "description": body["description"].as_str().unwrap_or(""),
            "type": source["type"], "status": "Stopped", "ephemeral": false,
            "profiles": source["profiles"], "config": config, "devices": devices,
            "snapshots": if only { json!([]) } else { source["snapshots"].clone() },
        });
        self.instances.insert(name.to_owned(), instance);
        Ok(())
    }

    fn put(&mut self, name: &str, body: Value) -> Result<(), String> {
        let instance = self.instances.get_mut(name).unwrap();
        for part in ["config", "description", "devices", "ephemeral", "profiles"] {
            instance[part] = body[part].clone();
        }
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        if self.status(from) != "Stopped" {
            return Err("Renaming of running instance not allowed".into());
        }
        self.free(to)?;
        let mut instance = self.instances.remove(from).unwrap();
        instance["name"] = split(to).1.into();
        if self.is_in_unlocked_cleanup(from) {
            // Its cleanup goes on at paths that are no longer its own.
            instance["status"] = "Error".into();
        }
        self.instances.insert(to.to_owned(), instance);
        Ok(())
    }

    fn set_state(&mut self, name: &str, action: &str) -> Result<(), String> {
        let status = self.status(name);
        let (running, frozen) = (status == "Running", status == "Frozen");
        if action == "freeze" || action == "unfreeze" {
            let (to, why) = match (action, running, frozen) {
                ("freeze", true, _) => ("Frozen", ""),
                ("freeze", _, true) => ("", "The container is already frozen"),
                ("freeze", ..) => ("", "The instance isn't running"),
                (_, _, true) => ("Running", ""),
                (_, true, _) => ("", "The container is already running"),
                _ => ("", "The container isn't running"),
            };
            if !why.is_empty() {
                return Err(why.into());
            }
            self.instances.get_mut(name).unwrap()["status"] = to.into();
            return Ok(());
        }
        // To Incus a frozen one runs.
        let running = running || frozen;
        if action == "restart" {
            self.set_state(name, "stop")?;
            return self.set_state(name, "start");
        }
        if action == "stop" {
            if !running {
                return Err("The instance is already stopped".into());
            }
            self.stuck.take_if(|stuck| stuck == name);
            // It waits for hooks that are under way.
            while self.is_locked(name) {
                self.advance_hooks();
            }
            let instance = self.instances.get_mut(name).unwrap();
            instance["status"] = "Stopped".into();
            instance["config"][POWER] = "STOPPED".into();
            return Ok(());
        }
        assert_eq!(action, "start");
        if running {
            return Err("The instance is already running".into());
        }
        if self.is_in_unlocked_cleanup(name) {
            // Its devices go while it starts.
            self.instances.get_mut(name).unwrap()["status"] = "Error".into();
            return Err("started during its cleanup".into());
        }
        let digest = self.instances[name]["config"]["user.incusui.digest"].as_str();
        if digest.is_some() && digest == self.never_starts.as_deref() {
            self.fail_start(name);
            return Err("no such runtime".into());
        }
        let macs = hwaddrs(&self.instances[name]);
        for (other, instance) in self.instances.iter().filter(|(other, _)| *other != name) {
            if let Some(mac) = hwaddrs(instance).iter().find(|mac| macs.contains(mac)) {
                return Err(format!(
                    "Failed start validation for device \"eth0\": MAC address {mac:?} already defined on another NIC"
                ));
            }
            let taken = instance["status"] == "Running"
                && listens(instance)
                    .iter()
                    .any(|l| listens(&self.instances[name]).contains(l));
            if taken {
                return Err(format!(
                    "Error occurred when starting proxy device: {other}: bind: address already in use"
                ));
            }
        }
        let mac = macs.is_empty().then(|| self.mac());
        let exits = self.exits.clone();
        let instance = self.instances.get_mut(name).unwrap();
        if let Some(mac) = mac {
            instance["config"]["volatile.eth0.hwaddr"] = mac.into();
        }
        let image = ["user.incusui.digest", "image.serial"].map(|key| &instance["config"][key]);
        let exits = exits.is_some_and(|d| image.iter().any(|image| **image == *d));
        instance["status"] = "Running".into();
        instance["config"][POWER] = "RUNNING".into();
        if exits {
            self.crash(name);
        }
        Ok(())
    }
}
