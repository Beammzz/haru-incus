//! A hub with one host whose fake Incus runs `web`, an OCI container with a
//! newer image in its fake registry.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{Value, json};
use server::oci::steps::Target;
use server::projects::Project;

use super::incus::{Env, FakeIncus, HookTiming, env, env_without_cache};
use super::registry::FakeRegistry;

pub const OLD: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
pub const NEW: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const OLDEST: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
pub const BACK: &str = "; the previous version is back";

pub struct Test {
    pub env: Env,
    pub incus: FakeIncus,
    pub registry: FakeRegistry,
}

/// `web` runs [`OLD`], and the registry has its tag at [`NEW`].
pub async fn setup() -> Test {
    let incus = FakeIncus::default();
    incus.add_oci("web", OLD);
    let env = env(incus.handler()).await;
    with_registry(env, incus).await
}

/// [`setup`] with [`env_without_cache`].
pub async fn setup_without_cache() -> Test {
    let incus = FakeIncus::default();
    incus.add_oci("web", OLD);
    let env = env_without_cache(incus.handler()).await;
    with_registry(env, incus).await
}

async fn with_registry(mut env: Env, incus: FakeIncus) -> Test {
    env.hub.state.swap_settle = Duration::from_millis(10);
    env.hub.state.hook_wait = Duration::from_millis(300);
    let registry = FakeRegistry::new().await;
    registry.set("library/nginx", "alpine", NEW);
    registry.use_for(&env.hub, "docker.io").await;
    Test {
        env,
        incus,
        registry,
    }
}

/// Hooks that come at each of the first requests after a crash, and are quick
/// or slow. Waiting for them doesn't give up.
pub fn hook_timings(t: &mut Test) -> Vec<HookTiming> {
    t.env.hub.state.hook_wait = Duration::from_secs(60);
    let phases = [[0, 0], [1, 3], [4, 1]];
    let timings = (0..9).flat_map(|coming| phases.map(|[ns, stop]| [coming, ns, stop]));
    timings.collect()
}

/// The hooks of a failed start clean up for a while after it, without a lock,
/// but not for as long as the hub lets it settle.
pub fn settle_after_early_hooks(t: &mut Test) {
    t.incus.set_early_hooks(Duration::from_millis(300));
    t.env.hub.state.swap_settle = Duration::from_millis(500);
}

impl Test {
    pub fn url(&self, name: &str, what: &str) -> String {
        format!(
            "/api/v1/hosts/{}/instances/{name}/oci/{what}",
            self.env.host
        )
    }

    pub async fn check(&self, name: &str) -> (StatusCode, Value) {
        self.env.hub.get(&self.url(name, "update-check")).await
    }

    pub async fn post_update(&self, name: &str) -> (StatusCode, Value) {
        self.post(name, "update").await
    }

    pub async fn post(&self, name: &str, what: &str) -> (StatusCode, Value) {
        self.env.hub.post(&self.url(name, what), json!({})).await
    }

    pub async fn start_update(&self, name: &str) -> String {
        self.start(name, "update").await
    }

    /// Start an `update` or `rollback`, and give the job's id.
    pub async fn start(&self, name: &str, what: &str) -> String {
        let (status, reply) = self.post(name, what).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
        reply["job_id"].as_str().unwrap().to_owned()
    }

    /// Update `web`, and give the finished job.
    pub async fn update(&mut self) -> Value {
        let id = self.start_update("web").await;
        let job = self.finished(&id).await;
        assert_eq!(job["kind"], "instance.update");
        job
    }

    /// Wait for the job, connecting the agent again whenever its link is lost.
    pub async fn finished(&mut self, id: &str) -> Value {
        self.finished_with(id, |_| {}).await
    }

