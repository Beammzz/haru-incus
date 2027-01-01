//! Snapshots and deleting an instance, over the real agent listener.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

mod common;

use common::hub::Hub;
use common::incus::{Call, Env, env, incus, operation, sync};

const OP: &str = "/1.0/operations/op1";

fn error(status: u16, text: &str) -> (u16, Value) {
    (
        status,
        json!({"type": "error", "error": text, "error_code": status}),
    )
}

/// Any write starts an operation that succeeds.
fn writes_work(call: &Call) -> (u16, Value) {
    if call.path.starts_with(OP) {
        return operation(200, "");
    }
    if (call.method.as_str(), call.path.as_str()) == ("GET", "/1.0/instances/web") {
        return sync(json!({"name": "web", "config": {}}));
    }
    let snapshot = call.path.strip_prefix("/1.0/instances/web/snapshots/");
    if call.method == "GET"
        && let Some(name) = snapshot
    {
        return sync(json!({"name": name, "config": {}}));
    }
    assert_ne!(call.method, "GET", "unexpected GET {}", call.path);
    (
        202,
        json!({"type": "async", "operation": OP, "metadata": {}}),
    )
}

fn base(host: &str) -> String {
    format!("/api/v1/hosts/{host}/instances/web")
}

async fn write(env: &Env, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let path = format!("{}{path}", base(&env.host));
    env.hub
        .request(method, &path, Some(&env.hub.session), &[], body)
        .await
}

/// The write is accepted and its job succeeds. Gives what reached Incus and the job's kind.
async fn done(env: &Env, method: Method, path: &str, body: Option<Value>) -> (Call, String) {
    let (status, reply) = write(env, method, path, body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    let calls = env.fake.calls();
    assert!(
        calls.iter().any(|c| c.path.starts_with(OP)),
        "the operation was not waited for"
    );
    let sent = calls.into_iter().rfind(|c| c.method != "GET").unwrap();
    (sent, job["kind"].as_str().unwrap().to_owned())
}

fn snapshot(name: &str, created_at: &str, size: Value) -> Value {
    json!({"name": name, "created_at": created_at, "expires_at": "0001-01-01T00:00:00Z",
           "stateful": false, "size": size, "config": {"environment.TOKEN": "hush"}})
}

async fn list(metadata: Value) -> Value {
    let env = env(incus(move |call| {
        assert_eq!(call.path, "/1.0/instances/web/snapshots?recursion=1");
        sync(metadata.clone())
    }))
    .await;
    let (status, body) = env.hub.get(&format!("{}/snapshots", base(&env.host))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test]
async fn snapshots_are_listed_newest_first() {
    // As text, "…T09…" sorts after "…T05…", but +07:00 makes it the older one.
    let body = list(json!([
        snapshot("older", "2026-12-20T09:00:00+07:00", json!(-1)),
        snapshot("web/newer", "2026-12-20T05:00:00Z", json!(96_608_256)),
    ]))
    .await;
    assert_eq!(
        body,
        json!([
            {"name": "newer", "created_at": 1_797_742_800, "expires_at": null,
             "stateful": false, "size": 96_608_256},
            {"name": "older", "created_at": 1_797_732_000, "expires_at": null,
             "stateful": false, "size": null},
        ])
    );
}

#[tokio::test]
async fn no_snapshots_is_an_empty_list() {
    assert_eq!(list(Value::Null).await, json!([]));
}

#[tokio::test]
async fn snapshots_of_an_unknown_instance_are_404() {
    let env = env(incus(|_| error(404, "Instance not found"))).await;
    let (status, body) = env.hub.get(&format!("{}/snapshots", base(&env.host))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["message"], "no such instance or snapshot");
}

#[tokio::test]
async fn create_sends_name_and_stateful_false() {
    let env = env(incus(writes_work)).await;
    let body = Some(json!({"name": "pre-upgrade_1.2"}));
    let (sent, kind) = done(&env, Method::POST, "/snapshots", body).await;
    assert_eq!(kind, "snapshot.create");
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("POST", "/1.0/instances/web/snapshots")
    );
    assert_eq!(
        sent.body,
        json!({"name": "pre-upgrade_1.2", "stateful": false})
    );
}

#[tokio::test]
async fn create_without_a_name_lets_incus_choose() {
    let env = env(incus(writes_work)).await;
    let (sent, _) = done(&env, Method::POST, "/snapshots", Some(json!({}))).await;
    assert_eq!(sent.body, json!({"name": "", "stateful": false}));
}

#[tokio::test]
async fn restore_puts_the_snapshot_name() {
    let env = env(incus(writes_work)).await;
    let (sent, kind) = done(&env, Method::POST, "/snapshots/snap0/restore", None).await;
    assert_eq!(kind, "snapshot.restore");
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("PUT", "/1.0/instances/web")
    );
    assert_eq!(sent.body, json!({"restore": "snap0"}));
}

