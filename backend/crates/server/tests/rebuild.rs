//! Rebuilding an instance from an image, with the old system kept, against a
//! fake Incus that keeps state.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::images::Images;
use server::rdp::store;

mod common;

use common::hub::{Hub, wait_until};
use common::incus::{FakeIncus, Fault};
use common::oci::{OLD, Test, assert_address, assert_put_aside, fix_address, mac, running, setup};
use common::web::FakeWeb;

const BACK: &str = "; the previous version is back";
/// A container image that the host keeps.
const KEPT: &str = "06b86454720d36b20f94e31c6812e05ec51c1b568cf3a8abd273769d213394bb";

/// A host with an image server, whose only instance is the container `web`.
async fn with_web() -> Test {
    with(|incus| incus.add_linux("web")).await
}

async fn with(add: impl Fn(&FakeIncus)) -> Test {
    let mut t = setup().await;
    t.incus.set_instances(BTreeMap::new());
    add(&t.incus);
    let product = |alias: &str, arch: &str, files: &[&str], requirements: Value| {
        let items: serde_json::Map<String, Value> = files
            .iter()
            .map(|f| (f.to_string(), json!({"ftype": f})))
            .collect();
        json!({
            "aliases": alias, "arch": arch, "os": "Debian", "release": "trixie",
            "variant": "default", "requirements": requirements,
            "versions": {"20261218_01:52": {"items": items}},
        })
    };
    let both = ["squashfs", "disk-kvm.img"];
    let needs = json!({"secureboot": "false", "cdrom_agent": "true"});
    let list = json!({"products": {
        "a": product("debian/13", "arm64", &both, json!({})),
        "b": product("alma/9", "arm64", &both, needs),
        "c": product("debian/13/lxc", "arm64", &["squashfs"], json!({})),
        "d": product("debian/13/x86", "amd64", &both, json!({})),
    }});
    let web = FakeWeb::new().await;
    web.set("/streams/v1/images.json", StatusCode::OK, list.to_string());
    t.env.hub.state.images = Arc::new(Images::new(web.url.clone()));
    t
}

fn url(t: &Test, name: &str) -> String {
    format!("/api/v1/hosts/{}/instances/{name}/rebuild", t.env.host)
}

async fn post(t: &Test, name: &str, body: Value) -> (StatusCode, Value) {
    t.env.hub.post(&url(t, name), body).await
}

/// Rebuild `web` from `alias`, and give the finished job.
async fn rebuild(t: &mut Test, alias: &str) -> Value {
    let body = json!({"alias": alias, "local": alias == KEPT});
    let (status, reply) = post(t, "web", body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["kind"], "instance.rebuild");
    assert_eq!(job["target"], "web");
    job
}

async fn rebuilt(t: &mut Test, alias: &str) {
    let job = rebuild(t, alias).await;
    assert_eq!(job["state"], "success", "{job}");
}

async fn roll_back(t: &mut Test) -> Value {
    let id = t.start("web", "rollback").await;
    t.finished(&id).await
}

/// Nothing is written while the request is refused; gives the message.
async fn refused(t: &Test, name: &str, body: Value, status: StatusCode) -> String {
    let before = (t.incus.instances(), t.writes());
    let (got, reply) = post(t, name, body).await;
    assert_eq!(got, status, "{reply}");
    assert_eq!((t.incus.instances(), t.writes()), before);
    reply["error"]["message"].as_str().unwrap().to_owned()
}

/// What both versions have, without what belongs to one system.
fn settings(instance: &Value) -> Value {
    let mut config = instance["config"].as_object().unwrap().clone();
    config.retain(|key, _| {
        !["volatile.", "image.", "user.incusui."]
            .iter()
            .any(|prefix| key.starts_with(prefix))
    });
    json!([
        config,
        instance["devices"],
        instance["profiles"],
        instance["description"],
        instance["type"],
    ])
}

fn is_marked(instance: &Value) -> bool {
    let config = instance["config"].as_object().unwrap();
    config.keys().any(|key| key.starts_with("user.incusui."))
}

