//! The profiles of a host, against a scripted Incus.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use futures_util::StreamExt;
use serde_json::{Value, json};
use server::app::router;
use server::clock::Clock;
use server::instances::edit::draft::Draft;
use server::instances::edit::{api, yaml};
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

mod common;

use common::hub::{Auth, Ws, serve, try_connect_to};
use common::incus::{Call, Env, LINK_LOST, env, incus, sync};

const ALL: &str = "/1.0/profiles?recursion=1&all-projects=true";
const INSTANCES: &str = "/1.0/instances?recursion=1&all-projects=true";
const ETAG: &str = "\"p1\"";
const CHANGED: &str = "it was changed meanwhile; read it again";
/// Longer than a session stays fresh.
const STALE: Duration = Duration::from_secs(11 * 60);

fn default_profile() -> Value {
    json!({
        "name": "default", "project": "default", "description": "Default Incus profile",
        "config": {},
        "devices": {
            "root": {"type": "disk", "path": "/", "pool": "default"},
            "eth0": {"type": "nic", "network": "incusbr0"},
        },
        "used_by": [
            "/1.0/instances/web?project=media",
            "/1.0/instances/web",
        ],
    })
}

fn web_profile() -> Value {
    json!({
        "name": "web", "project": "media", "description": "web servers",
        "config": {
            "limits.memory": "1GiB",
            "environment.TOKEN": "s3cret-token",
            "user.incusui.image": "docker.io/library/nginx:alpine",
            "volatile.uuid": "u1",
        },
        "devices": {"data": {"type": "disk", "source": "/srv/media", "path": "/media"}},
        "used_by": [],
    })
}

/// One that the hub wouldn't make.
fn spaced_profile() -> Value {
    json!({
        "name": "my profile", "project": "default", "description": "",
        "config": {}, "devices": {}, "used_by": [],
    })
}

/// An Incus with those profiles. With `etag` off it is an agent that gives no
/// version.
async fn setup(etag: bool) -> Env {
    env(incus(move |call| {
        let record = match call.path.as_str() {
            ALL => return sync(json!([web_profile(), spaced_profile(), default_profile()])),
            "/1.0/resources" => {
                let card = json!({"pci_address": "0000:01:00.0", "product": "A card"});
                return sync(json!({"gpu": {"cards": [card]}}));
            }
            "/1.0/profiles/default" => default_profile(),
            "/1.0/profiles/web?project=media" => web_profile(),
            "/1.0/profiles/my%20profile" => spaced_profile(),
            _ => {
                let error = json!({"type": "error", "error": "Profile not found"});
                return (404, error);
            }
        };
        let (status, mut body) = sync(record);
        if etag {
            body["etag"] = json!("\"p1\"");
        }
        (status, body)
    }))
    .await
}

fn url(env: &Env, rest: &str) -> String {
    format!("/api/v1/hosts/{}/profiles{rest}", env.host)
}

fn asked(env: &Env) -> Vec<String> {
    let calls = env.fake.calls().into_iter();
    calls
        .map(|call| call.path)
        .filter(|path| path.starts_with("/1.0/profiles"))
        .collect()
}

#[tokio::test]
async fn lists_every_project() {
    let env = setup(true).await;
    let (status, body) = env.hub.get(&url(&env, "")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(asked(&env), [ALL]);
    assert_eq!(
        body,
        json!([
            {
                "name": "default", "project": "default", "description": "Default Incus profile",
                "devices": ["eth0", "root"],
                "used_by": [
                    {"project": "default", "name": "web"},
                    {"project": "media", "name": "web"},
                ],
            },
            {
                "name": "my profile", "project": "default", "description": "",
                "devices": [], "used_by": [],
            },
            {
                "name": "web", "project": "media", "description": "web servers",
                "devices": ["data"], "used_by": [],
            },
        ])
    );
}

#[tokio::test]
async fn used_by_names_projects() {
    let env = setup(true).await;
    let (status, body) = env.hub.get(&url(&env, "/default")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["used_by"],
        json!([
            {"project": "default", "name": "web"},
            {"project": "media", "name": "web"},
        ])
    );
}

#[tokio::test]
async fn a_name_with_a_space_opens() {
    let env = setup(true).await;
    let (status, body) = env.hub.get(&url(&env, "/my%20profile")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(asked(&env), ["/1.0/profiles/my%20profile"]);
    assert_eq!(body["editable"]["kind"], "profile");
}

#[tokio::test]
async fn detail_has_the_version() {
    let env = setup(true).await;
    let request = Request::get(url(&env, "/web?project=media"))
        .header(header::AUTHORIZATION, format!("Bearer {}", env.hub.session))
        .body(Body::empty())
        .unwrap();
    let response = router(env.hub.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");

    let (status, body) = env.hub.get(&url(&env, "/web?project=media")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "editable": {
                "version": api::version(&web_profile()),
                "kind": "profile",
                "running": false,
                "description": "web servers",
                "ephemeral": false,
                "profiles": [],
                "config": [
                    {"key": "environment.TOKEN", "value": "s3cret-token"},
                    {"key": "limits.memory", "value": "1GiB"},
                ],
                "devices": [{"name": "data", "props": [
                    {"key": "path", "value": "/media"},
                    {"key": "source", "value": "/srv/media"},
                    {"key": "type", "value": "disk"},
                ]}],
                "inherited": [],
                "gpus": [{"pci": "0000:01:00.0", "name": "A card"}],
            },
            "used_by": [],
        })
    );
}

#[tokio::test]
async fn an_agent_without_etag() {
    let env = setup(false).await;
    let (status, body) = env.hub.get(&url(&env, "/default")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "agent_too_old", "{body}");
}

#[tokio::test]
async fn a_profile_that_is_not_there() {
    let env = setup(true).await;
    let (status, body) = env.hub.get(&url(&env, "/gone")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["message"], "no such profile", "{body}");
}

#[tokio::test]
async fn names_that_change_the_path_are_refused() {
    let env = setup(true).await;
    for name in ["%2E", "%2E%2E", "a%2Fb", "a%0Ab"] {
        let (status, body) = env.hub.get(&url(&env, &format!("/{name}"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
    }
    assert!(asked(&env).is_empty());
}

/// The next event, of those that `of` types.
async fn next_of(ws: &mut Ws, of: &[&str]) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Message::Text(text) = ws.next().await.expect("socket ended").unwrap() else {
                continue;
            };
            let event: Value = serde_json::from_str(&text).unwrap();
            if of.iter().any(|kind| event["type"] == *kind) {
                return event;
            }
        }
    })
    .await
    .expect("no event within 5 s")
}

