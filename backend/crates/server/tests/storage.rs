//! `GET /api/v1/hosts/{host}/storage`: pools, volumes, buckets and S3.

use axum::http::StatusCode;
use serde_json::{Value, json};

mod common;

use common::hub::Hub;
use common::incus::{Call, Env, env, incus, operation, sync};

const POOLS: &str = "/1.0/storage-pools?recursion=1";
const NETWORKS: &str = "/1.0/networks?recursion=1";

fn error(status: u16, text: &str) -> (u16, Value) {
    (
        status,
        json!({"type": "error", "error": text, "error_code": status}),
    )
}

/// An Incus with a `dir` pool, a `ceph` pool (no buckets), and a bridge.
fn answer(address: &str, bridge: bool, call: &Call) -> (u16, Value) {
    match call.path.as_str() {
        "/1.0" => sync(json!({
            "config": {"core.storage_buckets_address": address},
            "environment": {"certificate": "PEM", "server_name": "host-1"},
        })),
        POOLS => sync(json!([
            {"name": "local pool", "driver": "dir"},
            {"name": "far", "driver": "ceph"},
        ])),
        NETWORKS => sync(if bridge {
            json!([
                {"name": "eth0", "type": "physical", "managed": false, "config": {}},
                {"name": "br0", "type": "bridge", "managed": true,
                 "config": {"ipv4.address": "192.0.2.1/24", "ipv6.address": "2001:db8::1/64"}},
            ])
        } else {
            json!([])
        }),
        "/1.0/storage-pools/local%20pool/resources" => {
            sync(json!({"space": {"used": 10, "total": 100}}))
        }
        "/1.0/storage-pools/far/resources" => error(500, "no"),
        "/1.0/storage-pools/local%20pool/volumes/custom?recursion=1&all-projects=true" => {
            sync(json!([
                {"name": "data", "content_type": "filesystem", "config": {"size": "2GiB"},
                 "used_by": [
                    "/1.0/instances/web?project=default",
                    "/1.0/instances/web",
                    "/1.0/instances/web/snapshots/s0",
                    "/1.0/profiles/my%20profile",
                 ]},
                {"name": "data/snap0", "content_type": "filesystem", "config": {}, "used_by": []},
                {"name": "disk", "content_type": "block", "config": {"size": "1000000"}, "used_by": []},
                {"name": "debian", "content_type": "iso", "config": {}},
            ]))
        }
        "/1.0/storage-pools/far/volumes/custom?recursion=1&all-projects=true" => sync(json!([])),
        "/1.0/storage-pools/local%20pool/buckets?recursion=1&all-projects=true" => sync(json!([
            {"name": "photos", "config": {"size": "5GB"}, "s3_url": "https://[::]:8555/photos"},
        ])),
        "/1.0/storage-pools/far/buckets?recursion=1&all-projects=true" => {
            error(400, "Storage pool driver \"ceph\" does not support buckets")
        }
        "/1.0/storage-pools/local%20pool/buckets/photos/keys" => sync(json!([
            {"name": "a", "access-key": "access", "secret-key": "secret-key"},
            {"name": "b", "access-key": "access", "secret-key": "secret-key"},
        ])),
        _ => error(404, "not found"),
    }
}

async fn storage_env(address: &'static str, bridge: bool) -> Env {
    env(incus(move |call| answer(address, bridge, call))).await
}

async fn storage(env: &Env) -> (StatusCode, Value) {
    let path = format!("/api/v1/hosts/{}/storage", env.host);
    env.hub.get(&path).await
}

#[tokio::test]
async fn lists_pools_volumes_and_buckets() {
    let env = storage_env("192.0.2.1:8555", true).await;
    let (status, body) = storage(&env).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["pools"],
        json!([
            {"name": "far", "driver": "ceph", "used": null, "total": null, "buckets": false},
            {"name": "local pool", "driver": "dir", "used": 10, "total": 100, "buckets": true},
        ])
    );
    assert_eq!(
        body["volumes"],
        json!([
            {"pool": "local pool", "name": "data", "kind": "filesystem", "size": 2147483648u64,
             "instances": ["web"], "users": [{"project": "default", "name": "web"}],
             "profiles": ["my profile"], "project": "default"},
            {"pool": "local pool", "name": "debian", "kind": "iso", "size": null,
             "instances": [], "users": [], "profiles": [], "project": "default"},
            {"pool": "local pool", "name": "disk", "kind": "block", "size": 1000000,
             "instances": [], "users": [], "profiles": [], "project": "default"},
        ])
    );
    assert_eq!(
        body["buckets"],
        json!([{"pool": "local pool", "name": "photos", "size": 5000000000u64, "keys": 2, "project": "default",
                "url": "https://192.0.2.1:8555/photos"}])
    );
    assert_eq!(
        body["s3"],
        json!({"mode": "bridge", "address": "192.0.2.1:8555", "network": "br0",
               "certificate": "PEM", "server_name": "host-1"})
    );
}

