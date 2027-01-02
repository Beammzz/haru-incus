//! Checking an OCI container for a newer image, and updating it by swapping,
//! against a fake Incus that keeps state and a fake registry.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use server::app::router;
use server::oci::steps::Change;
use server::oci::swap::swap;
use tower::ServiceExt;

mod common;

use common::hub::{Hub, wait_until};
use common::incus::{FakeIncus, Fault, PROFILE_SECRET, image_config};
use common::oci::{
    BACK, EXCLUSIVE, NEW, OLD, OLDEST, assert_address, assert_put_aside, fix_address, hook_timings,
    mac, names, running, settle_after_early_hooks, setup, with_a_kept_one,
};

const POWER: &str = "volatile.last_state.power";
const STOPPED: &str = "the new version stopped right after it started";
const CHANGED: &str = "it was changed during the download; try again";

/// What a repair needs of `original`, the instance that was `web` when the
/// swap began: its marks, unless nothing has changed yet.
fn assert_repairable(incus: &FakeIncus, original: &Value, at: usize) {
    let digest = &original["config"]["user.incusui.digest"];
    let marked = names(incus, |i| {
        i["config"]["user.incusui.previous_of"] == "web"
            && i["config"]["user.incusui.digest"] == *digest
    });
    let [marked] = marked.as_slice() else {
        assert_eq!(marked.len(), 0, "call {at}");
        assert_eq!(incus.instance("web"), *original, "call {at}");
        return;
    };
    let config = &incus.instance(marked)["config"];
    let macs = json!({"volatile.eth0.hwaddr": mac(original)}).to_string();
    for (key, want) in [
        ("user.incusui.macs", macs.as_str()),
        ("user.incusui.autostart", "true"),
        ("user.incusui.running", "true"),
        ("boot.autostart", "false"),
    ] {
        assert_eq!(config[key], want, "call {at}: {key} of {marked}");
    }
}

/// `web` as it was, but at [`NEW`], and `before` kept as `web-old`.
fn assert_swapped(incus: &FakeIncus, before: &Value) {
    let web = incus.instance("web");
    assert_eq!(web["status"], before["status"]);
    assert_eq!(web["devices"], before["devices"]);
    assert_eq!(web["profiles"], before["profiles"]);
    assert_eq!(web["description"], before["description"]);
    let mut config = before["config"].clone();
    config["user.incusui.digest"] = NEW.into();
    config["user.incusui.defaults"] = web["config"]["user.incusui.defaults"].clone();
    config["oci.entrypoint"] = image_config(NEW)["oci.entrypoint"].clone();
    let mut got = web["config"].clone();
    for key in [
        "image.description",
        "volatile.base_image",
        "volatile.uuid",
        POWER,
    ] {
        config.as_object_mut().unwrap().remove(key);
        got.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(got, config);

    let mut kept = before.clone();
    kept["name"] = "web-old".into();
    kept["status"] = "Stopped".into();
    let config = kept["config"].as_object_mut().unwrap();
    config.remove("volatile.eth0.hwaddr");
    let own = config.insert("boot.autostart".into(), "false".into());
    if let Some(own) = own {
        config.insert("user.incusui.autostart".into(), own);
    }
    config.insert("user.incusui.previous_of".into(), "web".into());
    let successor = web["config"]["volatile.uuid"].clone();
    config.insert("user.incusui.successor".into(), successor);
    let macs = json!({"volatile.eth0.hwaddr": mac(before)}).to_string();
    config.insert("user.incusui.macs".into(), macs.into());
    if before["status"] == "Running" {
        config.insert("user.incusui.running".into(), "true".into());
        config.insert(POWER.into(), "STOPPED".into());
    }
    assert_eq!(incus.instance("web-old"), kept);
    assert_eq!(incus.instance("web-new"), Value::Null);
}

#[tokio::test]
async fn check_compares_digests() {
    let t = setup().await;
    let (status, body) = t.check("web").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "image": "docker.io/library/nginx:alpine",
            "running_digest": OLD, "latest_digest": NEW, "update_available": true,
        })
    );
    t.registry.set("library/nginx", "alpine", OLD);
    let (_, body) = t.check("web").await;
    assert_eq!(body["latest_digest"], OLD);
    assert_eq!(body["update_available"], false);

    t.incus.edit("web", |web| {
        web["config"]
            .as_object_mut()
            .unwrap()
            .remove("user.incusui.digest");
    });
    let (_, body) = t.check("web").await;
    assert_eq!(body["running_digest"], Value::Null);
    assert_eq!(body["update_available"], true);
    assert_eq!(t.writes(), [] as [&str; 0]);

    let req = Request::builder()
        .uri(t.url("web", "update-check"))
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", t.env.hub.session),
        )
        .body(Body::empty())
        .unwrap();
    let res = router(t.env.hub.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn check_of_a_plain_container_is_409() {
    let t = setup().await;
    // None, not a reference, and one from a registry the hub doesn't know.
    for image in [None, Some("nginx"), Some("quay.io/library/nginx:alpine")] {
        t.incus.edit("web", |web| {
            let config = web["config"].as_object_mut().unwrap();
            config.remove("user.incusui.image");
            if let Some(image) = image {
                config.insert("user.incusui.image".into(), image.into());
            }
        });
        for (status, body) in [t.check("web").await, t.post_update("web").await] {
            assert_eq!(status, StatusCode::CONFLICT, "{image:?}");
            assert_eq!(
                body["error"],
                json!({
                    "code": "not_updatable",
                    "message": "only containers made by HaruIncus can be updated",
                })
            );
        }
    }
    for (status, body) in [t.check("nope").await, t.post_update("nope").await] {
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "not_found");
    }
}

#[tokio::test]
async fn check_registry_errors_have_their_codes() {
    let t = setup().await;
    for (reply, status, code) in [
        (StatusCode::NOT_FOUND, 404, "image_not_found"),
        (StatusCode::TOO_MANY_REQUESTS, 429, "rate_limited"),
        (StatusCode::INTERNAL_SERVER_ERROR, 502, "registry_error"),
    ] {
        t.registry.set_manifest_status(reply);
        let (got, body) = t.check("web").await;
        assert_eq!(got.as_u16(), status);
        assert_eq!(body["error"]["code"], code);
    }
}