/// A restore brings back the snapshot's profiles, which a change of a profile
/// goes by.
#[tokio::test]
async fn a_restore_waits_for_the_hosts_turn() {
    let mut env = env(incus(writes_work)).await;
    // A job waits as long as it takes, unlike a request.
    env.hub.state.turn_wait = Duration::from_millis(50);
    let turn = env.hub.state.locks.host_wide(&env.host);
    let held = turn.lock().await;
    let (status, reply) = write(&env, Method::POST, "/snapshots/snap0/restore", None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let calls = env.fake.calls();
    assert!(calls.iter().all(|c| c.method == "GET"));
    drop(held);
    let job = env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
}

/// The instance, and one snapshot of it with other access to the host.
fn with_access(now: Value, then: Value) -> impl Fn(&Call) -> (u16, Value) {
    move |call| match (call.method.as_str(), call.path.as_str()) {
        ("GET", "/1.0/instances/web") => sync(now.clone()),
        ("GET", "/1.0/instances/web/snapshots/snap0") => sync(then.clone()),
        ("GET", "/1.0/networks/phys0") => sync(json!({"name": "phys0", "type": "physical"})),
        ("GET", "/1.0/networks/br0") => sync(json!({"name": "br0", "type": "bridge"})),
        _ => writes_work(call),
    }
}

/// A snapshot can be from before the instance lost its way into the host.
#[tokio::test]
async fn a_restore_that_opens_the_host_needs_a_fresh_code() {
    let config = |key: &str| json!({"name": "web", "expanded_config": {(key): "true"}});
    let device = |device: Value| json!({"name": "web", "expanded_devices": {"d": device}});
    let nic = |net: &str| device(json!({"type": "nic", "network": net}));
    let plain = json!({"name": "web"});
    let srv = device(json!({"type": "disk", "source": "/srv", "path": "/srv"}));
    for (now, then, opens) in [
        (plain.clone(), config("security.privileged"), true),
        (plain.clone(), srv.clone(), true),
        (plain.clone(), nic("phys0"), true),
        (plain.clone(), nic("br0"), false),
        (srv.clone(), srv.clone(), false),
        (srv, plain, false),
    ] {
        let what = format!("{now} -> {then}");
        let env = env(incus(with_access(now, then))).await;
        env.hub.clock.advance(Duration::from_secs(11 * 60));
        let restore = "/snapshots/snap0/restore";
        if opens {
            let (status, reply) = write(&env, Method::POST, restore, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{what}");
            assert_eq!(reply["error"]["code"], "reauth_required", "{what}");
            let calls = env.fake.calls();
            assert!(calls.iter().all(|c| c.method == "GET"), "{what}");
            env.reauth().await;
        }
        done(&env, Method::POST, restore, None).await;
    }
}

#[tokio::test]
async fn delete_snapshot_and_delete_instance_send_delete() {
    let env = env(incus(writes_work)).await;
    let (sent, kind) = done(&env, Method::DELETE, "/snapshots/snap0", None).await;
    assert_eq!(kind, "snapshot.delete");
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("DELETE", "/1.0/instances/web/snapshots/snap0")
    );
    let (sent, kind) = done(&env, Method::DELETE, "", None).await;
    assert_eq!(kind, "instance.delete");
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("DELETE", "/1.0/instances/web")
    );
}