#[tokio::test]
async fn pool_without_resources() {
    let env = storage_env("", false).await;
    let (status, body) = storage(&env).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pools"][0]["used"], Value::Null);
    assert_eq!(body["pools"][0]["total"], Value::Null);
    assert_eq!(body["pools"][1]["total"], json!(100));
}

#[tokio::test]
async fn another_failure_fails_the_request() {
    let env = env(incus(|call| {
        if call
            .path
            .ends_with("/buckets?recursion=1&all-projects=true")
        {
            error(500, "database is locked")
        } else {
            answer("", false, call)
        }
    }))
    .await;
    let (status, body) = storage(&env).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["message"], "database is locked");
}

/// The address, whether a bridge has `192.0.2.1`, then the mode, the bridge and
/// the bucket's URL.
type S3Case = (
    &'static str,
    bool,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
);

#[tokio::test]
async fn s3_modes() {
    let cases: [S3Case; 9] = [
        ("", true, "off", None, None),
        (
            ":8555",
            true,
            "everywhere",
            None,
            Some("https://host-1:8555/photos"),
        ),
        (
            "0.0.0.0:8555",
            true,
            "everywhere",
            None,
            Some("https://host-1:8555/photos"),
        ),
        (
            "[::]:8555",
            true,
            "everywhere",
            None,
            Some("https://host-1:8555/photos"),
        ),
        (
            "192.0.2.1:9000",
            true,
            "bridge",
            Some("br0"),
            Some("https://192.0.2.1:9000/photos"),
        ),
        (
            "[2001:db8:0::1]:8555",
            true,
            "bridge",
            Some("br0"),
            Some("https://[2001:db8::1]:8555/photos"),
        ),
        // Incus takes its default port when there is none.
        (
            "192.0.2.1",
            true,
            "bridge",
            Some("br0"),
            Some("https://192.0.2.1:9000/photos"),
        ),
        ("192.0.2.1:8555", false, "broken", None, None),
        ("198.51.100.1:8555", true, "broken", None, None),
    ];
    for (address, bridge, mode, network, url) in cases {
        let env = storage_env(address, bridge).await;
        let (status, body) = storage(&env).await;
        assert_eq!(status, StatusCode::OK, "{address}: {body}");
        let s3 = &body["s3"];
        assert_eq!(s3["mode"], mode, "{address} {bridge}");
        assert_eq!(s3["network"], json!(network), "{address} {bridge}");
        let given = (!address.is_empty()).then_some(address);
        assert_eq!(s3["address"], json!(given), "{address}");
        assert_eq!(body["buckets"][0]["url"], json!(url), "{address} {bridge}");
    }
}

#[tokio::test]
async fn no_secret_in_storage() {
    let env = storage_env("", true).await;
    let (status, body) = storage(&env).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["buckets"][0]["keys"], 2);
    assert!(!body.to_string().contains("secret-key"), "{body}");
    // Never asked with `recursion`, which would give the secrets.
    let keys = "/1.0/storage-pools/local%20pool/buckets/photos/keys";
    assert_eq!(env.fake.count("GET", keys), 1);
}