/// A lifecycle event, as the agent forwards it.
fn happened(env: &Env, action: &str, source: &str) {
    let data = json!({"type": "lifecycle", "metadata": {"action": action, "source": source}});
    env.fake.events.send(data).unwrap();
}

#[tokio::test]
async fn profile_events() {
    let env = setup(true).await;
    let addr = serve(&env.hub).await;
    let now = server::auth::session::unix(env.hub.clock.now());
    let (_, key) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "all".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                hosts: ReadLevel::Read,
                instances: Level::Write,
                settings: ReadLevel::Read,
                logs: ReadLevel::Read,
                system_logs: ReadLevel::Read,
                snippets: Level::Write,
                updates: Level::Write,
                delete: true,
                shell: true,
            },
            host_shell_until: None,
            expires_at: now + 86_400,
        },
        now,
    )
    .await
    .unwrap();

    for path in [url(&env, ""), url(&env, "/default")] {
        let (status, body) = env.hub.api(Method::GET, &path, Some(&key)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_eq!(body["error"]["code"], "key_forbidden", "{path}: {body}");
    }
    assert!(asked(&env).is_empty());

    let events = "/api/v1/events";
    let mut person = try_connect_to(addr, events, Auth::Bearer(&env.hub.session))
        .await
        .unwrap();
    let mut keyed = try_connect_to(addr, events, Auth::Bearer(&key))
        .await
        .unwrap();
    happened(&env, "profile-updated", "/1.0/profiles/default");
    // What the key may hear, after it.
    happened(&env, "instance-started", "/1.0/instances/web");

    let kinds = ["profiles.changed", "instance.changed"];
    assert_eq!(
        next_of(&mut person, &kinds).await,
        json!({"type": "profiles.changed", "host_id": env.host})
    );
    assert_eq!(
        next_of(&mut keyed, &kinds).await["type"],
        "instance.changed"
    );
}

// Editing.

/// The profiles and instances of a host that can be written to.
#[derive(Clone)]
struct World {
    profiles: Vec<Value>,
    instances: Vec<Value>,
    etag: bool,
    /// How a `PUT` goes: its status and, for an error, Incus's text.
    put: (u16, &'static str),
    /// Once set, a `PUT` without the host's turn is refused.
    turn: Arc<OnceLock<Arc<Mutex<()>>>>,
}

fn made(project: &str, name: &str, config: Value, devices: Value) -> Value {
    json!({
        "name": name, "project": project, "description": "",
        "config": config, "devices": devices,
    })
}

fn instance(project: &str, name: &str, profiles: &[&str]) -> Value {
    json!({
        "name": name, "project": project, "profiles": profiles,
        "config": {}, "devices": {},
    })
}

fn card(network: &str) -> Value {
    json!({"type": "nic", "network": network})
}

fn folder() -> Value {
    json!({"type": "disk", "source": "/srv/media", "path": "/media"})
}

/// `base` is what `web` and, in another project, `db` have; `open` reaches the
/// host and nothing has it.
fn world() -> World {
    let base = made(
        "default",
        "base",
        json!({
            "boot.autostart": "true",
            "environment.TOKEN": "s3cret-token",
            "user.incusui.note": "kept",
            "volatile.note": "kept",
        }),
        json!({"eth0": card("incusbr0")}),
    );
    let open = made(
        "default",
        "open",
        json!({"environment.OTHER": "0th3r-s3cret", "security.privileged": "true"}),
        json!({"srv": folder(), "eth1": card("uplink")}),
    );
    World {
        profiles: vec![base, open],
        instances: vec![
            instance("default", "web", &["base"]),
            instance("media", "db", &["base"]),
        ],
        etag: true,
        put: (200, ""),
        turn: Arc::default(),
    }
}

impl World {
    fn profile(&mut self, name: &str) -> &mut Value {
        let mut all = self.profiles.iter_mut();
        all.find(|profile| profile["name"] == name).unwrap()
    }

    fn instance(&mut self, name: &str) -> &mut Value {
        let mut all = self.instances.iter_mut();
        all.find(|instance| instance["name"] == name).unwrap()
    }

