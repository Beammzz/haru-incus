//! Changing an instance's settings, devices and YAML, against a scripted Incus.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use server::app::router;
use server::clock::Clock;
use server::instances::edit::draft::Draft;
use server::instances::edit::{api, yaml};
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};
use tower::ServiceExt;

mod common;

use common::incus::{Call, Env, env, incus, operation, sync};

const ETAG: &str = "\"v1\"";
const CHANGED: &str = "it was changed meanwhile; read it again";
/// Longer than a session stays fresh.
const STALE: Duration = Duration::from_secs(11 * 60);

#[derive(Clone)]
struct Script {
    /// The instance `web`, without what its profiles give.
    record: Value,
    etag: bool,
    /// How a `PUT` goes: its status and, for an error, Incus's text.
    put: (u16, &'static str),
    /// The operation of a `PUT` fails with this.
    operation: Option<&'static str>,
    /// The graphics cards; `None` and Incus can't tell.
    cards: Option<Value>,
}

impl Default for Script {
    fn default() -> Script {
        Script {
            record: web(),
            etag: true,
            put: (200, ""),
            operation: None,
            cards: Some(json!([])),
        }
    }
}

fn web() -> Value {
    json!({
        "name": "web", "type": "container", "status": "Running", "architecture": "aarch64",
        "description": "my site", "ephemeral": false, "stateful": false,
        "profiles": ["default"],
        "config": {
            "boot.autostart": "true",
            "environment.TOKEN": "s3cret-token",
            "image.os": "Debian",
            "user.incusui.image": "docker.io/library/nginx:alpine",
            "volatile.eth0.hwaddr": "00:16:3e:00:00:01",
            "volatile.uuid": "u1",
        },
        "devices": {
            "data": {"type": "disk", "pool": "default", "source": "data", "path": "/data"},
            // No form knows it.
            "odd": {"type": "usb", "vendorid": "1d6b"},
        },
    })
}

/// What the hub hands out for [`web`].
fn version() -> String {
    api::version(&web())
}

/// What the hub hands out for the instance that `env` has; "none" if it can't
/// be read.
async fn version_of(env: &Env) -> String {
    let (_, document) = env.hub.get(&url(env, "web/yaml")).await;
    document["version"].as_str().unwrap_or("none").to_owned()
}

/// [`web`] with a change.
fn web_with(change: impl FnOnce(&mut Value)) -> Script {
    let mut record = web();
    change(&mut record);
    Script {
        record,
        ..Script::default()
    }
}

fn folder(path: &str) -> Value {
    json!({"type": "disk", "source": "/srv/media", "path": path})
}

fn profile(name: &str) -> Option<Value> {
    let card = |network: &str| json!({"type": "nic", "network": network});
    let (config, devices) = match name {
        "default" => (
            json!({"environment.SHARED": "from-the-profile"}),
            json!({
                "eth0": card("incusbr0"),
                "root": {"type": "disk", "path": "/", "pool": "default"},
            }),
        ),
        "lan" => (
            json!({}),
            json!({"eth0": card("br1"), "media": folder("/media")}),
        ),
        "priv" => (json!({"security.privileged": "true"}), json!({})),
        "phys" => (json!({}), json!({"eth1": card("uplink")})),
        _ => return None,
    };
    Some(json!({"name": name, "config": config, "devices": devices}))
}

/// The record with what its profiles add, as Incus gives it.
fn expanded(record: &Value) -> Value {
    let mut full = record.clone();
    for (key, own) in [
        ("expanded_config", "config"),
        ("expanded_devices", "devices"),
    ] {
        let mut all = serde_json::Map::new();
        for name in record["profiles"].as_array().unwrap() {
            let given = profile(name.as_str().unwrap()).unwrap();
            all.extend(given[own].as_object().unwrap().clone());
        }
        all.extend(record[own].as_object().unwrap().clone());
        full[key] = all.into();
    }
    full
}

fn error(status: u16, text: &str) -> (u16, Value) {
    (
        status,
        json!({"type": "error", "error": text, "error_code": status}),
    )
}

fn answer(script: &Script, call: &Call) -> (u16, Value) {
    let path = call.path.split('?').next().unwrap();
    let parts: Vec<&str> = path.split('/').skip(2).collect();
    match (call.method.as_str(), parts.as_slice()) {
        ("GET", ["instances", "web"]) => {
            let (status, mut body) = sync(expanded(&script.record));
            if script.etag {
                body["etag"] = json!(ETAG);
            }
            (status, body)
        }
        ("PUT", ["instances", "web"]) => match (script.put, script.operation) {
            ((200, _), None) => sync(json!({})),
            ((200, _), Some(_)) => (
                202,
                json!({"type": "async", "operation": "/1.0/operations/op1"}),
            ),
            ((status, text), _) => error(status, text),
        },
        ("GET", ["operations", "op1", "wait"]) => operation(400, script.operation.unwrap()),
        ("GET", ["profiles", name]) => {
            profile(name).map_or_else(|| error(404, "Profile not found"), sync)
        }
        ("GET", ["networks", name]) => {
            let kind = match *name {
                "incusbr0" | "br1" => "bridge",
                "uplink" => "physical",
                "vf" => "sriov",
                _ => return error(404, "Network not found"),
            };
            sync(json!({"name": name, "type": kind, "managed": true}))
        }
        ("GET", ["resources"]) => match &script.cards {
            Some(cards) => sync(json!({"gpu": {"cards": cards}})),
            None => error(500, "resources are broken"),
        },
        _ => error(404, "Instance not found"),
    }
}

async fn setup(script: Script) -> Env {
    env(incus(move |call| answer(&script, call))).await
}

fn url(env: &Env, rest: &str) -> String {
    format!("/api/v1/hosts/{}/instances/{rest}", env.host)
}

async fn editable(env: &Env) -> (StatusCode, Value) {
    env.hub.get(&url(env, "web/editable")).await
}

/// `PATCH .../web/settings` with the current version.
async fn settings(env: &Env, mut body: Value) -> (StatusCode, Value) {
    if body.get("version").is_none() {
        body["version"] = version_of(env).await.into();
    }
    env.hub.patch(&url(env, "web/settings"), body).await
}

async fn put_device(env: &Env, device: &str, spec: Value) -> (StatusCode, Value) {
    let body = json!({"version": version_of(env).await, "device": spec});
    let path = url(env, &format!("web/devices/{device}"));
    env.hub
        .request(Method::PUT, &path, Some(&env.hub.session), &[], Some(body))
        .await
}

async fn delete_device(env: &Env, device: &str, version: &str) -> (StatusCode, Value) {
    let version = version.replace('"', "%22");
    let path = url(env, &format!("web/devices/{device}?version={version}"));
    env.hub.delete(&path).await
}

fn host_path(path: &str) -> Value {
    json!({"kind": "host_path", "source": "/srv/web", "path": path, "readonly": false})
}

fn nic(network: &str) -> Value {
    json!({"kind": "nic", "network": network, "managed": true})
}

/// What the hub shows of [`web`] as YAML.
fn web_yaml() -> String {
    yaml::to_yaml(&Draft::from_record(&web()), yaml::INSTANCE)
}

/// [`web_yaml`] with `from` replaced.
fn yaml_with(from: &str, to: &str) -> String {
    let text = web_yaml();
    assert!(text.contains(from), "{from:?} isn't in:\n{text}");
    text.replacen(from, to, 1)
}

/// `PUT .../web/yaml` with the current version.
async fn put_yaml(env: &Env, text: &str) -> (StatusCode, Value) {
    let body = json!({"version": version_of(env).await, "yaml": text});
    let path = url(env, "web/yaml");
    env.hub
        .request(Method::PUT, &path, Some(&env.hub.session), &[], Some(body))
        .await
}

/// The requests that change something.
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
    assert_eq!(job["kind"], "instance.config");
    assert_eq!(job["target"], "web");
    let mut writes = writes(env);
    assert_eq!(writes.len(), 1, "{writes:?}");
    writes.remove(0)
}

