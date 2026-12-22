//! What keeps the other writes away from a swap, and from the kept and
//! unfinished versions of a container, against a fake Incus that keeps state.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

mod common;

use common::hub::wait_until;
use common::incus::{Call, Fake, FakeIncus, PROFILE_SECRET, wait_until_async};
use common::oci::{NEW, OLD, OLDEST, Test, mac, running, setup, with_a_kept_one};
use common::tls::AgentCert;

const SWAPPING: &str = "an update or rollback of it is running";
const WRITING: &str = "something else is running on it; try again";
const OPERATIONS: &str = "/1.0/operations?recursion=1";

/// The URL below `/instances`, and the body.
type Write = (Method, String, Option<Value>);

fn action(name: &str, action: &str) -> Write {
    let body = json!({"action": action});
    (Method::POST, format!("/{name}/actions"), Some(body))
}

fn delete(name: &str) -> Write {
    (Method::DELETE, format!("/{name}"), None)
}

fn restore(name: &str) -> Write {
    let path = format!("/{name}/snapshots/snap0/restore");
    (Method::POST, path, None)
}

/// Every write there is on an instance, in an order in which all of them work
/// on one that runs.
fn all_writes(name: &str) -> Vec<Write> {
    let snapshots = format!("/{name}/snapshots");
    let create = json!({
        "kind": "oci", "name": name, "registry": "docker.io", "image": "nginx", "tag": "alpine",
        "env": [], "ports": [], "volumes": [],
    });
    vec![
        action(name, "stop"),
        action(name, "start"),
        action(name, "restart"),
        (Method::POST, snapshots.clone(), Some(json!({}))),
        restore(name),
        (Method::DELETE, format!("{snapshots}/snap0"), None),
        action(name, "stop"),
        delete(name),
        (Method::POST, String::new(), Some(create)),
    ]
}

async fn send(t: &Test, host: &str, (method, path, body): Write) -> (StatusCode, Value) {
    let hub = &t.env.hub;
    let path = format!("/api/v1/hosts/{host}/instances{path}");
    hub.request(method, &path, Some(&hub.session), &[], body)
        .await
}