    /// The profile of that name that the project sees: its own, else
    /// `default`'s.
    fn seen(&self, project: &str, name: &str) -> Option<&Value> {
        let of = |project: &str| {
            let mut all = self.profiles.iter();
            all.find(|p| p["project"] == project && p["name"] == name)
        };
        of(project).or_else(|| of("default"))
    }

    /// With who has it, as Incus says.
    fn used(&self, profile: &Value) -> Value {
        let has = |instance: &&Value| {
            let project = instance["project"].as_str().unwrap();
            let mut names = instance["profiles"].as_array().unwrap().iter();
            names.any(|name| {
                let seen = self.seen(project, name.as_str().unwrap()).unwrap();
                seen["name"] == profile["name"] && seen["project"] == profile["project"]
            })
        };
        let urls: Vec<String> = self
            .instances
            .iter()
            .filter(has)
            .map(|instance| {
                let name = instance["name"].as_str().unwrap();
                match instance["project"].as_str().unwrap() {
                    "default" => format!("/1.0/instances/{name}"),
                    project => format!("/1.0/instances/{name}?project={project}"),
                }
            })
            .collect();
        let mut profile = profile.clone();
        profile["used_by"] = json!(urls);
        profile
    }

    /// The instance with what its profiles add, as Incus gives it. One that
    /// is `broken` is what Incus lists when it can't load it.
    fn expanded(&self, instance: &Value) -> Value {
        if instance["broken"] == true {
            return json!({
                "name": instance["name"], "project": instance["project"],
                "status": "Error", "type": "container",
            });
        }
        let project = instance["project"].as_str().unwrap();
        let mut full = instance.clone();
        for (key, own) in [
            ("expanded_config", "config"),
            ("expanded_devices", "devices"),
        ] {
            let mut all = serde_json::Map::new();
            for name in instance["profiles"].as_array().unwrap() {
                let given = self.seen(project, name.as_str().unwrap()).unwrap();
                all.extend(given[own].as_object().unwrap().clone());
            }
            all.extend(instance[own].as_object().unwrap().clone());
            full[key] = all.into();
        }
        full
    }

    /// What a `PUT` that goes through leaves.
    fn write(&mut self, kind: &str, name: &str, project: &str, body: &Value) {
        let of = |record: &&mut Value| record["name"] == name && record["project"] == project;
        let all = match kind {
            "profiles" => &mut self.profiles,
            _ => &mut self.instances,
        };
        let record = all.iter_mut().find(of).unwrap();
        for (key, value) in body.as_object().unwrap() {
            record[key] = value.clone();
        }
    }