fn refused((status, body): (StatusCode, Value), want: StatusCode, code: &str, message: &str) {
    assert_eq!(status, want, "{body}");
    assert_eq!(body["error"]["code"], code, "{body}");
    assert_eq!(body["error"]["message"], message, "{body}");
}

fn needs_a_code((status, body): (StatusCode, Value), what: &str) {
    assert_eq!(status, StatusCode::FORBIDDEN, "{what}: {body}");
    assert_eq!(body["error"]["code"], "reauth_required", "{what}: {body}");
}

#[tokio::test]
async fn the_editor_reads_what_can_be_changed() {
    let script = Script {
        cards: Some(json!([
            {"pci_address": "0000:01:00.0", "product": "Big Card", "vendor": "Acme"},
            {"pci_address": "0000:02:00.0", "vendor": "Acme"},
            // Incus without its list of PCI names.
            {"pci_address": "0000:00:02.0", "vendor_id": "8086", "product_id": "4692"},
            // Not on PCI, so no device can name them: a phone's, and one that only
            // shows a picture.
            {"driver": "msm_dpu", "drm": {"id": 1, "render_name": "renderD128"}},
            {"driver": "simple-framebuffer", "drm": {"id": 0, "card_name": "card0"}},
        ])),
        ..web_with(|record| record["profiles"] = json!(["default", "lan"]))
    };
    let env = setup(script).await;
    let (status, body) = editable(&env).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let entry = |key: &str, value: &str| json!({"key": key, "value": value});
    let disk = |name: &str, props: Value| json!({"name": name, "props": props});
    assert_eq!(
        body,
        json!({
            "version": version_of(&env).await,
            "kind": "container",
            "running": true,
            "description": "my site",
            "ephemeral": false,
            "profiles": ["default", "lan"],
            "config": [
                entry("boot.autostart", "true"),
                entry("environment.TOKEN", "s3cret-token"),
            ],
            "devices": [
                disk("data", json!([
                    entry("path", "/data"), entry("pool", "default"),
                    entry("source", "data"), entry("type", "disk"),
                ])),
                disk("odd", json!([entry("type", "usb"), entry("vendorid", "1d6b")])),
            ],
            // The later profile's `eth0` wins.
            "inherited": [
                {"name": "eth0", "profile": "lan",
                 "props": [entry("network", "br1"), entry("type", "nic")]},
                {"name": "media", "profile": "lan", "props": [
                    entry("path", "/media"), entry("source", "/srv/media"),
                    entry("type", "disk"),
                ]},
                {"name": "root", "profile": "default", "props": [
                    entry("path", "/"), entry("pool", "default"), entry("type", "disk"),
                ]},
            ],
            "gpus": [
                {"pci": "0000:01:00.0", "name": "Big Card"},
                {"pci": "0000:02:00.0", "name": "Acme"},
                {"pci": "0000:00:02.0", "name": "Unknown GPU"},
            ],
            "built_in_gpus": [
                {"driver": "msm_dpu", "renders": true},
                {"driver": "simple-framebuffer", "renders": false},
            ],
        })
    );
}