#[tokio::test]
async fn update_swaps_and_keeps_the_old_one() {
    let mut t = setup().await;
    let before = t.incus.instance("web");
    t.updated().await;
    assert_swapped(&t.incus, &before);
    let kept = t.incus.instance("web-old");
    assert_eq!(kept["snapshots"], json!(["snap0"]));
    assert_eq!(kept["config"]["boot.autostart"], "false");
    assert_eq!(
        t.writes(),
        [
            "POST /1.0/instances web-new",
            "PATCH /1.0/instances/web-new",
            "PATCH /1.0/instances/web",
            "PUT /1.0/instances/web/state stop",
            "PATCH /1.0/instances/web",
            "PATCH /1.0/instances/web-new",
            "POST /1.0/instances/web web-old",
            "POST /1.0/instances/web-new web",
            "PUT /1.0/instances/web/state start",
            // The unmark, between two empty ones for the checks that it runs.
            "PATCH /1.0/instances/web",
            "PATCH /1.0/instances/web",
            "PATCH /1.0/instances/web",
        ]
    );

    // The app sees which is which.
    t.env.fake.lifecycle("instance-renamed");
    let list = t.env.wait_instances(2).await;
    assert_eq!(list[0]["previous_of"], Value::Null);
    assert_eq!(list[1]["name"], "web-old");
    assert_eq!(list[1]["previous_of"], "web");
    let path = format!("/api/v1/hosts/{}/instances/web", t.env.host);
    let (_, detail) = t.env.hub.get(&path).await;
    assert_eq!(detail["oci_image"], "docker.io/library/nginx:alpine");
}

#[tokio::test]
async fn update_downloads_before_it_stops() {
    let mut t = setup().await;
    t.incus.hold_next("create:web-new:");
    let id = t.start_update("web").await;
    wait_until(|| t.incus.is_holding()).await;
    assert_eq!(t.incus.instance("web")["status"], "Running");
    assert_eq!(t.writes(), ["POST /1.0/instances web-new"]);
    t.incus.release();
    assert_eq!(t.finished(&id).await["state"], "success");
}

#[tokio::test]
async fn update_takes_the_new_entrypoint() {
    let mut t = setup().await;
    t.updated().await;
    let config = t.create_config();
    for key in image_config(OLD).as_object().unwrap().keys() {
        assert_eq!(config.get(key), None, "{key}");
    }
    assert_eq!(
        t.incus.instance("web")["config"]["oci.entrypoint"],
        image_config(NEW)["oci.entrypoint"]
    );
}

#[tokio::test]
async fn update_keeps_a_changed_uid() {
    let mut t = setup().await;
    t.incus
        .edit("web", |web| web["config"]["oci.uid"] = "1000".into());
    t.updated().await;
    let config = t.create_config();
    assert_eq!(config["oci.uid"], "1000");
    assert_eq!(config.get("oci.gid"), None);
    // The next update still knows it was changed by hand.
    t.registry.set("library/nginx", "alpine", OLDEST);
    t.updated().await;
    assert_eq!(t.incus.instance("web")["config"]["oci.uid"], "1000");
}

#[tokio::test]
async fn update_without_defaults_keeps_every_oci_key() {
    let mut t = setup().await;
    t.incus.edit("web", |web| {
        web["config"]
            .as_object_mut()
            .unwrap()
            .remove("user.incusui.defaults");
    });
    t.updated().await;
    let config = t.create_config();
    for (key, value) in image_config(OLD).as_object().unwrap() {
        assert_eq!(&config[key], value, "{key}");
    }
}

#[tokio::test]
async fn same_layers_new_digest_drops_the_cached_image() {
    let mut t = setup().await;
    t.incus.set_layers(OLD, "same");
    t.incus.set_layers(NEW, "same");
    t.incus.cache_image(t.registry.url.as_str(), OLD);
    t.updated().await;
    assert_eq!(t.writes()[0], "DELETE /1.0/images/same");
    assert_eq!(
        t.incus.instance("web")["config"]["oci.entrypoint"],
        image_config(NEW)["oci.entrypoint"]
    );
}

#[tokio::test]
async fn second_update_replaces_the_old_backup() {
    let mut t = setup().await;
    t.registry.set("library/nginx", "alpine", OLDEST);
    t.updated().await;
    assert_eq!(
        t.incus.instance("web-old")["config"]["user.incusui.digest"],
        OLD
    );
    t.registry.set("library/nginx", "alpine", NEW);
    t.updated().await;
    let digest = |name: &str| t.incus.instance(name)["config"]["user.incusui.digest"].clone();
    assert_eq!(digest("web"), NEW);
    assert_eq!(digest("web-old"), OLDEST);
    assert_eq!(t.incus.instances().len(), 2);
}

#[tokio::test]
async fn foreign_old_name_is_in_the_way() {
    // Not marked, kept for another one, running, and a foreign `-new`.
    let cases = [
        ("web-old", json!({}), "Stopped"),
        (
            "web-old",
            json!({"user.incusui.previous_of": "api"}),
            "Stopped",
        ),
        (
            "web-old",
            json!({"user.incusui.previous_of": "web"}),
            "Running",
        ),
        ("web-new", json!({}), "Stopped"),
        ("web-new", json!({"user.incusui.new_for": "api"}), "Stopped"),
    ];
    for (other, config, status) in cases {
        let mut t = setup().await;
        let mut instances = t.incus.instances();
        instances.insert(
            other.to_owned(),
            json!({
                "name": other, "status": status, "ephemeral": false, "profiles": [],
                "config": config, "devices": {},
            }),
        );
        t.incus.set_instances(instances);
        assert_eq!(
            t.refused().await,
            format!("{other} is in the way; rename or delete it first")
        );
        assert_eq!(t.writes(), [] as [&str; 0], "{other} {config}");
    }
}

/// `web` was deleted and made again: `web-old` is all that is left of the first.
#[tokio::test]
async fn version_kept_for_a_deleted_container_is_in_the_way() {
    const IN_THE_WAY: &str = "web-old is in the way; rename or delete it first";
    let mut t = setup().await;
    t.updated().await;
    let mut instances = t.incus.instances();
    instances.remove("web");
    t.incus.set_instances(instances);
    t.incus.add_oci("web", OLD);
    assert_eq!(t.refused().await, IN_THE_WAY);

    // One that doesn't say whose it is, of another image.
    let mut t = setup().await;
    with_a_kept_one(&t.incus);
    t.incus.edit("web-old", |old| {
        old["config"]["user.incusui.image"] = "docker.io/library/redis:7".into();
    });
    assert_eq!(t.refused().await, IN_THE_WAY);
}