/// Start the write, and give its job's id.
async fn start(t: &Test, host: &str, write: Write) -> String {
    let (status, reply) = send(t, host, write.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{write:?}: {reply}");
    reply["job_id"].as_str().unwrap().to_owned()
}

/// The write is done, and works.
async fn done(t: &Test, host: &str, write: Write) {
    let id = start(t, host, write.clone()).await;
    let job = t.env.finished(&id).await;
    assert_eq!(job["state"], "success", "{write:?}: {job}");
}

/// The write is done, and fails with this message.
async fn failed(t: &Test, write: Write) -> String {
    let id = start(t, &t.env.host, write).await;
    let job = t.env.finished(&id).await;
    assert_eq!(job["state"], "failure", "{job}");
    job["message"].as_str().unwrap().to_owned()
}

fn assert_conflict((status, body): (StatusCode, Value), message: &str, what: &str) {
    assert_eq!(status, StatusCode::CONFLICT, "{what}: {body}");
    assert_eq!(
        body["error"],
        json!({"code": "conflict", "message": message}),
        "{what}"
    );
}

async fn assert_locked(t: &Test, name: &str) {
    for write in all_writes(name) {
        let what = format!("{write:?}");
        assert_conflict(send(t, &t.env.host, write).await, SWAPPING, &what);
    }
}

/// None of the names of `web` is held by anything: a delete is let through to
/// Incus, which refuses it.
async fn assert_free(t: &Test, what: &str) {
    for name in ["web", "web-old", "web-new"] {
        t.incus
            .fail_next("DELETE", &format!("/1.0/instances/{name}"), "let through");
        let message = failed(t, delete(name)).await;
        assert_eq!(message, "let through", "{what}: {name}");
    }
    t.incus.forget_failures();
}

/// `web` is being updated, and its download isn't done.
async fn downloading(t: &Test) -> String {
    t.incus.hold_next("create:web-new:");
    let id = t.start_update("web").await;
    wait_until(|| t.incus.holds("create:web-new:")).await;
    id
}

/// Another host, whose `web` runs without ports.
async fn another_host(t: &Test) -> (String, Fake) {
    let incus = FakeIncus::default();
    incus.add_oci("web", OLD);
    let cert = AgentCert::new();
    let host = t.env.hub.host("web-2", Some(&cert)).await;
    let agent = t.env.hub.agent(&host, &cert).await;
    (host, Fake::new(agent, incus.handler()))
}

#[tokio::test]
async fn writes_are_refused_during_a_swap() {
    for what in ["update", "rollback"] {
        let mut t = setup().await;
        if what == "rollback" {
            t.updated().await;
        }
        t.incus.hold_next("stop:web:");
        let id = t.start("web", what).await;
        wait_until(|| t.incus.is_holding()).await;

        let writes = t.writes();
        for name in ["web", "web-old", "web-new"] {
            assert_locked(&t, name).await;
        }
        assert_eq!(t.writes(), writes, "{what}");

        // Neither another name nor another host is held up.
        t.incus.add_oci("api", OLD);
        t.incus.edit("api", |api| api["devices"] = json!({}));
        for write in all_writes("api") {
            done(&t, &t.env.host, write).await;
        }
        let (other, _fake) = another_host(&t).await;
        for write in all_writes("web") {
            done(&t, &other, write).await;
        }

        t.incus.release();
        assert_eq!(t.finished(&id).await["state"], "success");
        assert_free(&t, what).await;
    }
}

#[tokio::test]
async fn container_can_be_stopped_during_the_download() {
    let mut t = setup().await;
    with_a_kept_one(&t.incus);
    let id = downloading(&t).await;
    for name in ["web-old", "web-new"] {
        assert_locked(&t, name).await;
    }
    done(&t, &t.env.host, action("web", "stop")).await;
    t.incus.release();
    assert_eq!(t.finished(&id).await["state"], "success");
    let web = t.incus.instance("web");
    assert_eq!(web["config"]["user.incusui.digest"], NEW);
    assert_eq!(running(&t.incus), [] as [&str; 0]);
}

#[tokio::test]
async fn write_that_still_runs_after_the_download_is_waited_for() {
    let mut t = setup().await;
    let id = downloading(&t).await;
    t.incus.hold_next("stop:web:");
    let stop = start(&t, &t.env.host, action("web", "stop")).await;
    wait_until(|| t.incus.holds("stop:web:")).await;
    t.incus.release_only("create:");
    // From the end of the download on, nothing new gets in.
    wait_until_async(|| async {
        let write = (Method::DELETE, "/web/snapshots/none".to_owned(), None);
        send(&t, &t.env.host, write).await.0 == StatusCode::CONFLICT
    })
    .await;
    assert_locked(&t, "web").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    // It doesn't touch `web`, nor ask Incus what runs: it knows of the stop.
    assert!(!t.writes().contains(&"PATCH /1.0/instances/web".to_owned()));
    assert_eq!(t.env.fake.count("GET", OPERATIONS), 0);

    t.incus.release();
    assert_eq!(t.env.finished(&stop).await["state"], "success");
    assert_eq!(t.finished(&id).await["state"], "success");
    let web = t.incus.instance("web");
    assert_eq!(web["config"]["user.incusui.digest"], NEW);
    assert_eq!(web["status"], "Stopped");
    assert_free(&t, "").await;
}

/// One that isn't the hub's, or whose job lost its link.
#[tokio::test]
async fn operation_that_still_runs_after_the_download_is_waited_for() {
    let mut t = setup().await;
    let id = downloading(&t).await;
    t.incus.hold_next("stop:web:");
    let target = t.target();
    let stop = tokio::spawn(async move {
        let body = json!({"action": "stop", "timeout": 60, "force": false});
        let path = "/1.0/instances/web/state";
        target.call("PUT", path, Some(body)).await
    });
    wait_until(|| t.incus.holds("stop:web:")).await;
    t.incus.release_only("create:");
    wait_until(|| t.env.fake.count("GET", OPERATIONS) >= 2).await;
    assert!(!t.writes().contains(&"PATCH /1.0/instances/web".to_owned()));
    t.incus.release();
    stop.await.unwrap().unwrap();
    assert_eq!(t.finished(&id).await["state"], "success");
    assert_eq!(t.incus.instance("web")["status"], "Stopped");
}

#[tokio::test]
async fn write_that_never_ends_fails_the_update() {
    let mut t = setup().await;
    t.env.hub.state.link_wait = Duration::from_millis(50);
    let before = t.incus.instances();
    let id = downloading(&t).await;
    t.incus.hold_next("stop:web:");
    let stop = start(&t, &t.env.host, action("web", "stop")).await;
    wait_until(|| t.incus.holds("stop:web:")).await;
    t.incus.release_only("create:");
    assert_eq!(t.finished(&id).await["message"], WRITING);
    assert_eq!(t.incus.instances(), before);
    // Free again, though the stop still runs.
    let snapshot = (Method::POST, "/web/snapshots".to_owned(), Some(json!({})));
    done(&t, &t.env.host, snapshot).await;
    t.incus.release();
    assert_eq!(t.env.finished(&stop).await["state"], "success");
    assert_free(&t, "").await;
}

#[tokio::test]
async fn swap_is_refused_while_a_write_runs() {
    // Of the kept version, and of an unfinished one.
    for name in ["web-old", "web-new"] {
        for what in ["update", "rollback"] {
            let mut t = setup().await;
            with_a_kept_one(&t.incus);
            if name == "web-new" {
                t.incus.add_oci(name, OLDEST);
                t.incus.edit(name, |new| {
                    new["status"] = "Stopped".into();
                    new["config"]["user.incusui.new_for"] = "web".into();
                });
            }
            t.incus.hold_next(&format!("delete:{name}:"));
            let deleting = start(&t, &t.env.host, delete(name)).await;
            wait_until(|| t.incus.is_holding()).await;
            let writes = t.writes();
            assert_conflict(t.post("web", what).await, WRITING, what);
            assert_eq!(t.writes(), writes);
            // Nothing was taken, not even the names without a write.
            for free in ["web", "web-old", "web-new"] {
                let snapshot = (
                    Method::DELETE,
                    format!("/{free}/snapshots/none"),
                    None::<Value>,
                );
                // Accepted, whether or not there is such an instance.
                let id = start(&t, &t.env.host, snapshot).await;
                t.env.finished(&id).await;
            }
            t.incus.release();
            assert_eq!(t.env.finished(&deleting).await["state"], "success");
            if (name, what) == ("web-old", "rollback") {
                // Its kept version is gone.
                continue;
            }
            let id = t.start("web", what).await;
            let job = t.finished(&id).await;
            assert_eq!(job["state"], "success", "{name}, {what}: {job}");
        }
    }
}

#[tokio::test]
async fn write_on_the_container_refuses_a_rollback_but_not_an_update() {
    let mut t = setup().await;
    t.updated().await;
    t.registry.set("library/nginx", "alpine", OLDEST);
    t.incus.hold_next("stop:web:");
    let stop = start(&t, &t.env.host, action("web", "stop")).await;
    wait_until(|| t.incus.is_holding()).await;
    assert_conflict(t.post("web", "rollback").await, WRITING, "rollback");
    let id = t.start("web", "update").await;
    t.incus.release();
    assert_eq!(t.env.finished(&stop).await["state"], "success");
    assert_eq!(t.finished(&id).await["state"], "success");
    assert_eq!(t.incus.instance("web")["status"], "Stopped");
}

/// `web-old` is a name of its own here: each of the two containers has a name
/// that the update of the other one needs.
#[tokio::test]
async fn swaps_that_share_a_name_exclude_each_other() {
    for (first, second) in [("web", "web-old"), ("web-old", "web")] {
        let mut t = setup().await;
        t.incus.add_oci("web-old", OLD);
        t.incus
            .edit("web-old", |other| other["devices"] = json!({}));
        t.incus.hold_next(&format!("create:{first}-new:"));
        if first == "web" {
            // Else its own update would refuse it.
            t.incus.edit("web-old", |other| {
                other["status"] = "Stopped".into();
                other["config"]["user.incusui.previous_of"] = "web".into();
            });
        }
        let id = t.start_update(first).await;
        wait_until(|| t.incus.is_holding()).await;
        for what in ["update", "rollback"] {
            assert_conflict(t.post(second, what).await, SWAPPING, second);
        }
        t.incus.release();
        assert_eq!(t.finished(&id).await["state"], "success");
        assert_free(&t, first).await;
    }
}

#[tokio::test]
async fn names_are_free_after_a_failed_swap() {
    // Undone, refused by the job, refused by the handler, and not undone.
    let mut t = setup().await;
    t.incus.exits_after_start(NEW);
    t.refused().await;
    assert_free(&t, "undone").await;

    let mut t = setup().await;
    t.registry.set("library/nginx", "alpine", OLD);
    assert_eq!(t.refused().await, "already up to date");
    assert_free(&t, "up to date").await;

    let t = setup().await;
    t.incus.edit("web", |web| {
        web["config"]["user.incusui.image"] = "nginx".into()
    });
    let (_, body) = t.post_update("web").await;
    assert_eq!(body["error"]["code"], "not_updatable");
    assert_free(&t, "not updatable").await;

    let mut t = setup().await;
    t.incus.exits_after_start(NEW);
    t.incus
        .fail_next("GET", "rename:web-old:", "database is locked");
    let job = t.update().await;
    assert!(
        job["message"]
            .as_str()
            .unwrap()
            .contains("going back failed")
    );
    assert_free(&t, "not undone").await;
}

fn mark(t: &Test, name: &str, mark: &str, of: &str) {
    t.incus.edit(name, |instance| {
        instance["config"][format!("user.incusui.{mark}")] = of.into();
    });
}

#[tokio::test]
async fn snapshot_of_a_marked_version_is_not_restored() {
    for (key, of, why) in [
        (
            "previous_of",
            "site",
            "it is the kept version of site; restore it as site first",
        ),
        (
            "new_for",
            "site",
            "it is the unfinished new version of site",
        ),
        (
            "previous_of",
            "web",
            "its last update was cut short; roll back first",
        ),
        (
            "new_for",
            "web",
            "its last update was cut short; roll back first",
        ),
    ] {
        let t = setup().await;
        mark(&t, "web", key, of);
        let before = t.incus.instances();
        assert_eq!(failed(&t, restore("web")).await, why);
        assert_eq!(t.incus.instances(), before);
        assert_eq!(t.writes(), [] as [&str; 0]);
    }

    // After a real update, where it would take the MAC of `web`.
    let mut t = setup().await;
    t.updated().await;
    assert_eq!(
        failed(&t, restore("web-old")).await,
        "it is the kept version of web; restore it as web first"
    );
    assert_eq!(mac(&t.incus.instance("web-old")), &Value::Null);
}

#[tokio::test]
async fn snapshot_of_an_unmarked_instance_is_restored() {
    let t = setup().await;
    let before = t.incus.instance("web");
    t.incus.edit("web", |web| {
        web["config"]["environment.TOKEN"] = "other".into()
    });
    done(&t, &t.env.host, restore("web")).await;
    assert_eq!(t.incus.instance("web"), before);
    let calls = t.env.fake.calls().into_iter();
    let puts: Vec<Call> = calls.filter(|c| c.method == "PUT").collect();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].path, "/1.0/instances/web");
    assert_eq!(puts[0].body, json!({"restore": "snap0"}));
}