    fn answer(&mut self, call: &Call) -> (u16, Value) {
        let error = |status: u16, text: &str| {
            let body = json!({"type": "error", "error": text, "error_code": status});
            (status, body)
        };
        let (path, query) = call.path.split_once('?').unwrap_or((&call.path, ""));
        let project = query.strip_prefix("project=").unwrap_or("default");
        if call.path == ALL {
            let all: Vec<Value> = self.profiles.iter().map(|p| self.used(p)).collect();
            return sync(json!(all));
        }
        if call.path == INSTANCES {
            let there = self.instances.iter().filter(|i| i["gone"] != true);
            let all: Vec<Value> = there.map(|i| self.expanded(i)).collect();
            return sync(json!(all));
        }
        let parts: Vec<&str> = path.split('/').skip(2).collect();
        match (call.method.as_str(), parts.as_slice()) {
            ("GET", ["profiles", name]) => {
                let Some(profile) = self.seen(project, &name.replace("%20", " ")) else {
                    return error(404, "Profile not found");
                };
                let (status, mut body) = sync(self.used(profile));
                if self.etag {
                    body["etag"] = json!(ETAG);
                }
                (status, body)
            }
            ("GET", ["instances", name]) => {
                let mut all = self.instances.iter();
                let found = all.find(|i| i["name"] == *name && i["project"] == project);
                let Some(instance) = found else {
                    return error(404, "Instance not found");
                };
                let (status, mut body) = sync(self.expanded(instance));
                body["etag"] = json!(ETAG);
                (status, body)
            }
            ("PUT", [kind @ ("profiles" | "instances"), name]) => {
                if self.turn.get().is_some_and(|turn| turn.try_lock().is_ok()) {
                    return error(400, "written without the host's turn");
                }
                let name = &name.replace("%20", " ");
                match self.put {
                    (200, _) => {
                        let seen = match *kind {
                            "profiles" => self.seen(project, name).unwrap()["project"].clone(),
                            _ => project.into(),
                        };
                        let seen = seen.as_str().unwrap().to_owned();
                        self.write(kind, name, &seen, &call.body);
                        sync(json!({}))
                    }
                    (status, text) => error(status, text),
                }
            }
            ("GET", ["networks", name]) => {
                let kind = match *name {
                    "incusbr0" | "br1" => "bridge",
                    "uplink" => "physical",
                    _ => return error(404, "Network not found"),
                };
                sync(json!({"name": name, "type": kind, "managed": true}))
            }
            ("GET", ["resources"]) => sync(json!({"gpu": {"cards": []}})),
            _ => error(404, "not found"),
        }
    }
}

async fn scripted(world: World) -> Env {
    let world = std::sync::Mutex::new(world);
    env(incus(move |call| world.lock().unwrap().answer(call))).await
}

/// `default/yaml?project=media` is `.../default/yaml?project=media`.
async fn version_of(env: &Env, profile: &str) -> String {
    let (name, query) = profile.split_once('?').unwrap_or((profile, ""));
    let path = url(env, &format!("/{name}/yaml?{query}"));
    let (_, document) = env.hub.get(&path).await;
    document["version"].as_str().unwrap_or("none").to_owned()
}

/// `.../profiles/{profile}/{rest}`, where the profile may name its project.
fn part(env: &Env, profile: &str, rest: &str) -> String {
    let (name, query) = profile.split_once('?').unwrap_or((profile, ""));
    url(env, &format!("/{name}/{rest}?{query}"))
}

async fn send(env: &Env, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    let session = Some(env.hub.session.as_str());
    env.hub
        .request(method, path, session, &[], Some(body))
        .await
}

/// `PATCH .../settings` with the current version.
async fn settings(env: &Env, profile: &str, mut body: Value) -> (StatusCode, Value) {
    if body.get("version").is_none() {
        body["version"] = version_of(env, profile).await.into();
    }
    env.hub.patch(&part(env, profile, "settings"), body).await
}

async fn put_device(env: &Env, profile: &str, device: &str, spec: Value) -> (StatusCode, Value) {
    let body = json!({"version": version_of(env, profile).await, "device": spec});
    let path = part(env, profile, &format!("devices/{device}"));
    send(env, Method::PUT, &path, body).await
}

async fn delete_device(env: &Env, profile: &str, device: &str) -> (StatusCode, Value) {
    let version = version_of(env, profile).await;
    let (name, _) = profile.split_once('?').unwrap_or((profile, ""));
    let path = url(env, &format!("/{name}/devices/{device}?version={version}"));
    env.hub.delete(&path).await
}

async fn put_yaml(env: &Env, profile: &str, text: &str) -> (StatusCode, Value) {
    let body = json!({"version": version_of(env, profile).await, "yaml": text});
    send(env, Method::PUT, &part(env, profile, "yaml"), body).await
}

/// What the hub shows of the profile as YAML, with `from` replaced.
fn yaml_with(world: &mut World, profile: &str, from: &str, to: &str) -> String {
    let draft = Draft::from_record(world.profile(profile));
    let text = yaml::to_yaml(&draft, yaml::PROFILE);
    assert!(text.contains(from), "{from:?} isn't in:\n{text}");
    text.replacen(from, to, 1)
}

fn writes(env: &Env) -> Vec<Call> {
    let calls = env.fake.calls().into_iter();
    calls.filter(|c| c.method != "GET").collect()
}

/// The job that a `202` started, once it has ended.
async fn job(env: &Env, (status, body): (StatusCode, Value)) -> Value {
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    env.finished(body["job_id"].as_str().unwrap()).await
}

/// The one write of a job that succeeds.
async fn written(env: &Env, reply: (StatusCode, Value)) -> Call {
    let job = job(env, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], "profile.update");
    let mut writes = writes(env);
    assert_eq!(writes.len(), 1, "{writes:?}");
    writes.remove(0)
}

fn refused((status, body): (StatusCode, Value), want: StatusCode, code: &str, message: &str) {
    assert_eq!(status, want, "{body}");
    assert_eq!(body["error"]["code"], code, "{body}");
    assert_eq!(body["error"]["message"], message, "{body}");
}

fn bad((status, body): (StatusCode, Value), message: &str) {
    refused(
        (status, body),
        StatusCode::BAD_REQUEST,
        "bad_request",
        message,
    );
}

fn needs_a_code((status, body): (StatusCode, Value), what: &str) {
    assert_eq!(status, StatusCode::FORBIDDEN, "{what}: {body}");
    assert_eq!(body["error"]["code"], "reauth_required", "{what}: {body}");
}

#[tokio::test]
async fn a_save_sends_config_devices_description_with_if_match() {
    let env = scripted(world()).await;
    let body = json!({
        "description": "new",
        "set": {"limits.cpu": "2", "limits.memory": "1GiB", "environment.NEW": "1"},
        "unset": ["boot.autostart"],
    });
    let reply = settings(&env, "base", body).await;
    let call = written(&env, reply).await;
    assert_eq!(call.method, "PUT");
    assert_eq!(call.path, "/1.0/profiles/base");
    assert_eq!(call.if_match, ETAG);
    assert_eq!(
        call.body,
        json!({
            "description": "new",
            "config": {
                "environment.NEW": "1",
                "environment.TOKEN": "s3cret-token",
                "limits.cpu": "2",
                "limits.memory": "1GiB",
                "user.incusui.note": "kept",
                "volatile.note": "kept",
            },
            "devices": {"eth0": card("incusbr0")},
        })
    );
}

#[tokio::test]
async fn a_device_is_set_and_removed() {
    let env = scripted(world()).await;
    let forward = json!({"kind": "port_forward", "protocol": "tcp",
                         "listen_address": "0.0.0.0", "listen_port": 8080, "connect_port": 80});
    let reply = put_device(&env, "base", "web", forward).await;
    let call = written(&env, reply).await;
    assert_eq!(call.body["devices"]["web"]["listen"], "tcp:0.0.0.0:8080");
    assert_eq!(call.body["devices"]["eth0"], card("incusbr0"));
    assert_eq!(call.if_match, ETAG);

    let env = scripted(world()).await;
    let reply = delete_device(&env, "base", "eth0").await;
    let call = written(&env, reply).await;
    assert_eq!(call.body["devices"], json!({}));

    let env = scripted(world()).await;
    let gone = delete_device(&env, "base", "root").await;
    bad(gone, "name: not a device of the profile");
    assert!(writes(&env).is_empty());
}