/// Someone makes a `web-old` during the swap: it is neither deleted nor taken
/// for the kept version when the swap is undone.
#[tokio::test]
async fn foreign_old_name_that_turns_up_later_is_left_alone() {
    for (held, why) in [
        (
            "stop:web:",
            "web-old is in the way; rename or delete it first",
        ),
        ("rename:web:", "Instance \"web-old\" already exists"),
    ] {
        let mut t = setup().await;
        let mut want = t.incus.instances();
        t.incus.hold_next(held);
        let id = t.start_update("web").await;
        wait_until(|| t.incus.is_holding()).await;
        t.incus.add_oci("web-old", OLDEST);
        t.incus
            .edit("web-old", |old| old["status"] = "Stopped".into());
        want.insert("web-old".into(), t.incus.instance("web-old"));
        t.incus.release();
        let job = t.finished(&id).await;
        assert_eq!(job["message"], format!("{why}{BACK}"));
        assert_eq!(t.incus.instances(), want, "{held}");
    }
}

#[tokio::test]
async fn leftover_new_is_replaced() {
    let mut t = setup().await;
    let before = t.incus.instance("web");
    t.incus.add_oci("web-new", OLDEST);
    t.incus.edit("web-new", |new| {
        new["status"] = "Stopped".into();
        new["config"]["user.incusui.new_for"] = "web".into();
    });
    t.updated().await;
    assert_eq!(t.writes()[0], "DELETE /1.0/instances/web-new");
    assert_swapped(&t.incus, &before);
}

#[tokio::test]
async fn stopped_container_stays_stopped() {
    let mut t = setup().await;
    t.incus.edit("web", |web| {
        web["status"] = "Stopped".into();
        // Nor does it get an autostart of its own.
        web["config"]
            .as_object_mut()
            .unwrap()
            .remove("boot.autostart");
    });
    let before = t.incus.instance("web");
    t.updated().await;
    assert_swapped(&t.incus, &before);
    assert!(!t.writes().iter().any(|w| w.starts_with("PUT")));
}

#[tokio::test]
async fn stop_that_times_out_is_forced() {
    let mut t = setup().await;
    let before = t.incus.instance("web");
    t.incus
        .fail_next("GET", "stop:web:", "Failed shutting down: timed out");
    t.updated().await;
    let stops: Vec<Value> = (t.env.fake.calls().into_iter())
        .filter(|c| c.method == "PUT" && c.body["action"] == "stop")
        .map(|c| c.body)
        .collect();
    assert_eq!(
        stops,
        [
            json!({"action": "stop", "timeout": 30, "force": false}),
            json!({"action": "stop", "timeout": 30, "force": true}),
        ]
    );
    assert_swapped(&t.incus, &before);
}

#[tokio::test]
async fn failed_start_brings_the_old_one_back() {
    let mut t = setup().await;
    t.incus.fail_next("GET", "start:web:", "no such runtime");
    assert_eq!(t.refused().await, format!("no such runtime{BACK}"));
    // `refused` compared everything; these are the parts that matter most.
    let web = t.incus.instance("web");
    assert_eq!(web["status"], "Running");
    assert_eq!(web["config"]["boot.autostart"], "true");
    assert_eq!(web["config"]["user.incusui.digest"], OLD);
    assert_ne!(mac(&web), &Value::Null);
    assert_eq!(t.incus.instances().len(), 1);
}

#[tokio::test]
async fn new_version_that_exits_brings_the_old_one_back() {
    let mut t = setup().await;
    t.incus.exits_after_start(NEW);
    assert_eq!(
        t.refused().await,
        format!("the new version stopped right after it started{BACK}")
    );
}

/// The new version's hooks come by the name `web`, whenever that is: the old
/// one must not have it by then.
#[tokio::test]
async fn late_hooks_of_a_failed_start_do_not_hit_the_old_one() {
    let mut t = setup().await;
    t.incus.never_starts(NEW);
    for timing in hook_timings(&mut t) {
        t.incus.set_hook_timing(Some(timing));
        let message = t.refused().await;
        assert_eq!(message, format!("no such runtime{BACK}"), "{timing:?}");
    }
}

/// The hooks took over the lock of the start, which ended it: nothing shows
/// that they are still at work.
#[tokio::test]
async fn failed_start_settles_before_its_undo() {
    let mut t = setup().await;
    settle_after_early_hooks(&mut t);
    t.incus.never_starts(NEW);
    assert_eq!(t.refused().await, format!("no such runtime{BACK}"));
    // Nor is it started again at once if its answer got lost.
    t.incus.drop_link_after("GET", "start:web:");
    assert_eq!(t.refused().await, format!("no such runtime{BACK}"));
}

/// One at work is waited for longer than one that may never come.
#[tokio::test]
async fn slow_hooks_are_waited_for() {
    let mut t = setup().await;
    t.env.hub.state.hook_wait = Duration::from_millis(200);
    t.incus.never_starts(NEW);
    // They come after the undo's stop, which would wait for them, and the
    // pauses between the looks add up to more than that.
    t.incus.set_hook_timing(Some([4, 0, 12]));
    let began = Instant::now();
    assert_eq!(t.refused().await, format!("no such runtime{BACK}"));
    assert!(began.elapsed() > Duration::from_millis(300));
}

#[tokio::test]
async fn late_hooks_of_a_crash_do_not_hit_the_old_one() {
    let mut t = setup().await;
    t.incus.exits_after_start(NEW);
    for timing in hook_timings(&mut t) {
        t.incus.set_hook_timing(Some(timing));
        let message = t.refused().await;
        assert_eq!(message, format!("{STOPPED}{BACK}"), "{timing:?}");
    }
}

/// With the lock just taken, a crashed container looks like one that runs.
#[tokio::test]
async fn crash_that_the_settle_check_cannot_see_is_no_success() {
    let mut t = setup().await;
    t.incus.exits_after_start(NEW);
    // The `wait` of the start, then the check.
    t.incus.set_hook_timing(Some([1, 3, 3]));
    assert_eq!(t.refused().await, format!("{STOPPED}{BACK}"));
}

