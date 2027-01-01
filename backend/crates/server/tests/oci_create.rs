//! Creating an OCI container, and the options the form offers, against a fake
//! Incus and a fake registry.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

mod common;

use common::hub::{Hub, T, at};
use common::incus::{Call, Env, LIST, env, incus, operation, sync};
use common::registry::FakeRegistry;

const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OLD: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const CREATE_WAIT: &str = "/1.0/operations/create/wait?timeout=30";
const START_WAIT: &str = "/1.0/operations/start/wait?timeout=30";
const IMAGES: &str = "/1.0/images?recursion=1";
const INSTANCE: &str = "/1.0/instances/web";
const STATE: &str = "/1.0/instances/web/state";
const PROFILE: &str = "/1.0/profiles/default";
const VOLUMES: &str = "/1.0/storage-pools/default/volumes/custom";

/// What the fake Incus holds, and which requests it refuses.
#[derive(Clone)]
struct Script {
    images: Value,
    /// `config` of the record read after the create.
    config: Value,
    /// `devices` of the profile `default`.
    devices: Value,
    /// `(method, path, text)`.
    fail: Vec<(&'static str, &'static str, &'static str)>,
}

impl Default for Script {
    fn default() -> Script {
        Script {
            images: json!([]),
            config: json!({"oci.entrypoint": "nginx", "oci.cwd": "/", "oci.uid": "101", "oci.gid": "102"}),
            devices: json!({}),
            fail: Vec::new(),
        }
    }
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
    match (call.method.as_str(), call.path.as_str()) {
        ("GET", path) if path.contains("/wait") => operation(200, ""),
        ("GET", PROFILE) => sync(json!({
            "name": "default", "config": {"environment.SHARED": "from-the-profile"},
            "devices": script.devices,
        })),
        ("GET", "/1.0/profiles?recursion=1") => sync(json!([
            {"name": "default", "config": {"environment.SHARED": "from-the-profile"}, "devices": script.devices},
            {"name": "lan", "config": {}, "devices": {}},
        ])),
        ("GET", "/1.0/networks/phys0") => sync(json!({"name": "phys0", "type": "physical"})),
        ("GET", net) if net.starts_with("/1.0/networks/") => sync(json!({"type": "bridge"})),
        ("GET", IMAGES) => sync(script.images.clone()),
        ("GET", INSTANCE) => sync(json!({"name": "web", "config": script.config})),
        ("POST", "/1.0/instances") => accepted("create"),
        ("PUT", STATE) => accepted("start"),
        ("POST", VOLUMES) | ("PATCH", INSTANCE) => sync(json!({})),
        ("DELETE", _) => sync(json!({})),
        other => panic!("unexpected {other:?}"),
    }
}

/// A hub with one host, and a registry that has `nginx:alpine` at [`DIGEST`].
async fn setup(script: Script) -> (Env, FakeRegistry) {
    let env = env(incus(move |call| answer(&script, call))).await;
    let registry = FakeRegistry::new().await;
    registry.set("library/nginx", "alpine", DIGEST);
    registry.use_for(&env.hub, "docker.io").await;
    (env, registry)
}

fn request() -> Value {
    json!({
        "kind": "oci", "name": "web", "registry": "docker.io", "image": "nginx", "tag": "alpine",
        "env": [], "ports": [], "volumes": [],
    })
}

fn with(changes: Value) -> Value {
    let mut body = request();
    for (key, value) in changes.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

fn new_volume(source: &str, path: &str) -> Value {
    json!({"kind": "new", "pool": "default", "source": source, "path": path})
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

/// What the create sent, without the cache's own reads.
fn sent(env: &Env) -> Vec<Call> {
    let calls = env.fake.calls();
    calls.into_iter().filter(|c| c.path != LIST).collect()
}

fn lines(env: &Env) -> Vec<String> {
    sent(env)
        .iter()
        .map(|c| format!("{} {}", c.method, c.path))
        .collect()
}

fn body_of(env: &Env, method: &str, path: &str) -> Vec<Value> {
    sent(env)
        .into_iter()
        .filter(|c| c.method == method && c.path == path)
        .map(|c| c.body)
        .collect()
}

#[tokio::test]
async fn create_sends_the_whole_container() {
    let (env, registry) = setup(Script::default()).await;
    let body = with(json!({
        "env": [{"key": "A", "value": "b c"}, {"key": "b.c-D_1", "value": "x\ty"}],
        "ports": [
            {"protocol": "tcp", "host": 8080, "container": 80},
            {"protocol": "udp", "host": 53, "container": 53},
        ],
        "volumes": [
            new_volume("web-data", "/data"),
            {"kind": "existing", "pool": "default", "source": "shared", "path": "/shared"},
            {"kind": "path", "source": "/srv/www", "path": "/usr/share/nginx/html"},
        ],
        "entrypoint": "nginx -g 'daemon off;'",
    }));
    let job = create(&env, body).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(
        lines(&env),
        [
            "GET /1.0/profiles/default",
            "GET /1.0/images?recursion=1",
            "POST /1.0/instances",
            "GET /1.0/operations/create/wait?timeout=30",
            "GET /1.0/instances/web",
            "PATCH /1.0/instances/web",
            "POST /1.0/storage-pools/default/volumes/custom",
            "PATCH /1.0/instances/web",
            "PUT /1.0/instances/web/state",
            "GET /1.0/operations/start/wait?timeout=30",
        ]
    );
    assert!(
        registry
            .requests()
            .contains(&"HEAD /v2/library/nginx/manifests/alpine".to_owned())
    );
    assert_eq!(
        body_of(&env, "POST", "/1.0/instances"),
        [json!({
            "name": "web",
            "description": "",
            "profiles": ["default"],
            "config": {
                "environment.A": "b c",
                "environment.b.c-D_1": "x\ty",
                "oci.entrypoint": "nginx -g 'daemon off;'",
                "user.incusui.image": "docker.io/library/nginx:alpine",
                "user.incusui.digest": DIGEST,
            },
            "devices": {
                "port-tcp-8080": {"type": "proxy", "listen": "tcp:0.0.0.0:8080", "connect": "tcp:127.0.0.1:80"},
                "port-udp-53": {"type": "proxy", "listen": "udp:0.0.0.0:53", "connect": "udp:127.0.0.1:53"},
            },
            "source": {
                "type": "image", "mode": "pull", "protocol": "oci",
                "server": registry.url.as_str(),
                "alias": format!("library/nginx:alpine@{DIGEST}"),
            },
        })]
    );
    assert_eq!(
        body_of(&env, "POST", VOLUMES),
        [json!({
            "name": "web-data", "type": "custom", "content_type": "filesystem",
            "config": {"initial.uid": "101", "initial.gid": "102"},
        })]
    );
    assert_eq!(
        body_of(&env, "PATCH", INSTANCE)[1],
        json!({"devices": {
            "vol-0": {"type": "disk", "pool": "default", "source": "web-data", "path": "/data"},
            "vol-1": {"type": "disk", "pool": "default", "source": "shared", "path": "/shared"},
            "vol-2": {"type": "disk", "source": "/srv/www", "path": "/usr/share/nginx/html", "shift": "true"},
        }})
    );
    assert_eq!(
        body_of(&env, "PUT", STATE),
        [json!({"action": "start", "timeout": 30})]
    );
}

#[tokio::test]
async fn create_records_what_the_image_set() {
    let (env, _registry) = setup(Script::default()).await;
    let job = create(&env, with(json!({"entrypoint": "sleep inf"}))).await;
    assert_eq!(job["state"], "success", "{job}");
    let patches = body_of(&env, "PATCH", INSTANCE);
    // No volumes, so the record write is the only patch.
    assert_eq!(patches.len(), 1);
    let defaults = patches[0]["config"]["user.incusui.defaults"]
        .as_str()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(defaults).unwrap(),
        json!({"oci.cwd": "/", "oci.uid": "101", "oci.gid": "102"})
    );
    assert_eq!(patches[0]["config"].as_object().unwrap().len(), 1);
}

#[tokio::test]
async fn blank_entrypoint_is_none() {
    let (env, _registry) = setup(Script::default()).await;
    let job = create(&env, with(json!({"entrypoint": "  "}))).await;
    assert_eq!(job["state"], "success", "{job}");
    let config = &body_of(&env, "POST", "/1.0/instances")[0]["config"];
    assert_eq!(config.get("oci.entrypoint"), None);
}

#[tokio::test]
async fn limits_are_those_given() {
    let (env, _registry) = setup(Script::default()).await;
    let body = with(json!({"cpus": 2, "memory_mib": 1024}));
    assert_eq!(create(&env, body).await["state"], "success");
    let config = &body_of(&env, "POST", "/1.0/instances")[0]["config"];
    assert_eq!(config["limits.cpu"], "2");
    assert_eq!(config["limits.memory"], "1024MiB");
}

#[tokio::test]
async fn new_volume_belongs_to_the_image_user() {
    let script = Script {
        config: json!({"oci.uid": "472", "oci.gid": "0"}),
        ..Script::default()
    };
    let (env, _registry) = setup(script).await;
    let body = with(json!({"volumes": [new_volume("grafana", "/var/lib/grafana")]}));
    assert_eq!(create(&env, body).await["state"], "success");
    assert_eq!(
        body_of(&env, "POST", VOLUMES)[0]["config"],
        json!({"initial.uid": "472", "initial.gid": "0"})
    );
}

#[tokio::test]
async fn stale_cached_images_are_dropped() {
    let registry = FakeRegistry::new().await;
    registry.set("library/nginx", "alpine", DIGEST);
    let server = registry.url.as_str();
    let image = |fingerprint: &str, cached: bool, id: &str, server: &str| {
        json!({
            "cached": cached, "fingerprint": fingerprint,
            "properties": {"id": id, "type": "oci"},
            "update_source": {"alias": id, "protocol": "oci", "server": server},
        })
    };
    let mut other_type = image("notoci", true, "library/nginx:alpine", server);
    other_type["properties"]["type"] = json!("squashfs");
    let script = Script {
        images: json!([
            image("tag", true, "library/nginx:alpine", server),
            image("short", true, "nginx:alpine", server),
            image("digest", true, &format!("library/nginx@{OLD}"), server),
            image("same", true, &format!("library/nginx@{DIGEST}"), server),
            image("kept", false, "library/nginx:alpine", server),
            image("unit", true, "library/nginx-unit:alpine", server),
            image("elsewhere", true, "library/nginx:alpine", "https://ghcr.io"),
            other_type,
        ]),
        ..Script::default()
    };
    let env = env(incus(move |call| answer(&script, call))).await;
    registry.use_for(&env.hub, "docker.io").await;
    assert_eq!(create(&env, request()).await["state"], "success");
    let deleted: Vec<String> = lines(&env)
        .into_iter()
        .take_while(|l| l != "POST /1.0/instances")
        .filter(|l| l.starts_with("DELETE"))
        .collect();
    assert_eq!(
        deleted,
        [
            "DELETE /1.0/images/tag",
            "DELETE /1.0/images/short",
            "DELETE /1.0/images/digest",
        ]
    );
}

#[tokio::test]
async fn failed_eviction_is_ignored() {
    let script = Script {
        fail: vec![("GET", IMAGES, "no images for you")],
        ..Script::default()
    };
    let (env, _registry) = setup(script).await;
    assert_eq!(create(&env, request()).await["state"], "success");
}

fn two_volumes() -> Value {
    with(json!({"volumes": [new_volume("one", "/one"), new_volume("two", "/two")]}))
}

#[tokio::test]
async fn failed_volume_cleans_up() {
    // The second volume is refused: the first was made here and goes too.
    let env = env(incus(|call| {
        let second = call.method == "POST" && call.body["name"] == "two";
        if second {
            return (
                400,
                json!({"type": "error", "error": "Volume already exists"}),
            );
        }
        answer(&Script::default(), call)
    }))
    .await;
    let registry = FakeRegistry::new().await;
    registry.set("library/nginx", "alpine", DIGEST);
    registry.use_for(&env.hub, "docker.io").await;
    let job = create(&env, two_volumes()).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "Volume already exists");
    assert_eq!(
        lines(&env)[6..],
        [
            "POST /1.0/storage-pools/default/volumes/custom",
            "POST /1.0/storage-pools/default/volumes/custom",
            "DELETE /1.0/instances/web",
            "DELETE /1.0/storage-pools/default/volumes/custom/one",
        ]
    );
}

#[tokio::test]
async fn failed_record_write_removes_the_instance() {
    let script = Script {
        fail: vec![("PATCH", INSTANCE, "Bad patch")],
        ..Script::default()
    };
    let (env, _registry) = setup(script).await;
    let job = create(&env, two_volumes()).await;
    assert_eq!(job["message"], "Bad patch");
    assert_eq!(
        lines(&env)[5..],
        ["PATCH /1.0/instances/web", "DELETE /1.0/instances/web"]
    );
}

#[tokio::test]
async fn failed_pull_makes_no_volume() {
    let script = Script {
        fail: vec![("GET", CREATE_WAIT, "Failed to run skopeo")],
        ..Script::default()
    };
    let (env, _registry) = setup(script).await;
    let job = create(&env, two_volumes()).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "Failed to run skopeo");
    // Nothing is deleted: the create may have failed because the name is taken.
    assert_eq!(
        lines(&env),
        [
            "GET /1.0/profiles/default",
            "GET /1.0/images?recursion=1",
            "POST /1.0/instances",
            "GET /1.0/operations/create/wait?timeout=30",
        ]
    );
}

