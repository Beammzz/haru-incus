//! Updates and rollbacks in a project whose limits are given out in full: the
//! fake Incus refuses every write that goes over them, as the real one does.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};
use server::projects::Project;

mod common;

use common::incus::{Fault, kept_as};
use common::oci::{BACK, OLD, Test, setup, with_a_kept_one};

const GIB: u64 = 1 << 30;
const LIMITS: &str = "user.incusui.limits";

/// What an instance has been given: memory, CPUs, and what it had before it
/// was parked.
fn limits(t: &Test, name: &str) -> [Value; 3] {
    let config = &t.incus.instance(name)["config"];
    ["limits.memory", "limits.cpu", LIMITS].map(|key| config[key].clone())
}

fn give(t: &Test, name: &str, memory: &str, cpus: &str) {
    t.incus.edit(name, |instance| {
        instance["config"]["limits.memory"] = memory.into();
        instance["config"]["limits.cpu"] = cpus.into();
    });
}

/// `web` has 2 GiB and 2 CPUs, `db` has 1 GiB and 1, and that is all there is,
/// but for one CPU for each version that isn't in use.
async fn capped() -> Test {
    let t = setup().await;
    t.incus.add_oci("db", OLD);
    // Not on the port of `web`.
    t.incus.edit("db", |db| db["devices"] = json!({}));
    give(&t, "web", "2GiB", "2");
    give(&t, "db", "1GiB", "1");
    let memory = (3 * GIB + 65536).to_string();
    t.incus.set_cap(
        "default",
        json!({"limits.memory": memory, "limits.cpu": "5"}),
    );
    t
}

/// `web-old` is parked, with these for its own.
fn assert_parked(t: &Test, memory: &str, cpus: &str, what: &str) {
    let [now_memory, now_cpus, own] = limits(t, "web-old");
    assert_eq!((now_memory, now_cpus), (json!("1"), json!("1")), "{what}");
    let own: Value = serde_json::from_str(own.as_str().unwrap()).unwrap();
    let want = json!({"limits.memory": memory, "limits.cpu": cpus});
    assert_eq!(own, want, "{what}");
}

async fn roll_back(t: &mut Test) -> Value {
    let id = t.start("web", "rollback").await;
    t.finished(&id).await
}

fn digest(t: &Test) -> Value {
    t.incus.instance("web")["config"]["user.incusui.digest"].clone()
}

#[tokio::test]
async fn an_update_parks_the_old_one() {
    let mut t = capped().await;
    let given = limits(&t, "web");
    t.updated().await;
    assert_eq!(limits(&t, "web"), given);
    assert_parked(&t, "2GiB", "2", "");
    // Again, now with a kept one that is replaced.
    t.registry.set("library/nginx", "alpine", OLD);
    t.updated().await;
    assert_eq!(limits(&t, "web"), given);
    assert_parked(&t, "2GiB", "2", "");
}

#[tokio::test]
async fn the_version_rolled_back_to_gets_the_limits_of_today() {
    let mut t = capped().await;
    t.updated().await;
    // The split has changed since.
    give(&t, "web", "1GiB", "1");
    give(&t, "db", "2GiB", "2");
    let job = roll_back(&mut t).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(digest(&t), OLD);
    assert_eq!(limits(&t, "web"), [json!("1GiB"), json!("1"), Value::Null]);
    assert_parked(&t, "1GiB", "1", "");
}

#[tokio::test]
async fn a_limit_from_a_profile_stays_there() {
    let mut t = setup().await;
    t.incus.set_cap("default", json!({"limits.cpu": ""}));
    t.incus.edit("web", |web| {
        web["config"]["limits.cpu"] = "1".into();
    });
    t.incus.set_cap("default", json!({"limits.cpu": "3"}));
    t.updated().await;
    assert_eq!(limits(&t, "web"), [Value::Null, json!("1"), Value::Null]);
    assert_parked(&t, "", "1", "");
}

#[tokio::test]
async fn a_new_version_that_fails_changes_nothing() {
    let mut t = capped().await;
    t.updated().await;
    t.registry.set("library/nginx", "alpine", OLD);
    let web = t.incus.instance("web");
    t.incus.never_starts(OLD);
    let job = t.update().await;
    assert_eq!(job["message"], format!("no such runtime{BACK}"));
    assert_eq!(t.incus.instance("web"), web);
    assert_eq!(t.incus.instance("web-new"), Value::Null);
}

#[tokio::test]
async fn without_a_cap_no_limit_changes() {
    let mut t = setup().await;
    give(&t, "web", "2GiB", "2");
    let given = limits(&t, "web");
    t.updated().await;
    assert_eq!(limits(&t, "web"), given);
    assert_eq!(limits(&t, "web-old"), given);
}

/// It was parked, then the cap was taken away.
#[tokio::test]
async fn a_parked_one_gets_its_own_back_without_a_cap() {
    let mut t = capped().await;
    t.updated().await;
    t.incus
        .set_cap("default", json!({"limits.memory": "", "limits.cpu": ""}));
    give(&t, "web", "8GiB", "8");
    let job = roll_back(&mut t).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(limits(&t, "web"), [json!("2GiB"), json!("2"), Value::Null]);
    // Not parked, as nothing needs it to be.
    assert_eq!(
        limits(&t, "web-old"),
        [json!("8GiB"), json!("8"), Value::Null]
    );
}