/// Also between the check and the end of the job, the unmark included.
#[tokio::test]
async fn new_version_that_crashes_before_the_end_is_no_success() {
    let mut t = setup().await;
    let before = t.incus.instances();
    let (mut undone, mut too_late) = (0, 0);
    for n in 0.. {
        t.incus.exits_after_start("none");
        t.incus.set_instances(before.clone());
        t.incus.fault_after_create(n, Fault::Crash);
        let job = t.update().await;
        if t.incus.take_fault() {
            assert!(undone > 5, "{undone}");
            // During the last three calls, the last check that it runs.
            assert!(too_late <= 3, "{too_late}");
            break;
        }
        let web = t.incus.instance("web");
        if job["state"] != "success" {
            assert_eq!(job["message"], format!("{STOPPED}{BACK}"), "call {n}");
            assert_eq!(t.incus.instances(), before, "call {n}");
            undone += 1;
        } else if web["status"] != "Running" {
            too_late += 1;
        }
    }
}

/// After a power loss nothing cleans up. That is waited for once, not before
/// each step.
#[tokio::test]
async fn hooks_that_never_come_do_not_stop_the_undo() {
    let mut t = setup().await;
    t.env.hub.state.hook_wait = Duration::from_secs(1);
    t.incus.never_starts(NEW);
    t.incus.set_hook_timing(None);
    let began = Instant::now();
    assert_eq!(t.refused().await, format!("no such runtime{BACK}"));
    let took = began.elapsed();
    // Both the rename and the delete of the new version need it.
    assert!(took >= Duration::from_secs(1), "{took:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
}

/// Each kind of change to `web` and what Incus says if it is busy with it.
fn changes(web: &Value) -> Vec<(Change, &'static str, &'static str, &'static str)> {
    let name = || "web".to_owned();
    let uuid = || web["config"]["volatile.uuid"].as_str().unwrap().to_owned();
    let config = json!({"user.incusui.previous_of": "web"});
    vec![
        (
            Change::Set {
                name: name(),
                uuid: uuid(),
                config: config.as_object().unwrap().clone(),
                devices: Default::default(),
            },
            "PATCH",
            "/1.0/instances/web",
            "Failed to create instance update operation: Instance is busy running a \"stop\" operation",
        ),
        (
            Change::Stop {
                name: name(),
                of: name(),
                force: false,
                seconds: 30,
            },
            "GET",
            "stop:web:",
            "Instance is busy running a \"update\" operation",
        ),
        (
            Change::Start {
                name: name(),
                uuid: uuid(),
            },
            "GET",
            "start:web:",
            "Failed to create instance start operation: Instance is busy running a \"stop\" operation",
        ),
        (
            Change::Stop {
                name: name(),
                of: name(),
                force: true,
                seconds: 30,
            },
            "GET",
            "stop:web:",
            "Instance is busy running a \"update\" operation",
        ),
        (
            Change::Rename {
                from: name(),
                to: "web-old".into(),
                of: name(),
            },
            "GET",
            "rename:web:",
            "Failed to create instance rename operation: Instance is busy running a \"stop\" operation",
        ),
        (
            Change::Delete {
                name: "web-old".into(),
                mark: "user.incusui.previous_of",
                of: name(),
            },
            "GET",
            "delete:web-old:",
            "Failed to create instance delete operation: Instance is busy running a \"stop\" operation",
        ),
    ]
}

/// Its locks are no operations, so nothing shows when they are free again.
#[tokio::test]
async fn busy_instance_is_waited_for() {
    let mut t = setup().await;
    let changes = changes(&t.incus.instance("web"));
    for (change, method, path, text) in &changes {
        t.env.hub.state.link_wait = Duration::from_millis(300);
        for _ in 0..1000 {
            t.incus.fail_next(method, path, text);
        }
        let asked = t.env.fake.calls().len();
        let result = t.target().ensure(change).await;
        assert_eq!(result.map(drop), Err((*text).to_owned()), "{change:?}");
        // The pauses grow: it doesn't spin.
        let calls = t.env.fake.calls().split_off(asked);
        let tries = calls.iter().filter(|c| c.path.contains("operations?"));
        let tries = tries.count();
        assert!((2..10).contains(&tries), "{change:?}: {tries}");
        t.incus.forget_failures();

        t.env.hub.state.link_wait = Duration::from_secs(60);
        for _ in 0..3 {
            t.incus.fail_next(method, path, text);
        }
        let result = t.target().ensure(change).await;
        assert_eq!(result.map(drop), Ok(()), "{change:?}");
    }
    assert_eq!(t.incus.instances(), BTreeMap::new());
}

/// Also when a hidden text has a word of what Incus says about it.
#[tokio::test]
async fn hidden_words_dont_stop_the_wait() {
    let t = setup().await;
    let mut target = t.target();
    target.hide_text("runcmd:\n- busy\n- running\n- already stopped\n");
    for (change, method, path, text) in &changes(&t.incus.instance("web")) {
        for _ in 0..3 {
            t.incus.fail_next(method, path, text);
        }
        let result = target.ensure(change).await;
        assert_eq!(result.map(drop), Ok(()), "{change:?}");
    }
}

/// Other tests run beside one that captures, and may log a line first.
#[test]
fn a_line_first_logged_by_another_thread_is_captured() {
    let line = || tracing::warn!("the line");
    let logs = common::capture_logs();
    std::thread::spawn(line).join().unwrap();
    line();
    assert_eq!(logs.text().matches("the line").count(), 1);
}

#[tokio::test]
async fn a_wait_is_logged_once() {
    let logs = common::capture_logs_with("warn");
    let t = setup().await;
    let changes = changes(&t.incus.instance("web"));
    let (change, method, path, text) = &changes[0];
    for waits in 1..=2 {
        for _ in 0..4 {
            t.incus.fail_next(method, path, text);
        }
        t.target().ensure(change).await.unwrap();
        let text = logs.text();
        assert_eq!(text.matches("waiting for").count(), waits, "{text}");
        t.incus.edit("web", |web| {
            let config = web["config"].as_object_mut().unwrap();
            config.remove("user.incusui.previous_of");
        });
    }
}

#[tokio::test]
async fn every_failing_step_is_undone() {
    let mut t = setup().await;
    let before = with_a_kept_one(&t.incus);
    let mut undone = 0;
    for n in 0.. {
        t.incus.set_instances(before.clone());
        t.incus.fault_after_create(n, Fault::Refuse);
        let job = t.update().await;
        if t.incus.take_fault() {
            assert_eq!(job["state"], "success");
            break;
        }
        if job["state"] == "success" {
            // A failed stop is forced.
            assert_swapped(&t.incus, &before["web"]);
            continue;
        }
        undone += 1;
        assert!(
            job["message"]
                .as_str()
                .unwrap()
                .starts_with("injected failure"),
            "call {n}: {job}"
        );
        // Deleting the last backup can't be undone.
        let mut want = before.clone();
        if t.incus.instance("web-old") == Value::Null {
            want.remove("web-old");
        }
        assert_eq!(t.incus.instances(), want, "call {n}: {job}");
    }
    assert!(undone > 15, "{undone}");
}

#[tokio::test]
async fn failed_undo_says_where_the_old_one_is() {
    let mut t = setup().await;
    t.incus.exits_after_start(NEW);
    t.incus
        .fail_next("GET", "rename:web-old:", "database is locked");
    let job = t.update().await;
    assert_eq!(
        job["message"],
        "the new version stopped right after it started; going back failed: database is locked. \
         The old version is web-old"
    );
    // Both are still there for a repair.
    let kept = t.incus.instance("web-old");
    assert_eq!(kept["config"]["user.incusui.previous_of"], "web");
    assert_eq!(
        t.incus.instance("web-new")["config"]["user.incusui.new_for"],
        "web"
    );

    // Here it had its name again.
    let mut t = setup().await;
    t.incus.exits_after_start(NEW);
    t.incus.hold_next("start:web:");
    let id = t.start_update("web").await;
    wait_until(|| t.incus.is_holding()).await;
    t.incus.fail_next("GET", "start:web:", "no cgroups left");
    t.incus.release();
    assert_eq!(
        t.finished(&id).await["message"],
        "the new version stopped right after it started; going back failed: no cgroups left. \
         The old version is web"
    );
    let marks = |name: &str| t.incus.instance(name)["config"].clone();
    assert_eq!(marks("web")["user.incusui.previous_of"], "web");
    assert_eq!(marks("web-new")["user.incusui.new_for"], "web");
}

#[tokio::test]
async fn link_drop_in_the_swap_is_waited_out() {
    let mut t = setup().await;
    let before = t.incus.instance("web");
    t.incus.drop_link_after("POST", "/1.0/instances/web");
    t.updated().await;
    assert_swapped(&t.incus, &before);
    // The rename was done when the link went: it isn't sent twice.
    let renames = t.env.fake.count("POST", "/1.0/instances/web");
    assert_eq!(renames, 1);
}

#[tokio::test]
async fn link_drop_at_any_call_is_waited_out() {
    let mut t = setup().await;
    let before = with_a_kept_one(&t.incus);
    for fault in [Fault::DropBefore, Fault::DropAfter] {
        for n in 0.. {
            t.incus.set_instances(before.clone());
            t.incus.fault_after_create(n, fault);
            t.updated().await;
            assert_swapped(&t.incus, &before["web"]);
            if t.incus.take_fault() {
                assert!(n > 15, "{n}");
                break;
            }
        }
    }
}

#[tokio::test]
async fn link_drop_at_any_call_of_the_undo_is_waited_out() {
    let mut t = setup().await;
    let before = t.incus.instances();
    t.incus.exits_after_start(NEW);
    for fault in [Fault::DropBefore, Fault::DropAfter] {
        for n in 0.. {
            t.incus.fault_after_create(n, fault);
            let job = t.update().await;
            assert_eq!(
                job["message"],
                format!("the new version stopped right after it started{BACK}"),
                "call {n}"
            );
            assert_eq!(t.incus.instances(), before, "call {n}");
            if t.incus.take_fault() {
                assert!(n > 25, "{n}");
                break;
            }
        }
    }
}

/// The hub dies after any call of the swap: what a repair needs is on the host.
#[tokio::test]
async fn cut_short_swap_can_be_repaired() {
    let mut t = setup().await;
    let before = t.incus.instances();
    // The job can't reach the host again, so nothing more happens there.
    t.env.hub.state.link_wait = Duration::ZERO;
    for n in 0.. {
        t.incus.set_instances(before.clone());
        t.incus.fault_after_create(n, Fault::DropAfter);
        let id = t.start_update("web").await;
        let job = t.env.finished(&id).await;
        assert_repairable(&t.incus, &before["web"], n);
        if t.incus.take_fault() {
            assert_eq!(job["state"], "success");
            assert!(n > 20, "{n}");
            break;
        }
        t.incus.reboot();
        assert!(running(&t.incus).len() <= 1, "call {n}");
        t.env.reconnect(t.incus.handler()).await;
    }

    // And in the direction of a rollback, where both can be marked. The kept
    // version was stopped at its update, and had another MAC.
    t.incus.edit("web-old", |old| {
        let config = old["config"].as_object_mut().unwrap();
        config.remove("user.incusui.running");
        let macs = json!({"volatile.eth0.hwaddr": "00:16:3e:00:00:ff"}).to_string();
        config.insert("user.incusui.macs".into(), macs.into());
    });
    let before = t.incus.instances();
    let macs = json!({"volatile.eth0.hwaddr": mac(&before["web"])}).to_string();
    let target = t.target();
    for n in 0.. {
        t.incus.set_instances(before.clone());
        t.incus.fault_at(n, Fault::DropAfter);
        let result = swap(&target, "web", "web-old", true).await;
        assert_repairable(&t.incus, &before["web"], n);
        if t.incus.take_fault() {
            assert_eq!(result, Ok(()));
            break;
        }
        let kept = |i: &Value| i["config"]["user.incusui.digest"] == OLD;
        let [kept] = names(&t.incus, kept).try_into().unwrap();
        let kept = t.incus.instance(&kept);
        let config = &kept["config"];
        if config["user.incusui.previous_of"] == "web" {
            assert_eq!(config["user.incusui.autostart"], "true", "call {n}");
            if mac(&kept) == &Value::Null {
                assert_eq!(kept, before["web-old"], "call {n}");
            } else {
                // With the MAC it got what a repair needs if it becomes `web`.
                assert_eq!(config["user.incusui.macs"], macs, "call {n}");
                assert_eq!(config["user.incusui.running"], "true", "call {n}");
            }
        }
        t.incus.reboot();
        assert!(running(&t.incus).len() <= 1, "call {n}");
        t.env.reconnect(t.incus.handler()).await;
    }
}

#[tokio::test]
async fn leftover_new_does_not_start_at_boot() {
    let t = setup().await;
    // Without ports nothing but its autostart keeps it from starting.
    t.incus.edit("web", |web| web["devices"] = json!({}));
    t.incus.drop_link_after("POST", "/1.0/instances");
    let id = t.start_update("web").await;
    assert_eq!(t.env.finished(&id).await["state"], "failure");
    t.incus.reboot();
    assert_ne!(t.incus.instance("web-new"), Value::Null);
    assert_eq!(running(&t.incus), ["web"]);
}

#[tokio::test]
async fn reboot_in_the_swap_leaves_one_version_running() {
    reboot_at_any_call(false, Fault::Reboot).await;
}

#[tokio::test]
async fn reboot_in_the_swap_or_its_undo_leaves_one_version_running() {
    reboot_at_any_call(true, Fault::Reboot).await;
}

/// The agent is back before Incus is.
#[tokio::test]
async fn incus_that_starts_up_slowly_is_waited_for() {
    reboot_at_any_call(false, Fault::SlowReboot).await;
}

#[tokio::test]
async fn incus_that_starts_up_slowly_is_waited_for_in_the_undo() {
    reboot_at_any_call(true, Fault::SlowReboot).await;
}

/// `exits`: the new version doesn't keep running, so the swap is undone.
async fn reboot_at_any_call(exits: bool, fault: Fault) {
    for autostart in [Some("true"), None] {
        let mut t = setup().await;
        t.incus.edit("web", |web| {
            web["devices"] = json!({});
            let config = web["config"].as_object_mut().unwrap();
            config.remove("boot.autostart");
            if let Some(own) = autostart {
                config.insert("boot.autostart".into(), own.into());
            }
        });
        if exits {
            t.incus.exits_after_start(NEW);
        }
        let before = t.incus.instances();
        for n in 0.. {
            t.incus.set_instances(before.clone());
            t.incus.fault_after_create(n, fault);
            let job = t.update().await;
            assert_eq!(running(&t.incus), ["web"], "call {n}: {job}");
            let web = t.incus.instance("web");
            let success = job["state"] == "success";
            let digest = if success { NEW } else { OLD };
            assert_eq!(web["config"]["user.incusui.digest"], digest, "call {n}");
            assert_eq!(
                web["config"]["boot.autostart"], before["web"]["config"]["boot.autostart"],
                "call {n}"
            );
            if t.incus.take_fault() {
                assert_eq!(success, !exits);
                break;
            }
        }
    }
}

#[tokio::test]
async fn state_changes_during_the_download_count() {
    for (before, after) in [("Running", "Stopped"), ("Stopped", "Running")] {
        let mut t = setup().await;
        t.incus.edit("web", |web| web["status"] = before.into());
        t.incus.hold_next("create:web-new:");
        let id = t.start_update("web").await;
        wait_until(|| t.incus.is_holding()).await;
        t.incus.edit("web", |web| web["status"] = after.into());
        let web = t.incus.instance("web");
        t.incus.release();
        assert_eq!(t.finished(&id).await["state"], "success");
        assert_swapped(&t.incus, &web);
        let started = t.writes().iter().any(|w| w.ends_with("start"));
        assert_eq!(started, after == "Running");
    }
}

#[tokio::test]
async fn other_changes_during_the_download_stop_the_update() {
    let edits: [fn(&mut Value); 7] = [
        |web| web["config"]["environment.TOKEN"] = "other".into(),
        |web| web["devices"]["vol-0"]["path"] = "/elsewhere".into(),
        |web| web["profiles"] = json!(["default", "other"]),
        |web| web["description"] = "other".into(),
        |web| web["status"] = "Frozen".into(),
        |web| web["ephemeral"] = true.into(),
        // Deleted and made again just the same.
        |web| web["config"]["volatile.uuid"] = "other".into(),
    ];
    for (i, edit) in edits.into_iter().enumerate() {
        let mut t = setup().await;
        t.incus.hold_next("create:web-new:");
        let id = t.start_update("web").await;
        wait_until(|| t.incus.is_holding()).await;
        t.incus.edit("web", edit);
        // What Incus itself changes doesn't matter.
        t.incus.edit("web", |web| {
            web["config"]["volatile.eth0.host_name"] = "veth1".into()
        });
        let want = t.incus.instances();
        t.incus.release();
        assert_eq!(t.finished(&id).await["message"], CHANGED, "edit {i}");
        assert_eq!(t.incus.instances(), want, "edit {i}");
        assert!(!t.writes().contains(&"PATCH /1.0/instances/web".to_owned()));
    }

    let mut t = setup().await;
    t.incus.hold_next("create:web-new:");
    let id = t.start_update("web").await;
    wait_until(|| t.incus.is_holding()).await;
    t.incus.set_instances(BTreeMap::new());
    t.incus.release();
    assert_eq!(t.finished(&id).await["message"], CHANGED);
    assert_eq!(t.incus.instances(), BTreeMap::new());
}

#[tokio::test]
async fn foreign_instance_as_the_container_is_never_touched() {
    foreign_at_any_call("web").await;
}

#[tokio::test]
async fn foreign_instance_as_the_kept_one_is_never_touched() {
    foreign_at_any_call("web-old").await;
}

/// While the link is lost, someone moves what is at `place` away and puts an
/// instance of their own there.
async fn foreign_at_any_call(place: &str) {
    let foreign = |name: &str| {
        json!({
            "name": name, "description": "", "type": "container", "status": "Stopped",
            "ephemeral": false, "profiles": ["default"], "devices": {}, "snapshots": [],
            "config": {"volatile.uuid": "foreign", "boot.autostart": "true"},
        })
    };
    let mut t = setup().await;
    let before = with_a_kept_one(&t.incus);
    for status in ["Stopped", "Running"] {
        let mut foreign = foreign(place);
        foreign["status"] = status.into();
        for n in 0.. {
            t.incus.set_instances(before.clone());
            t.incus.fault_after_create(n, Fault::DropBefore);
            let id = t.start_update("web").await;
            let mut came = false;
            let job = t
                .finished_with(&id, |incus| {
                    let mut instances = incus.instances();
                    if let Some(mut ours) = instances.remove(place) {
                        ours["name"] = "moved".into();
                        instances.insert("moved".into(), ours);
                    }
                    instances.insert(place.into(), foreign.clone());
                    incus.set_instances(instances);
                    came = true;
                })
                .await;
            if t.incus.take_fault() {
                assert_eq!(job["state"], "success", "{job}");
                break;
            }
            assert!(came);
            assert_eq!(
                t.incus.instance(place),
                foreign,
                "{place} at call {n}: {job}"
            );
            let old = names(&t.incus, |i| i["config"]["user.incusui.digest"] == OLD);
            assert_eq!(old.len(), 1, "{place} at call {n}: {job}");
        }
    }
}

/// The stop still runs on the host when the link is back.
#[tokio::test]
async fn running_operation_is_waited_for_after_a_link_drop() {
    let mut t = setup().await;
    let before = t.incus.instance("web");
    t.incus.hold_next("stop:web:");
    t.incus.drop_link_after("PUT", "/1.0/instances/web/state");
    let id = t.start_update("web").await;
    wait_until(|| t.env.is_offline()).await;
    t.env.reconnect(t.incus.handler()).await;
    let asked = || t.env.fake.count("GET", "/1.0/operations?recursion=1");
    wait_until(|| asked() >= 2).await;
    t.incus.release();
    assert_eq!(t.finished(&id).await["state"], "success");
    assert_swapped(&t.incus, &before);
    assert_eq!(t.env.fake.count("PUT", "/1.0/instances/web/state"), 2);
}

#[tokio::test]
async fn host_that_stays_away_fails_the_job() {
    let mut t = setup().await;
    t.env.hub.state.link_wait = Duration::from_millis(50);
    t.incus.drop_link_after("PUT", "/1.0/instances/web/state");
    let id = t.start_update("web").await;
    let job = t.env.finished(&id).await;
    assert_eq!(
        job["message"],
        "the host's agent is not connected; going back failed: the host's agent is not \
         connected. The old version is web"
    );
    // Free for another try.
    t.env.reconnect(t.incus.handler()).await;
    t.start_update("web").await;
}

#[tokio::test]
async fn link_drop_in_the_create_leaves_the_old_one_alone() {
    let mut t = setup().await;
    let before = t.incus.instance("web");
    t.incus.drop_link_after("POST", "/1.0/instances");
    let id = t.start_update("web").await;
    // It doesn't wait for the host.
    let job = t.env.finished(&id).await;
    assert_eq!(job["message"], "the host's agent is not connected");
    t.env.reconnect(t.incus.handler()).await;
    assert_eq!(t.incus.instance("web"), before);
    // The leftover goes with the next update.
    assert_ne!(t.incus.instance("web-new"), Value::Null);
    t.updated().await;
    assert_swapped(&t.incus, &before);
}

/// The swap a rollback makes: the kept version comes back.
#[tokio::test]
async fn swap_with_the_kept_version() {
    let mut t = setup().await;
    for autostart in [Some("true"), None] {
        t.incus.set_instances(BTreeMap::new());
        t.incus.add_oci("web", OLD);
        t.incus.edit("web", |web| {
            let config = web["config"].as_object_mut().unwrap();
            config.remove("boot.autostart");
            if let Some(own) = autostart {
                config.insert("boot.autostart".into(), own.into());
            }
        });
        let first = t.incus.instance("web");
        t.updated().await;
        let before = t.incus.instances();
        let target = t.target();
        for n in 0.. {
            t.incus.set_instances(before.clone());
            t.incus.fault_at(n, Fault::Refuse);
            let result = swap(&target, "web", "web-old", true).await;
            if t.incus.take_fault() {
                assert_eq!(result, Ok(()));
                break;
            }
            // A failed stop is forced.
            if result.is_err() {
                assert_eq!(t.incus.instances(), before, "call {n}: {result:?}");
            }
        }
        assert_eq!(t.incus.instance("web"), first);
        let kept = t.incus.instance("web-old");
        assert_eq!(kept["config"]["user.incusui.digest"], NEW);
        assert_eq!(kept["config"]["user.incusui.previous_of"], "web");
        assert_eq!(kept["config"]["boot.autostart"], "false");
        assert_eq!(t.incus.instances().len(), 2);
    }
}

#[tokio::test]
async fn two_updates_at_once_are_409() {
    let mut t = setup().await;
    t.incus.hold_next("create:web-new:");
    let id = t.start_update("web").await;
    wait_until(|| t.incus.is_holding()).await;
    let (status, body) = t.post_update("web").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"],
        json!({"code": "conflict", "message": "an update or rollback of it is running"})
    );
    // Another container isn't held up.
    t.incus.add_oci("api", OLD);
    t.start_update("api").await;
    t.incus.release();
    assert_eq!(t.finished(&id).await["state"], "success");
    // Free again, so this one gets to say why not.
    let job = t.update().await;
    assert_eq!(job["message"], "already up to date");
}