#[tokio::test]
async fn a_rebuild_keeps_settings_and_the_old_system() {
    for alias in ["debian/13", KEPT] {
        let mut t = with_web().await;
        t.incus.add_image("default", KEPT, false);
        t.incus.take_snapshot("web", "by-hand");
        let before = t.incus.instance("web");
        rebuilt(&mut t, alias).await;

        let web = t.incus.instance("web");
        assert_eq!(settings(&web), settings(&before));
        assert_eq!(web["status"], "Running");
        assert_eq!(mac(&web), mac(&before));
        assert_ne!(
            web["config"]["image.serial"],
            before["config"]["image.serial"]
        );
        assert_ne!(
            web["config"]["volatile.uuid"],
            before["config"]["volatile.uuid"]
        );
        assert_eq!(web["snapshots"], json!([]));
        assert!(!is_marked(&web), "{web}");

        let old = t.incus.instance("web-old");
        assert_eq!(old["status"], "Stopped");
        assert_eq!(old["snapshots"], before["snapshots"]);
        let config = &old["config"];
        assert_eq!(config["image.serial"], before["config"]["image.serial"]);
        assert_eq!(config["user.incusui.previous_of"], "web");
        let successor = &config["user.incusui.successor"];
        assert_eq!(*successor, web["config"]["volatile.uuid"]);
        assert_eq!(t.incus.instances().len(), 2);
    }
}

#[tokio::test]
async fn stopped_stays_stopped() {
    let mut t = with_web().await;
    t.incus.edit("web", |web| web["status"] = "Stopped".into());
    rebuilt(&mut t, "debian/13").await;
    assert_eq!(running(&t.incus), Vec::<String>::new());
}

/// There is no image mark to tell that the two belong together.
#[tokio::test]
async fn back_and_forward() {
    let mut t = with_web().await;
    fix_address(&t.incus, "web", 50);
    let first = t.incus.instance("web");
    rebuilt(&mut t, "debian/13").await;
    assert_address(&t.incus, "web", 50, "rebuilt");
    assert_put_aside(&t.incus, "web-old", 50, "rebuilt");
    let second = t.incus.instances();
    let job = roll_back(&mut t).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(t.incus.instance("web"), first);
    let job = roll_back(&mut t).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(t.incus.instances(), second);
    // Once more: the kept one is replaced.
    rebuilt(&mut t, "debian/13").await;
    assert_eq!(t.incus.instances().len(), 2);
}

/// Made after the container was deleted.
#[tokio::test]
async fn a_rollback_leaves_another_web_alone() {
    let mut t = with_web().await;
    rebuilt(&mut t, "debian/13").await;
    t.incus
        .edit("web", |web| web["config"]["volatile.uuid"] = "other".into());
    let before = t.incus.instances();
    let job = roll_back(&mut t).await;
    let want = "web is in the way; rename or delete it first";
    assert_eq!(job["message"], want);
    let job = rebuild(&mut t, "debian/13").await;
    let want = "web-old is in the way; rename or delete it first";
    assert_eq!(job["message"], want);
    assert_eq!(t.incus.instances(), before);
}

#[tokio::test]
async fn what_cannot_be_rebuilt_is_refused() {
    let t = with_web().await;
    t.incus.add_oci("app", OLD);
    let before = t.incus.instances();
    let debian = || json!({"alias": "debian/13"});

    let why = refused(&t, "app", debian(), StatusCode::CONFLICT).await;
    assert_eq!(why, "it is an app container; use Update instead");
    type Edit = fn(&mut Value);
    let cases: [(Edit, &str); 6] = [
        (
            |web| web["status"] = "Frozen".into(),
            "it is Frozen; resume or stop it first",
        ),
        (
            |web| web["ephemeral"] = true.into(),
            "an ephemeral container is deleted when it stops",
        ),
        (
            |web| web["config"]["security.protection.delete"] = "true".into(),
            "delete protection is on; turn it off to rebuild",
        ),
        (
            |web| web["config"]["user.incusui.previous_of"] = "db".into(),
            "it is the kept version of db",
        ),
        (
            |web| web["config"]["user.incusui.new_for"] = "db".into(),
            "it is the unfinished new version of db",
        ),
        (
            |web| {
                web["devices"]["data"] = json!({
                    "type": "disk", "pool": "default", "source": "d", "path": "/d",
                    "dependent": "true",
                });
            },
            "it has volumes that are part of it (data), which can't move to a new system",
        ),
    ];
    for (edit, want) in cases {
        t.incus.set_instances(before.clone());
        t.incus.edit("web", edit);
        assert_eq!(
            refused(&t, "web", debian(), StatusCode::CONFLICT).await,
            want
        );
    }

    t.incus.set_instances(before);
    t.incus.add_image("default", KEPT, false);
    for alias in ["debian/99", "debian/13/x86"] {
        let why = refused(&t, "web", json!({"alias": alias}), StatusCode::BAD_REQUEST).await;
        assert_eq!(why, "alias: no such image for this host and type");
    }
    let missing = json!({"alias": "0123456789ab", "local": true});
    let why = refused(&t, "web", missing, StatusCode::BAD_REQUEST).await;
    assert_eq!(why, "alias: no such image in this project");
    for body in [json!({}), json!({"alias": "../x", "local": true})] {
        refused(&t, "web", body, StatusCode::BAD_REQUEST).await;
    }
    refused(&t, "nobody", debian(), StatusCode::NOT_FOUND).await;
}