#[tokio::test]
async fn offline_host() {
    let hub = Hub::new().await;
    let host = hub.host("web-2", None).await;
    for path in ["storage", "networks"] {
        let (status, body) = hub.get(&format!("/api/v1/hosts/{host}/{path}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
        assert_eq!(body["error"]["code"], "host_offline");
    }
}

const VOLUMES: &str = "/1.0/storage-pools/local%20pool/volumes/custom";
const CHANGED_MEANWHILE: &str = "it was changed meanwhile; try again";

/// A custom volume of the pool `local pool`.
fn custom(name: &str, kind: &str, size: &str, used_by: &[&str]) -> Value {
    json!({"name": name, "content_type": kind, "description": "kept",
           "config": {"size": size}, "used_by": used_by})
}

fn instance(kind: &str) -> Value {
    let data = json!({"type": "disk", "pool": "local pool", "source": "data", "path": "/data"});
    let root = json!({"type": "disk", "pool": "local pool", "path": "/"});
    let nic = json!({"type": "nic", "network": "br0"});
    json!({
        "type": kind, "name": "web", "status": "Running",
        "architecture": "aarch64", "description": "my site", "ephemeral": false,
        "stateful": false, "profiles": ["default", "lan"],
        "config": {"limits.cpu": "2", "volatile.uuid": "u1"},
        "devices": {
            "vol-0": data,
            "eth1": nic,
            "shared": {"type": "disk", "source": "/srv", "path": "/srv"},
        },
        "expanded_devices": {
            "vol-0": data,
            "eth1": nic,
            "shared": {"type": "disk", "source": "/srv", "path": "/srv"},
            "root": root,
            "media": {"type": "disk", "pool": "local pool", "source": "media", "path": "/media"},
        },
    })
}

/// An Incus with the container `web`, the VM `vm` and a few volumes. `etag`
/// is what a read of an instance has for one, `put` how a `PUT` goes.
fn volumes_answer(etag: bool, put: u16, call: &Call) -> (u16, Value) {
    let path = call.path.as_str();
    if call.method != "GET" {
        return match call.method.as_str() {
            "PUT" if put != 200 => error(put, "ETag doesn't match"),
            _ => sync(json!({})),
        };
    }
    if let Some(name) = path.strip_prefix(VOLUMES).and_then(|p| p.strip_prefix('/')) {
        return match name {
            "data" => sync(custom(
                "data",
                "filesystem",
                "2GiB",
                &["/1.0/instances/web"],
            )),
            "free" => sync(custom(
                "free",
                "filesystem",
                "",
                &["/1.0/instances/web/snapshots/s"],
            )),
            "disk" => sync(custom("disk", "block", "2GiB", &[])),
            "taken" => sync(custom("taken", "block", "2GiB", &["/1.0/instances/vm"])),
            "shared" => sync(custom("shared", "filesystem", "", &["/1.0/profiles/lan"])),
            "debian" => sync(custom("debian", "iso", "", &["/1.0/instances/vm"])),
            "web" => sync(custom("web", "filesystem", "1GiB", &[])),
            _ => error(404, "Storage volume not found"),
        };
    }
    let kind = match path {
        "/1.0/instances/web" => "container",
        "/1.0/instances/vm" => "virtual-machine",
        "/1.0/profiles/lan" => {
            return sync(json!({"devices": {"media": {"type": "disk"}}}));
        }
        "/1.0/profiles/default" => return sync(json!({"devices": {"root": {"type": "disk"}}})),
        _ => return error(404, "Instance not found"),
    };
    let (status, mut body) = sync(instance(kind));
    if etag {
        body["etag"] = json!("\"v1\"");
    }
    (status, body)
}

async fn volumes_env() -> Env {
    env(incus(|call| volumes_answer(true, 200, call))).await
}

fn url(env: &Env, rest: &str) -> String {
    format!("/api/v1/hosts/{}/{rest}", env.host)
}

/// The requests that change something.
fn writes(env: &Env) -> Vec<Call> {
    env.fake
        .calls()
        .into_iter()
        .filter(|c| c.method != "GET")
        .collect()
}

/// The job of a `202`, once it has ended.
async fn job(env: &Env, (status, body): (StatusCode, Value)) -> Value {
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    env.finished(body["job_id"].as_str().unwrap()).await
}

/// A `202` whose job succeeds and sends one request.
async fn sends_one(env: &Env, reply: (StatusCode, Value), kind: &str, target: &str) -> Call {
    let before = writes(env).len();
    let job = job(env, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], kind);
    assert_eq!(job["target"], target);
    let mut sent = writes(env).split_off(before);
    assert_eq!(sent.len(), 1, "{sent:?}");
    sent.remove(0)
}

#[track_caller]
fn refused(reply: (StatusCode, Value), status: StatusCode, message: &str) {
    assert_eq!(reply.0, status, "{}", reply.1);
    assert_eq!(reply.1["error"]["message"], message);
}

async fn patch(env: &Env, name: &str, body: Value) -> (StatusCode, Value) {
    let path = url(env, &format!("pools/local%20pool/volumes/{name}"));
    env.hub.patch(&path, body).await
}

async fn delete(env: &Env, name: &str) -> (StatusCode, Value) {
    let path = url(env, &format!("pools/local%20pool/volumes/{name}"));
    env.hub.delete(&path).await
}

async fn attach(
    env: &Env,
    instance: &str,
    volume: &str,
    path: Option<&str>,
) -> (StatusCode, Value) {
    let mut body = json!({"pool": "local pool", "volume": volume});
    if let Some(path) = path {
        body["path"] = path.into();
    }
    let url = url(env, &format!("instances/{instance}/volumes"));
    env.hub.post(&url, body).await
}

async fn detach(env: &Env, instance: &str, device: &str) -> (StatusCode, Value) {
    let path = url(env, &format!("instances/{instance}/volumes/{device}"));
    env.hub.delete(&path).await
}

#[tokio::test]
async fn create_sends() {
    let env = volumes_env().await;
    let cases = [
        ("filesystem", Some(1024), json!({"size": "1024MiB"})),
        ("filesystem", None, json!({})),
        ("block", Some(8), json!({"size": "8MiB"})),
    ];
    for (kind, size, config) in cases {
        let mut body = json!({"pool": "local pool", "name": "new-1", "kind": kind});
        if let Some(size) = size {
            body["size_mib"] = json!(size);
        }
        let reply = env.hub.post(&url(&env, "volumes"), body).await;
        let call = sends_one(&env, reply, "volume.create", "new-1").await;
        assert_eq!(
            (call.method.as_str(), call.path.as_str()),
            ("POST", VOLUMES)
        );
        assert_eq!(
            call.body,
            json!({"name": "new-1", "type": "custom", "content_type": kind, "config": config})
        );
    }
}

#[tokio::test]
async fn a_block_volume_needs_a_size() {
    let env = volumes_env().await;
    for size in [None, Some(0)] {
        let mut body = json!({"pool": "local pool", "name": "new", "kind": "block"});
        if let Some(size) = size {
            body["size_mib"] = json!(size);
        }
        let reply = env.hub.post(&url(&env, "volumes"), body).await;
        refused(
            reply,
            StatusCode::BAD_REQUEST,
            "size_mib: a block volume needs a size",
        );
    }
    let reply = patch(&env, "disk", json!({"size_mib": 0})).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "size_mib: a block volume needs a size",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn resize_keeps_the_description() {
    let env = volumes_env().await;
    // A filesystem's limit goes both ways, a block volume's size only up.
    for (name, size_mib, size) in [
        ("data", 1, "1MiB"),
        ("data", 0, ""),
        ("disk", 2048, "2048MiB"),
        ("disk", 4096, "4096MiB"),
    ] {
        let reply = patch(&env, name, json!({"size_mib": size_mib})).await;
        let call = sends_one(&env, reply, "volume.resize", name).await;
        assert_eq!(call.method, "PATCH");
        assert_eq!(call.path, format!("{VOLUMES}/{name}"));
        assert_eq!(
            call.body,
            json!({"description": "kept", "config": {"size": size}})
        );
    }
}

#[tokio::test]
async fn a_block_volume_doesnt_shrink() {
    let env = volumes_env().await;
    let reply = patch(&env, "disk", json!({"size_mib": 2047})).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "size_mib: a block volume can only grow",
    );
    let reply = patch(&env, "debian", json!({"size_mib": 4096})).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "size_mib: an ISO has the size of its file",
    );
    let reply = patch(&env, "gone", json!({"size_mib": 4096})).await;
    refused(reply, StatusCode::NOT_FOUND, "no such volume");
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn rename_while_running() {
    let env = env(incus(|call| match call.method.as_str() {
        "POST" => error(500, "Volume is still in use by running instances"),
        _ => volumes_answer(true, 200, call),
    }))
    .await;
    let reply = patch(&env, "data", json!({"name": "other"})).await;
    let job = job(&env, reply).await;
    assert_eq!(job["kind"], "volume.rename");
    assert_eq!(job["target"], "data");
    assert_eq!(
        job["message"],
        "Volume is still in use by running instances"
    );
    let call = &writes(&env)[0];
    assert_eq!(call.path, format!("{VOLUMES}/data"));
    assert_eq!(call.body, json!({"name": "other"}));
}

#[tokio::test]
async fn delete_sends() {
    let env = volumes_env().await;
    // A snapshot of an instance is for Incus to judge.
    for name in ["disk", "free"] {
        let reply = delete(&env, name).await;
        let call = sends_one(&env, reply, "volume.delete", name).await;
        assert_eq!(call.method, "DELETE");
        assert_eq!(call.path, format!("{VOLUMES}/{name}"));
    }
    refused(
        delete(&env, "gone").await,
        StatusCode::NOT_FOUND,
        "no such volume",
    );
}

#[tokio::test]
async fn delete_in_use() {
    let env = volumes_env().await;
    let reply = delete(&env, "data").await;
    refused(
        reply,
        StatusCode::CONFLICT,
        "it is used by the instance `web`",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn delete_used_by_a_profile() {
    let env = volumes_env().await;
    let reply = delete(&env, "shared").await;
    refused(
        reply,
        StatusCode::CONFLICT,
        "it is used by the profile `lan`",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn delete_of_a_volume_taken_after_the_answer() {
    let mut reads = 0;
    let env = env(move |call: &Call| {
        if call.path != format!("{VOLUMES}/free") {
            return error(404, "not found");
        }
        reads += 1;
        match reads {
            1 => sync(custom("free", "filesystem", "", &[])),
            _ => sync(custom("free", "filesystem", "", &["/1.0/instances/web"])),
        }
    })
    .await;
    let reply = delete(&env, "free").await;
    let job = job(&env, reply).await;
    assert_eq!(job["message"], "it is used by the instance `web`");
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn bad_names() {
    let env = volumes_env().await;
    for name in ["", "-a", "a b", "a/b", ".."] {
        let body = json!({"pool": "local pool", "name": name, "kind": "filesystem"});
        let (status, body) = env.hub.post(&url(&env, "volumes"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
        let (status, body) = patch(&env, "data", json!({"name": name})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
    }
    let body = json!({"pool": "", "name": "new", "kind": "filesystem"});
    let (status, _) = env.hub.post(&url(&env, "volumes"), body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for body in [json!({}), json!({"name": "a", "size_mib": 1})] {
        let reply = patch(&env, "data", body).await;
        refused(reply, StatusCode::BAD_REQUEST, "one of name and size_mib");
    }
    for (status, _) in [
        attach(&env, "a_b", "free", Some("/x")).await,
        detach(&env, "a_b", "vol-0").await,
    ] {
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    for path in ["x", "/", "/.", "/a/../b", "/a\nb"] {
        let (status, body) = attach(&env, "web", "free", Some(path)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path:?}: {body}");
    }
    assert!(env.fake.calls().iter().all(|c| c.method == "GET"));
}

#[tokio::test]
async fn attach_block_to_a_container() {
    let env = volumes_env().await;
    let reply = attach(&env, "web", "disk", None).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "only a VM can have this volume",
    );
    let reply = attach(&env, "web", "debian", None).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "only a VM can have this volume",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn attach_a_used_block_volume() {
    let env = volumes_env().await;
    let reply = attach(&env, "vm", "taken", None).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "it is used by the instance `vm`",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn attach_checks_the_path_and_the_names() {
    let env = volumes_env().await;
    let reply = attach(&env, "web", "free", None).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "path: a filesystem volume needs one",
    );
    let reply = attach(&env, "vm", "disk", Some("/x")).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "path: only a filesystem volume has one",
    );
    let reply = attach(&env, "vm", "gone", None).await;
    refused(reply, StatusCode::NOT_FOUND, "no such volume");
    let reply = attach(&env, "gone", "disk", None).await;
    refused(reply, StatusCode::NOT_FOUND, "no such instance or snapshot");
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn attach_a_filesystem() {
    let env = volumes_env().await;
    let reply = attach(&env, "web", "free", Some("/srv/data")).await;
    let call = sends_one(&env, reply, "volume.attach", "web").await;
    assert_eq!(call.method, "PATCH");
    assert_eq!(call.path, "/1.0/instances/web");
    assert_eq!(
        call.body,
        json!({"devices": {"vol-1":
            {"type": "disk", "pool": "local pool", "source": "free", "path": "/srv/data"}}})
    );
    // An ISO may be in several VMs at once, and has no path.
    let reply = attach(&env, "vm", "debian", None).await;
    let call = sends_one(&env, reply, "volume.attach", "vm").await;
    assert_eq!(
        call.body,
        json!({"devices": {"vol-1": {"type": "disk", "pool": "local pool", "source": "debian"}}})
    );
}

#[tokio::test]
async fn an_iso_reaches_a_windows_vm_on_usb() {
    // Windows Setup has no driver for virtio-scsi, Incus's default bus.
    let system = std::sync::Arc::new(std::sync::Mutex::new(""));
    let os = system.clone();
    let env = env(incus(move |call: &Call| {
        let (status, mut body) = volumes_answer(true, 200, call);
        if call.method == "GET" && call.path == "/1.0/instances/vm" {
            // The expanded config: a profile can have set it.
            body["metadata"]["expanded_config"] = json!({"image.os": *os.lock().unwrap()});
        }
        (status, body)
    }))
    .await;
    for (os, volume, bus) in [
        ("Windows", "debian", Some("usb")),
        ("windows server", "debian", Some("usb")),
        ("Debian", "debian", None),
        ("", "debian", None),
        ("Windows", "disk", None),
    ] {
        *system.lock().unwrap() = os;
        let reply = attach(&env, "vm", volume, None).await;
        let call = sends_one(&env, reply, "volume.attach", "vm").await;
        let mut device = json!({"type": "disk", "pool": "local pool", "source": volume});
        if let Some(bus) = bus {
            device["io.bus"] = bus.into();
        }
        assert_eq!(
            call.body,
            json!({"devices": {"vol-1": device}}),
            "{os} {volume}"
        );
    }
}

#[tokio::test]
async fn two_attaches_take_two_names() {
    let mut devices = serde_json::Map::new();
    let mut coming = None;
    let mut polls = 0;
    let env = env(move |call: &Call| {
        if call.method == "PATCH" {
            coming = Some(call.body["devices"].clone());
            polls = 0;
            return (
                202,
                json!({"type": "async", "operation": "/1.0/operations/op1"}),
            );
        }
        if call.path.starts_with("/1.0/operations/") {
            polls += 1;
            if polls < 5 {
                return operation(103, "");
            }
            if let Some(Value::Object(new)) = coming.take() {
                devices.extend(new);
            }
            return operation(200, "");
        }
        if call.path == "/1.0/instances/web" {
            return sync(
                json!({"type": "container", "devices": devices, "expanded_devices": devices}),
            );
        }
        volumes_answer(true, 200, call)
    })
    .await;
    let (first, second) = tokio::join!(
        attach(&env, "web", "free", Some("/a")),
        attach(&env, "web", "web", Some("/b")),
    );
    for reply in [first, second] {
        assert_eq!(job(&env, reply).await["state"], "success");
    }
    let mut names: Vec<String> = writes(&env)
        .iter()
        .flat_map(|c| c.body["devices"].as_object().unwrap().keys().cloned())
        .collect();
    names.sort();
    assert_eq!(names, ["vol-0", "vol-1"]);
}

#[tokio::test]
async fn two_vms_dont_both_get_a_block_volume() {
    let mut used_by: Vec<String> = Vec::new();
    let mut coming = None;
    let mut polls = 0;
    let env = env(move |call: &Call| {
        if call.method == "PATCH" {
            coming = Some(call.path.clone());
            polls = 0;
            return (
                202,
                json!({"type": "async", "operation": "/1.0/operations/op1"}),
            );
        }
        if call.path.starts_with("/1.0/operations/") {
            // Long enough for both requests to get their `202` first.
            polls += 1;
            if polls < 10 {
                return operation(103, "");
            }
            used_by.extend(coming.take());
            return operation(200, "");
        }
        if call.path == format!("{VOLUMES}/disk") {
            let used_by: Vec<&str> = used_by.iter().map(String::as_str).collect();
            return sync(custom("disk", "block", "2GiB", &used_by));
        }
        match call.path.as_str() {
            "/1.0/instances/vm" | "/1.0/instances/vm2" => sync(instance("virtual-machine")),
            _ => error(404, "not found"),
        }
    })
    .await;
    let (first, second) = tokio::join!(
        attach(&env, "vm", "disk", None),
        attach(&env, "vm2", "disk", None),
    );
    let jobs = [job(&env, first).await, job(&env, second).await];
    let (done, failed): (Vec<_>, Vec<_>) = jobs.iter().partition(|j| j["state"] == "success");
    assert_eq!((done.len(), failed.len()), (1, 1), "{jobs:?}");
    let winner = done[0]["target"].as_str().unwrap();
    assert_eq!(
        failed[0]["message"],
        format!("it is used by the instance `{winner}`")
    );
    assert_eq!(writes(&env).len(), 1);
}

#[tokio::test]
async fn detach_keeps_everything_else() {
    let env = volumes_env().await;
    let reply = detach(&env, "web", "vol-0").await;
    let call = sends_one(&env, reply, "volume.detach", "web").await;
    assert_eq!(call.method, "PUT");
    assert_eq!(call.path, "/1.0/instances/web");
    assert_eq!(call.if_match, "\"v1\"");
    let read = instance("container");
    let mut want = json!({});
    for key in [
        "architecture",
        "config",
        "description",
        "devices",
        "ephemeral",
        "profiles",
        "stateful",
    ] {
        want[key] = read[key].clone();
    }
    want["devices"].as_object_mut().unwrap().remove("vol-0");
    assert_eq!(call.body, want);
}

#[tokio::test]
async fn detach_after_a_change() {
    let env = env(incus(|call| volumes_answer(true, 412, call))).await;
    let reply = detach(&env, "web", "vol-0").await;
    let job = job(&env, reply).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], CHANGED_MEANWHILE);
}

#[tokio::test]
async fn detach_from_a_profile() {
    let env = volumes_env().await;
    let reply = detach(&env, "web", "media").await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "it comes from the profile `lan`",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn detach_of_the_root_disk() {
    let env = volumes_env().await;
    for device in ["root", "eth1", "shared"] {
        let reply = detach(&env, "web", device).await;
        refused(reply, StatusCode::BAD_REQUEST, "this device isn't a volume");
    }
    let reply = detach(&env, "web", "vol-9").await;
    refused(reply, StatusCode::NOT_FOUND, "no such device");
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn detach_with_an_old_agent() {
    let env = env(incus(|call| volumes_answer(false, 200, call))).await;
    let reply = detach(&env, "web", "vol-0").await;
    assert_eq!(reply.1["error"]["code"], "agent_too_old");
    refused(
        reply,
        StatusCode::CONFLICT,
        "update HaruIncus on this host first",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn detach_during_an_image_update() {
    let env = volumes_env().await;
    let _claim = env
        .hub
        .state
        .locks
        .claim_rollback(&env.host, "web")
        .unwrap();
    for reply in [
        detach(&env, "web", "vol-0").await,
        attach(&env, "web", "free", Some("/x")).await,
    ] {
        assert_eq!(reply.0, StatusCode::CONFLICT, "{}", reply.1);
        assert_eq!(reply.1["error"]["code"], "conflict");
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_volume_named_like_an_instance_takes_no_lock() {
    let env = volumes_env().await;
    let _claim = env
        .hub
        .state
        .locks
        .claim_rollback(&env.host, "web")
        .unwrap();
    let reply = patch(&env, "web", json!({"size_mib": 1})).await;
    sends_one(&env, reply, "volume.resize", "web").await;
    let reply = delete(&env, "web").await;
    sends_one(&env, reply, "volume.delete", "web").await;
}

#[tokio::test]
async fn a_vanished_bucket_is_not_an_instance() {
    let env = env(incus(|call| {
        if call.path.ends_with("/keys") {
            error(404, "Storage bucket not found")
        } else {
            answer("", false, call)
        }
    }))
    .await;
    let reply = storage(&env).await;
    refused(reply, StatusCode::NOT_FOUND, "no such bucket");
}

/// The volume `data` and the bucket `films` are in `default` and in `lab`.
fn two_projects(call: &Call) -> (u16, Value) {
    const POOL: &str = "/1.0/storage-pools/far";
    let of = |used_by: Value, project: &str| {
        json!({"name": "data", "content_type": "filesystem", "description": "kept",
               "config": {}, "used_by": used_by, "project": project})
    };
    let web = json!(["/1.0/instances/web", "/1.0/instances/web?project=media"]);
    match (call.method.as_str(), call.path.strip_prefix(POOL)) {
        ("GET", Some("/volumes/custom?recursion=1&all-projects=true")) => {
            sync(json!([of(json!([]), "lab"), of(web, "default"),]))
        }
        ("GET", Some("/volumes/custom/data?project=lab")) => sync(of(json!([]), "lab")),
        ("GET", Some("/volumes/custom/data")) => sync(of(web, "default")),
        ("GET", Some("/buckets?recursion=1&all-projects=true")) => sync(json!([
            {"name": "films", "config": {}, "project": "lab"},
        ])),
        ("GET", Some("/buckets/films?project=lab")) => {
            sync(json!({"name": "films", "description": "mine", "config": {}}))
        }
        ("GET", Some("/buckets/films/keys?project=lab")) => sync(json!(["/x", "/y"])),
        ("GET", Some("/buckets/films/keys?recursion=1&project=lab")) => sync(json!([
            {"name": "a", "access-key": "access", "secret-key": "hidden", "role": "admin"},
        ])),
        ("GET", Some("/buckets/films/keys/a?project=lab")) => sync(json!({"secret-key": "hidden"})),
        ("GET", Some(_)) => error(404, "not found"),
        ("GET", None) => answer("", false, call),
        _ => sync(json!({})),
    }
}

#[tokio::test]
async fn one_name_in_two_projects() {
    let env = env(incus(two_projects)).await;
    // An app from before projects would delete the one of `default` for it.
    let (_, body) = storage(&env).await;
    for kind in ["volumes", "buckets"] {
        for stored in body[kind].as_array().unwrap() {
            assert_eq!(stored["project"], "default", "{stored}");
        }
    }
    let path = format!("/api/v1/hosts/{}/storage?all_projects=true", env.host);
    let (status, body) = env.hub.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let volumes: Vec<_> = body["volumes"].as_array().unwrap().iter().collect();
    let far: Vec<_> = volumes.iter().filter(|v| v["pool"] == "far").collect();
    assert_eq!(far.len(), 2);
    assert_eq!(far[0]["project"], "default");
    assert_eq!(
        far[0]["users"],
        json!([
            {"project": "default", "name": "web"},
            {"project": "media", "name": "web"},
        ])
    );
    // For an app from before projects.
    assert_eq!(far[0]["instances"], json!(["web"]));
    assert_eq!(far[1]["project"], "lab");
    let films = body["buckets"].as_array().unwrap().iter();
    let films: Vec<_> = films.filter(|b| b["name"] == "films").collect();
    assert_eq!(films.len(), 1);
    assert_eq!(
        (&films[0]["project"], &films[0]["keys"]),
        (&json!("lab"), &json!(2))
    );
}

#[tokio::test]
async fn writes_stay_in_the_project() {
    let env = env(incus(two_projects)).await;
    let volume = |project: &str| url(&env, &format!("pools/far/volumes/data?project={project}"));
    let bucket = |rest: &str| url(&env, &format!("pools/far/buckets/films{rest}?project=lab"));

    // The one of `default` is in use, by two of the same name.
    let reply = env.hub.delete(&volume("default")).await;
    refused(
        reply,
        StatusCode::CONFLICT,
        "it is used by the instance `web` and the instance `media/web`",
    );
    for (reply, kind) in [
        (env.hub.delete(&volume("lab")).await, "volume.delete"),
        (
            env.hub.patch(&volume("lab"), json!({"name": "new"})).await,
            "volume.rename",
        ),
        (
            env.hub.patch(&volume("lab"), json!({"size_mib": 5})).await,
            "volume.resize",
        ),
        (
            env.hub.patch(&bucket(""), json!({"size_mib": 5})).await,
            "bucket.resize",
        ),
        (env.hub.delete(&bucket("")).await, "bucket.delete"),
    ] {
        let job = job(&env, reply).await;
        assert_eq!(
            (&job["kind"], &job["state"]),
            (&json!(kind), &json!("success"))
        );
        assert_eq!(job["project"], "lab");
    }
    let (status, keys) = env.hub.get(&bucket("/keys")).await;
    assert_eq!((status, &keys[0]["name"]), (StatusCode::OK, &json!("a")));
    let (status, secret) = env.hub.get(&bucket("/keys/a/secret")).await;
    assert_eq!(
        (status, &secret["secret_key"]),
        (StatusCode::OK, &json!("hidden"))
    );
    let new = json!({"name": "b", "role": "admin"});
    let (status, _) = env.hub.post(&bucket("/keys"), new).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = env.hub.delete(&bucket("/keys/b")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let sent = writes(&env);
    assert!(
        sent.iter().all(|call| call.path.ends_with("?project=lab")),
        "{sent:?}"
    );
    assert_eq!(sent.len(), 7);
}

/// S3 finds a bucket by its name alone.
#[tokio::test]
async fn a_bucket_name_is_taken_by_any_project() {
    let env = env(incus(two_projects)).await;
    let new = json!({"pool": "far", "name": "films"});
    let reply = env.hub.post(&url(&env, "buckets"), new).await;
    refused(
        reply,
        StatusCode::CONFLICT,
        "the pool `far` already has a bucket with this name",
    );
}