#[tokio::test]
async fn ephemeral_is_refused() {
    let mut t = setup().await;
    t.incus.edit("web", |web| web["ephemeral"] = true.into());
    assert_eq!(
        t.refused().await,
        "an ephemeral container is deleted when it stops"
    );
}

/// The swap deletes the last `web-old`, and Incus deletes nothing that is
/// protected: not that, nor the new version that would be left over.
#[tokio::test]
async fn delete_protection_refuses_an_update() {
    let why = "delete protection is on; turn it off to update";
    for from_profile in [false, true] {
        let mut t = setup().await;
        with_a_kept_one(&t.incus);
        let key = "security.protection.delete";
        if from_profile {
            t.incus.set_in_profile("default", key, "1");
        } else {
            t.incus
                .edit("web", |web| web["config"][key] = "true".into());
        }
        assert_eq!(t.refused().await, why, "{from_profile}");
        assert_eq!(t.writes(), [] as [&str; 0]);
    }

    // Set on the kept version alone, from outside the app.
    let mut t = setup().await;
    with_a_kept_one(&t.incus);
    t.incus.edit("web-old", |old| {
        old["config"]["security.protection.delete"] = "true".into()
    });
    assert_eq!(
        t.refused().await,
        "delete protection is on for web-old, which an update deletes; turn it off first"
    );
    assert_eq!(t.writes(), [] as [&str; 0]);

    // Off, however it is written, holds nothing up.
    let mut t = setup().await;
    t.incus.edit("web", |web| {
        web["config"]["security.protection.delete"] = "false".into()
    });
    t.updated().await;
}