#[tokio::test]
async fn an_image_of_the_other_type_is_refused() {
    let t = with(|incus| incus.add_vm("web")).await;
    t.incus.add_image("default", KEPT, false);
    let lxc = json!({"alias": "debian/13/lxc"});
    let why = refused(&t, "web", lxc, StatusCode::BAD_REQUEST).await;
    assert_eq!(why, "alias: no such image for this host and type");
    let kept = json!({"alias": KEPT, "local": true});
    let why = refused(&t, "web", kept, StatusCode::BAD_REQUEST).await;
    assert_eq!(why, "type: the image is a container");
}

/// Someone else's `web-old` is found before anything is made or stopped.
#[tokio::test]
async fn something_in_the_way_changes_nothing() {
    for name in ["web-old", "web-new"] {
        let mut t = with_web().await;
        t.incus.add_linux(name);
        let before = t.incus.instances();
        let job = rebuild(&mut t, "debian/13").await;
        let want = format!("{name} is in the way; rename or delete it first");
        assert_eq!(job["message"], want);
        assert_eq!(t.incus.instances(), before);
        assert_eq!(t.writes(), Vec::<String>::new());
    }
}

#[tokio::test]
async fn a_failed_download_changes_nothing() {
    let mut t = with_web().await;
    let before = t.incus.instances();
    t.incus
        .fail_next("GET", "create:web-new:", "No space left on device");
    let job = rebuild(&mut t, "debian/13").await;
    assert_eq!(job["message"], "No space left on device");
    assert_eq!(t.incus.instances(), before);
}

#[tokio::test]
async fn one_that_does_not_stay_up_goes_back() {
    let mut t = with_web().await;
    fix_address(&t.incus, "web", 50);
    let before = t.incus.instances();
    t.incus.exits_after_start("debian/13");
    let job = rebuild(&mut t, "debian/13").await;
    let want = format!("the new version stopped right after it started{BACK}");
    assert_eq!(job["message"], want);
    assert_eq!(t.incus.instances(), before);
}

#[tokio::test]
async fn every_failing_step_is_undone() {
    let mut t = with_web().await;
    fix_address(&t.incus, "web", 50);
    let before = t.incus.instances();
    let mut undone = 0;
    // The first call is still the one that waits for the create.
    for n in 1.. {
        t.incus.set_instances(before.clone());
        t.incus.fault_after_create(n, Fault::Refuse);
        let job = rebuild(&mut t, "debian/13").await;
        assert!(n < 100, "{job}");
        if t.incus.take_fault() {
            assert_eq!(job["state"], "success", "{job}");
            break;
        }
        if job["state"] != "success" {
            undone += 1;
            assert_eq!(t.incus.instances(), before, "call {n}: {job}");
        }
    }
    assert!(undone > 10, "{undone}");
}

/// It is stopped before anything is marked, and starts again if the swap fails.
#[tokio::test]
async fn it_is_started_again_if_it_cannot_be_marked() {
    let mut t = with_web().await;
    let before = t.incus.instances();
    t.incus
        .fail_next("PATCH", "/1.0/instances/web", "database is locked");
    let job = rebuild(&mut t, "debian/13").await;
    assert_eq!(job["message"], format!("database is locked{BACK}"));
    assert_eq!(t.incus.instances(), before);
}