/// As in a container: a profile can serve one, and a VM takes no notice.
#[tokio::test]
async fn a_new_folder_is_shifted() {
    let env = scripted(world()).await;
    let folder = json!({"kind": "host_path", "source": "/srv/web", "path": "/web",
                        "readonly": false});
    let reply = put_device(&env, "base", "srv", folder.clone()).await;
    let call = written(&env, reply).await;
    assert_eq!(call.body["devices"]["srv"]["shift"], "true");

    // An edited one keeps what it has.
    let env = scripted(world()).await;
    let reply = put_device(&env, "open", "srv", folder).await;
    let call = written(&env, reply).await;
    assert_eq!(call.body["devices"]["srv"].get("shift"), None);
}

#[tokio::test]
async fn yaml_is_read_and_written() {
    let mut world = world();
    let text = yaml_with(
        &mut world,
        "base",
        "autostart: \"true\"",
        "autostart: \"false\"",
    );
    let env = scripted(world).await;
    let request = Request::get(part(&env, "base", "yaml"))
        .header(header::AUTHORIZATION, format!("Bearer {}", env.hub.session))
        .body(Body::empty())
        .unwrap();
    let response = router(env.hub.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let (_, read) = env.hub.get(&part(&env, "base", "yaml")).await;
    assert_eq!(
        read["yaml"],
        "description: \"\"\n\
         config:\n  \
         boot.autostart: \"true\"\n  \
         environment.TOKEN: s3cret-token\n\
         devices:\n  \
         eth0:\n    \
         network: incusbr0\n    \
         type: nic\n"
    );

    let reply = put_yaml(&env, "base", &text).await;
    let call = written(&env, reply).await;
    assert_eq!(
        call.body,
        json!({
            "description": "",
            "config": {
                "boot.autostart": "false",
                "environment.TOKEN": "s3cret-token",
                "user.incusui.note": "kept",
                "volatile.note": "kept",
            },
            "devices": {"eth0": card("incusbr0")},
        })
    );
}

#[tokio::test]
async fn only_description() {
    let mut world = world();
    let taken = "line 1: unknown key; only `description`, `config` and `devices` are taken";
    let ephemeral = yaml_with(
        &mut world,
        "base",
        "description",
        "ephemeral: false\ndescription",
    );
    let profiles = yaml_with(
        &mut world,
        "base",
        "description",
        "profiles: []\ndescription",
    );
    let env = scripted(world).await;
    for (body, why) in [
        (json!({"profiles": []}), "profiles: a profile has none"),
        (
            json!({"profiles": ["open"], "description": "new"}),
            "profiles: a profile has none",
        ),
        (
            json!({"set": {"raw.lxc": "x"}}),
            "raw.lxc: can't be changed here",
        ),
        (
            json!({"unset": ["volatile.note"]}),
            "volatile.note: can't be changed here",
        ),
        (
            json!({"set": {"limits.cpu": "1\nhunter2"}}),
            "limits.cpu: has control characters",
        ),
    ] {
        bad(settings(&env, "base", body).await, why);
    }
    bad(put_yaml(&env, "base", &ephemeral).await, taken);
    bad(put_yaml(&env, "base", &profiles).await, taken);
    bad(
        put_yaml(&env, "base", "description: \"\"\ndevices: {}\n").await,
        "`config` is missing; write `config: {}` to remove all",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_fresh_code() {
    let mut world = world();
    // The instance's own keeps it off `web`, but not off the profile.
    world.instance("web")["config"]["security.privileged"] = "false".into();
    let yaml_privileged = yaml_with(
        &mut world,
        "base",
        "config:\n",
        "config:\n  security.privileged: \"true\"\n",
    );
    let yaml_folder = yaml_with(
        &mut world,
        "base",
        "devices:\n",
        "devices:\n  srv: {type: disk, source: /srv, path: /srv}\n",
    );
    // Nothing has this one.
    world
        .profiles
        .push(made("default", "lonely", json!({}), json!({})));
    let env = scripted(world).await;
    env.hub.clock.advance(STALE);
    let privileged = json!({"set": {"security.privileged": "true"}});
    needs_a_code(
        settings(&env, "base", privileged.clone()).await,
        "privileged",
    );
    needs_a_code(settings(&env, "lonely", privileged).await, "unused");
    let host_path = json!({"kind": "host_path", "source": "/srv", "path": "/srv",
                           "readonly": true});
    needs_a_code(put_device(&env, "base", "srv", host_path).await, "a folder");
    needs_a_code(
        put_device(&env, "lonely", "gpu", json!({"kind": "gpu"})).await,
        "gpu",
    );
    needs_a_code(put_yaml(&env, "base", &yaml_privileged).await, "yaml");
    needs_a_code(put_yaml(&env, "base", &yaml_folder).await, "yaml folder");
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_fresh_session_may_open_the_host() {
    let env = scripted(world()).await;
    let body = json!({"set": {"security.privileged": "true"}});
    let reply = settings(&env, "base", body).await;
    let call = written(&env, reply).await;
    assert_eq!(call.body["config"]["security.privileged"], "true");
}

/// A world where `base`, which comes after `open` on `db`, keeps all of
/// `open`'s access away.
fn held_back() -> World {
    let mut world = world();
    let base = world.profile("base");
    base["config"]["security.privileged"] = "false".into();
    base["devices"]["srv"] = json!({"type": "none"});
    base["devices"]["eth1"] = card("br1");
    world.instance("db")["profiles"] = json!(["open", "base"]);
    world
}

#[tokio::test]
async fn a_removal_that_reveals_another_profiles_access_needs_a_code() {
    let mut world = held_back();
    let gone = yaml_with(&mut world, "base", "  security.privileged: \"false\"\n", "");
    let env = scripted(world).await;
    env.hub.clock.advance(STALE);
    let unset = json!({"unset": ["security.privileged"]});
    needs_a_code(settings(&env, "base", unset.clone()).await, "privileged");
    // Incus stores no empty value: `open`'s applies.
    let empty = json!({"set": {"security.privileged": ""}});
    needs_a_code(settings(&env, "base", empty).await, "an empty value");
    needs_a_code(delete_device(&env, "base", "srv").await, "a folder");
    // Only its network tells that `open`'s card is one of the host.
    needs_a_code(delete_device(&env, "base", "eth1").await, "a card");
    needs_a_code(put_yaml(&env, "base", &gone).await, "yaml");
    assert!(writes(&env).is_empty());

    let env = scripted(held_back()).await;
    let reply = settings(&env, "base", unset).await;
    written(&env, reply).await;
}

#[tokio::test]
async fn what_reaches_no_further_needs_no_code() {
    // Each instance's own keeps away what the removal would reveal.
    let mut world = held_back();
    world.instance("db")["config"]["security.privileged"] = "false".into();
    let env = scripted(world).await;
    env.hub.clock.advance(STALE);
    let reply = settings(&env, "base", json!({"unset": ["security.privileged"]})).await;
    written(&env, reply).await;

    // Taking away, and another setting of what already reaches the host.
    let env = scripted(self::world()).await;
    env.hub.clock.advance(STALE);
    let reply = delete_device(&env, "open", "srv").await;
    written(&env, reply).await;

    let env = scripted(self::world()).await;
    env.hub.clock.advance(STALE);
    let reply = settings(&env, "open", json!({"description": "new"})).await;
    written(&env, reply).await;
}

#[tokio::test]
async fn a_card_of_the_host_needs_a_fresh_code() {
    let env = scripted(world()).await;
    env.hub.clock.advance(STALE);
    let uplink = json!({"kind": "nic", "network": "uplink", "managed": true});
    needs_a_code(put_device(&env, "base", "eth1", uplink).await, "a card");
    let nowhere = json!({"kind": "nic", "network": "nowhere", "managed": true});
    let gone = put_device(&env, "base", "eth1", nowhere).await;
    refused(gone, StatusCode::NOT_FOUND, "not_found", "no such network");
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn partly_failed() {
    const WHY: &str = "The following instances failed to update (profile change still saved):\n \
                       - Project: media, Instance: db: Failed to start device \"eth0\"\n";
    let env = scripted(World {
        put: (500, WHY),
        ..world()
    })
    .await;
    let reply = settings(&env, "base", json!({"description": "new"})).await;
    let job = job(&env, reply).await;
    assert_eq!(job["state"], "failure", "{job}");
    assert_eq!(job["message"], WHY);
}

#[tokio::test]
async fn secrets_stay_out_of_errors() {
    let mut world = world();
    world.put = (
        500,
        "Invalid: s3cret-token, n3w-s3cret, 0wn-s3cret and 0th3r-s3cret",
    );
    world.instance("db")["config"]["environment.OWN"] = "0wn-s3cret".into();
    world.instance("web")["profiles"] = json!(["open", "base"]);
    let lines = yaml_with(
        &mut world,
        "base",
        "config:\n",
        "config:\n  environment.A: \"x\\nhunter2\"\n",
    );
    let env = scripted(world).await;
    // The old value goes, and is still in what Incus has.
    let body = json!({"set": {"environment.NEW": "n3w-s3cret"}, "unset": ["environment.TOKEN"]});
    let reply = settings(&env, "base", body).await;
    let job = job(&env, reply).await;
    assert_eq!(job["state"], "failure", "{job}");
    assert_eq!(job["message"], "Invalid: ***, ***, *** and ***");

    bad(
        put_yaml(&env, "base", &lines).await,
        "config: environment.A: has control characters",
    );
    let why = "body: not what this endpoint takes";
    let typed = json!({"version": "v", "set": "environment.TOKEN=hunter2"});
    bad(settings(&env, "base", typed).await, why);
    let typed = json!({"kind": "environment.TOKEN=hunter2"});
    bad(put_device(&env, "base", "eth1", typed).await, why);
    let body = json!({"version": "v", "yaml": ["hunter2"]});
    bad(
        send(&env, Method::PUT, &part(&env, "base", "yaml"), body).await,
        why,
    );
}

#[tokio::test]
async fn a_stale_version_is_refused() {
    let env = scripted(world()).await;
    let body = json!({"version": "old", "description": "new"});
    let stale = settings(&env, "base", body).await;
    refused(stale, StatusCode::CONFLICT, "conflict", CHANGED);
    assert!(writes(&env).is_empty());

    // Changed between the read and the write.
    let env = scripted(World {
        put: (412, "ETag doesn't match"),
        ..world()
    })
    .await;
    let reply = settings(&env, "base", json!({"description": "new"})).await;
    let job = job(&env, reply).await;
    assert_eq!(job["message"], CHANGED, "{job}");
}

#[tokio::test]
async fn what_cannot_be_edited() {
    let env = scripted(World {
        etag: false,
        ..world()
    })
    .await;
    let body = json!({"version": "v", "description": "new"});
    let why = "update incus-ui on this host first";
    let old = settings(&env, "base", body.clone()).await;
    refused(old, StatusCode::CONFLICT, "agent_too_old", why);
    let old = env.hub.get(&part(&env, "base", "yaml")).await;
    refused(old, StatusCode::CONFLICT, "agent_too_old", why);

    let env = scripted(world()).await;
    let gone = settings(&env, "gone", body.clone()).await;
    refused(gone, StatusCode::NOT_FOUND, "not_found", "no such profile");
    for name in ["%2E", "%2E%2E", "a%2Fb"] {
        let (status, reply) = settings(&env, name, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {reply}");
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_name_with_a_space_is_edited() {
    let mut world = world();
    world
        .profiles
        .push(made("default", "my profile", json!({}), json!({})));
    let env = scripted(world).await;
    let reply = settings(&env, "my%20profile", json!({"description": "new"})).await;
    let call = written(&env, reply).await;
    assert_eq!(call.path, "/1.0/profiles/my%20profile");
}

#[tokio::test]
async fn a_save_stays_in_its_project() {
    let mut world = world();
    world
        .profiles
        .push(made("media", "base", json!({}), json!({})));
    let env = scripted(world).await;
    let reply = settings(&env, "base?project=media", json!({"description": "new"})).await;
    let job = job(&env, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["target"], "base");
    assert_eq!(job["project"], "media");
    assert_eq!(writes(&env)[0].path, "/1.0/profiles/base?project=media");
}

/// One change of a host's profiles at a time, from what is read to the write.
#[tokio::test]
async fn a_save_takes_the_hosts_turn() {
    let env = scripted(world()).await;
    let body = json!({"version": version_of(&env, "base").await, "description": "new"});
    let turn = env.hub.state.locks.host_wide(&env.host);
    let held = turn.lock().await;
    let asked_before = env.fake.calls().len();
    let save = settings(&env, "base", body);
    let mut save = std::pin::pin!(save);
    let early = tokio::time::timeout(Duration::from_millis(200), &mut save).await;
    assert!(early.is_err(), "{early:?}");
    assert_eq!(env.fake.calls().len(), asked_before);
    drop(held);
    written(&env, save.await).await;
}

/// The app gives up on a request long before a restore or a move ends, so a
/// save doesn't wait that long for one.
#[tokio::test]
async fn a_save_gives_up_on_a_turn_that_is_held() {
    let mut env = scripted(p_and_q()).await;
    env.hub.state.turn_wait = Duration::from_millis(50);
    let profile = json!({"version": version_of(&env, "p").await, "description": "new"});
    let (_, read) = env.hub.get(&web(&env, "editable")).await;
    let instance = json!({"version": read["version"], "description": "new"});
    let turn = env.hub.state.locks.host_wide(&env.host);
    let held = turn.lock().await;
    let asked_before = env.fake.calls().len();
    for (path, body) in [
        (part(&env, "p", "settings"), profile),
        (web(&env, "settings"), instance),
    ] {
        let save = env.hub.patch(&path, body);
        let reply = tokio::time::timeout(Duration::from_secs(5), save).await;
        let why = "something else is being changed on this host; try again";
        let reply = reply.expect("still waiting");
        refused(reply, StatusCode::CONFLICT, "conflict", why);
    }
    assert_eq!(env.fake.calls().len(), asked_before);
    // The instance is free again, and nothing is written later.
    assert!(env.hub.state.locks.claim_rollback(&env.host, "web").is_ok());
    drop(held);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(writes(&env).is_empty());
}

/// Incus lists an instance that it can't load without its profiles, and one
/// deleted meanwhile is not listed: what either would get can't be told.
#[tokio::test]
async fn an_instance_that_cannot_be_read_refuses_the_save() {
    for mark in ["broken", "gone"] {
        let mut world = held_back();
        world.instance("db")[mark] = true.into();
        let env = scripted(world).await;
        let reply = settings(&env, "base", json!({"unset": ["security.privileged"]})).await;
        let why = "db in project media has the profile, but Incus doesn't show what it gets \
                   from it, so the change can't be checked";
        refused(reply, StatusCode::CONFLICT, "conflict", why);
        assert!(writes(&env).is_empty(), "{mark}");
    }
}

/// Incus saves the profile before it updates the instances.
#[tokio::test]
async fn a_write_without_an_answer_may_have_been_saved() {
    for status in [503, LINK_LOST] {
        let env = scripted(World {
            put: (status, "Incus is shutting down"),
            ..world()
        })
        .await;
        let reply = settings(&env, "base", json!({"description": "new"})).await;
        let job = job(&env, reply).await;
        assert_eq!(job["state"], "failure", "{job}");
        let message = job["message"].as_str().unwrap();
        assert!(
            message.ends_with(" (the profile may still have been saved)"),
            "{status}: {message}"
        );
    }
}

#[tokio::test]
async fn the_root_disk_is_changed_in_yaml() {
    let mut world = world();
    world.profile("base")["devices"]["root"] =
        json!({"type": "disk", "path": "/", "pool": "default"});
    let env = scripted(world).await;
    let disk = json!({"kind": "root_disk", "size_gib": 30});
    for device in ["root", "other"] {
        let reply = put_device(&env, "base", device, disk.clone()).await;
        bad(
            reply,
            "device: the root disk of a profile is changed in its YAML",
        );
    }
    assert!(writes(&env).is_empty());
}

/// A project with profiles of its own can have the same names as `default`:
/// its instances get its own.
#[tokio::test]
async fn a_reveal_among_profiles_of_the_same_names() {
    let mut world = world();
    let privileged = json!({"security.privileged": "true"});
    world.profiles = vec![
        made("default", "base", json!({}), json!({})),
        made("default", "open", json!({}), json!({})),
        made("media", "open", privileged, json!({})),
        made(
            "media",
            "base",
            json!({"security.privileged": "false"}),
            json!({}),
        ),
    ];
    world.instance("db")["profiles"] = json!(["open", "base"]);
    let env = scripted(world).await;
    env.hub.clock.advance(STALE);
    let unset = json!({"unset": ["security.privileged"]});
    needs_a_code(settings(&env, "base?project=media", unset).await, "media's");
    assert!(writes(&env).is_empty());
}

/// `q` makes privileged, and `p` holds that back for `web`, which has only `p`.
fn p_and_q() -> World {
    let privileged = |value: &str| json!({"security.privileged": value});
    World {
        profiles: vec![
            made("default", "p", privileged("false"), json!({})),
            made("default", "q", privileged("true"), json!({})),
        ],
        instances: vec![instance("default", "web", &["p"])],
        ..world()
    }
}

fn web(env: &Env, rest: &str) -> String {
    format!("/api/v1/hosts/{}/instances/web/{rest}", env.host)
}

/// One request takes the key from `p` while another gives `web` also `q`. Each
/// alone needs no code; whichever comes second does.
#[tokio::test]
async fn an_instance_save_and_a_profile_save_take_turns() {
    let world = p_and_q();
    let turn = world.turn.clone();
    let record = world.instances[0].clone();
    let env = scripted(world).await;
    turn.set(env.hub.state.locks.host_wide(&env.host)).unwrap();
    env.hub.clock.advance(STALE);
    // The cards are two more reads before the write, so that without turns
    // both saves would be checked against what there was.
    let without = "description: \"\"\nconfig: {}\ndevices:\n  \
                   eth0: {type: nic, network: incusbr0}\n  eth1: {type: nic, network: br1}\n";
    let unset = json!({"version": version_of(&env, "p").await, "yaml": without});
    let give = json!({"version": api::version(&record), "profiles": ["q", "p"]});
    let (to_profile, to_instance) = (part(&env, "p", "yaml"), web(&env, "settings"));
    let (profile, instance) = tokio::join!(
        send(&env, Method::PUT, &to_profile, unset),
        env.hub.patch(&to_instance, give),
    );
    let (accepted, asked) = match profile.0 {
        StatusCode::ACCEPTED => (profile, instance),
        _ => (instance, profile),
    };
    needs_a_code(asked, "the second");
    let job = job(&env, accepted).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(writes(&env).len(), 1);
}

/// Every save of an instance waits for the host's turn before it reads, and has
/// it until it has written.
#[tokio::test]
async fn an_instance_save_takes_the_hosts_turn() {
    let mut world = p_and_q();
    world.instances[0]["devices"] = json!({"odd": {"type": "none"}});
    let turn = world.turn.clone();
    let env = scripted(world).await;
    let locks = env.hub.state.locks.host_wide(&env.host);
    turn.set(locks.clone()).unwrap();
    let session = Some(env.hub.session.as_str());
    let yaml = format!(
        "description: new\nephemeral: false\nprofiles: [p]\n{}",
        "config: {}\ndevices: {}\n"
    );
    for (method, rest, body) in [
        (Method::PATCH, "settings", json!({"description": "new"})),
        (
            Method::PUT,
            "devices/eth1",
            json!({"device": {"kind": "removed"}}),
        ),
        (Method::DELETE, "devices/odd", json!({})),
        (Method::PUT, "yaml", json!({"yaml": yaml})),
    ] {
        let (_, read) = env.hub.get(&web(&env, "editable")).await;
        let mut body = body;
        body["version"] = read["version"].clone();
        let mut path = web(&env, rest);
        if method == Method::DELETE {
            path = format!("{path}?version={}", read["version"].as_str().unwrap());
        }
        let held = locks.lock().await;
        let asked_before = env.fake.calls().len();
        let save = env.hub.request(method, &path, session, &[], Some(body));
        let mut save = std::pin::pin!(save);
        let early = tokio::time::timeout(Duration::from_millis(200), &mut save).await;
        assert!(early.is_err(), "{rest}: {early:?}");
        assert_eq!(env.fake.calls().len(), asked_before, "{rest}");
        drop(held);
        let job = job(&env, save.await).await;
        assert_eq!(job["state"], "success", "{rest}: {job}");
    }
}