#[tokio::test]
async fn containers_that_cannot_be_swapped_are_refused() {
    let mut t = setup().await;
    t.incus.edit("web", |web| web["status"] = "Frozen".into());
    assert_eq!(t.refused().await, "it is Frozen; resume or stop it first");

    let mut t = setup().await;
    t.incus.edit("web", |web| {
        web["config"]["user.incusui.previous_of"] = "site".into()
    });
    assert_eq!(t.refused().await, "it is the kept version of site");

    for (mark, of, why) in [
        (
            "new_for",
            "web",
            "its last update was cut short; roll back first",
        ),
        (
            "previous_of",
            "web",
            "its last update was cut short; roll back first",
        ),
        (
            "new_for",
            "site",
            "it is the unfinished new version of site",
        ),
    ] {
        let mut t = setup().await;
        t.incus.edit("web", |web| {
            web["config"][format!("user.incusui.{mark}")] = of.into()
        });
        assert_eq!(t.refused().await, why);
        assert_eq!(t.writes(), [] as [&str; 0]);
    }

    let t = setup().await;
    let name = "a".repeat(60);
    t.incus.add_oci(&name, OLD);
    let id = t.start_update(&name).await;
    let job = t.env.finished(&id).await;
    assert_eq!(job["message"], "its name is over 59 characters");
    assert_eq!(t.writes(), [] as [&str; 0]);
}

