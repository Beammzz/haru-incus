//! Creating a container or VM from an image, against a fake Incus and a fake
//! image server.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::images::{Images, SERVER};
use server::keys::access::{KeyHosts, Level, Permissions};
use server::keys::store::{self, NewKey};

mod common;

use common::hub::{T, at};
use common::incus::{Call, Env, LIST, env, incus, operation, sync};
use common::web::FakeWeb;

const CREATE_WAIT: &str = "/1.0/operations/create/wait?timeout=30";
const START_WAIT: &str = "/1.0/operations/start/wait?timeout=30";
const INSTANCES: &str = "/1.0/instances";
const INSTANCE: &str = "/1.0/instances/web";
const STATE: &str = "/1.0/instances/web/state";
const PROFILES: &str = "/1.0/profiles?recursion=1";
/// The image the host keeps.
const FP: &str = "06b86454720d36b20f94e31c6812e05ec51c1b568cf3a8abd273769d213394bb";
const USER_DATA: &str = "#cloud-config\nuser:\n  name: harumi\npackages: [git]\n";
/// Longer than a session stays fresh.
const STALE: Duration = Duration::from_secs(11 * 60);

/// What the fake Incus holds, and which requests it refuses.
#[derive(Clone)]
struct Script {
    drivers: &'static str,
    profiles: Value,
    /// `config` of the record read after the create.
    config: Value,
    /// What that record gets of its profiles besides.
    gained: Value,
    /// The record of [`FP`], in the project it says.
    image: Value,
    /// `(method, path, text)`.
    fail: Vec<(&'static str, &'static str, &'static str)>,
}

impl Default for Script {
    fn default() -> Script {
        Script {
            drivers: "lxc | qemu",
            profiles: json!([
                profile("default", json!({}), json!({})),
                profile("lan", json!({}), json!({})),
            ]),
            config: json!({}),
            gained: json!({}),
            image: kept(json!({})),
            fail: Vec::new(),
        }
    }
}

/// A container image of the host without cloud-init, with `changes`.
fn kept(changes: Value) -> Value {
    let mut record = json!({
        "fingerprint": FP, "project": "default", "type": "container",
        "architecture": "aarch64", "aliases": [],
        "properties": {"description": "Mine", "variant": "default"},
    });
    for (key, value) in changes.as_object().unwrap() {
        record[key] = value.clone();
    }
    record
}

/// A profile with a root disk and a NIC beside `devices`.
fn profile(name: &str, config: Value, devices: Value) -> Value {
    let mut all = json!({
        "disk0": {"type": "disk", "path": "/", "pool": "default"},
        "eth0": {"type": "nic", "name": "eth0", "network": "incusbr0"},
    });
    for (name, device) in devices.as_object().unwrap() {
        all[name] = device.clone();
    }
    json!({"name": name, "config": config, "devices": all})
}

fn accepted(op: &str) -> (u16, Value) {
    (
        202,
        json!({"type": "async", "operation": format!("/1.0/operations/{op}"), "metadata": {}}),
    )
}

fn answer(script: &Script, call: &Call) -> (u16, Value) {
    let refused = script
        .fail
        .iter()
        .find(|(method, path, _)| call.method == *method && call.path == *path);
    if let Some((_, path, text)) = refused {
        // A failed operation rather than a refused request.
        return if path.contains("/wait") {
            operation(400, text)
        } else {
            (
                400,
                json!({"type": "error", "error": text, "error_code": 400}),
            )
        };
    }
    let in_media = call.path.ends_with("project=media");
    let path = call.path.replace("?project=media", "");
    let path = path.replace("&project=media", "");
    match (call.method.as_str(), path.as_str()) {
        ("GET", image) if image.starts_with("/1.0/images/") => {
            let found = image.strip_prefix("/1.0/images/").unwrap();
            let project = if in_media { "media" } else { "default" };
            // Incus takes the start of a fingerprint.
            if FP.starts_with(found) && script.image["project"] == project {
                sync(script.image.clone())
            } else {
                let error = json!({"type": "error", "error": "Image not found"});
                (404, error)
            }
        }
        ("GET", "/1.0") => sync(json!({"environment": {"driver": script.drivers}})),
        ("GET", "/1.0/warnings?recursion=1") => sync(json!([{
            "type": "Instance type not operational",
            "last_message": "KVM support is missing (no /dev/kvm)",
        }])),
        ("GET", PROFILES) => sync(script.profiles.clone()),
        ("GET", net) if net.starts_with("/1.0/networks/") => {
            let name = net.strip_prefix("/1.0/networks/").unwrap();
            let kind = if name == "phys0" {
                "physical"
            } else {
                "bridge"
            };
            sync(json!({"name": name, "type": kind, "managed": true}))
        }
        ("GET", CREATE_WAIT | START_WAIT) => operation(200, ""),
        ("GET", INSTANCE) => {
            let mut expanded = script.config.clone();
            for (key, value) in script.gained.as_object().unwrap() {
                expanded[key] = value.clone();
            }
            sync(json!({
                "name": "web", "config": script.config, "expanded_config": expanded,
            }))
        }
        ("POST", INSTANCES) => accepted("create"),
        ("PUT", STATE) => accepted("start"),
        ("PATCH" | "DELETE", INSTANCE) => sync(json!({})),
        other => panic!("unexpected {other:?}"),
    }
}

fn product(
    aliases: &str,
    arch: &str,
    variant: &str,
    ftypes: &[&str],
    requirements: Value,
) -> Value {
    let items: serde_json::Map<String, Value> = ftypes
        .iter()
        .map(|f| (f.to_string(), json!({"ftype": f})))
        .collect();
    json!({
        "aliases": aliases, "arch": arch, "os": "Debian", "release": "trixie",
        "variant": variant, "requirements": requirements,
        "versions": {"20261218_01:52": {"items": items}},
    })
}

/// A hub with one `aarch64` host, and an image server.
async fn setup(script: Script) -> Env {
    let mut env = env(incus(move |call| answer(&script, call))).await;
    let web = FakeWeb::new().await;
    let both = ["squashfs", "disk-kvm.img"];
    let empty = json!({});
    let list = json!({"products": {
        "a": product("debian/trixie/default,debian/13", "arm64", "default", &both, empty.clone()),
        "b": product("debian/trixie/cloud,debian/13/cloud", "arm64", "cloud", &both, json!({
            "secureboot": "false",
            "cdrom_agent": "true",
        })),
        "c": product("debian/trixie/openrc", "arm64", "openrc", &["squashfs"], empty.clone()),
        "d": product("debian/trixie/desktop", "arm64", "desktop", &["disk-kvm.img"], empty.clone()),
        "e": product("debian/trixie/x86", "amd64", "x86", &both, empty.clone()),
        "f": product("alpine/3.22/default", "arm64", "default", &both, json!({"secureboot": "false"})),
        "g": product("almalinux/9/default", "arm64", "default", &both, json!({"cdrom_agent": "true"})),
        "h": product("ubuntu/noble/default", "arm64", "default", &both, json!({"secureboot": "true"})),
    }});
    web.set("/streams/v1/images.json", StatusCode::OK, list.to_string());
    env.hub.state.images = Arc::new(Images::new(web.url.clone()));
    env
}

fn request() -> Value {
    json!({
        "kind": "image", "name": "web", "type": "container",
        "alias": "debian/13", "profile": "default",
    })
}

fn with(changes: Value) -> Value {
    let mut body = request();
    for (key, value) in changes.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

fn everything() -> Value {
    with(json!({
        "alias": "debian/13/cloud", "cpus": 2, "memory_mib": 512, "disk_gib": 20,
        "profile": "lan", "network": "incusbr1", "user_data": USER_DATA,
    }))
}

fn url(host: &str) -> String {
    format!("/api/v1/hosts/{host}/instances")
}

/// Create, and give the finished job.
async fn create(env: &Env, body: Value) -> Value {
    let (status, reply) = env.hub.post(&url(&env.host), body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["kind"], "instance.create");
    job
}

/// [`create`] that works.
async fn created(env: &Env, body: Value) {
    let job = create(env, body).await;
    assert_eq!(job["state"], "success", "{job}");
}

/// What was sent, without the cache's own reads.
fn lines(env: &Env) -> Vec<String> {
    let calls = env.fake.calls().into_iter().filter(|c| c.path != LIST);
    calls.map(|c| format!("{} {}", c.method, c.path)).collect()
}

fn body_of(env: &Env, method: &str, path: &str) -> Vec<Value> {
    let calls = env.fake.calls().into_iter();
    calls
        .filter(|c| c.method == method && c.path == path)
        .map(|c| c.body)
        .collect()
}

/// The body of the create with [`everything`].
fn full(kind: &str) -> Value {
    json!({
        "name": "web",
        "type": kind,
        "profiles": ["lan"],
        "source": {
            "type": "image", "mode": "pull", "protocol": "simplestreams",
            "server": SERVER, "alias": "debian/13/cloud",
        },
        "config": {
            "limits.cpu": "2",
            "limits.memory": "512MiB",
            "cloud-init.user-data": USER_DATA,
        },
        "devices": {
            "disk0": {"type": "disk", "path": "/", "pool": "default", "size": "20GiB"},
            "eth0": {"type": "nic", "name": "eth0", "network": "incusbr1"},
        },
    })
}

#[tokio::test]
async fn container_with_everything() {
    let env = setup(Script::default()).await;
    created(&env, everything()).await;
    assert_eq!(
        lines(&env),
        [
            "GET /1.0/profiles?recursion=1",
            "GET /1.0/networks/incusbr1",
            "POST /1.0/instances",
            "GET /1.0/operations/create/wait?timeout=30",
            "GET /1.0/instances/web",
            "PUT /1.0/instances/web/state",
            "GET /1.0/operations/start/wait?timeout=30",
        ]
    );
    assert_eq!(body_of(&env, "POST", INSTANCES), [full("container")]);
    let start = json!({"action": "start", "timeout": 30});
    assert_eq!(body_of(&env, "PUT", STATE), [start]);
}

/// Incus looks a profile up by its name, after the hub did.
#[tokio::test]
async fn a_profile_that_opens_the_host_meanwhile_keeps_it_stopped() {
    for (config, starts) in [
        (json!({"security.nesting": "true"}), true),
        (json!({"security.privileged": "true"}), false),
    ] {
        let env = setup(Script {
            gained: config.clone(),
            ..Script::default()
        })
        .await;
        let job = create(&env, request()).await;
        let started = lines(&env).contains(&format!("PUT {STATE}"));
        assert_eq!(started, starts, "{config}: {job}");
        if !starts {
            assert_eq!(job["state"], "failure");
            let message = job["message"].as_str().unwrap();
            let why = "created, but it didn't start: a profile was changed meanwhile";
            assert!(message.starts_with(why), "{message}");
        }
    }
}

/// An image that needs both: sent in the create body, no PATCH needed.
#[tokio::test]
async fn vm_with_everything() {
    let env = setup(Script::default()).await;
    let mut body = everything();
    body["type"] = "vm".into();
    created(&env, body).await;
    assert_eq!(
        lines(&env),
        [
            "GET /1.0",
            "GET /1.0/profiles?recursion=1",
            "GET /1.0/networks/incusbr1",
            "POST /1.0/instances",
            "GET /1.0/operations/create/wait?timeout=30",
            "GET /1.0/instances/web",
            "PUT /1.0/instances/web/state",
            "GET /1.0/operations/start/wait?timeout=30",
        ]
    );
    let mut expected = full("virtual-machine");
    expected["config"]["security.secureboot"] = "false".into();
    expected["devices"]["agent"] = json!({"type": "disk", "source": "agent:config"});
    assert_eq!(body_of(&env, "POST", INSTANCES), [expected]);
}

#[tokio::test]
async fn blank_limits_are_left_out() {
    let env = setup(Script::default()).await;
    let blank = json!({
        "cpus": null, "memory_mib": null, "disk_gib": null, "network": null, "user_data": null,
    });
    created(&env, with(blank)).await;
    created(&env, request()).await;
    let bodies = body_of(&env, "POST", INSTANCES);
    assert_eq!(bodies.len(), 2);
    for body in bodies {
        assert_eq!(body["config"], json!({}));
        assert_eq!(body["devices"], json!({}));
        assert_eq!(body["profiles"], json!(["default"]));
    }
}

/// The create body of a `kind` for `alias`.
async fn create_body(kind: &str, alias: &str) -> Value {
    let env = setup(Script::default()).await;
    created(&env, with(json!({"type": kind, "alias": alias}))).await;
    body_of(&env, "POST", INSTANCES).pop().unwrap()
}

#[tokio::test]
async fn secure_boot_goes_off_when_the_image_says_so() {
    let off = create_body("vm", "alpine/3.22/default").await;
    assert_eq!(off["config"], json!({"security.secureboot": "false"}));
    assert_eq!(off["devices"], json!({}));
    let on = create_body("vm", "ubuntu/noble/default").await;
    assert_eq!(on["config"], json!({}));
    let none = create_body("vm", "debian/13").await;
    assert_eq!(none["config"], json!({}));
}

#[tokio::test]
async fn rhel_vm_gets_the_agent_disk() {
    let body = create_body("vm", "almalinux/9/default").await;
    assert_eq!(body["config"], json!({}));
    assert_eq!(
        body["devices"],
        json!({"agent": {"type": "disk", "source": "agent:config"}})
    );
}

#[tokio::test]
async fn a_container_gets_neither() {
    let body = create_body("container", "debian/13/cloud").await;
    assert_eq!(body["config"], json!({}));
    assert_eq!(body["devices"], json!({}));
}

#[tokio::test]
async fn network_overrides_a_nic_with_another_key() {
    let lan = json!({
        "name": "lan",
        "config": {},
        "devices": {
            "disk0": {"type": "disk", "path": "/", "pool": "default"},
            "lan": {"type": "nic", "name": "eth0", "network": "br0"},
        },
    });
    let env = setup(Script {
        profiles: json!([lan]),
        ..Script::default()
    })
    .await;
    created(&env, with(json!({"profile": "lan", "network": "incusbr1"}))).await;
    let body = body_of(&env, "POST", INSTANCES).pop().unwrap();
    assert_eq!(
        body["devices"],
        json!({"lan": {"type": "nic", "name": "eth0", "network": "incusbr1"}})
    );
}

/// Everything is wrong at first, and each step puts right what the one before
/// was refused for: so this is also the order of the checks.
#[tokio::test]
async fn every_refusal() {
    let mut bare = profile("bare", json!({}), json!({}));
    bare["devices"] = json!({"data": {"type": "disk", "path": "/data", "pool": "default"}});
    let root = json!({"security.privileged": "true"});
    let env = setup(Script {
        drivers: "lxc",
        profiles: json!([bare, profile("host", root, json!({}))]),
        ..Script::default()
    })
    .await;
    env.hub.clock.advance(STALE);
    let offline = env.hub.host("phone-1", None).await;

    let mut host = "nope";
    let mut body = with(json!({
        "name": "1web", "type": "vm", "cpus": 0, "memory_mib": 63, "disk_gib": 0,
        "user_data": "packages: [git]", "alias": "debian/11", "profile": "nope",
    }));
    let bad = |text| (StatusCode::BAD_REQUEST, "bad_request", text);
    let steps = [
        (json!({}), bad("name: 1 to 59 ")),
        (json!({"name": "we_b"}), bad("name: 1 to 59 ")),
        (json!({"name": "web-"}), bad("name: 1 to 59 ")),
        (json!({"name": "a".repeat(60)}), bad("name: 1 to 59 ")),
        (json!({"name": "web"}), bad("cpus: 1 to 256")),
        (json!({"cpus": 257}), bad("cpus: 1 to 256")),
        (json!({"cpus": 256}), bad("memory_mib: 64 to 1048576")),
        (
            json!({"memory_mib": 1_048_577}),
            bad("memory_mib: 64 to 1048576"),
        ),
        (json!({"memory_mib": 64}), bad("disk_gib: 1 to 65536")),
        (json!({"disk_gib": 65_537}), bad("disk_gib: 1 to 65536")),
        (
            json!({"disk_gib": 65_536}),
            bad("user_data: has to start with"),
        ),
        (
            json!({"user_data": "#cloud-config\na: ]"}),
            bad("user_data: line 2, column 4: not valid YAML"),
        ),
        (
            json!({"user_data": USER_DATA}),
            (StatusCode::NOT_FOUND, "not_found", "no such host"),
        ),
        (
            json!("offline"),
            (StatusCode::CONFLICT, "host_offline", "not connected"),
        ),
        (json!("online"), bad("alias: ")),
        // For another architecture, and only for containers.
        (json!({"alias": "debian/trixie/x86"}), bad("alias: ")),
        (json!({"alias": "debian/trixie/openrc"}), bad("alias: ")),
        (
            json!({"alias": "debian/13"}),
            bad("user_data: this image has no cloud-init"),
        ),
        (
            json!({"alias": "debian/13/cloud"}),
            bad("type: KVM support is missing (no /dev/kvm)"),
        ),
        (
            json!({"type": "container"}),
            bad("profile: not on this host"),
        ),
        (
            json!({"profile": "bare"}),
            bad("disk_gib: the profile has no root disk"),
        ),
        (
            json!({"profile": "host"}),
            (StatusCode::FORBIDDEN, "reauth_required", "TOTP"),
        ),
    ];
    for (change, (status, code, text)) in steps {
        match change.as_str() {
            Some("offline") => host = &offline,
            Some(_) => host = &env.host,
            None => {
                for (key, value) in change.as_object().unwrap() {
                    body[key] = value.clone();
                }
            }
        }
        let (got, reply) = env.hub.post(&url(host), body.clone()).await;
        assert_eq!(got, status, "{change}: {reply}");
        assert_eq!(reply["error"]["code"], code, "{change}: {reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains(text), "{change}: {message}");
    }
    assert!(lines(&env).iter().all(|l| l.starts_with("GET ")));

    // Only for VMs.
    let desktop = with(json!({"alias": "debian/trixie/desktop"}));
    let (status, reply) = env.hub.post(&url(&env.host), desktop).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
}

#[tokio::test]
async fn a_body_that_does_not_parse_names_the_field() {
    let env = setup(Script::default()).await;
    let mut no_type = request();
    no_type.as_object_mut().unwrap().remove("type");
    for (body, field) in [
        (no_type, "`type`"),
        (with(json!({"type": "oci"})), "type: "),
        (with(json!({"cpus": 70_000})), "cpus: "),
        (with(json!({"memory_mib": -1})), "memory_mib: "),
        (with(json!({"disk_gib": 1.5})), "disk_gib: "),
        (with(json!({"user_data": ["hunter2"]})), "user_data: "),
        (with(json!({"kind": null})), "kind"),
        (
            with(json!({"kind": "lxc"})),
            "type: kind: unknown variant `lxc`",
        ),
    ] {
        let (status, reply) = env.hub.post(&url(&env.host), body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains(field), "{body}: {message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
    assert_eq!(lines(&env), [] as [&str; 0]);
}

#[tokio::test]
async fn vm_on_a_host_without_kvm() {
    let env = setup(Script {
        drivers: "lxc",
        ..Script::default()
    })
    .await;
    let vm = with(json!({"type": "vm"}));
    let (status, reply) = env.hub.post(&url(&env.host), vm).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["error"]["message"],
        "type: KVM support is missing (no /dev/kvm)"
    );
    assert_eq!(lines(&env), ["GET /1.0", "GET /1.0/warnings?recursion=1"]);
    // It still runs containers.
    created(&env, request()).await;
}

#[tokio::test]
async fn a_profile_with_host_access_needs_a_fresh_code() {
    let config = |key: &str, value: &str| profile(key, json!({key: value}), json!({}));
    let device = |name: &str, device: Value| profile(name, json!({}), json!({"x": device}));
    let proxy = |name: &str, listen: &str, connect: &str| {
        let proxy = json!({"type": "proxy", "listen": listen, "connect": connect});
        device(name, proxy)
    };
    let mut strong = vec![
        config("security.privileged", "true"),
        // Incus takes these too.
        profile("one", json!({"security.privileged": "1"}), json!({})),
        profile("upper", json!({"security.privileged": "TRUE"}), json!({})),
        config("raw.lxc", "lxc.apparmor.profile=unconfined"),
        config("security.syscalls.intercept.mount", "true"),
        config("linux.kernel_modules", "nbd"),
        config("security.idmap.base", "0"),
        config("security.bpffs.delegate_progs", "any"),
        device(
            "path",
            json!({"type": "disk", "source": "/srv", "path": "/srv"}),
        ),
        proxy("listen", "unix:/run/a.sock", "tcp:127.0.0.1:80"),
        proxy(
            "connect",
            "tcp:127.0.0.1:80",
            "unix:/var/lib/incus/unix.socket",
        ),
        device("no-ends", json!({"type": "proxy"})),
        device("no-type", json!({"source": "a"})),
        device("card", json!({"type": "nic", "nictype": "physical"})),
        device(
            "virtual-function",
            json!({"type": "nic", "nictype": "sriov"}),
        ),
        device(
            "from-inside",
            json!({"type": "proxy", "bind": "instance",
                   "listen": "tcp:127.0.0.1:80", "connect": "tcp:127.0.0.1:80"}),
        ),
    ];
    for kind in [
        "unix-block",
        "unix-char",
        "unix-hotplug",
        "pci",
        "usb",
        "gpu",
        "tpm",
        "infiniband",
        "from-the-future",
    ] {
        strong.push(device(kind, json!({"type": kind})));
    }
    let plain = [
        config("security.nesting", "true"),
        profile(
            "not-privileged",
            json!({"security.privileged": "false"}),
            json!({}),
        ),
        device(
            "volume",
            json!({"type": "disk", "source": "srv", "pool": "p", "path": "/srv"}),
        ),
        device("none", json!({"type": "none"})),
        proxy("ports", "tcp:0.0.0.0:80", "udp:127.0.0.1:80"),
    ];
    let names =
        |profiles: &[Value]| -> Vec<Value> { profiles.iter().map(|p| p["name"].clone()).collect() };
    let (strong_names, plain_names) = (names(&strong), names(&plain));
    let env = setup(Script {
        profiles: strong.into_iter().chain(plain).collect(),
        ..Script::default()
    })
    .await;
    env.hub.clock.advance(STALE);
    for name in &strong_names {
        let body = with(json!({"profile": name}));
        let (status, reply) = env.hub.post(&url(&env.host), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{name}: {reply}");
        assert_eq!(reply["error"]["code"], "reauth_required", "{name}");
    }
    assert!(lines(&env).iter().all(|l| l.starts_with("GET ")));
    for name in plain_names {
        created(&env, with(json!({"profile": name}))).await;
    }

    let secret = totp_rs::Secret::try_from_base32("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
    let now = at(T).duration_since(std::time::UNIX_EPOCH).unwrap() + STALE;
    let code = totp.generate(now.as_secs()).to_string();
    let (status, reply) = env
        .hub
        .post("/api/v1/auth/reauth", json!({"totp": code}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{reply}");
    for name in strong_names {
        created(&env, with(json!({"profile": name}))).await;
    }
}

/// The job's message, and what was sent from the create on.
async fn failed(
    kind: &str,
    fail: (&'static str, &'static str, &'static str),
) -> (Value, Vec<String>) {
    let env = setup(Script {
        config: json!({"image.requirements.secureboot": "false"}),
        fail: vec![fail],
        ..Script::default()
    })
    .await;
    let job = create(&env, with(json!({"type": kind}))).await;
    assert_eq!(job["state"], "failure");
    let sent = lines(&env).into_iter();
    let sent = sent.skip_while(|l| !l.starts_with("POST")).collect();
    (job["message"].clone(), sent)
}

#[tokio::test]
async fn a_lost_link_on_create_says_it_may_exist() {
    let fake_down = incus(|call| match (call.method.as_str(), call.path.as_str()) {
        ("GET", PROFILES) => sync(json!([profile("default", json!({}), json!({}))])),
        ("GET", "/1.0/networks/incusbr0") => sync(json!({"type": "bridge"})),
        ("POST", INSTANCES) => (
            503,
            json!({"type": "error", "error": "shutting down", "error_code": 503}),
        ),
        other => panic!("unexpected {other:?}"),
    });
    let mut env = env(fake_down).await;
    let web = FakeWeb::new().await;
    let both = ["squashfs", "disk-kvm.img"];
    let list = json!({"products": {
        "a": product("debian/trixie/default,debian/13", "arm64", "default", &both, json!({})),
    }});
    web.set("/streams/v1/images.json", StatusCode::OK, list.to_string());
    env.hub.state.images = Arc::new(Images::new(web.url.clone()));

    let job = create(&env, request()).await;
    assert_eq!(job["state"], "failure");
    let message = job["message"].as_str().unwrap();
    assert!(message.contains("may still have been created"), "{message}");
    assert!(!lines(&env).iter().any(|l| l.starts_with("DELETE")));
}

/// The name may be someone else's.
#[tokio::test]
async fn a_failed_create_deletes_nothing() {
    let taken = ("POST", INSTANCES, "Instance \"web\" already exists");
    let (message, sent) = failed("vm", taken).await;
    assert_eq!(message, "Instance \"web\" already exists");
    assert_eq!(sent, ["POST /1.0/instances"]);
    let (_, sent) = failed("vm", ("GET", CREATE_WAIT, "No space left")).await;
    assert_eq!(sent.len(), 2, "{sent:?}");
}

#[tokio::test]
async fn a_failed_start_keeps_it() {
    let (message, sent) = failed("container", ("GET", START_WAIT, "No cgroups")).await;
    assert_eq!(message, "created, but it didn't start: No cgroups");
    assert!(!sent.iter().any(|l| l.starts_with("DELETE")), "{sent:?}");
}

/// Incus's own texts can quote a line, the value in it, or the whole text with
/// its line breaks escaped.
#[tokio::test]
async fn user_data_never_reaches_a_message_or_log() {
    let logs = common::capture_logs_with("debug");
    let text = "#cloud-config\nusers:\n- passwd: hunter2-hash\n  \
        ssh_authorized_keys:\n  - ssh-ed25519 AAAAkey\nchpasswd: {a: \"psst\"}\n";
    // Only the record of a VM is read before the start.
    let body = with(json!({"type": "vm", "alias": "debian/13/cloud", "user_data": text}));
    let vendor = json!({
        "cloud-init.vendor-data": "#cloud-config\npassword: from-the-profile\n",
        "environment.TOKEN": "env-of-the-profile",
    });
    let run = async |fail| {
        let env = setup(Script {
            profiles: json!([profile("default", vendor.clone(), json!({}))]),
            fail,
            ..Script::default()
        })
        .await;
        create(&env, body.clone()).await["message"].clone()
    };

    let line = r#"bad line "- passwd: hunter2-hash", value hunter2-hash"#;
    let message = run(vec![("GET", CREATE_WAIT, line)]).await;
    assert_eq!(message, r#"bad line "***", value ***"#);
    let whole = Value::from(text).to_string().leak();
    assert_eq!(run(vec![("POST", INSTANCES, whole)]).await, "\"***\"");
    let start = "bad ssh-ed25519 AAAAkey, from-the-profile, env-of-the-profile";
    assert_eq!(
        run(vec![("GET", START_WAIT, start)]).await,
        "created, but it didn't start: bad ***, ***, ***"
    );
    let chpasswd = r#"busy: chpasswd: {a: \"psst\"}"#;
    assert_eq!(run(vec![("POST", INSTANCES, chpasswd)]).await, "busy: ***");

    let log = logs.text();
    for secret in ["hunter2", "AAAAkey", "psst", "of-the-profile", "from-the"] {
        assert!(!log.contains(secret), "{secret}: {log}");
    }
}

/// Whoever reads the YAML has the values without what is around them.
#[tokio::test]
async fn values_are_hidden_without_their_quotes() {
    let text = "#cloud-config\npassword: \"psst!\"\nchpasswd: {a: 'hush!', b: [quiet, x]}\n\
        keys:\n- 'silent'\n- {c: secret} # mine\ntoken: hidden # yours\n";
    let env = setup(Script {
        fail: vec![(
            "GET",
            START_WAIT,
            "bad psst! hush! quiet silent secret hidden x",
        )],
        ..Script::default()
    })
    .await;
    let body = with(json!({"alias": "debian/13/cloud", "user_data": text}));
    assert_eq!(
        create(&env, body).await["message"],
        "created, but it didn't start: bad *** *** *** *** *** *** x"
    );
}

#[tokio::test]
async fn a_later_start_hides_it_too() {
    let env = setup(Script {
        config: json!({"cloud-init.user-data": "#cloud-config\npassword: hunter2-hash\n"}),
        fail: vec![("GET", START_WAIT, "bad hunter2-hash")],
        ..Script::default()
    })
    .await;
    let (status, reply) = env.action("web", json!({"action": "start"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["message"], "bad ***");
}

/// [`request`] from [`FP`], with `changes`.
fn local(changes: Value) -> Value {
    let mut body = with(json!({"local": true, "alias": FP}));
    for (key, value) in changes.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

/// The create body for `changes`, from the image `record`.
async fn local_body(record: Value, changes: Value) -> Value {
    let env = setup(Script {
        image: record,
        ..Script::default()
    })
    .await;
    created(&env, local(changes)).await;
    body_of(&env, "POST", INSTANCES).pop().unwrap()
}

/// The refusal of `body`, which must write nothing.
async fn refused(env: &Env, body: Value) -> (StatusCode, Value) {
    let (status, reply) = env.hub.post(&url(&env.host), body).await;
    assert!(lines(env).iter().all(|l| l.starts_with("GET ")));
    (status, reply["error"].clone())
}

#[tokio::test]
async fn from_a_local_image() {
    let env = setup(Script::default()).await;
    // The start of the fingerprint will do, as for Incus.
    let mut body = everything();
    body["local"] = true.into();
    body["alias"] = FP[..12].into();
    created(&env, body).await;
    assert_eq!(
        lines(&env),
        [
            format!("GET /1.0/images/{}", &FP[..12]).as_str(),
            "GET /1.0/profiles?recursion=1",
            "GET /1.0/networks/incusbr1",
            "POST /1.0/instances",
            "GET /1.0/operations/create/wait?timeout=30",
            "GET /1.0/instances/web",
            "PUT /1.0/instances/web/state",
            "GET /1.0/operations/start/wait?timeout=30",
        ]
    );
    let mut expected = full("container");
    expected["source"] = json!({"type": "image", "fingerprint": FP});
    assert_eq!(body_of(&env, "POST", INSTANCES), [expected]);
}

/// As Incus reads the properties: it would refuse to start the VM without.
#[tokio::test]
async fn a_local_vm_image_says_what_it_needs() {
    let record =
        |properties: Value| kept(json!({"type": "virtual-machine", "properties": properties}));
    let vm = json!({"type": "vm"});
    for (off, on) in [("false", "true"), ("False", "1")] {
        let needs = json!({
            "requirements.secureboot": off, "requirements.cdrom_agent": on,
        });
        let body = local_body(record(needs), vm.clone()).await;
        assert_eq!(body["type"], "virtual-machine");
        assert_eq!(body["config"], json!({"security.secureboot": "false"}));
        assert_eq!(
            body["devices"],
            json!({"agent": {"type": "disk", "source": "agent:config"}})
        );
    }
    let needs = json!({
        "requirements.secureboot": "true", "requirements.cdrom_agent": "false",
    });
    for properties in [needs, json!({})] {
        let body = local_body(record(properties), vm.clone()).await;
        assert_eq!(body["config"], json!({}));
        assert_eq!(body["devices"], json!({}));
    }
    // A container gets neither.
    let needs = json!({"properties": {
        "requirements.secureboot": "false", "requirements.cdrom_agent": "true",
    }});
    let body = local_body(kept(needs), json!({})).await;
    assert_eq!(body["config"], json!({}));
    assert_eq!(body["devices"], json!({}));
}

#[tokio::test]
async fn a_local_image_that_does_not_fit() {
    let cases = [
        (
            json!({}),
            json!({"type": "vm"}),
            "type: the image is a container",
        ),
        (
            json!({"type": "virtual-machine"}),
            json!({}),
            "type: the image is a virtual machine",
        ),
        (
            json!({"architecture": "x86_64"}),
            json!({}),
            "alias: the image is for x86_64, the host is aarch64",
        ),
        (
            json!({"project": "media"}),
            json!({}),
            "alias: no such image in this project",
        ),
    ];
    for (record, changes, text) in cases {
        let env = setup(Script {
            image: kept(record),
            ..Script::default()
        })
        .await;
        let (status, error) = refused(&env, local(changes)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{text}: {error}");
        assert_eq!(error["message"], text);
    }
}

#[tokio::test]
async fn a_local_fingerprint_is_checked_before_it_goes_into_a_path() {
    let env = setup(Script::default()).await;
    let long = "a".repeat(65);
    for alias in [
        "",
        "debian/13",
        &FP[..11],
        &long,
        "06b86454720d/../../instances",
        "06b86454720d?project=media",
    ] {
        let (status, error) = refused(&env, local(json!({"alias": alias}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{alias}: {error}");
        assert_eq!(error["message"], "alias: 12 to 64 hex digits", "{alias}");
    }
    assert_eq!(lines(&env), [] as [&str; 0]);
}

#[tokio::test]
async fn an_oci_image_is_refused() {
    let env = setup(Script {
        image: kept(json!({"properties": {"type": "oci"}})),
        ..Script::default()
    })
    .await;
    let (status, error) = refused(&env, local(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(
        error["message"],
        "alias: an app image; the OCI form makes those"
    );
}

/// The image needn't say that it has cloud-init: the app warns.
#[tokio::test]
async fn user_data_is_allowed() {
    let body = local_body(kept(json!({})), json!({"user_data": USER_DATA})).await;
    assert_eq!(body["config"], json!({"cloud-init.user-data": USER_DATA}));
}

#[tokio::test]
async fn the_project_of_the_image() {
    let env = setup(Script {
        image: kept(json!({"project": "media"})),
        ..Script::default()
    })
    .await;
    let media = format!("{}?project=media", url(&env.host));
    let (status, reply) = env.hub.post(&media, local(json!({}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(
        lines(&env)[..4],
        [
            format!("GET /1.0/images/{FP}?project=media").as_str(),
            "GET /1.0/profiles?recursion=1&project=media",
            "GET /1.0/networks/incusbr0?project=media",
            "POST /1.0/instances?project=media",
        ]
    );
}

#[tokio::test]
async fn a_local_image_needs_the_same_fresh_code() {
    let privileged = json!({"security.privileged": "true"});
    let env = setup(Script {
        profiles: json!([profile("default", privileged, json!({}))]),
        ..Script::default()
    })
    .await;
    env.hub.clock.advance(STALE);
    let (status, error) = refused(&env, local(json!({}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{error}");
    assert_eq!(error["code"], "reauth_required");
}

/// Whatever it may do, and before anything about the images is told.
#[tokio::test]
async fn a_key_may_not_create_from_a_local_image() {
    let env = setup(Script::default()).await;
    let key = NewKey {
        name: "agent".into(),
        hosts: KeyHosts::All,
        permissions: Permissions {
            instances: Level::Write,
            ..Permissions::default()
        },
        host_shell_until: Some(T as i64 + 3600),
        expires_at: T as i64 + 3600,
    };
    let (_, token) = store::create(&env.hub.state.db, &key, T as i64)
        .await
        .unwrap();
    for body in [
        local(json!({})),
        local(json!({"name": "1web", "alias": "no"})),
    ] {
        let url = url(&env.host);
        let (status, reply) = env
            .hub
            .request(Method::POST, &url, Some(&token), &[], Some(body))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
        assert_eq!(reply["error"]["code"], "key_forbidden", "{reply}");
    }
    assert_eq!(lines(&env), [] as [&str; 0]);
}

#[tokio::test]
async fn multiple_profiles_description_extra_devices_and_config() {
    let env = setup(Script::default()).await;
    let body = with(json!({
        "description": "Web frontend",
        "profiles": ["default", "lan"],
        "extra_devices": [
            {
                "name": "data",
                "device": {
                    "kind": "volume",
                    "pool": "default",
                    "source": "app-data",
                    "path": "/data",
                    "readonly": true,
                },
            },
            {
                "name": "shared",
                "device": {
                    "kind": "host_path",
                    "source": "/srv/shared",
                    "path": "/mnt/shared",
                    "readonly": false,
                },
            },
            {
                "name": "eth1",
                "device": {
                    "kind": "nic",
                    "network": "incusbr0",
                    "managed": true,
                    "ipv4": "10.0.0.50",
                    "mac": "00:16:3e:11:22:33",
                },
            },
            {
                "name": "http",
                "device": {
                    "kind": "port_forward",
                    "protocol": "tcp",
                    "listen_address": "0.0.0.0",
                    "listen_port": 8080,
                    "connect_port": 80,
                },
            },
            {
                "name": "gpu0",
                "device": {
                    "kind": "gpu",
                    "pci": "0000:01:00.0",
                },
            },
        ],
        "config": [
            {"key": "boot.autostart", "value": "true"},
            {"key": "security.nesting", "value": "true"},
            {"key": "raw.lxc", "value": "lxc.apparmor.profile=unconfined\n"},
        ],
    }));
    created(&env, body).await;
    let sent = env.fake.calls();
    let post = sent
        .iter()
        .find(|c| c.method == "POST" && c.path == INSTANCES)
        .unwrap();
    let body = &post.body;
    assert_eq!(body["description"], "Web frontend");
    assert_eq!(body["profiles"], json!(["default", "lan"]));
    assert_eq!(body["config"]["boot.autostart"], "true");
    assert_eq!(body["config"]["security.nesting"], "true");
    assert_eq!(
        body["config"]["raw.lxc"],
        "lxc.apparmor.profile=unconfined\n"
    );
    assert_eq!(
        body["devices"]["data"],
        json!({"type": "disk", "pool": "default", "source": "app-data", "path": "/data", "readonly": "true"})
    );
    // Containers get shift=true on host paths.
    assert_eq!(
        body["devices"]["shared"],
        json!({"type": "disk", "source": "/srv/shared", "path": "/mnt/shared", "shift": "true"})
    );
    assert_eq!(
        body["devices"]["eth1"],
        json!({"type": "nic", "network": "incusbr0", "ipv4.address": "10.0.0.50", "hwaddr": "00:16:3e:11:22:33"})
    );
    assert_eq!(
        body["devices"]["http"],
        json!({"type": "proxy", "listen": "tcp:0.0.0.0:8080", "connect": "tcp:127.0.0.1:80"})
    );
    assert_eq!(
        body["devices"]["gpu0"],
        json!({"type": "gpu", "pci": "0000:01:00.0"})
    );
}

#[tokio::test]
async fn extra_options_that_open_host_require_fresh_code() {
    let privileged = profile("priv", json!({"security.privileged": "true"}), json!({}));
    let env = setup(Script {
        profiles: json!([profile("default", json!({}), json!({})), privileged]),
        ..Script::default()
    })
    .await;
    env.hub.clock.advance(STALE);

    let cases = [
        with(json!({"profiles": ["default", "priv"]})),
        with(json!({"config": [{"key": "security.privileged", "value": "true"}]})),
        with(json!({"config": [{"key": "raw.lxc", "value": "a=b"}]})),
        with(json!({"extra_devices": [{"name": "gpu0", "device": {"kind": "gpu"}}]})),
        with(
            json!({"extra_devices": [{"name": "hp", "device": {"kind": "host_path", "source": "/srv", "path": "/mnt"}}]}),
        ),
        with(
            json!({"extra_devices": [{"name": "nic1", "device": {"kind": "nic", "network": "phys0", "managed": true}}]}),
        ),
        with(json!({"network": "phys0"})),
    ];
    for body in cases {
        let (status, error) = refused(&env, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}: {error}");
        assert_eq!(error["code"], "reauth_required", "{body}: {error}");
    }
}

#[tokio::test]
async fn extra_options_refusals() {
    let env = setup(Script::default()).await;
    let cases = [
        (
            with(json!({"profiles": []})),
            "profiles: pick at least one profile",
        ),
        (
            with(json!({"profiles": ["default", "default"]})),
            "profiles: given twice",
        ),
        (
            with(json!({"profiles": ["default", "missing"]})),
            "profile: not on this host",
        ),
        (
            with(json!({"config": [{"key": "volatile.uuid", "value": "1"}]})),
            "can't be set here",
        ),
        (
            with(json!({"config": [{"key": "boot.autostart", "value": "true\nline2"}]})),
            "has control characters",
        ),
        (
            with(
                json!({"config": [{"key": "boot.autostart", "value": "true"}, {"key": "boot.autostart", "value": "false"}]}),
            ),
            "given twice",
        ),
        (
            with(json!({"extra_devices": [{"name": "bad/name", "device": {"kind": "gpu"}}]})),
            "not a device name",
        ),
        (
            with(
                json!({"extra_devices": [{"name": "gpu0", "device": {"kind": "gpu"}}, {"name": "gpu0", "device": {"kind": "gpu"}}]}),
            ),
            "given twice",
        ),
        (
            with(
                json!({"disk_gib": 10, "extra_devices": [{"name": "disk0", "device": {"kind": "gpu"}}]}),
            ),
            "conflicts with another device",
        ),
    ];
    for (body, want) in cases {
        let (status, error) = refused(&env, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {error}");
        let msg = error["message"].as_str().unwrap_or("");
        assert!(
            msg.contains(want),
            "expected `{want}` in `{msg}` for {body}"
        );
    }
}

/// The network that the request names becomes a card of the instance, and one
/// that hands out a card of the host is as strong as a host shell.
#[tokio::test]
async fn a_key_may_not_take_a_card_of_the_host() {
    let env = setup(Script::default()).await;
    let key = NewKey {
        name: "agent".into(),
        hosts: KeyHosts::All,
        permissions: Permissions {
            instances: Level::Write,
            ..Permissions::default()
        },
        host_shell_until: None,
        expires_at: T as i64 + 3600,
    };
    let (_, token) = store::create(&env.hub.state.db, &key, T as i64)
        .await
        .unwrap();
    let send = async |body: Value| {
        let url = url(&env.host);
        let hub = &env.hub;
        hub.request(Method::POST, &url, Some(&token), &[], Some(body))
            .await
    };
    let nic = json!({"kind": "nic", "network": "phys0", "managed": true});
    for body in [
        with(json!({"network": "phys0"})),
        with(json!({"extra_devices": [{"name": "nic1", "device": nic}]})),
    ] {
        let (status, reply) = send(body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
        assert_eq!(reply["error"]["code"], "key_forbidden", "{reply}");
        assert!(lines(&env).iter().all(|l| l.starts_with("GET ")));
    }
    // A bridge is no such card.
    let (status, reply) = send(with(json!({"network": "incusbr1"}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
}

/// A card that a profile gives counts too, unless the request replaces it.
#[tokio::test]
async fn a_profiles_card_of_the_host_needs_a_fresh_code() {
    let card = json!({"eth0": {"type": "nic", "name": "eth0", "network": "phys0"}});
    let env = setup(Script {
        profiles: json!([profile("default", json!({}), card)]),
        ..Script::default()
    })
    .await;
    env.hub.clock.advance(STALE);
    for body in [request(), local(json!({}))] {
        let (status, error) = refused(&env, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{error}");
        assert_eq!(error["code"], "reauth_required", "{error}");
    }
    created(&env, with(json!({"network": "incusbr1"}))).await;
}

#[tokio::test]
async fn a_fresh_code_allows_a_card_of_the_host() {
    let env = setup(Script::default()).await;
    created(&env, with(json!({"network": "phys0"}))).await;
}

#[tokio::test]
async fn a_network_that_is_not_there() {
    let env = setup(Script {
        fail: vec![("GET", "/1.0/networks/gone", "Network not found")],
        ..Script::default()
    })
    .await;
    let (status, error) = refused(&env, with(json!({"network": "gone"}))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{error}");
    assert_eq!(error["message"], "Network not found");
}