/// The link is lost at every call of an update and of a rollback.
#[tokio::test]
async fn a_lost_link_is_waited_out() {
    let mut t = capped().await;
    let before = t.incus.instances();
    t.updated().await;
    let updated = t.incus.instances();
    for (start, what) in [(&before, "update"), (&updated, "rollback")] {
        for fault in [Fault::DropBefore, Fault::DropAfter] {
            for n in 1.. {
                t.incus.set_instances(start.clone());
                t.incus.fault_at(n, fault);
                let id = t.start("web", what).await;
                let job = t.finished(&id).await;
                let what = format!("{what}, {fault:?} {n}");
                if t.incus.take_fault() {
                    break;
                }
                // Lost with the last thing it did.
                if t.env.is_offline() {
                    t.env.reconnect(t.incus.handler()).await;
                }
                // One in the create can't be waited out.
                if job["state"] == "success" {
                    assert_parked(&t, "2GiB", "2", &what);
                }
                let given = [json!("2GiB"), json!("2"), Value::Null];
                assert_eq!(limits(&t, "web"), given, "{what}: {job}");
            }
        }
    }
}

/// The hub dies at every call of the job, a repair follows, and dies too.
async fn dies_and_is_repaired(t: &mut Test, start: BTreeMap<String, Value>, what: &str) {
    let wait = t.env.hub.state.link_wait;
    let cut = async |t: &mut Test, n: usize, what: &str| {
        t.env.hub.state.link_wait = Duration::ZERO;
        t.incus.fault_at(n, Fault::DropAfter);
        let id = t.start("web", what).await;
        t.env.finished(&id).await;
        t.env.hub.state.link_wait = wait;
        let done = t.incus.take_fault();
        if !done {
            t.env.reconnect(t.incus.handler()).await;
        }
        !done
    };
    let mut repaired = 0;
    for n in 1.. {
        t.incus.set_instances(start.clone());
        if !cut(t, n, what).await {
            break;
        }
        let state = t.incus.instances();
        let is_marked = |web: &Value| {
            let marks = ["user.incusui.previous_of", "user.incusui.new_for"];
            marks.iter().any(|mark| web["config"].get(mark).is_some())
        };
        // Else it hadn't begun, or was done: nothing to repair.
        if state.get("web").is_some_and(|web| !is_marked(web)) {
            continue;
        }
        repaired += 1;
        for m in 1.. {
            t.incus.set_instances(state.clone());
            let was_cut = cut(t, m, "rollback").await;
            let web = t.incus.instance("web");
            if web.is_null() || is_marked(&web) {
                let job = roll_back(t).await;
                assert_eq!(job["state"], "success", "{what} {n}, {m}: {job}");
            }
            let given = [json!("2GiB"), json!("2"), Value::Null];
            assert_eq!(limits(t, "web"), given, "{what} {n}, {m}");
            if !t.incus.instance("web-old").is_null() {
                assert_parked(t, "2GiB", "2", &format!("{what} {n}, {m}"));
            }
            if !was_cut {
                break;
            }
        }
    }
    assert!(repaired > 5, "{repaired}");
}

#[tokio::test]
async fn an_update_cut_short_is_repaired() {
    let mut t = capped().await;
    let start = t.incus.instances();
    dies_and_is_repaired(&mut t, start, "update").await;
}

#[tokio::test]
async fn a_rollback_cut_short_is_repaired() {
    let mut t = capped().await;
    t.updated().await;
    let start = t.incus.instances();
    dies_and_is_repaired(&mut t, start, "rollback").await;
}

/// The kept version comes with limits that don't fit beside the container's.
#[tokio::test]
async fn a_move_into_a_capped_project_parks_the_kept_one() {
    let mut t = setup().await;
    with_a_kept_one(&t.incus);
    t.updated().await;
    give(&t, "web", "2GiB", "2");
    t.incus.edit("web", |web| web["status"] = "Stopped".into());
    t.incus.add_project("media", false);
    t.incus.set_cap(
        "media",
        json!({"limits.memory": (2 * GIB + 65536).to_string(), "limits.cpu": "3"}),
    );
    let url = format!("/api/v1/hosts/{}/instances/web/move", t.env.host);
    let (_, reply) = t.env.hub.post(&url, json!({"to": "media"})).await;
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    let old = t.incus.instance(&kept_as("media", "web-old"));
    assert_eq!(old["config"]["limits.memory"], "1");
    // Its own were none.
    let own = old["config"][LIMITS].as_str().unwrap();
    assert_eq!(own, r#"{"limits.cpu":"","limits.memory":""}"#);

    let url = format!("{}?project=media", t.url("web", "rollback"));
    let (_, reply) = t.env.hub.post(&url, json!({})).await;
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    let media = t.target_in(Project::of(&json!({"project": "media"})));
    let web = media.read("web").await.unwrap().unwrap();
    assert_eq!(web["config"]["limits.memory"], "2GiB");
    assert_eq!(web["config"]["user.incusui.digest"], OLD);
}