#[tokio::test]
async fn env_values_stay_out_of_update_errors() {
    let logs = common::capture_logs_with("debug");
    let mut t = setup().await;
    t.incus.fail_next(
        "GET",
        "start:web:",
        &format!("bad TOKEN=hush SHARED={PROFILE_SECRET}"),
    );
    assert_eq!(t.refused().await, format!("bad TOKEN=*** SHARED=***{BACK}"));
    let text = logs.text();
    assert!(!text.contains("hush") && !text.contains(PROFILE_SECRET));
}

#[tokio::test]
async fn update_on_an_offline_host_is_409_now() {
    let hub = Hub::new().await;
    let host = hub.host("web-1", None).await;
    let url = |host: &str, name: &str, what: &str| {
        format!("/api/v1/hosts/{host}/instances/{name}/oci/{what}")
    };
    for (host, name, want, code) in [
        (host.as_str(), "web", StatusCode::CONFLICT, "host_offline"),
        ("nope", "web", StatusCode::NOT_FOUND, "not_found"),
        ("nope", "we_b", StatusCode::BAD_REQUEST, "bad_request"),
    ] {
        let update = hub.post(&url(host, name, "update"), json!({})).await;
        let check = hub.get(&url(host, name, "update-check")).await;
        for (status, body) in [update, check] {
            assert_eq!(status, want, "{body}");
            assert_eq!(body["error"]["code"], code);
        }
    }
}