#[tokio::test]
async fn the_read_is_not_cached() {
    let env = setup(Script::default()).await;
    let request = Request::get(url(&env, "web/editable"))
        .header(header::AUTHORIZATION, format!("Bearer {}", env.hub.session))
        .body(Body::empty())
        .unwrap();
    let response = router(env.hub.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn the_editor_loads_without_the_graphics_cards() {
    let env = setup(Script {
        cards: None,
        ..Script::default()
    })
    .await;
    let (status, body) = editable(&env).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["gpus"], json!([]));
    // Not the same as a host that has none.
    assert_eq!(body.get("built_in_gpus"), None, "{body}");
}

#[tokio::test]
async fn the_kind_and_whether_it_runs() {
    for (kind, image, status, want) in [
        ("container", Some("oci"), "Stopped", "oci"),
        ("virtual-machine", None, "Running", "vm"),
    ] {
        let env = setup(web_with(|record| {
            record["type"] = kind.into();
            record["status"] = status.into();
            if let Some(image) = image {
                record["config"]["image.type"] = image.into();
            }
        }))
        .await;
        let (_, body) = editable(&env).await;
        assert_eq!(body["kind"], want, "{body}");
        assert_eq!(body["running"], status == "Running", "{body}");
    }
}

#[tokio::test]
async fn a_save_writes_everything_back_with_its_version() {
    let env = setup(Script::default()).await;
    let reply = settings(
        &env,
        json!({"description": "new", "set": {"boot.autostart": "false"}}),
    )
    .await;
    let call = written(&env, reply).await;
    assert_eq!(
        (call.method.as_str(), call.path.as_str()),
        ("PUT", "/1.0/instances/web")
    );
    assert_eq!(call.if_match, ETAG);
    let read = web();
    let mut config = read["config"].clone();
    config["boot.autostart"] = "false".into();
    assert_eq!(
        call.body,
        json!({
            "architecture": "aarch64",
            "config": config,
            "description": "new",
            "devices": read["devices"],
            "ephemeral": false,
            "profiles": ["default"],
            "stateful": false,
        })
    );
}

#[tokio::test]
async fn a_device_is_set_and_removed() {
    let env = setup(Script::default()).await;
    let spec = json!({"kind": "port_forward", "protocol": "tcp", "listen_address": "0.0.0.0",
                      "listen_port": 8080, "connect_port": 80});
    let reply = put_device(&env, "web", spec).await;
    let call = written(&env, reply).await;
    let mut devices = web()["devices"].clone();
    devices["web"] = json!({"type": "proxy", "listen": "tcp:0.0.0.0:8080",
                            "connect": "tcp:127.0.0.1:80"});
    assert_eq!(call.body["devices"], devices);
    assert_eq!(call.if_match, ETAG);

    let env = setup(Script::default()).await;
    let reply = delete_device(&env, "odd", &version_of(&env).await).await;
    let call = written(&env, reply).await;
    let mut devices = web()["devices"].clone();
    devices.as_object_mut().unwrap().remove("odd");
    assert_eq!(call.body["devices"], devices);
    assert_eq!(call.body["config"], web()["config"]);
}

#[tokio::test]
async fn a_save_stays_in_its_project() {
    let env = setup(web_with(|record| record["profiles"] = json!(["default"]))).await;
    let path = url(&env, "web/devices/eth1?project=media");
    let body = json!({"version": version(), "device": nic("br1")});
    let reply = env
        .hub
        .request(Method::PUT, &path, Some(&env.hub.session), &[], Some(body))
        .await;
    let job = job(&env, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["project"], "media");
    let calls = env.fake.calls().into_iter();
    let paths: BTreeSet<String> = calls
        .map(|c| c.path)
        .filter(|path| !path.contains("all-projects"))
        .collect();
    let want = [
        "/1.0/instances/web?project=media",
        "/1.0/networks/br1?project=media",
        "/1.0/profiles/default?project=media",
    ];
    assert_eq!(paths, want.map(str::to_owned).into());
}

#[tokio::test]
async fn an_old_version_is_refused() {
    let env = setup(Script::default()).await;
    let old = settings(&env, json!({"version": "\"v0\"", "description": "new"})).await;
    refused(old, StatusCode::CONFLICT, "conflict", CHANGED);
    let old = delete_device(&env, "odd", "\"v0\"").await;
    refused(old, StatusCode::CONFLICT, "conflict", CHANGED);
    assert!(writes(&env).is_empty());

    // Changed between the read and the write.
    let env = setup(Script {
        put: (412, "ETag doesn't match"),
        ..Script::default()
    })
    .await;
    let reply = settings(&env, json!({"description": "new"})).await;
    let job = job(&env, reply).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], CHANGED);
}