/// What is on its disk may be all there is to go back to.
#[tokio::test]
async fn a_vm_that_ignores_the_shutdown_is_not_forced() {
    let mut t = with(|incus| incus.add_vm("web")).await;
    let before = t.incus.instances();
    t.incus.ignores_shutdown("web");
    let job = rebuild(&mut t, "debian/13").await;
    assert_eq!(
        job["message"],
        "it didn't stop within 60 s; force stop it first"
    );
    assert_eq!(t.incus.instances(), before);
    let calls = t.env.fake.calls();
    let stops = calls.iter().filter(|call| call.body["action"] == "stop");
    let sent: Vec<(&Value, &Value)> = stops
        .map(|call| (&call.body["force"], &call.body["timeout"]))
        .collect();
    assert_eq!(sent, [(&json!(false), &json!(60))]);
    // Nothing else was asked of it, as Incus has it locked until it stops.
    let edits = calls.iter().filter(|call| call.method == "PATCH");
    assert_eq!(edits.count(), 0);

    // As the job says.
    let force = json!({"action": "stop", "force": true});
    let (_, reply) = t.env.action("web", force).await;
    let job = t.env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    rebuilt(&mut t, "debian/13").await;
}

/// Both would write to the same volumes.
#[tokio::test]
async fn the_kept_system_does_not_start_beside_it() {
    let mut t = with_web().await;
    rebuilt(&mut t, "debian/13").await;
    let start = async |t: &Test| {
        let (_, reply) = t.env.action("web-old", json!({"action": "start"})).await;
        t.env.finished(reply["job_id"].as_str().unwrap()).await
    };
    let job = start(&t).await;
    let want = "it is the kept version of web; restore it as web instead";
    assert_eq!(job["message"], want);
    // It is all that is left.
    let mut instances = t.incus.instances();
    instances.remove("web");
    t.incus.set_instances(instances);
    assert_eq!(start(&t).await["state"], "success");
}

/// From a rebuild that the hub didn't live to end.
#[tokio::test]
async fn an_unfinished_system_does_not_start_beside_it() {
    let t = with_web().await;
    t.incus.add_linux("web-new");
    t.incus.edit("web-new", |new| {
        new["status"] = "Stopped".into();
        new["config"]["user.incusui.new_for"] = "web".into();
    });
    let (_, reply) = t.env.action("web-new", json!({"action": "start"})).await;
    let job = t.env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["message"], "it is the unfinished new version of web");
}

/// Someone deleted the old system before it was repaired.
#[tokio::test]
async fn without_the_old_system_the_rebuild_is_finished() {
    let mut t = with_web().await;
    t.incus.edit("web", |web| {
        web["config"]["user.incusui.new_for"] = "web".into();
    });
    let job = roll_back(&mut t).await;
    let want = "there is no kept version of web, so its rebuild was finished instead";
    assert_eq!(job["message"], want);
    assert!(!is_marked(&t.incus.instance("web")));
}

#[tokio::test]
async fn a_vm_gets_what_its_image_needs() {
    let mut t = with(|incus| incus.add_vm("web")).await;
    let agent = json!({"type": "disk", "source": "agent:config"});
    rebuilt(&mut t, "debian/13").await;
    let web = t.incus.instance("web");
    assert_eq!(web["config"].get("security.secureboot"), None);
    assert_eq!(web["devices"].get("agent"), None);

    rebuilt(&mut t, "alma/9").await;
    let web = t.incus.instance("web");
    assert_eq!(web["config"]["security.secureboot"], "false");
    assert_eq!(web["devices"]["agent"], agent);

    // It has that disk already, under another name.
    t.incus.edit("web", |web| {
        let devices = web["devices"].as_object_mut().unwrap();
        let own = devices.remove("agent").unwrap();
        devices.insert("cd".into(), own);
    });
    rebuilt(&mut t, "alma/9").await;
    let web = t.incus.instance("web");
    assert_eq!(web["devices"].get("agent"), None);
    assert_eq!(web["devices"]["cd"], agent);
}