#[tokio::test]
async fn update_needs_the_csrf_header() {
    let hub = Hub::new().await;
    let cookie = format!("__Host-session={}", hub.session);
    let (status, body) = hub
        .request(
            Method::POST,
            "/api/v1/hosts/h1/instances/web/oci/update",
            None,
            &[("cookie", &cookie)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "csrf");
    let (status, _) = hub
        .api(
            Method::GET,
            "/api/v1/hosts/h1/instances/web/oci/update-check",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Incus doesn't let two instances have the same one, not even stopped.
#[tokio::test]
async fn an_update_keeps_a_fixed_address() {
    let mut t = setup().await;
    fix_address(&t.incus, "web", 50);
    let before = t.incus.instance("web");
    t.updated().await;
    assert_address(&t.incus, "web", 50, "");
    assert_put_aside(&t.incus, "web-old", 50, "");
    assert_eq!(t.incus.instance("web")["devices"], before["devices"]);
    // Again, now with a kept one that is replaced.
    t.registry.set("library/nginx", "alpine", OLDEST);
    t.updated().await;
    assert_address(&t.incus, "web", 50, "");
    assert_put_aside(&t.incus, "web-old", 50, "");
}

#[tokio::test]
async fn a_failing_step_gives_the_address_back() {
    let mut t = setup().await;
    fix_address(&t.incus, "web", 50);
    let before = t.incus.instances();
    for fault in [Fault::Refuse, Fault::DropAfter] {
        for n in 0.. {
            t.incus.set_instances(before.clone());
            t.incus.fault_after_create(n, fault);
            let job = t.update().await;
            if t.env.is_offline() {
                t.env.reconnect(t.incus.handler()).await;
            }
            let what = format!("{fault:?} {n}: {job}");
            assert!(n < 100, "{what}");
            if job["state"] == "success" {
                assert_address(&t.incus, "web", 50, &what);
                assert_put_aside(&t.incus, "web-old", 50, &what);
            } else {
                assert_eq!(t.incus.instances(), before, "{what}");
            }
            if t.incus.take_fault() {
                assert!(n > 15, "{n}");
                break;
            }
        }
    }
}

/// The address of a card from a profile is both's, and not moved.
#[tokio::test]
async fn an_address_of_a_profile_stays_there() {
    let mut t = setup().await;
    let card = json!({"type": "nic", "network": "incusbr0", "hwaddr": "00:16:3e:ff:00:01"});
    t.incus.add_to_profile("default", "eth1", card);
    t.updated().await;
    for name in ["web", "web-old"] {
        let instance = t.incus.instance(name);
        assert_eq!(instance["devices"].get("eth1"), None, "{name}");
        assert_eq!(instance["config"].get(EXCLUSIVE), None, "{name}");
    }
}

/// Only a VM can have one; the fake doesn't mind that this one is made from an
/// OCI image.
#[tokio::test]
async fn a_block_volume_moves_unless_it_is_shared() {
    let mut t = setup().await;
    t.incus.add_block_volume("default", "own", false);
    t.incus.add_block_volume("default", "both", true);
    let disk = |source: &str| json!({"type": "disk", "pool": "default", "source": source});
    t.incus.edit("web", |web| {
        web["type"] = "virtual-machine".into();
        web["devices"]["own"] = disk("own");
        web["devices"]["both"] = disk("both");
    });
    let before = t.incus.instance("web");
    t.updated().await;
    assert_eq!(t.incus.instance("web")["devices"], before["devices"]);
    let old = t.incus.instance("web-old");
    assert_eq!(old["devices"]["own"], json!({"type": "none"}));
    assert_eq!(old["devices"]["both"], disk("both"));
}