/// Incus's ETag doesn't change with the description, so `If-Match` alone would
/// let it be overwritten.
#[tokio::test]
async fn a_description_changed_meanwhile_is_refused() {
    let description = Arc::new(Mutex::new("my site"));
    let now = description.clone();
    let env = env(incus(move |call| {
        let mut script = Script::default();
        script.record["description"] = (*now.lock().unwrap()).into();
        answer(&script, call)
    }))
    .await;
    let (_, read) = editable(&env).await;
    let version = read["version"].as_str().unwrap();
    *description.lock().unwrap() = "someone else's";

    let body = json!({"version": version, "description": "mine"});
    let device = json!({"version": version, "device": nic("br1")});
    let path = url(&env, "web/devices/eth1");
    let put = env
        .hub
        .request(
            Method::PUT,
            &path,
            Some(&env.hub.session),
            &[],
            Some(device),
        )
        .await;
    for reply in [
        settings(&env, body).await,
        put,
        delete_device(&env, "odd", version).await,
    ] {
        refused(reply, StatusCode::CONFLICT, "conflict", CHANGED);
    }
    assert!(writes(&env).is_empty());
}

/// `web` as `change` leaves it, under another ETag of Incus, from the moment
/// the flag is set.
async fn changing(change: fn(&mut Value)) -> (Env, Arc<AtomicBool>) {
    let changed = Arc::new(AtomicBool::new(false));
    let now = changed.clone();
    let env = env(incus(move |call| {
        let mut script = Script::default();
        if !now.load(Ordering::SeqCst) {
            return answer(&script, call);
        }
        change(&mut script.record);
        let (status, mut body) = answer(&script, call);
        if body.get("etag").is_some() {
            body["etag"] = json!("\"v2\"");
        }
        (status, body)
    }))
    .await;
    (env, changed)
}

/// What Incus keeps for itself changes when the instance starts, stops or its
/// VM agent comes up. Nothing of it can be edited, so it refuses no save.
#[tokio::test]
async fn a_change_of_what_incus_keeps_refuses_no_save() {
    let (env, changed) = changing(|record| {
        record["status"] = "Stopped".into();
        record["config"]["volatile.last_state.power"] = "STOPPED".into();
    })
    .await;
    let (_, read) = editable(&env).await;
    let (_, document) = env.hub.get(&url(&env, "web/yaml")).await;
    assert_eq!(document["version"], read["version"]);
    changed.store(true, Ordering::SeqCst);

    let body = json!({"version": read["version"], "description": "new"});
    let call = written(&env, settings(&env, body).await).await;
    // Written for the ETag that goes with what was just read, hidden keys too.
    assert_eq!(call.if_match, "\"v2\"");
    assert_eq!(call.body["config"]["volatile.last_state.power"], "STOPPED");
}