/// `web` was updated and stopped, so nothing but its mark keeps `web-old` from
/// starting.
async fn updated_and_stopped() -> Test {
    let mut t = setup().await;
    t.updated().await;
    done(&t, &t.env.host, action("web", "stop")).await;
    t
}

#[tokio::test]
async fn version_is_not_started_beside_its_container() {
    for (key, why) in [
        (
            "previous_of",
            "it is the kept version of web; restore it as web instead",
        ),
        ("new_for", "it is the unfinished new version of web"),
    ] {
        for how in ["start", "restart"] {
            let t = updated_and_stopped().await;
            t.incus.edit("web-old", |old| {
                let config = old["config"].as_object_mut().unwrap();
                config.remove("user.incusui.previous_of");
            });
            mark(&t, "web-old", key, "web");
            let writes = t.writes();
            assert_eq!(failed(&t, action("web-old", how)).await, why);
            assert_eq!(t.writes(), writes);
        }
    }
}

#[tokio::test]
async fn version_without_its_container_is_started() {
    let start = || action("web-old", "start");
    // Someone deleted the container.
    let t = updated_and_stopped().await;
    done(&t, &t.env.host, delete("web")).await;
    done(&t, &t.env.host, start()).await;
    assert_eq!(running(&t.incus), ["web-old"]);

    // And made another one, or one that doesn't say what it is.
    for image in [Some("docker.io/library/redis:7"), None] {
        let t = updated_and_stopped().await;
        t.incus.edit("web", |web| {
            let config = web["config"].as_object_mut().unwrap();
            config.remove("user.incusui.image");
            if let Some(image) = image {
                config.insert("user.incusui.image".into(), image.into());
            }
        });
        done(&t, &t.env.host, start()).await;
        assert_eq!(running(&t.incus), ["web-old"]);
    }

    // The mark can't name an instance.
    let t = updated_and_stopped().await;
    mark(&t, "web-old", "previous_of", "../web");
    done(&t, &t.env.host, start()).await;

    // Its own name: a cut short update, which a start doesn't make worse.
    let t = updated_and_stopped().await;
    mark(&t, "web", "previous_of", "web");
    done(&t, &t.env.host, action("web", "start")).await;
}

#[tokio::test]
async fn kept_version_that_runs_can_be_stopped() {
    let mut t = setup().await;
    t.updated().await;
    t.incus
        .edit("web-old", |old| old["status"] = "Running".into());
    done(&t, &t.env.host, action("web-old", "stop")).await;
    assert_eq!(running(&t.incus), ["web"]);
}

#[tokio::test]
async fn env_values_stay_out_of_action_and_restore_errors() {
    let logs = common::capture_logs_with("debug");
    let t = setup().await;
    let text = format!("bad TOKEN=hush SHARED={PROFILE_SECRET}");
    for (write, operation) in [
        (action("web", "start"), "start:web:"),
        (action("web", "restart"), "restart:web:"),
        (action("web", "stop"), "stop:web:"),
        (restore("web"), "restore:web:"),
    ] {
        t.incus.fail_next("GET", operation, &text);
        assert_eq!(failed(&t, write).await, "bad TOKEN=*** SHARED=***");
    }
    let text = logs.text();
    assert!(!text.contains("hush") && !text.contains(PROFILE_SECRET));
}