#[tokio::test]
async fn failed_start_keeps_the_container() {
    let script = Script {
        fail: vec![("GET", START_WAIT, "Failed to start device")],
        ..Script::default()
    };
    let (env, _registry) = setup(script).await;
    let job = create(&env, two_volumes()).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(
        job["message"],
        "created, but it didn't start: Failed to start device"
    );
    assert!(!lines(&env).iter().any(|l| l.starts_with("DELETE")));
}

#[tokio::test]
async fn missing_image_fails_the_job() {
    let (env, _registry) = setup(Script::default()).await;
    let job = create(&env, with(json!({"tag": "nope"}))).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "image not found, or it's private");
    assert_eq!(lines(&env), ["GET /1.0/profiles/default"]);
}

#[tokio::test]
async fn bad_requests_are_400() {
    let env = env(incus(|c| panic!("unexpected {} {}", c.method, c.path))).await;
    let long_name = "a".repeat(60);
    let long_volume = "a".repeat(64);
    let env_of = |key: &str, value: &str| json!({"env": [{"key": key, "value": value}]});
    let port = |host: u32, container: u32| json!({"ports": [{"protocol": "tcp", "host": host, "container": container}]});
    let volume = |volume: Value| json!({"volumes": [volume]});
    let at_path = |path: &str| volume(new_volume("data", path));
    let host_path = |source: &str| volume(json!({"kind": "path", "source": source, "path": "/x"}));
    let cases = [
        (json!({"kind": "image"}), "kind"),
        (json!({"name": ""}), "name"),
        (json!({"name": long_name}), "name"),
        (json!({"name": "1web"}), "name"),
        (json!({"name": "web-"}), "name"),
        (json!({"name": "we_b"}), "name"),
        (json!({"name": 5}), "name"),
        (json!({"registry": "quay.io"}), "registry"),
        (json!({"image": "Nginx"}), "image"),
        (json!({"tag": ".x"}), "tag"),
        (env_of("", "v"), "env"),
        (env_of("1A", "v"), "env"),
        (env_of("A B", "v"), "env"),
        (env_of("A=B", "v"), "env"),
        (env_of("A", "a\nb"), "env"),
        (
            json!({"env": [{"key": "A", "value": "1"}, {"key": "A", "value": "2"}]}),
            "env",
        ),
        (port(0, 80), "ports"),
        (port(80, 0), "ports"),
        (port(65536, 80), "ports"),
        (
            json!({"ports": [{"protocol": "sctp", "host": 1, "container": 1}]}),
            "ports",
        ),
        (
            json!({"ports": [
                {"protocol": "tcp", "host": 80, "container": 1},
                {"protocol": "tcp", "host": 80, "container": 2},
            ]}),
            "ports",
        ),
        (volume(new_volume("", "/x")), "volumes"),
        (volume(new_volume("-a", "/x")), "volumes"),
        (volume(new_volume("a/b", "/x")), "volumes"),
        (volume(new_volume(&long_volume, "/x")), "volumes"),
        (
            volume(json!({"kind": "new", "source": "data", "path": "/x"})),
            "volumes",
        ),
        (
            volume(json!({"kind": "existing", "pool": "../x", "source": "data", "path": "/x"})),
            "volumes",
        ),
        (at_path("data"), "volumes"),
        (at_path("/"), "volumes"),
        (at_path("//"), "volumes"),
        (at_path("/a/../b"), "volumes"),
        (
            json!({"volumes": [new_volume("a", "/x"), new_volume("b", "/x")]}),
            "volumes",
        ),
        (host_path("srv"), "volumes"),
        (host_path("/srv/.."), "volumes"),
        // A line break would add lines to the container's LXC config.
        (
            json!({"entrypoint": "sh\nlxc.hook.pre-start = /bin/true"}),
            "entrypoint",
        ),
        (json!({"entrypoint": "sh\r"}), "entrypoint"),
        (json!({"cpus": 0}), "cpus: 1 to 256"),
        (json!({"memory_mib": 63}), "memory_mib: 64 to 1048576"),
        (json!({"entrypoint": "sh\u{0}"}), "entrypoint"),
        (host_path("/srv\n/x"), "volumes[0].source"),
        (host_path("/srv\t"), "volumes[0].source"),
        (at_path("/data\n/x"), "volumes[0].path"),
        (at_path("/data\t"), "volumes[0].path"),
        (volume(new_volume("da\nta", "/x")), "volumes[0].source"),
        (
            volume(json!({"kind": "new", "pool": "a\nb", "source": "data", "path": "/x"})),
            "volumes[0].pool",
        ),
    ];
    for (changes, field) in cases {
        let body = with(changes.clone());
        let (status, reply) = env.hub.post(&url(&env.host), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{changes}: {reply}");
        assert_eq!(reply["error"]["code"], "bad_request", "{changes}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains(field), "{changes}: {message}");
    }
    assert_eq!(lines(&env), [] as [&str; 0]);
}

/// The names that are still allowed at the edges of the rules.
#[tokio::test]
async fn longest_names_are_accepted() {
    let (env, _registry) = setup(Script::default()).await;
    let body = with(json!({
        "name": format!("a{}", "-9".repeat(29)),
        "ports": [
            {"protocol": "tcp", "host": 53, "container": 53},
            {"protocol": "udp", "host": 53, "container": 53},
        ],
        "entrypoint": "sh\t-c",
    }));
    let (status, reply) = env.hub.post(&url(&env.host), body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
}

#[tokio::test]
async fn host_path_needs_a_fresh_code() {
    let (env, _registry) = setup(Script::default()).await;
    env.hub.clock.advance(Duration::from_secs(11 * 60));
    let body = with(json!({"volumes": [{"kind": "path", "source": "/srv", "path": "/srv"}]}));
    let (status, reply) = env.hub.post(&url(&env.host), body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(reply["error"]["code"], "reauth_required");
    // The code is asked for before the host is looked at.
    let (status, _) = env.hub.post(&url("nope"), body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    reauth(&env).await;
    assert_eq!(create(&env, body).await["state"], "success");
}

/// The default profile can open the host just as a path can.
#[tokio::test]
async fn a_default_profile_with_host_access_needs_a_fresh_code() {
    let (env, _registry) = setup(Script {
        devices: json!({"kvm": {"type": "unix-char", "source": "/dev/kvm"}}),
        ..Script::default()
    })
    .await;
    env.hub.clock.advance(Duration::from_secs(11 * 60));
    let (status, reply) = env.hub.post(&url(&env.host), request()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["error"]["code"], "reauth_required");
    assert_eq!(lines(&env), ["GET /1.0/profiles/default"]);

    reauth(&env).await;
    assert_eq!(create(&env, request()).await["state"], "success");
}

/// A network of the profile can hand out a card of the host.
#[tokio::test]
async fn a_default_profile_with_a_card_of_the_host_needs_a_fresh_code() {
    let (env, _registry) = setup(Script {
        devices: json!({"eth0": {"type": "nic", "name": "eth0", "network": "phys0"}}),
        ..Script::default()
    })
    .await;
    env.hub.clock.advance(Duration::from_secs(11 * 60));
    let (status, reply) = env.hub.post(&url(&env.host), request()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
    assert_eq!(reply["error"]["code"], "reauth_required");
    assert!(lines(&env).iter().all(|l| l.starts_with("GET ")));

    reauth(&env).await;
    assert_eq!(create(&env, request()).await["state"], "success");
}

#[tokio::test]
async fn an_unreadable_profile_fails_the_create() {
    let (env, _registry) = setup(Script {
        fail: vec![("GET", PROFILE, "Database is down")],
        ..Script::default()
    })
    .await;
    let (status, reply) = env.hub.post(&url(&env.host), request()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{reply}");
    assert_eq!(reply["error"]["message"], "Database is down");
    assert_eq!(lines(&env), ["GET /1.0/profiles/default"]);
}

/// Make the session fresh again, 11 minutes after [`T`].
async fn reauth(env: &Env) {
    let secret = totp_rs::Secret::try_from_base32("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
    let now = at(T + 11 * 60)
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let code = totp.generate(now.as_secs()).to_string();
    let (status, reply) = env
        .hub
        .post("/api/v1/auth/reauth", json!({"totp": code}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{reply}");
}

#[tokio::test]
async fn create_without_a_host_path_never_asks() {
    let (env, _registry) = setup(Script::default()).await;
    env.hub.clock.advance(Duration::from_secs(11 * 60));
    assert_eq!(create(&env, two_volumes()).await["state"], "success");
}

#[tokio::test]
async fn create_on_offline_host_is_409_now() {
    let hub = Hub::new().await;
    let host = hub.host("web-1", None).await;
    let (status, reply) = hub.post(&url(&host), request()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(reply["error"]["code"], "host_offline");
    let (status, reply) = hub.get(&format!("/api/v1/hosts/{host}/options")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    let (status, reply) = hub.post(&url("nope"), request()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(reply["error"]["code"], "not_found");
}

#[tokio::test]
async fn create_needs_the_csrf_header() {
    let hub = Hub::new().await;
    let cookie = format!("__Host-session={}", hub.session);
    let (status, reply) = hub
        .request(
            Method::POST,
            &url("h1"),
            None,
            &[("cookie", &cookie)],
            Some(request()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(reply["error"]["code"], "csrf");
}

#[tokio::test]
async fn options_list_pools_and_volumes() {
    let env = env(incus(|call| match call.path.as_str() {
        "/1.0/storage-pools" => sync(json!([
            "/1.0/storage-pools/fast",
            "/1.0/storage-pools/default"
        ])),
        "/1.0/storage-pools/fast/volumes/custom?recursion=1" => sync(json!([])),
        "/1.0/storage-pools/default/volumes/custom?recursion=1" => sync(json!([
            {"name": "web-data", "content_type": "filesystem", "used_by": [
                "/1.0/instances/web",
                "/1.0/instances/web/snapshots/snap0",
                "/1.0/instances/api?project=default",
                "/1.0/profiles/default",
            ]},
            {"name": "web-data/snap0", "content_type": "filesystem", "used_by": []},
            {"name": "disk", "content_type": "block", "used_by": []},
            {"name": "cache", "content_type": "filesystem", "used_by": null},
        ])),
        "/1.0" => sync(json!({"environment": {"driver": "lxc | qemu"}})),
        "/1.0/profiles?recursion=1" | "/1.0/networks?recursion=1" => sync(json!([])),
        "/1.0/resources" => sync(json!({})),
        other => panic!("unexpected {other}"),
    }))
    .await;
    let (status, body) = env
        .hub
        .get(&format!("/api/v1/hosts/{}/options", env.host))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "pools": ["default", "fast"],
            "volumes": [
                {"pool": "default", "name": "cache", "used_by": []},
                {"pool": "default", "name": "web-data", "used_by": ["api", "web"]},
            ],
            "vms": true,
            "profiles": [],
            "networks": [],
        })
    );
}

/// What the fake Incus of the options holds. A null `warnings` is a refusal.
struct Offer {
    drivers: &'static str,
    warnings: Value,
    profiles: Value,
    networks: Value,
}

impl Default for Offer {
    fn default() -> Offer {
        Offer {
            drivers: "lxc | qemu",
            warnings: json!([]),
            profiles: json!([{"name": "default"}]),
            networks: json!([]),
        }
    }
}

/// The options of a host whose Incus answers with `offer`.
async fn options(offer: Offer) -> Value {
    let env = env(incus(move |call| match call.path.as_str() {
        "/1.0" => sync(json!({"environment": {"driver": offer.drivers}})),
        "/1.0/warnings?recursion=1" if offer.warnings.is_null() => {
            (500, json!({"type": "error", "error": "no warnings today"}))
        }
        "/1.0/warnings?recursion=1" => sync(offer.warnings.clone()),
        "/1.0/profiles?recursion=1" => sync(offer.profiles.clone()),
        "/1.0/networks?recursion=1" => sync(offer.networks.clone()),
        "/1.0/storage-pools" => sync(json!([])),
        "/1.0/resources" => sync(json!({})),
        other => panic!("unexpected {other}"),
    }))
    .await;
    let (status, body) = env
        .hub
        .get(&format!("/api/v1/hosts/{}/options", env.host))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn not_operational(message: &str) -> Value {
    json!({"type": "Instance type not operational", "last_message": message})
}

#[tokio::test]
async fn options_with_vms() {
    // A warning left from before doesn't matter once `qemu` is there.
    let body = options(Offer {
        warnings: json!([not_operational("KVM support is missing (no /dev/kvm)")]),
        ..Offer::default()
    })
    .await;
    assert_eq!(body["vms"], true);
    assert_eq!(body.get("no_vms_reason"), None, "{body}");
}

#[tokio::test]
async fn options_without_vms_give_incuss_reason() {
    let body = options(Offer {
        drivers: "lxc",
        warnings: json!([
            {"type": "Couldn't find CGroup", "last_message": "cgroup is missing"},
            not_operational("Failed to load LXC"),
            not_operational("KVM support is missing (no /dev/kvm)"),
        ]),
        ..Offer::default()
    })
    .await;
    assert_eq!(body["vms"], false);
    assert_eq!(
        body["no_vms_reason"],
        "KVM support is missing (no /dev/kvm)"
    );
}

#[tokio::test]
async fn no_warning_gives_the_plain_reason() {
    let body = options(Offer {
        drivers: "lxc",
        warnings: json!([not_operational("Failed to load LXC")]),
        ..Offer::default()
    })
    .await;
    assert_eq!(body["vms"], false);
    assert_eq!(body["no_vms_reason"], "This host can't run VMs");
}

#[tokio::test]
async fn warnings_failing_is_not_an_error() {
    let body = options(Offer {
        drivers: "lxc",
        warnings: Value::Null,
        ..Offer::default()
    })
    .await;
    assert_eq!(body["vms"], false);
    assert_eq!(body["no_vms_reason"], "This host can't run VMs");
}

#[tokio::test]
async fn only_managed_networks() {
    let body = options(Offer {
        networks: json!([
            {"name": "lxdbr1", "managed": true},
            {"name": "eth0", "managed": false},
            {"name": "incusbr0", "managed": true},
        ]),
        ..Offer::default()
    })
    .await;
    assert_eq!(body["networks"], json!(["incusbr0", "lxdbr1"]));
}

#[tokio::test]
async fn profiles_start_with_default() {
    let body = options(Offer {
        profiles: json!([{"name": "lan"}, {"name": "default"}, {"name": "bridge"}]),
        ..Offer::default()
    })
    .await;
    assert_eq!(body["profiles"], json!(["default", "bridge", "lan"]));
}

/// Incus's own texts can quote a variable, as it is or escaped.
#[tokio::test]
async fn env_values_stay_out_of_errors() {
    let logs = common::capture_logs_with("debug");
    let body = with(json!({
        "env": [
            // `SHORT` first: the longer value must still be replaced first.
            {"key": "SHORT", "value": "hush"},
            {"key": "TOKEN", "value": "hush-hush"},
            {"key": "QUOTED", "value": "say \"psst\""},
            {"key": "EMPTY", "value": ""},
        ],
        "volumes": [new_volume("data", "/data")],
    }));
    let run = async |fail| {
        let script = Script {
            fail,
            ..Script::default()
        };
        let (env, _registry) = setup(script).await;
        create(&env, body.clone()).await["message"].clone()
    };

    let create_failed = run(vec![(
        "GET",
        CREATE_WAIT,
        r#"Failed to set LXC config: lxc.environment.runtime="TOKEN=hush-hush""#,
    )])
    .await;
    assert_eq!(
        create_failed,
        r#"Failed to set LXC config: lxc.environment.runtime="TOKEN=***""#
    );
    let start_failed = run(vec![(
        "GET",
        START_WAIT,
        "bad SHORT=hush TOKEN=hush-hush SHARED=from-the-profile",
    )])
    .await;
    assert_eq!(
        start_failed,
        "created, but it didn't start: bad SHORT=*** TOKEN=*** SHARED=***"
    );
    // The volume fails and so does removing the instance, which is logged.
    let cleanup_failed = run(vec![
        ("POST", VOLUMES, r#"Pool is full: QUOTED=say "psst""#),
        ("DELETE", INSTANCE, r#"busy: "QUOTED=say \"psst\"""#),
    ])
    .await;
    assert_eq!(cleanup_failed, "Pool is full: QUOTED=***");

    let text = logs.text();
    assert!(text.contains(r#"busy: "QUOTED=***""#), "{text}");
    for value in ["hush", "psst", "from-the-profile"] {
        assert!(!text.contains(value), "{value}: {text}");
    }
}

#[tokio::test]
async fn oci_with_description_profiles_extra_devices_and_config() {
    let (env, _registry) = setup(Script::default()).await;
    let body = with(json!({
        "description": "Reverse proxy",
        "profiles": ["default", "lan"],
        "extra_devices": [
            {"name": "gpu0", "device": {"kind": "gpu", "pci": "0000:01:00.0"}},
        ],
        "config": [
            {"key": "boot.autostart", "value": "true"},
        ],
    }));
    let job = create(&env, body).await;
    assert_eq!(job["state"], "success", "{job}");
    let sent = env.fake.calls();
    let post = sent
        .iter()
        .find(|c| c.method == "POST" && c.path == "/1.0/instances")
        .unwrap();
    let body = &post.body;
    assert_eq!(body["description"], "Reverse proxy");
    assert_eq!(body["profiles"], json!(["default", "lan"]));
    assert_eq!(body["config"]["boot.autostart"], "true");
    assert_eq!(
        body["devices"]["gpu0"],
        json!({"type": "gpu", "pci": "0000:01:00.0"})
    );
}

#[tokio::test]
async fn oci_extra_device_collision_with_volume_or_port_is_refused() {
    let (env, _registry) = setup(Script::default()).await;
    let vol_collision = with(json!({
        "volumes": [new_volume("data", "/data")],
        "extra_devices": [{"name": "vol-0", "device": {"kind": "gpu"}}],
    }));
    let (status, reply) = env.hub.post(&url(&env.host), vol_collision).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("conflicts with another device"),
        "{reply}"
    );
}

#[tokio::test]
async fn options_lists_gpus_when_present() {
    let env = env(incus(|call| match call.path.as_str() {
        "/1.0" => sync(json!({"environment": {"driver": "lxc | qemu"}})),
        "/1.0/storage-pools" | "/1.0/profiles?recursion=1" | "/1.0/networks?recursion=1" => {
            sync(json!([]))
        }
        "/1.0/resources" => sync(json!({
            "gpu": {
                "cards": [
                    {"pci_address": "0000:01:00.0", "product": "RTX 4090"},
                ]
            }
        })),
        other => panic!("unexpected {other}"),
    }))
    .await;
    let (status, body) = env
        .hub
        .get(&format!("/api/v1/hosts/{}/options", env.host))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["gpus"],
        json!([{"pci": "0000:01:00.0", "name": "RTX 4090"}])
    );
}