#[tokio::test]
async fn a_block_volume_goes_to_the_new_system() {
    let mut t = with(|incus| incus.add_vm("web")).await;
    t.incus.add_block_volume("default", "data", false);
    let disk = json!({"type": "disk", "pool": "default", "source": "data"});
    t.incus
        .edit("web", |web| web["devices"]["data"] = disk.clone());
    rebuilt(&mut t, "debian/13").await;
    assert_eq!(t.incus.instance("web")["devices"]["data"], disk);
    let old = t.incus.instance("web-old");
    assert_eq!(old["devices"]["data"], json!({"type": "none"}));
    let job = roll_back(&mut t).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(t.incus.instance("web")["devices"]["data"], disk);
}

#[tokio::test]
async fn saved_rdp_files_still_open_it() {
    let mut t = with(|incus| incus.add_vm("web")).await;
    let (db, host) = (t.env.hub.state.db.clone(), t.env.host.clone());
    store::create_saved_token(&db, &host, "default", "web", 3389, "a", 0, None)
        .await
        .unwrap();
    rebuilt(&mut t, "debian/13").await;
    let left = store::list_tokens(&db, &host, "default", "web").await;
    assert_eq!(left.unwrap().len(), 1);
}

/// The download may take minutes.
#[tokio::test]
async fn a_change_during_the_download_stops_the_rebuild() {
    let mut t = with_web().await;
    t.incus.hold_next("create:web-new:");
    let (_, reply) = post(&t, "web", json!({"alias": "debian/13"})).await;
    wait_until(|| t.incus.is_holding()).await;
    // Nobody else gets its names meanwhile.
    let (status, _) = post(&t, "web", json!({"alias": "debian/13"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    t.incus
        .edit("web", |web| web["config"]["limits.cpu"] = "3".into());
    let before = t.incus.instances();
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    let want = "it was changed during the download; try again";
    assert_eq!(job["message"], want);
    assert_eq!(t.incus.instances(), before);
}

/// A rollback puts the old system back, whatever the last thing was that the
/// hub did before it died.
#[tokio::test]
async fn one_cut_short_can_be_repaired() {
    let mut t = with(|incus| incus.add_vm("web")).await;
    fix_address(&t.incus, "web", 50);
    let before = t.incus.instances();
    let wait = t.env.hub.state.link_wait;
    let mut repaired = 0;
    for n in 0.. {
        t.incus.set_instances(before.clone());
        t.env.hub.state.link_wait = Duration::ZERO;
        t.incus.fault_after_create(n, Fault::DropAfter);
        let (_, reply) = post(&t, "web", json!({"alias": "debian/13"})).await;
        let job = t.env.finished(reply["job_id"].as_str().unwrap()).await;
        t.env.hub.state.link_wait = wait;
        assert!(n < 100, "{job}");
        if t.incus.take_fault() {
            assert_eq!(job["state"], "success", "{job}");
            break;
        }
        t.env.reconnect(t.incus.handler()).await;
        let web = t.incus.instance("web");
        if web != Value::Null && !is_marked(&web) {
            // Not begun, or done.
            continue;
        }
        repaired += 1;
        let job = roll_back(&mut t).await;
        assert_eq!(job["state"], "success", "call {n}: {job}");
        assert_eq!(t.incus.instance("web"), before["web"], "call {n}");
    }
    assert!(repaired > 10, "{repaired}");
}

#[tokio::test]
async fn it_checks_its_target_and_the_csrf_header() {
    let hub = Hub::new().await;
    let host = hub.host("web-1", None).await;
    let body = json!({"alias": "debian/13"});
    for (host, name, want, code) in [
        (host.as_str(), "web", StatusCode::CONFLICT, "host_offline"),
        ("nope", "web", StatusCode::NOT_FOUND, "not_found"),
        ("nope", "we_b", StatusCode::BAD_REQUEST, "bad_request"),
    ] {
        let url = format!("/api/v1/hosts/{host}/instances/{name}/rebuild");
        let (status, reply) = hub.post(&url, body.clone()).await;
        assert_eq!(status, want, "{reply}");
        assert_eq!(reply["error"]["code"], code);
    }
    let cookie = format!("__Host-session={}", hub.session);
    let url = "/api/v1/hosts/h1/instances/web/rebuild";
    let headers = [("cookie", cookie.as_str())];
    let (status, reply) = hub
        .request(Method::POST, url, None, &headers, Some(body))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(reply["error"]["code"], "csrf");
}