#[tokio::test]
async fn odd_existing_names_work() {
    let env = env(incus(writes_work)).await;
    let odd = "/snapshots/before%20upgrade%2012%3A30";
    let (sent, _) = done(&env, Method::DELETE, odd, None).await;
    assert_eq!(
        sent.path,
        "/1.0/instances/web/snapshots/before%20upgrade%2012%3A30"
    );
    let (sent, _) = done(&env, Method::POST, &format!("{odd}/restore"), None).await;
    assert_eq!(sent.body, json!({"restore": "before upgrade 12:30"}));
}

#[tokio::test]
async fn bad_snapshot_names_are_400() {
    let env = env(incus(|c| panic!("unexpected {} {}", c.method, c.path))).await;
    let long = "a".repeat(64);
    for name in ["", ".", "..", "a/b", "a b", long.as_str()] {
        let body = Some(json!({"name": name}));
        let (status, reply) = write(&env, Method::POST, "/snapshots", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}");
        assert_eq!(reply["error"]["code"], "bad_request");
    }
    let (status, _) = write(&env, Method::POST, "/snapshots", Some(json!({"name": 5}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for name in ["%2E%2E", "a%2Fb", "a%00b"] {
        let path = format!("/snapshots/{name}");
        let (status, _) = write(&env, Method::DELETE, &path, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "delete {name}");
        let (status, _) = write(&env, Method::POST, &format!("{path}/restore"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "restore {name}");
    }
}

#[tokio::test]
async fn deleting_a_running_instance_fails_with_incus_text() {
    let env = env(incus(|_| error(400, "Instance is running"))).await;
    let (status, reply) = write(&env, Method::DELETE, "", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let job = env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "Instance is running");
}

#[tokio::test]
async fn create_with_expiry_sends_rfc3339_and_rejects_bad_expiry() {
    let env = env(incus(writes_work)).await;
    let body = Some(json!({"name": "keep-a-week", "expires_at": 1_797_742_800}));
    let (sent, kind) = done(&env, Method::POST, "/snapshots", body).await;
    assert_eq!(kind, "snapshot.create");
    assert_eq!(
        sent.body,
        json!({
            "name": "keep-a-week",
            "stateful": false,
            "expires_at": "2026-12-20T05:00:00Z"
        })
    );
    for bad in [0, -10] {
        let (status, _) = write(
            &env,
            Method::POST,
            "/snapshots",
            Some(json!({"expires_at": bad})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "expires_at={bad}");
    }
}

#[tokio::test]
async fn update_snapshot_sets_and_clears_expiry() {
    let env = env(incus(writes_work)).await;
    let (sent, kind) = done(
        &env,
        Method::PATCH,
        "/snapshots/snap0",
        Some(json!({"expires_at": 1_797_742_800})),
    )
    .await;
    assert_eq!(kind, "snapshot.update");
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        ("PUT", "/1.0/instances/web/snapshots/snap0")
    );
    assert_eq!(sent.body, json!({"expires_at": "2026-12-20T05:00:00Z"}));

    let (sent, kind) = done(
        &env,
        Method::PATCH,
        "/snapshots/before%20upgrade%2012%3A30",
        Some(json!({"expires_at": null})),
    )
    .await;
    assert_eq!(kind, "snapshot.update");
    assert_eq!(
        sent.path,
        "/1.0/instances/web/snapshots/before%20upgrade%2012%3A30"
    );
    assert_eq!(sent.body, json!({"expires_at": "0001-01-01T00:00:00Z"}));

    let (status, _) = write(
        &env,
        Method::PATCH,
        "/snapshots/snap0",
        Some(json!({"expires_at": 0})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Omitting `expires_at` must be rejected, not silently clear expiry.
    let (status, _) = write(&env, Method::PATCH, "/snapshots/snap0", Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A snapshot literally named `delete` is not shadowed by `snapshots:delete`.
    let (sent, kind) = done(
        &env,
        Method::PATCH,
        "/snapshots/delete",
        Some(json!({"expires_at": null})),
    )
    .await;
    assert_eq!(kind, "snapshot.update");
    assert_eq!(sent.path, "/1.0/instances/web/snapshots/delete");
    let (sent, kind) = done(&env, Method::DELETE, "/snapshots/delete", None).await;
    assert_eq!(kind, "snapshot.delete");
    assert_eq!(sent.path, "/1.0/instances/web/snapshots/delete");
}

#[tokio::test]
async fn rename_snapshot_posts_new_name() {
    let env = env(incus(writes_work)).await;
    let (sent, kind) = done(
        &env,
        Method::POST,
        "/snapshots/before%20upgrade%2012%3A30/rename",
        Some(json!({"name": "after-upgrade"})),
    )
    .await;
    assert_eq!(kind, "snapshot.rename");
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        (
            "POST",
            "/1.0/instances/web/snapshots/before%20upgrade%2012%3A30"
        )
    );
    assert_eq!(sent.body, json!({"name": "after-upgrade"}));

    for bad in ["", "a b", "..", "a/b"] {
        let (status, _) = write(
            &env,
            Method::POST,
            "/snapshots/snap0/rename",
            Some(json!({"name": bad})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "rename to {bad:?}");
    }
}

#[tokio::test]
async fn bulk_delete_snapshots_deletes_deduplicated_names() {
    let env = env(incus(writes_work)).await;
    let (status, reply) = write(
        &env,
        Method::POST,
        "/snapshots:delete",
        Some(json!({"names": ["snap0", "before upgrade 12:30", "snap0"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], "snapshot.delete");
    let deleted: Vec<String> = env
        .fake
        .calls()
        .into_iter()
        .filter(|c| c.method == "DELETE")
        .map(|c| c.path)
        .collect();
    assert_eq!(
        deleted,
        vec![
            "/1.0/instances/web/snapshots/snap0",
            "/1.0/instances/web/snapshots/before%20upgrade%2012%3A30",
        ]
    );

    let (status, _) = write(
        &env,
        Method::POST,
        "/snapshots:delete",
        Some(json!({"names": []})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = write(
        &env,
        Method::POST,
        "/snapshots:delete",
        Some(json!({"names": ["ok", "bad/name"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn copy_from_snapshot_and_editable_snapshot() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let created = AtomicBool::new(false);
    let env = env(incus(move |call| {
        if call.path.starts_with(OP) {
            return operation(200, "");
        }
        match (call.method.as_str(), call.path.as_str()) {
            ("GET", "/1.0/instances/web/snapshots/snap0") => {
                let (status, mut body) = sync(json!({
                    "name": "snap0",
                    "description": "from snap",
                    "architecture": "x86_64",
                    "ephemeral": false,
                    "stateful": false,
                    "profiles": ["default"],
                    "config": {"user.incusui.image": "docker.io/library/nginx:latest", "boot.autostart": "true"},
                    "devices": {"vol-0": {"type": "disk", "pool": "default", "source": "data", "path": "/data"}},
                    "expanded_devices": {"vol-0": {"type": "disk", "pool": "default", "source": "data", "path": "/data"}},
                }));
                body["etag"] = json!("snap-etag-1");
                (status, body)
            }
            ("GET", "/1.0/profiles/default") => sync(json!({"name": "default", "config": {}, "devices": {}})),
            ("GET", "/1.0/resources") => sync(json!({})),
            ("GET", "/1.0/instances/web-fresh") => {
                if created.load(Ordering::Acquire) {
                    sync(json!({
                        "name": "web-fresh",
                        "description": "from snap",
                        "architecture": "x86_64",
                        "ephemeral": false,
                        "stateful": false,
                        "profiles": ["default"],
                        "config": {"volatile.uuid": "uuid-copy", "user.incusui.image": "docker.io/library/nginx:latest", "boot.autostart": "false"},
                        "devices": {"vol-0": {"type": "none"}},
                    }))
                } else {
                    error(404, "Instance not found")
                }
            }
            ("POST", "/1.0/instances") => {
                created.store(true, Ordering::Release);
                (
                    202,
                    json!({"type": "async", "operation": OP, "metadata": {}}),
                )
            }
            ("PUT", "/1.0/instances/web-fresh") => (
                202,
                json!({"type": "async", "operation": OP, "metadata": {}}),
            ),
            _ => error(404, &format!("unexpected {} {}", call.method, call.path)),
        }
    }))
    .await;

    // Reading editable for a snapshot returns its own devices and description.
    let (status, editable) = env
        .hub
        .get(&format!("{}/editable?snapshot=snap0", base(&env.host)))
        .await;
    assert_eq!(status, StatusCode::OK, "{editable}");
    assert_eq!(editable["description"], "from snap");
    assert_eq!(editable["devices"][0]["name"], "vol-0");

    // Rejects snapshots: true when copying from a snapshot.
    let (status, reply) = write(
        &env,
        Method::POST,
        "/copy",
        Some(json!({"to": "web-fresh", "snapshot": "snap0", "snapshots": true})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");

    // Rejects bad snapshot name.
    let (status, _) = write(
        &env,
        Method::POST,
        "/copy",
        Some(json!({"to": "web-fresh", "snapshot": "a/b"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Copies from snapshot with source "web/snap0" and completes cleanup PUT.
    let (status, reply) = write(
        &env,
        Method::POST,
        "/copy",
        Some(json!({"to": "web-fresh", "snapshot": "snap0"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    let calls = env.fake.calls();
    let create = calls
        .iter()
        .find(|c| c.method == "POST" && c.path == "/1.0/instances")
        .expect("POST /1.0/instances was sent");
    assert_eq!(
        create.body["source"],
        json!({
            "type": "copy",
            "source": "web/snap0",
            "project": "default",
            "instance_only": true,
        })
    );
    let cleanup = calls
        .iter()
        .find(|c| c.method == "PUT" && c.path == "/1.0/instances/web-fresh")
        .expect("PUT /1.0/instances/web-fresh cleanup was sent");
    assert!(cleanup.body["config"].get("user.incusui.image").is_none());
    assert_eq!(cleanup.body["devices"], json!({}));
}

fn all_writes() -> [(Method, &'static str, Option<Value>); 7] {
    [
        (Method::DELETE, "", None),
        (Method::POST, "/snapshots", Some(json!({}))),
        (
            Method::PATCH,
            "/snapshots/s1",
            Some(json!({"expires_at": null})),
        ),
        (
            Method::POST,
            "/snapshots/s1/rename",
            Some(json!({"name": "s2"})),
        ),
        (Method::POST, "/snapshots/s1/restore", None),
        (Method::DELETE, "/snapshots/s1", None),
        (
            Method::POST,
            "/snapshots:delete",
            Some(json!({"names": ["s1"]})),
        ),
    ]
}

#[tokio::test]
async fn writes_on_an_offline_host_are_409_now() {
    let hub = Hub::new().await;
    let host = hub.host("web-1", None).await;
    for (method, path, body) in all_writes() {
        let path = format!("{}{path}", base(&host));
        let (status, reply) = hub
            .request(method.clone(), &path, Some(&hub.session), &[], body)
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{method} {path}");
        assert_eq!(reply["error"]["code"], "host_offline");
    }
}

#[tokio::test]
async fn cookie_writes_need_the_csrf_header() {
    let hub = Hub::new().await;
    let cookie = format!("__Host-session={}", hub.session);
    for (method, path, body) in all_writes() {
        let path = format!("{}{path}", base("h1"));
        let (status, reply) = hub
            .request(method.clone(), &path, None, &[("cookie", &cookie)], body)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(reply["error"]["code"], "csrf");
    }
}