    /// [`Test::finished`], doing something on the host while the link is lost.
    pub async fn finished_with(&mut self, id: &str, mut offline: impl FnMut(&FakeIncus)) -> Value {
        for _ in 0..2000 {
            if self.env.is_offline() {
                offline(&self.incus);
                self.env.reconnect(self.incus.handler()).await;
            }
            let (_, job) = self.env.hub.get(&format!("/api/v1/jobs/{id}")).await;
            if job["state"] != "running" {
                self.incus.end_hooks();
                return job;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the job never finished");
    }

    /// Update `web` and expect it to work.
    pub async fn updated(&mut self) {
        let job = self.update().await;
        assert_eq!(job["state"], "success", "{job}");
    }

    /// Update `web`, expect it to fail and nothing to have changed, and give
    /// the message.
    pub async fn refused(&mut self) -> String {
        let before = self.incus.instances();
        let job = self.update().await;
        assert_eq!(job["state"], "failure", "{job}");
        assert_eq!(self.incus.instances(), before);
        job["message"].as_str().unwrap().to_owned()
    }

    pub fn target(&self) -> Target {
        self.target_in(Project::default())
    }

    pub fn target_in(&self, project: Project) -> Target {
        Target::new(self.env.hub.state.clone(), self.env.host.clone(), project)
    }

    /// The writes sent, as `METHOD path[ detail]`.
    pub fn writes(&self) -> Vec<String> {
        let calls = self.env.fake.calls().into_iter();
        calls
            .filter(|c| c.method != "GET")
            .map(|c| {
                let detail = match c.method.as_str() {
                    "PUT" if !c.path.starts_with("/1.0/projects/") => {
                        let what = match c.body["restore"].is_null() {
                            true => "update",
                            false => "restore",
                        };
                        format!(" {}", c.body["action"].as_str().unwrap_or(what))
                    }
                    "POST" => format!(" {}", c.body["name"].as_str().unwrap()),
                    _ => String::new(),
                };
                format!("{} {}{detail}", c.method, c.path)
            })
            .collect()
    }

    pub fn create_config(&self) -> Value {
        let calls = self.env.fake.calls();
        let create = calls
            .iter()
            .find(|c| c.method == "POST" && c.path == "/1.0/instances");
        create.unwrap().body["config"].clone()
    }
}

pub fn mac(instance: &Value) -> &Value {
    &instance["config"]["volatile.eth0.hwaddr"]
}

/// The instances that `keep`.
pub fn names(incus: &FakeIncus, keep: impl Fn(&Value) -> bool) -> Vec<String> {
    let instances = incus.instances().into_iter();
    instances.filter(|(_, i)| keep(i)).map(|(n, _)| n).collect()
}

pub fn running(incus: &FakeIncus) -> Vec<String> {
    names(incus, |i| i["status"] == "Running")
}

/// A host with a kept `web-old`, so that the swap deletes it.
pub fn with_a_kept_one(incus: &FakeIncus) -> BTreeMap<String, Value> {
    incus.add_oci("web-old", OLDEST);
    incus.edit("web-old", |old| {
        old["status"] = "Stopped".into();
        let config = old["config"].as_object_mut().unwrap();
        config.remove("volatile.eth0.hwaddr");
        config.insert("boot.autostart".into(), "false".into());
        config.insert("user.incusui.autostart".into(), "true".into());
        config.insert("user.incusui.previous_of".into(), "web".into());
        config.insert("user.incusui.running".into(), "true".into());
    });
    incus.instances()
}

pub const EXCLUSIVE: &str = "user.incusui.exclusive";

/// Give the card of `name` the fixed address `192.0.2.<last>`, and the MAC that
/// goes with it.
pub fn fix_address(incus: &FakeIncus, name: &str, last: u8) {
    incus.edit(name, |instance| {
        instance["devices"]["eth0"] = json!({
            "type": "nic", "name": "eth0", "network": "incusbr0", "ipv6.address": "none",
            "ipv4.address": format!("192.0.2.{last}"),
            "hwaddr": format!("00:16:3e:ff:00:{last:02x}"),
        });
    });
}

/// `name` has that address, and nothing is put aside for it.
pub fn assert_address(incus: &FakeIncus, name: &str, last: u8, what: &str) {
    let instance = incus.instance(name);
    let card = &instance["devices"]["eth0"];
    assert_eq!(card["ipv4.address"], format!("192.0.2.{last}"), "{what}");
    assert_eq!(
        card["hwaddr"],
        format!("00:16:3e:ff:00:{last:02x}"),
        "{what}"
    );
    assert_eq!(instance["config"].get(EXCLUSIVE), None, "{what}");
}

/// `name` has its card without an address, and that one put aside.
pub fn assert_put_aside(incus: &FakeIncus, name: &str, last: u8, what: &str) {
    let instance = incus.instance(name);
    let bare = json!({
        "type": "nic", "name": "eth0", "network": "incusbr0", "ipv6.address": "none",
    });
    assert_eq!(instance["devices"]["eth0"], bare, "{what}");
    let saved = instance["config"][EXCLUSIVE].as_str().unwrap_or_default();
    let saved: Value = serde_json::from_str(saved).unwrap_or_default();
    let address = format!("192.0.2.{last}");
    assert_eq!(saved["eth0"]["ipv4.address"], address, "{what}");
}