#[tokio::test]
async fn a_change_of_what_can_be_edited_refuses_a_save() {
    type Edit = fn(&mut Value);
    let changes: [(&str, Edit); 6] = [
        ("description", |r| r["description"] = "theirs".into()),
        ("ephemeral", |r| r["ephemeral"] = true.into()),
        ("profiles", |r| r["profiles"] = json!(["default", "lan"])),
        ("a config key", |r| {
            r["config"]["environment.TOKEN"] = "another".into()
        }),
        ("a device", |r| {
            r["devices"]["data"]["path"] = "/other".into()
        }),
        ("a device gone", |r| {
            r["devices"].as_object_mut().unwrap().remove("odd");
        }),
    ];
    for (what, change) in changes {
        let (env, changed) = changing(change).await;
        let (_, read) = editable(&env).await;
        changed.store(true, Ordering::SeqCst);
        let body = json!({"version": read["version"], "set": {"boot.autostart": "false"}});
        let (status, reply) = settings(&env, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{what}: {reply}");
        assert_eq!(reply["error"]["message"], CHANGED, "{what}");
        assert!(writes(&env).is_empty(), "{what}");
    }
}

#[tokio::test]
async fn an_agent_without_etag() {
    let env = setup(Script {
        etag: false,
        ..Script::default()
    })
    .await;
    for reply in [
        editable(&env).await,
        settings(&env, json!({"description": "new"})).await,
    ] {
        let why = "update HaruIncus on this host first";
        refused(reply, StatusCode::CONFLICT, "agent_too_old", why);
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn reaching_the_host_needs_a_fresh_code() {
    let env = setup(Script::default()).await;
    env.hub.clock.advance(STALE);
    needs_a_code(
        settings(&env, json!({"set": {"security.privileged": "true"}})).await,
        "privileged",
    );
    needs_a_code(
        put_device(&env, "srv", host_path("/srv")).await,
        "a folder of the host",
    );
    needs_a_code(put_device(&env, "gpu", json!({"kind": "gpu"})).await, "gpu");
    // Only the list of profiles changes.
    for profiles in [json!(["priv"]), json!(["default", "lan"])] {
        needs_a_code(
            settings(&env, json!({ "profiles": profiles })).await,
            &profiles.to_string(),
        );
    }
    // Incus stores no empty value: the profile's would apply.
    let body = json!({"profiles": ["default", "priv"], "set": {"security.privileged": ""}});
    needs_a_code(settings(&env, body).await, "an empty value");
    assert!(writes(&env).is_empty());
}

/// What the instance's own config or devices keep away comes back without them.
#[tokio::test]
async fn taking_an_override_away_can_need_a_fresh_code() {
    let env = setup(web_with(|record| {
        record["profiles"] = json!(["default", "lan", "priv"]);
        record["config"]["security.privileged"] = "false".into();
        record["devices"]["media"] = json!({"type": "none"});
    }))
    .await;
    env.hub.clock.advance(STALE);
    needs_a_code(
        settings(&env, json!({"unset": ["security.privileged"]})).await,
        "privileged",
    );
    needs_a_code(
        delete_device(&env, "media", &version_of(&env).await).await,
        "media",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn what_reaches_no_further_needs_no_code() {
    // Taking a folder of the host away.
    let env = setup(web_with(|record| {
        record["devices"]["srv"] = folder("/srv");
    }))
    .await;
    env.hub.clock.advance(STALE);
    let reply = delete_device(&env, "srv", &version_of(&env).await).await;
    written(&env, reply).await;

    // Another setting of an instance that already reaches the host.
    let env = setup(web_with(|record| {
        record["config"]["security.privileged"] = "true".into();
        record["devices"]["srv"] = folder("/srv");
    }))
    .await;
    env.hub.clock.advance(STALE);
    let reply = settings(&env, json!({"set": {"boot.autostart": "false"}})).await;
    written(&env, reply).await;
}

#[tokio::test]
async fn a_fresh_session_may_open_the_host() {
    let env = setup(Script::default()).await;
    let reply = settings(&env, json!({"set": {"security.privileged": "true"}})).await;
    let call = written(&env, reply).await;
    assert_eq!(call.body["config"]["security.privileged"], "true");
}

#[tokio::test]
async fn a_card_of_the_host_needs_a_fresh_code() {
    let env = setup(Script::default()).await;
    env.hub.clock.advance(STALE);
    for network in ["uplink", "vf"] {
        needs_a_code(put_device(&env, "eth1", nic(network)).await, network);
    }
    // Over the profile's card.
    needs_a_code(put_device(&env, "eth0", nic("uplink")).await, "override");
    let body = json!({"profiles": ["default", "phys"]});
    needs_a_code(settings(&env, body).await, "a profile with a card");
    // What the network is can't be told: no write.
    let reply = put_device(&env, "eth1", nic("gone")).await;
    refused(reply, StatusCode::NOT_FOUND, "not_found", "no such network");
    assert!(writes(&env).is_empty());

    let reply = put_device(&env, "eth1", nic("br1")).await;
    written(&env, reply).await;
}

#[tokio::test]
async fn a_card_of_the_host_that_stays_needs_no_code() {
    let env = setup(web_with(|record| {
        record["devices"]["eth1"] = json!({"type": "nic", "network": "uplink"});
    }))
    .await;
    env.hub.clock.advance(STALE);
    let altered = json!({"kind": "nic", "network": "uplink", "managed": true,
                         "mac": "00:16:3e:00:00:02"});
    needs_a_code(put_device(&env, "eth1", altered).await, "altered");
    let reply = settings(&env, json!({"set": {"boot.autostart": "false"}})).await;
    written(&env, reply).await;
}

#[tokio::test]
async fn a_new_folder_of_a_container_is_shifted() {
    let env = setup(Script::default()).await;
    let reply = put_device(&env, "srv", host_path("/srv")).await;
    let call = written(&env, reply).await;
    assert_eq!(
        call.body["devices"]["srv"],
        json!({"type": "disk", "source": "/srv/web", "path": "/srv", "shift": "true"})
    );

    // In a volume's place: a new folder too.
    let env = setup(Script::default()).await;
    let reply = put_device(&env, "data", host_path("/data")).await;
    let call = written(&env, reply).await;
    assert_eq!(call.body["devices"]["data"]["shift"], "true");

    let env = setup(web_with(|record| {
        record["type"] = "virtual-machine".into();
    }))
    .await;
    let reply = put_device(&env, "srv", host_path("/srv")).await;
    let call = written(&env, reply).await;
    assert_eq!(
        call.body["devices"]["srv"],
        json!({"type": "disk", "source": "/srv/web", "path": "/srv"})
    );
}

#[tokio::test]
async fn an_edited_folder_keeps_whether_it_is_shifted() {
    for shift in [None, Some("false"), Some("true")] {
        let env = setup(web_with(|record| {
            record["devices"]["srv"] = folder("/old");
            if let Some(shift) = shift {
                record["devices"]["srv"]["shift"] = shift.into();
            }
        }))
        .await;
        let reply = put_device(&env, "srv", host_path("/new")).await;
        let call = written(&env, reply).await;
        assert_eq!(call.body["devices"]["srv"]["shift"].as_str(), shift);
    }

    // An override of a profile's folder is an edit of it.
    let env = setup(web_with(|record| {
        record["profiles"] = json!(["default", "lan"]);
    }))
    .await;
    let reply = put_device(&env, "media", host_path("/media")).await;
    let call = written(&env, reply).await;
    assert_eq!(
        call.body["devices"]["media"],
        json!({"type": "disk", "source": "/srv/web", "path": "/media"})
    );
}

#[tokio::test]
async fn a_kept_or_unfinished_version_is_not_saved() {
    for (mark, of, why) in [
        (
            "user.incusui.previous_of",
            "shop",
            "it is the kept version of shop",
        ),
        (
            "user.incusui.new_for",
            "shop",
            "it is the unfinished new version of shop",
        ),
        (
            "user.incusui.previous_of",
            "web",
            "its last update was cut short; roll back first",
        ),
    ] {
        let env = setup(web_with(|record| record["config"][mark] = of.into())).await;
        for reply in [
            settings(&env, json!({"description": "new"})).await,
            put_device(&env, "eth1", nic("br1")).await,
            delete_device(&env, "odd", &version_of(&env).await).await,
        ] {
            refused(reply, StatusCode::CONFLICT, "conflict", why);
        }
        assert!(writes(&env).is_empty());
    }
}

#[tokio::test]
async fn during_an_update() {
    let env = setup(Script::default()).await;
    let locks = &env.hub.state.locks;
    let _claim = locks.claim_rollback(&env.host, "web").unwrap();
    for reply in [
        settings(&env, json!({"description": "new"})).await,
        put_device(&env, "eth1", nic("br1")).await,
        delete_device(&env, "odd", &version_of(&env).await).await,
    ] {
        let why = "an update or rollback of it is running";
        refused(reply, StatusCode::CONFLICT, "conflict", why);
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn secrets_stay_out_of_job_errors() {
    const WHY: &str = "Invalid: s3cret-token, n3w-s3cret and from-the-profile";
    const HIDDEN: &str = "Invalid: ***, *** and ***";
    for script in [
        Script {
            put: (400, WHY),
            ..Script::default()
        },
        Script {
            operation: Some(WHY),
            ..Script::default()
        },
    ] {
        let env = setup(script).await;
        let body = json!({"set": {"environment.NEW": "n3w-s3cret"}});
        let reply = settings(&env, body).await;
        let job = job(&env, reply).await;
        assert_eq!(job["state"], "failure");
        assert_eq!(job["message"], HIDDEN);
    }

    // A value that is taken away is still in the instance that Incus has.
    let env = setup(Script {
        put: (400, "Invalid: s3cret-token"),
        ..Script::default()
    })
    .await;
    let reply = settings(&env, json!({"unset": ["environment.TOKEN"]})).await;
    let job = job(&env, reply).await;
    assert_eq!(job["message"], "Invalid: ***");
}

/// What YAML lets a person type can be a secret too, and Incus quotes it with
/// Go's `%q`.
#[tokio::test]
async fn typed_secrets_stay_out_of_job_errors() {
    const WHY: &str = concat!(
        r#"Invalid value for a base64 string "n0t\"b64\nhunter2\x1b\u00a0": bad; "#,
        r#""0ld\"cred\nline", "sm\"bios\\1" and "en\"v\\1""#,
    );
    let env = setup(Script {
        put: (400, WHY),
        ..web_with(|record| {
            record["config"]["systemd.credential.old"] = "0ld\"cred\nline".into();
        })
    })
    .await;
    let (_, read) = env.hub.get(&url(&env, "web/yaml")).await;
    let typed = [
        r#"systemd.credential-binary.db: "n0t\"b64\nhunter2\x1b\xa0""#,
        r#"smbios11.pin: 'sm"bios\1'"#,
        r#"environment.Q: 'en"v\1'"#,
    ];
    let text = read["yaml"].as_str().unwrap();
    // The old one is taken away, and still in the instance that Incus has.
    let old = "  systemd.credential.old: |-\n    0ld\"cred\n    line\n";
    assert!(text.contains(old), "{text}");
    let text = text
        .replace(old, "")
        .replace("config:\n", &format!("config:\n  {}\n", typed.join("\n  ")));
    let body = json!({"version": read["version"], "yaml": text});
    let path = url(&env, "web/yaml");
    let session = Some(env.hub.session.as_str());
    let reply = env
        .hub
        .request(Method::PUT, &path, session, &[], Some(body))
        .await;
    let job = job(&env, reply).await;
    assert_eq!(job["state"], "failure", "{job}");
    assert_eq!(
        job["message"],
        r#"Invalid value for a base64 string "***": bad; "***", "***" and "***""#
    );
}

#[tokio::test]
async fn refused_bodies_and_names() {
    let env = setup(Script::default()).await;
    let bad = settings(&env, json!({"set": {"raw.lxc": "x"}})).await;
    refused(
        bad,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "raw.lxc: can't be changed here",
    );
    let bad = put_device(&env, "root", json!({"kind": "root_disk", "size_gib": 0})).await;
    refused(
        bad,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "size_gib: 1 to 65536",
    );
    let (status, body) = delete_device(&env, "root", &version_of(&env).await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = env.hub.delete(&url(&env, "web/devices/odd")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "bad_request");
    let (status, body) = env.hub.patch(&url(&env, "web/settings"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let bad = env.hub.get(&url(&env, "a_b/editable")).await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST, "{}", bad.1);
    let gone = env.hub.get(&url(&env, "nope/editable")).await;
    assert_eq!(gone.0, StatusCode::NOT_FOUND, "{}", gone.1);
    let body = json!({"profiles": ["default", "nope"]});
    let gone = settings(&env, body).await;
    refused(gone, StatusCode::NOT_FOUND, "not_found", "no such profile");
    assert!(writes(&env).is_empty());
}

/// serde's text for a wrong type quotes the value, which can be a password.
#[tokio::test]
async fn a_wrongly_typed_body_quotes_nothing() {
    const SECRET: &str = "environment.TOKEN=hunter2";
    let env = setup(Script::default()).await;
    let device = |spec: Value| json!({"version": version(), "device": spec});
    for (method, rest, body) in [
        (
            Method::PATCH,
            "web/settings",
            json!({"version": version(), "set": SECRET}),
        ),
        (
            Method::PATCH,
            "web/settings",
            json!({"version": version(), "unset": SECRET}),
        ),
        (Method::PATCH, "web/settings", json!(SECRET)),
        (Method::PUT, "web/devices/eth1", device(json!(SECRET))),
        (
            Method::PUT,
            "web/devices/eth1",
            device(json!({"kind": SECRET})),
        ),
        (
            Method::PUT,
            "web/devices/eth1",
            device(json!({"kind": "nic", "network": "br0", "managed": SECRET})),
        ),
    ] {
        let path = url(&env, rest);
        let session = Some(env.hub.session.as_str());
        let sent = body.to_string();
        let reply = env
            .hub
            .request(method, &path, session, &[], Some(body))
            .await;
        assert!(
            !reply.1.to_string().contains("hunter2"),
            "{sent}: {}",
            reply.1
        );
        let why = "body: not what this endpoint takes";
        refused(reply, StatusCode::BAD_REQUEST, "bad_request", why);
    }
    assert!(
        env.fake
            .calls()
            .iter()
            .all(|c| c.path.contains("all-projects"))
    );
}

#[tokio::test]
async fn yaml_is_read_with_the_version_and_not_cached() {
    let env = setup(Script::default()).await;
    let request = Request::get(url(&env, "web/yaml"))
        .header(header::AUTHORIZATION, format!("Bearer {}", env.hub.session))
        .body(Body::empty())
        .unwrap();
    let response = router(env.hub.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");

    let (status, body) = env.hub.get(&url(&env, "web/yaml")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"version": version(), "yaml": web_yaml()}));
    let (_, read) = editable(&env).await;
    assert_eq!(body["version"], read["version"]);
    let text = body["yaml"].as_str().unwrap();
    assert!(text.contains("s3cret-token"), "{text}");
    for hidden in ["volatile.", "image.", "user.incusui."] {
        assert!(!text.contains(hidden), "{text}");
    }
}

#[tokio::test]
async fn yaml_keeps_hidden_keys() {
    let env = setup(Script::default()).await;
    // Unquoted, as typed by hand.
    let text = yaml_with(
        "boot.autostart: \"true\"",
        "boot.autostart: false\n  limits.cpu: 2",
    );
    let reply = put_yaml(&env, &text).await;
    let call = written(&env, reply).await;
    assert_eq!(
        (call.method.as_str(), call.path.as_str()),
        ("PUT", "/1.0/instances/web")
    );
    assert_eq!(call.if_match, ETAG);
    let read = web();
    let mut config = read["config"].clone();
    config["boot.autostart"] = "false".into();
    config["limits.cpu"] = "2".into();
    assert_eq!(
        call.body,
        json!({
            "architecture": "aarch64",
            "config": config,
            "description": "my site",
            "devices": read["devices"],
            "ephemeral": false,
            "profiles": ["default"],
            "stateful": false,
        })
    );
}

/// The YAML is the whole of what is the instance's own.
#[tokio::test]
async fn yaml_replaces_what_is_editable() {
    let env = setup(Script::default()).await;
    let text = "description: \"\"\nephemeral: true\nprofiles: []\nconfig: {}\ndevices: {}\n";
    let reply = put_yaml(&env, text).await;
    let call = written(&env, reply).await;
    let mut config = web()["config"].clone();
    let kept = config.as_object_mut().unwrap();
    kept.remove("boot.autostart");
    kept.remove("environment.TOKEN");
    assert_eq!(call.body["config"], config);
    assert_eq!(call.body["devices"], json!({}));
    assert_eq!(call.body["profiles"], json!([]));
    assert_eq!(call.body["ephemeral"], true);
    assert_eq!(call.body["description"], "");
}

#[tokio::test]
async fn yaml_needs_the_same_fresh_code() {
    let env = setup(Script::default()).await;
    env.hub.clock.advance(STALE);
    let raw = yaml_with(
        "config:\n",
        "config:\n  raw.lxc: lxc.apparmor.profile=unconfined\n",
    );
    let folder = yaml_with(
        "devices:\n",
        "devices:\n  srv: {type: disk, source: /srv, path: /srv}\n",
    );
    let profiles = yaml_with("- default\n", "- default\n- priv\n");
    let card = yaml_with(
        "devices:\n",
        "devices:\n  eth1: {type: nic, network: uplink}\n",
    );
    for text in [raw, folder, profiles, card] {
        needs_a_code(put_yaml(&env, &text).await, &text);
    }
    assert!(writes(&env).is_empty());

    let reply = put_yaml(&env, &yaml_with("my site", "our site")).await;
    written(&env, reply).await;
}

#[tokio::test]
async fn yaml_is_saved_for_the_version_that_was_read() {
    let env = setup(Script::default()).await;
    let body = json!({"version": "\"v0\"", "yaml": web_yaml()});
    let path = url(&env, "web/yaml");
    let session = Some(env.hub.session.as_str());
    let old = env
        .hub
        .request(Method::PUT, &path, session, &[], Some(body))
        .await;
    refused(old, StatusCode::CONFLICT, "conflict", CHANGED);
    assert!(writes(&env).is_empty());

    let env = setup(web_with(|record| {
        record["config"]["user.incusui.previous_of"] = "shop".into();
    }))
    .await;
    let why = "it is the kept version of shop";
    refused(
        put_yaml(&env, &web_yaml()).await,
        StatusCode::CONFLICT,
        "conflict",
        why,
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn yaml_that_is_refused_quotes_nothing() {
    let env = setup(Script::default()).await;
    let in_config = |line: &str| yaml_with("config:\n", &format!("config:\n  {line}\n"));
    let deep = format!("config: {}", "[".repeat(100_000));
    for text in [
        in_config("a: hunter2: x"),
        in_config("volatile.uuid: hunter2"),
        in_config("a: &x hunter2\n  b: *x"),
        deep,
        in_config("environment.A: \"x\\nhunter2\""),
    ] {
        let (status, body) = put_yaml(&env, &text).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"]["code"], "bad_request", "{body}");
        assert!(!body.to_string().contains("hunter2"), "{body}");
    }
    let bad = put_yaml(&env, &in_config("a: &x hunter2")).await;
    let why = "line 6: anchors and aliases aren't taken";
    refused(bad, StatusCode::BAD_REQUEST, "bad_request", why);

    // Over the body limit, and a body of the wrong shape.
    let why = "body: not what this endpoint takes";
    let huge = format!("{}#{}", web_yaml(), "x".repeat(2 * 1024 * 1024));
    let huge = put_yaml(&env, &huge).await;
    refused(huge, StatusCode::BAD_REQUEST, "bad_request", why);
    let body = json!({"version": version(), "yaml": {"a": "hunter2"}});
    let session = Some(env.hub.session.as_str());
    let path = url(&env, "web/yaml");
    let wrong = env
        .hub
        .request(Method::PUT, &path, session, &[], Some(body))
        .await;
    refused(wrong, StatusCode::BAD_REQUEST, "bad_request", why);
    assert!(writes(&env).is_empty());
}

/// A line of the instance's that no form could have added stays.
#[tokio::test]
async fn yaml_keeps_more_lines_that_were_there() {
    let env = setup(web_with(|record| {
        record["config"]["environment.KEY"] = "one\ntwo".into();
    }))
    .await;
    let (_, read) = env.hub.get(&url(&env, "web/yaml")).await;
    let text = read["yaml"].as_str().unwrap();
    let body = json!({"version": read["version"], "yaml": text.replace("my site", "new")});
    let session = Some(env.hub.session.as_str());
    let path = url(&env, "web/yaml");
    let reply = env
        .hub
        .request(Method::PUT, &path, session, &[], Some(body))
        .await;
    let call = written(&env, reply).await;
    assert_eq!(call.body["config"]["environment.KEY"], "one\ntwo");
}

/// Incus takes `:`, `#` and `%` in a device name. Such a device is changed under
/// that very name, which is a key of the body to Incus and never part of a path.
#[tokio::test]
async fn a_device_with_a_name_the_forms_would_not_give() {
    let script = web_with(|record| {
        record["devices"]["web:80#%2F"] = json!({"type": "gpu"});
    });
    let env = setup(script).await;
    let reply = put_device(&env, "web%3A80%23%252F", json!({"kind": "removed"})).await;
    let call = written(&env, reply).await;
    assert_eq!(call.path, "/1.0/instances/web");
    assert_eq!(call.body["devices"]["web:80#%2F"], json!({"type": "none"}));
}

#[tokio::test]
async fn keys_get_403() {
    let env = setup(Script::default()).await;
    let now = env.hub.clock.now();
    let now = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let key = NewKey {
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
        host_shell_until: Some(now + 3600),
        expires_at: now + 86_400,
    };
    let (_, token) = store::create(&env.hub.state.db, &key, now).await.unwrap();
    let device = json!({"version": version(), "device": nic("br1")});
    for (method, rest, body) in [
        (Method::GET, "web/editable", None),
        (
            Method::PATCH,
            "web/settings",
            Some(json!({"version": version()})),
        ),
        (Method::PUT, "web/devices/eth1", Some(device)),
        (Method::DELETE, "web/devices/odd?version=x", None),
        (Method::GET, "web/yaml", None),
        (
            Method::PUT,
            "web/yaml",
            Some(json!({"version": version(), "yaml": web_yaml()})),
        ),
    ] {
        let path = url(&env, rest);
        let (status, reply) = env
            .hub
            .request(method, &path, Some(&token), &[], body)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{rest}: {reply}");
        assert_eq!(reply["error"]["code"], "key_forbidden", "{rest}");
    }
    assert!(writes(&env).is_empty());
}
