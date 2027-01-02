//! Rolling an OCI container back to the version its update kept, and repairing
//! a swap that a hub restart cut short, against a fake Incus that keeps state.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::oci::swap::swap;

mod common;

use common::hub::{Hub, wait_until};
use common::incus::{Call, FakeIncus, Fault, LIST, PROFILE_SECRET};
use common::oci::{
    BACK, NEW, OLD, OLDEST, Test, assert_address, assert_put_aside, fix_address, hook_timings, mac,
    names, running, settle_after_early_hooks, setup, with_a_kept_one,
};

const AGAIN: &str = "; rolling back again continues it";
const NO_KEPT: &str = "there is no kept version of web";
const FINISHED: &str = "there is no kept version of web, so its update was finished instead";
const IN_THE_WAY: &str = "web is in the way; rename or delete it first";
/// For a version that [`FakeIncus::never_starts`].
const NO_START: &str = "the old version is back, but it didn't start: no such runtime";
const TO_THE_OTHER: &str = "; roll back again to go to web-old";

type Instances = BTreeMap<String, Value>;

/// `web` was updated: it runs [`NEW`], and `web-old` is [`OLD`].
async fn updated() -> Test {
    let mut t = setup().await;
    t.updated().await;
    t
}

/// Roll `web` back, and give the finished job.
async fn roll_back(t: &mut Test) -> Value {
    let id = t.start("web", "rollback").await;
    let job = t.finished(&id).await;
    assert_eq!(job["kind"], "instance.rollback");
    job
}

async fn rolled_back(t: &mut Test, what: &str) {
    let job = roll_back(t).await;
    assert_eq!(job["state"], "success", "{what}: {job}");
}

/// Roll `name` back, expect it to fail with nothing written, and give the message.
async fn refused(t: &mut Test, name: &str) -> String {
    let before = (t.incus.instances(), t.writes());
    let id = t.start(name, "rollback").await;
    let job = t.finished(&id).await;
    assert_eq!(job["state"], "failure", "{job}");
    assert_eq!((t.incus.instances(), t.writes()), before, "{job}");
    job["message"].as_str().unwrap().to_owned()
}

fn digest(instance: &Value) -> &Value {
    &instance["config"]["user.incusui.digest"]
}

/// A stopped instance of someone else's.
fn foreign(name: &str) -> Value {
    json!({
        "name": name, "description": "", "type": "container", "status": "Stopped",
        "ephemeral": false, "profiles": ["default"], "devices": {}, "snapshots": [],
        "config": {"volatile.uuid": "foreign", "boot.autostart": "true"},
    })
}

fn put(incus: &FakeIncus, instance: Value) {
    let mut instances = incus.instances();
    instances.insert(instance["name"].as_str().unwrap().to_owned(), instance);
    incus.set_instances(instances);
}

/// As 7.0.2 does when a read of the instance makes its log directory again
/// right after the rename deleted it: by then the database has the new name.
#[tokio::test]
async fn a_rename_that_is_done_but_reported_as_failed_counts_as_done() {
    let mut t = updated().await;
    let text =
        "Failed renaming instance: rename /var/log/incus/web /var/log/incus/web: file exists";
    for renamed in ["rename:web-old:", "rename:web:", "rename:web-new:"] {
        t.incus.fail_after(renamed, text);
        rolled_back(&mut t, renamed).await;
        // Else it didn't come up.
        assert!(!t.incus.fails_later(), "{renamed}");
        assert_eq!(names(&t.incus, |_| true), ["web", "web-old"], "{renamed}");
        assert_eq!(running(&t.incus), ["web"], "{renamed}");
    }
    // Three times there and back.
    assert_eq!(digest(&t.incus.instances()["web"]), OLD);
}

/// What an update has made when its swap of `web` begins.
async fn before_the_swap(t: &mut Test) -> Instances {
    let wait = std::mem::take(&mut t.env.hub.state.link_wait);
    t.incus.fault_after_create(0, Fault::DropAfter);
    let id = t.start("web", "update").await;
    t.env.finished(&id).await;
    t.env.hub.state.link_wait = wait;
    t.env.reconnect(t.incus.handler()).await;
    let instances = t.incus.instances();
    assert!(instances.contains_key("web-new"));
    instances
}

/// Which step of a swap fails, so that it is undone.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fails {
    Nothing,
    Start,
    Unmark,
}

/// Which call of a swap of `web` with `incoming` is the unmark.
async fn unmark_call(t: &Test, before: &Instances, incoming: &str) -> usize {
    t.incus.set_instances(before.clone());
    let earlier = t.env.fake.calls().len();
    swap(&t.target(), "web", incoming, true).await.unwrap();
    let mut calls = t.env.fake.calls().split_off(earlier);
    calls.retain(|call| call.path != LIST);
    let is_unmark = |c: &Call| c.method == "PATCH" && c.body["config"] != json!({});
    calls.iter().rposition(is_unmark).unwrap()
}

/// What is on the host when the hub dies after any call of a swap of `web`
/// with `incoming`, or of its undo. The link is lost with nobody waiting for
/// it, so the swap can't change anything more.
async fn cut_short(
    t: &mut Test,
    before: &Instances,
    incoming: &str,
    fails: Fails,
) -> Vec<Instances> {
    let unmark = match fails {
        Fails::Unmark => Some(unmark_call(t, before, incoming).await),
        _ => None,
    };
    let mut target = t.target();
    target.state.link_wait = Duration::ZERO;
    let kept_ran = before
        .get("web-old")
        .is_some_and(|kept| kept["config"]["user.incusui.running"] == "true");
    let start = before["web"]["status"] == "Running" || (incoming == "web-old" && kept_ran);
    let mut states: Vec<Instances> = Vec::new();
    for n in 0.. {
        t.incus.set_instances(before.clone());
        if fails == Fails::Start {
            t.incus.fail_next("GET", "start:web:", "no cgroups left");
        }
        if let Some(unmark) = unmark {
            t.incus.fault_at(unmark, Fault::Refuse);
            t.incus.then_fault_at(n, Fault::DropAfter);
        } else {
            t.incus.fault_at(n, Fault::DropAfter);
        }
        let result = swap(&target, "web", incoming, start).await;
        t.incus.forget_failures();
        let state = t.incus.instances();
        assert!(running(&t.incus).len() <= 1, "{fails:?}, call {n}");
        if states.last() != Some(&state) {
            states.push(state);
        }
        if t.incus.take_fault() {
            assert_eq!(result.is_err(), fails != Fails::Nothing, "{result:?}");
            break;
        }
        t.env.reconnect(t.incus.handler()).await;
    }
    assert!(states.len() > 5, "{}", states.len());
    states
}

/// The hub dies after call `n` of a rollback of `web`. False if it ended first.
async fn cut_rollback(t: &mut Test, n: usize) -> bool {
    let wait = std::mem::take(&mut t.env.hub.state.link_wait);
    t.incus.fault_at(n, Fault::DropAfter);
    let id = t.start("web", "rollback").await;
    t.env.finished(&id).await;
    t.env.hub.state.link_wait = wait;
    if t.incus.take_fault() {
        return false;
    }
    t.env.reconnect(t.incus.handler()).await;
    true
}

/// After a repair of `state`, `web` is just as `before` and nothing unfinished
/// is left. If the version kept before the update was still there, it still is.
fn assert_back(incus: &FakeIncus, state: &Instances, before: &Value, what: &str) {
    assert_eq!(incus.instance("web"), *before, "{what}");
    assert_eq!(incus.instance("web-new"), Value::Null, "{what}");
    let kept = incus.instance("web-old");
    match state.get("web-old").filter(|kept| digest(kept) == OLDEST) {
        Some(earlier) => assert_eq!(kept, *earlier, "{what}"),
        None if kept == Value::Null => {}
        None => {
            assert_kept(incus, what);
            assert_eq!(digest(&kept), NEW, "{what}");
        }
    }
}

fn is_marked(instance: &Value) -> bool {
    ["previous_of", "new_for"].iter().any(|mark| {
        let mark = format!("user.incusui.{mark}");
        instance["config"].get(mark).is_some()
    })
}

/// `web-old` is a kept version that doesn't get in the way of `web`.
fn assert_kept(incus: &FakeIncus, what: &str) {
    let kept = incus.instance("web-old");
    assert_eq!(kept["status"], "Stopped", "{what}");
    let config = &kept["config"];
    assert_eq!(config["user.incusui.previous_of"], "web", "{what}");
    assert_eq!(config["boot.autostart"], "false", "{what}");
    assert_eq!(config["user.incusui.autostart"], "true", "{what}");
    assert_eq!(mac(&kept), &Value::Null, "{what}");
}

/// One of the two versions of `before` runs as `web`, and the other is kept.
fn assert_one_of_two(incus: &FakeIncus, before: &Instances, what: &str) {
    let web = incus.instance("web");
    assert_eq!(web["status"], "Running", "{what}");
    assert_eq!(mac(&web), mac(&before["web"]), "{what}");
    assert_eq!(web["config"]["boot.autostart"], "true", "{what}");
    for mark in [
        "previous_of",
        "successor",
        "new_for",
        "autostart",
        "macs",
        "running",
    ] {
        let key = format!("user.incusui.{mark}");
        assert_eq!(web["config"].get(&key), None, "{what}: {key}");
    }
    assert_kept(incus, what);
    assert_ne!(digest(&web), digest(&incus.instance("web-old")), "{what}");
    assert_eq!(incus.instances().len(), 2, "{what}");
}

#[tokio::test]
async fn rollback_swaps_back() {
    let mut t = setup().await;
    let first = t.incus.instance("web");
    t.updated().await;
    let writes = t.writes().len();
    rolled_back(&mut t, "").await;
    // The old digest, MAC, snapshots and autostart.
    assert_eq!(t.incus.instance("web"), first);
    assert_kept(&t.incus, "");
    assert_eq!(digest(&t.incus.instance("web-old")), NEW);
    assert_eq!(t.incus.instances().len(), 2);
    assert_eq!(
        t.writes()[writes..],
        [
            "PATCH /1.0/instances/web",
            "PUT /1.0/instances/web/state stop",
            "PATCH /1.0/instances/web",
            "PATCH /1.0/instances/web-old",
            "POST /1.0/instances/web-old web-new",
            "POST /1.0/instances/web web-old",
            "POST /1.0/instances/web-new web",
            "PUT /1.0/instances/web/state start",
            // The unmark, between two empty ones for the checks that it runs.
            "PATCH /1.0/instances/web",
            "PATCH /1.0/instances/web",
            "PATCH /1.0/instances/web",
        ]
    );
}

#[tokio::test]
async fn rollback_twice_returns_to_the_new_version() {
    let mut t = updated().await;
    let before = t.incus.instances();
    rolled_back(&mut t, "first").await;
    rolled_back(&mut t, "second").await;
    assert_eq!(t.incus.instances(), before);
}

#[tokio::test]
async fn stopped_container_stays_stopped() {
    let mut t = setup().await;
    t.incus.edit("web", |web| web["status"] = "Stopped".into());
    t.updated().await;
    rolled_back(&mut t, "").await;
    assert_eq!(digest(&t.incus.instance("web")), OLD);
    assert_eq!(running(&t.incus), [] as [&str; 0]);
}

/// The new version runs for a while, then crashes for good.
async fn crashed() -> (Test, Instances) {
    let t = updated().await;
    t.incus.edit("web", |web| web["status"] = "Stopped".into());
    t.incus.exits_after_start(NEW);
    let before = t.incus.instances();
    (t, before)
}

#[tokio::test]
async fn crashed_version_is_rolled_back_to_a_running_one() {
    let (mut t, before) = crashed().await;
    rolled_back(&mut t, "").await;
    assert_one_of_two(&t.incus, &before, "");
    assert_eq!(digest(&t.incus.instance("web")), OLD);
}

#[tokio::test]
async fn failed_rollback_of_a_stopped_container_leaves_it_stopped() {
    let (mut t, before) = crashed().await;
    t.incus.never_starts(OLD);
    let job = roll_back(&mut t).await;
    assert_eq!(job["message"], format!("no such runtime{BACK}"));
    assert_eq!(t.incus.instances(), before);
}

/// Where the crashed one is still the version to bring back, it is; then an
/// ordinary rollback goes to the old one.
#[tokio::test]
async fn cut_short_rollback_of_a_crashed_version_gets_to_the_old_one() {
    let (mut t, before) = crashed().await;
    for (i, state) in cut_short(&mut t, &before, "web-old", Fails::Nothing)
        .await
        .into_iter()
        .enumerate()
    {
        let what = format!("state {i}");
        // Repaired when it starts again, either of them runs.
        t.incus.exits_after_start("none");
        t.incus.set_instances(state.clone());
        rolled_back(&mut t, &what).await;
        assert_one_of_two(&t.incus, &before, &what);

        t.incus.exits_after_start(NEW);
        let web = state.get("web");
        if web.is_some_and(|web| digest(web) == OLD && !is_marked(web)) {
            // The swap was done: a rollback goes the other way.
            continue;
        }
        t.incus.set_instances(state);
        rolled_back(&mut t, &what).await;
        if digest(&t.incus.instance("web")) == NEW {
            rolled_back(&mut t, &what).await;
        }
        assert_one_of_two(&t.incus, &before, &what);
        assert_eq!(digest(&t.incus.instance("web")), OLD, "{what}");
    }
}

#[tokio::test]
async fn rollback_without_a_kept_version_fails() {
    let mut t = setup().await;
    assert_eq!(refused(&mut t, "web").await, NO_KEPT);
    assert_eq!(
        refused(&mut t, "nope").await,
        "there is no kept version of nope"
    );
    // Someone else's, and one kept for another container.
    put(&t.incus, foreign("web-old"));
    assert_eq!(refused(&mut t, "web").await, NO_KEPT);
    t.incus.edit("web-old", |old| {
        old["config"]["user.incusui.previous_of"] = "api".into()
    });
    assert_eq!(refused(&mut t, "web").await, NO_KEPT);

    // The kept version itself has none, also with a name that looks like it.
    let mut t = updated().await;
    let mut other = foreign("web-old-old");
    other["config"]["user.incusui.previous_of"] = "web-old".into();
    put(&t.incus, other);
    assert_eq!(
        refused(&mut t, "web-old").await,
        "there is no kept version of web-old"
    );
}

#[tokio::test]
async fn rollback_refuses_what_it_cannot_swap() {
    type Edit = fn(&mut Value);
    let edits: [(&str, Edit, &str); 5] = [
        (
            "web",
            |web| web["status"] = "Frozen".into(),
            "it is Frozen; resume or stop it first",
        ),
        (
            "web",
            |web| web["ephemeral"] = true.into(),
            "an ephemeral container is deleted when it stops",
        ),
        // It would become the kept version, which the next update deletes.
        (
            "web",
            |web| web["config"]["security.protection.delete"] = "true".into(),
            "delete protection is on; turn it off to roll back",
        ),
        (
            "web-old",
            |old| old["status"] = "Running".into(),
            "web-old is Running; stop it first",
        ),
        (
            "web-new",
            |_| {},
            "web-new is in the way; rename or delete it first",
        ),
    ];
    for (name, edit, why) in edits {
        let mut t = updated().await;
        if name == "web-new" {
            put(&t.incus, foreign(name));
        }
        t.incus.edit(name, edit);
        assert_eq!(refused(&mut t, "web").await, why);
    }
}

#[tokio::test]
async fn leftover_new_is_deleted_first() {
    let mut t = updated().await;
    let writes = t.writes().len();
    let mut leftover = foreign("web-new");
    leftover["config"]["user.incusui.new_for"] = "web".into();
    put(&t.incus, leftover);
    rolled_back(&mut t, "").await;
    assert_eq!(t.writes()[writes], "DELETE /1.0/instances/web-new");
    assert_eq!(digest(&t.incus.instance("web")), OLD);
    assert_eq!(t.incus.instances().len(), 2);
}

#[tokio::test]
async fn failed_rollback_is_undone() {
    let mut t = updated().await;
    let before = t.incus.instances();
    t.incus.exits_after_start(OLD);
    let job = roll_back(&mut t).await;
    assert_eq!(
        job["message"],
        format!("the new version stopped right after it started{BACK}")
    );
    assert_eq!(t.incus.instances(), before);
}

#[tokio::test]
async fn late_hooks_of_a_failed_rollback_do_not_hit_the_other_version() {
    let mut t = updated().await;
    let before = t.incus.instances();
    t.incus.never_starts(OLD);
    for timing in hook_timings(&mut t) {
        t.incus.set_hook_timing(Some(timing));
        let job = roll_back(&mut t).await;
        let want = format!("no such runtime{BACK}");
        assert_eq!(job["message"], want, "{timing:?}");
        assert_eq!(t.incus.instances(), before, "{timing:?}");
    }
}

#[tokio::test]
async fn failed_start_of_a_rollback_settles_before_its_undo() {
    let mut t = updated().await;
    let before = t.incus.instances();
    settle_after_early_hooks(&mut t);
    t.incus.never_starts(OLD);
    let job = roll_back(&mut t).await;
    assert_eq!(job["message"], format!("no such runtime{BACK}"));
    assert_eq!(t.incus.instances(), before);
}

/// The repair itself leaves the instance where it is, but the next job on it
/// may not.
#[tokio::test]
async fn failed_start_of_a_repair_settles_before_the_job_ends() {
    let mut t = setup().await;
    let (_, state) = new_one_runs(&mut t).await;
    t.incus.set_instances(state);
    settle_after_early_hooks(&mut t);
    t.incus.never_starts(OLD);
    assert_eq!(roll_back(&mut t).await["message"], NO_START);
    t.updated().await;
    assert_eq!(digest(&t.incus.instance("web")), NEW);
    assert_eq!(t.incus.instance("web-old")["status"], "Stopped");
}

#[tokio::test]
async fn late_hooks_do_not_disturb_a_repair() {
    let mut t = setup().await;
    let (before, state) = new_one_runs(&mut t).await;
    let mut stopped = before["web"].clone();
    stopped["status"] = "Stopped".into();
    stopped["config"]["volatile.last_state.power"] = "STOPPED".into();
    for timing in hook_timings(&mut t) {
        let what = format!("{timing:?}");
        t.incus.set_hook_timing(Some(timing));
        // The new version crashes as the repair begins.
        t.incus.set_instances(state.clone());
        t.incus.crash("web");
        rolled_back(&mut t, &what).await;
        assert_back(&t.incus, &state, &before["web"], &what);

        // The old one doesn't start.
        t.incus.set_instances(state.clone());
        t.incus.never_starts(OLD);
        assert_eq!(roll_back(&mut t).await["message"], NO_START, "{what}");
        assert_back(&t.incus, &state, &stopped, &what);
        t.incus.never_starts("none");
    }
}

/// Both versions look as if they were still being cleaned up.
#[tokio::test]
async fn repair_after_a_power_loss_waits_once_for_each_version() {
    let mut t = setup().await;
    let (before, mut state) = new_one_runs(&mut t).await;
    for place in ["web", "web-old"] {
        let instance = state.get_mut(place).unwrap();
        instance["status"] = "Stopped".into();
        instance["config"]["volatile.last_state.power"] = "RUNNING".into();
    }
    t.incus.set_instances(state.clone());
    t.env.hub.state.hook_wait = Duration::from_secs(1);
    let began = Instant::now();
    rolled_back(&mut t, "").await;
    let took = began.elapsed();
    assert_back(&t.incus, &state, &before["web"], "");
    // Two renames, a start and a delete.
    assert!(took >= Duration::from_secs(2), "{took:?}");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

#[tokio::test]
async fn rollback_repairs_a_cut_short_swap() {
    repair_after_an_update(Fails::Nothing).await;
}

#[tokio::test]
async fn rollback_repairs_a_cut_short_undo() {
    repair_after_an_update(Fails::Start).await;
    repair_after_an_update(Fails::Unmark).await;
}

async fn repair_after_an_update(fails: Fails) {
    for with_kept in [false, true] {
        let mut t = setup().await;
        if with_kept {
            with_a_kept_one(&t.incus);
        }
        let before = before_the_swap(&mut t).await;
        for (i, state) in cut_short(&mut t, &before, "web-new", fails)
            .await
            .into_iter()
            .enumerate()
        {
            let what = format!("state {i}, with a kept one: {with_kept}");
            t.incus.set_instances(state.clone());
            if state.get("web") == Some(&before["web"]) {
                // Not begun, or all undone.
                if !with_kept {
                    assert_eq!(refused(&mut t, "web").await, NO_KEPT, "{what}");
                }
                continue;
            }
            rolled_back(&mut t, &what).await;
            assert_back(&t.incus, &state, &before["web"], &what);
        }
    }
}

#[tokio::test]
async fn repair_leaves_a_stopped_container_stopped() {
    let mut t = setup().await;
    t.incus.edit("web", |web| web["status"] = "Stopped".into());
    let before = before_the_swap(&mut t).await;
    let states = cut_short(&mut t, &before, "web-new", Fails::Nothing).await;
    for (i, state) in states.into_iter().enumerate().skip(1) {
        t.incus.set_instances(state.clone());
        rolled_back(&mut t, &format!("state {i}")).await;
        assert_back(&t.incus, &state, &before["web"], &format!("state {i}"));
    }
}

#[tokio::test]
async fn rollback_repairs_a_cut_short_rollback() {
    for ran in [true, false] {
        let (mut t, before) = before_a_rollback(ran).await;
        for fails in [Fails::Nothing, Fails::Start, Fails::Unmark] {
            let states = cut_short(&mut t, &before, "web-old", fails).await;
            for (i, state) in states.into_iter().enumerate() {
                let what = format!("state {i}, kept one ran: {ran}, fails: {fails:?}");
                t.incus.set_instances(state);
                rolled_back(&mut t, &what).await;
                assert_one_of_two(&t.incus, &before, &what);
            }
        }
    }
}

/// `web` runs, whether or not the kept version `ran` when it was updated.
async fn before_a_rollback(ran: bool) -> (Test, Instances) {
    let mut t = setup().await;
    if !ran {
        t.incus.edit("web", |web| web["status"] = "Stopped".into());
    }
    t.updated().await;
    if !ran {
        t.incus.edit("web", |web| web["status"] = "Running".into());
    }
    let before = t.incus.instances();
    (t, before)
}

/// What to do to a call of a repair.
#[derive(Debug, Clone, Copy)]
enum Cut {
    HubDies,
    Fails,
    HostReboots,
}

/// Do `cut` to every call of the repair of each of the `states`, roll back
/// again if that is needed, and `check`.
async fn cut_every_repair(
    t: &mut Test,
    states: Vec<Instances>,
    cut: Cut,
    check: impl Fn(&FakeIncus, &Instances, &str),
) {
    for (i, state) in states.into_iter().enumerate() {
        for n in 0.. {
            let what = format!("state {i}, {cut:?} at call {n}");
            t.incus.set_instances(state.clone());
            let came = match cut {
                Cut::HubDies => cut_rollback(t, n).await,
                Cut::Fails | Cut::HostReboots => {
                    let fault = match cut {
                        Cut::Fails => Fault::Refuse,
                        _ => Fault::Reboot,
                    };
                    t.incus.fault_at(n, fault);
                    let job = roll_back(t).await;
                    let message = job["message"].as_str().unwrap_or_default();
                    assert!(
                        job["state"] == "success" || message.contains("injected failure"),
                        "{what}: {job}"
                    );
                    if message.starts_with("the old version is back") {
                        assert!(!is_marked(&t.incus.instance("web")), "{what}");
                        // Done, but for a start that didn't work this once.
                        let start = json!({"action": "start"});
                        let (_, reply) = t.env.action("web", start).await;
                        t.env.finished(reply["job_id"].as_str().unwrap()).await;
                    }
                    !t.incus.take_fault()
                }
            };
            assert!(running(&t.incus).len() <= 1, "{what}");
            if !came {
                assert!(n > 5, "{n}");
                check(&t.incus, &state, &what);
                break;
            }
            // Until its marks are gone, `web` is not all back.
            let web = t.incus.instance("web");
            if web == Value::Null || is_marked(&web) {
                rolled_back(t, &what).await;
            }
            if t.incus.instance("web-new") != Value::Null {
                // Only its deletion is missing, which the next update makes up for.
                let new = t.incus.instance("web-new");
                assert_eq!(new["config"]["user.incusui.new_for"], "web", "{what}");
                assert_eq!(new["config"]["boot.autostart"], "false", "{what}");
                assert_eq!(new["status"], "Stopped", "{what}");
                let mut instances = t.incus.instances();
                instances.remove("web-new");
                t.incus.set_instances(instances);
            }
            check(&t.incus, &state, &what);
        }
    }
}

/// The states a repair of an update starts from.
async fn cut_updates(t: &mut Test) -> (Instances, Vec<Instances>) {
    let before = before_the_swap(t).await;
    let mut states = cut_short(t, &before, "web-new", Fails::Nothing).await;
    states.retain(|state| state.get("web").is_none_or(is_marked));
    assert!(states.len() > 5, "{}", states.len());
    (before, states)
}

#[tokio::test]
async fn repair_can_be_repaired() {
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    cut_every_repair(&mut t, states, Cut::HubDies, |incus, state, what| {
        assert_back(incus, state, &before["web"], what);
    })
    .await;
}

#[tokio::test]
async fn failed_repair_can_be_continued() {
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    cut_every_repair(&mut t, states, Cut::Fails, |incus, state, what| {
        assert_back(incus, state, &before["web"], what);
    })
    .await;
}

#[tokio::test]
async fn reboot_in_a_repair_leaves_the_old_version_running() {
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    cut_every_repair(&mut t, states, Cut::HostReboots, |incus, state, what| {
        assert_back(incus, state, &before["web"], what);
    })
    .await;
}

/// The agent is back before Incus is.
#[tokio::test]
async fn incus_that_starts_up_slowly_is_waited_for() {
    let (mut t, before) = before_a_rollback(true).await;
    for n in 0.. {
        t.incus.set_instances(before.clone());
        t.incus.fault_at(n, Fault::SlowReboot);
        let job = roll_back(&mut t).await;
        let what = format!("call {n}: {job}");
        assert_one_of_two(&t.incus, &before, &what);
        // Undone if it stopped while it had to keep running.
        let undone = job["message"].as_str().is_some_and(|m| m.ends_with(BACK));
        assert!(job["state"] == "success" || undone, "{what}");
        let want = if undone { NEW } else { OLD };
        assert_eq!(digest(&t.incus.instance("web")), want, "{what}");
        if t.incus.take_fault() {
            assert!(n > 20, "{n}");
            break;
        }
    }

    // And in a repair.
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    let state = states.into_iter().next_back().unwrap();
    for n in 0.. {
        t.incus.set_instances(state.clone());
        t.incus.fault_at(n, Fault::SlowReboot);
        let job = roll_back(&mut t).await;
        let what = format!("repair, call {n}: {job}");
        assert_eq!(job["state"], "success", "{what}");
        assert_back(&t.incus, &state, &before["web"], &what);
        if t.incus.take_fault() {
            assert!(n > 5, "{n}");
            break;
        }
    }
}

#[tokio::test]
async fn repair_of_a_rollback_can_be_repaired() {
    let (mut t, before) = before_a_rollback(false).await;
    let states = cut_short(&mut t, &before, "web-old", Fails::Nothing).await;
    cut_every_repair(&mut t, states, Cut::HubDies, |incus, _, what| {
        assert_one_of_two(incus, &before, what);
    })
    .await;
}

#[tokio::test]
async fn failed_repair_says_how_to_go_on() {
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    t.incus.set_instances(states.last().unwrap().clone());
    t.incus.fail_next(
        "GET",
        "start:web:",
        &format!("bad TOKEN=hush SHARED={PROFILE_SECRET}"),
    );
    let job = roll_back(&mut t).await;
    assert_eq!(
        job["message"],
        "the old version is back, but it didn't start: bad TOKEN=*** SHARED=***"
    );

    let state = states.last().unwrap();
    t.incus.set_instances(state.clone());
    t.incus
        .fail_next("GET", "rename:web-old:", "database is locked");
    let job = roll_back(&mut t).await;
    assert_eq!(job["message"], format!("database is locked{AGAIN}"));
    rolled_back(&mut t, "again").await;
    assert_back(&t.incus, state, &before["web"], "again");

    // Neither started nor unmarked. The first of these is stopped as `web`.
    let state = (states.iter())
        .find(|s| s.contains_key("web") && s["web"]["status"] == "Stopped")
        .unwrap();
    t.incus.set_instances(state.clone());
    t.incus.never_starts(OLD);
    t.incus
        .fail_next("PATCH", "/1.0/instances/web", "database is locked");
    let job = roll_back(&mut t).await;
    assert_eq!(job["message"], format!("database is locked{AGAIN}"));
    assert!(is_marked(&t.incus.instance("web")));
    assert_eq!(roll_back(&mut t).await["message"], NO_START);
}

/// One of the two versions of a cut short rollback never starts again: it is
/// brought back once at most, then a rollback gets to the other one.
#[tokio::test]
async fn cut_short_rollback_gets_past_a_version_that_never_starts() {
    for (broken, works, fails) in [(OLD, NEW, Fails::Start), (NEW, OLD, Fails::Nothing)] {
        let (mut t, before) = before_a_rollback(true).await;
        t.incus.never_starts(broken);
        let mut stuck = 0;
        for (i, state) in cut_short(&mut t, &before, "web-old", fails)
            .await
            .into_iter()
            .enumerate()
        {
            let what = format!("state {i}, broken: {broken}");
            // Marked, but not stopped yet: then it just goes on running.
            let goes_on = state.get("web").is_some_and(|web| {
                digest(web) == broken && web["status"] == "Running" && is_marked(web)
            });
            t.incus.set_instances(state);
            let job = roll_back(&mut t).await;
            if job["message"] == format!("{NO_START}{TO_THE_OTHER}") {
                stuck += 1;
                let web = t.incus.instance("web");
                assert_eq!(digest(&web), broken, "{what}");
                assert!(!is_marked(&web), "{what}");
                assert_eq!(web["config"]["boot.autostart"], "true", "{what}");
                rolled_back(&mut t, &what).await;
            } else {
                // Also when there was nothing to repair, and it was undone.
                let undone = job["message"] == format!("no such runtime{BACK}");
                assert!(job["state"] == "success" || undone, "{what}: {job}");
            }
            assert_one_of_two(&t.incus, &before, &what);
            let want = if goes_on { broken } else { works };
            assert_eq!(digest(&t.incus.instance("web")), want, "{what}");
        }
        assert!(stuck > 0, "{broken}");
    }
}

#[tokio::test]
async fn repair_of_an_update_whose_old_version_never_starts_ends() {
    for with_kept in [false, true] {
        let mut t = setup().await;
        if with_kept {
            with_a_kept_one(&t.incus);
        }
        let (before, states) = cut_updates(&mut t).await;
        t.incus.never_starts(OLD);
        let mut want = before["web"].clone();
        want["status"] = "Stopped".into();
        want["config"]["volatile.last_state.power"] = "STOPPED".into();
        // In the first one it still runs.
        for (i, state) in states.into_iter().enumerate().skip(1) {
            let what = format!("state {i}, with a kept one: {with_kept}");
            t.incus.set_instances(state.clone());
            let job = roll_back(&mut t).await;
            assert_back(&t.incus, &state, &want, &what);
            if state.get("web-old").is_some_and(|i| digest(i) == OLDEST) {
                assert_eq!(job["message"], format!("{NO_START}{TO_THE_OTHER}"));
                rolled_back(&mut t, &what).await;
                assert_eq!(digest(&t.incus.instance("web")), OLDEST, "{what}");
                assert_eq!(running(&t.incus), ["web"], "{what}");
            } else {
                assert_eq!(job["message"], NO_START, "{what}");
                assert_eq!(refused(&mut t, "web").await, NO_KEPT, "{what}");
            }
        }
    }
}

/// The new version runs as `web`, the old one is `web-old`: all but unmarked.
async fn new_one_runs(t: &mut Test) -> (Instances, Instances) {
    let (before, states) = cut_updates(t).await;
    let state = states.into_iter().next_back().unwrap();
    assert_eq!(digest(&state["web"]), NEW);
    assert_eq!(state["web"]["status"], "Running");
    (before, state)
}

/// Someone deleted `web`, or started a version by hand after a cut short swap.
#[tokio::test]
async fn repair_after_changes_by_hand() {
    let mut t = setup().await;
    let (before, state) = new_one_runs(&mut t).await;
    let old = |instances: &mut Instances, place: &str| {
        let mut old = instances.remove("web-old").unwrap();
        old["name"] = place.into();
        old["status"] = "Running".into();
        // Incus gives it a new one if it has none.
        old["config"]["volatile.eth0.hwaddr"] = "00:16:3e:00:00:ff".into();
        instances.insert(place.into(), old);
    };
    type Edit<'a> = &'a dyn Fn(&mut Instances);
    let edits: [(&str, Edit); 4] = [
        ("web deleted", &|i| drop(i.remove("web"))),
        ("web-old started", &|i| {
            i.remove("web");
            old(i, "web-old");
        }),
        ("web started with another MAC", &|i| old(i, "web")),
        ("web-old started, though it was stopped before", &|i| {
            old(i, "web-old");
            let config = &mut i.get_mut("web-old").unwrap()["config"];
            config
                .as_object_mut()
                .unwrap()
                .remove("user.incusui.running");
        }),
    ];
    for (what, edit) in edits {
        let mut state = state.clone();
        edit(&mut state);
        t.incus.set_instances(state);
        rolled_back(&mut t, what).await;
        assert_back(&t.incus, &Instances::new(), &before["web"], what);
    }
}

/// Someone deleted the old version after a cut short swap: there is nothing to
/// go back to, but the new one must not stay unfinished.
#[tokio::test]
async fn new_version_without_a_kept_one_is_finished() {
    let mut t = setup().await;
    let (before, mut state) = new_one_runs(&mut t).await;
    state.remove("web-old");
    let mut want = before.clone();
    want.remove("web-new");
    let web = want.get_mut("web").unwrap();
    web["snapshots"] = json!([]);
    web["config"] = before["web-new"]["config"].clone();
    let config = web["config"].as_object_mut().unwrap();
    config.remove("user.incusui.new_for");
    config.remove("user.incusui.autostart");
    config.insert("boot.autostart".into(), "true".into());
    config.insert("volatile.eth0.hwaddr".into(), mac(&before["web"]).clone());
    config.insert("volatile.last_state.power".into(), "RUNNING".into());

    // As the hub left it, and after a reboot of the host.
    for reboot in [false, true] {
        t.incus.set_instances(state.clone());
        if reboot {
            t.incus.reboot();
            t.env.fake.lifecycle("instance-started");
        }
        let job = roll_back(&mut t).await;
        assert_eq!(job["message"], FINISHED);
        assert_eq!(t.incus.instances(), want);
    }
    assert_eq!(refused(&mut t, "web").await, NO_KEPT);

    // Cut short itself, it can be done again.
    t.incus.set_instances(state.clone());
    t.incus.reboot();
    let stopped = t.incus.instances();
    for n in 0.. {
        t.incus.set_instances(stopped.clone());
        let came = cut_rollback(&mut t, n).await;
        if is_marked(&t.incus.instance("web")) {
            assert_eq!(roll_back(&mut t).await["message"], FINISHED, "call {n}");
        }
        assert_eq!(t.incus.instances(), want, "call {n}");
        if !came {
            break;
        }
    }

    // Finished also if it doesn't start, or every rollback would try again.
    t.incus.set_instances(stopped);
    t.incus.never_starts(NEW);
    assert_eq!(
        roll_back(&mut t).await["message"],
        format!("{FINISHED}, but it didn't start: no such runtime")
    );
    let web = t.incus.instance("web");
    assert!(!is_marked(&web));
    assert_eq!(web["config"]["boot.autostart"], "true");
}

/// `web` was deleted, and someone made another one.
#[tokio::test]
async fn foreign_web_beside_a_kept_version_is_in_the_way() {
    let another_image = |web: &mut Value| {
        web["config"]["user.incusui.image"] = "docker.io/library/redis:7".into();
    };
    for image in [false, true] {
        for status in ["Stopped", "Running"] {
            let mut web = foreign("web");
            web["status"] = status.into();
            if image {
                another_image(&mut web);
            }
            let mut t = updated().await;
            put(&t.incus, web.clone());
            assert_eq!(refused(&mut t, "web").await, IN_THE_WAY);

            // Between the two renames of a swap.
            let mut t = setup().await;
            let (_, states) = cut_updates(&mut t).await;
            let state = states.into_iter().find(|s| !s.contains_key("web"));
            t.incus.set_instances(state.unwrap());
            put(&t.incus, web);
            assert_eq!(t.incus.instances().len(), 3);
            assert_eq!(refused(&mut t, "web").await, IN_THE_WAY);
        }
    }
    // A kept version that doesn't say what it was made from proves nothing.
    let mut t = updated().await;
    put(&t.incus, foreign("web"));
    t.incus.edit("web-old", |old| {
        let config = old["config"].as_object_mut().unwrap();
        config.remove("user.incusui.image");
    });
    assert_eq!(refused(&mut t, "web").await, IN_THE_WAY);
}

/// The hub died, but the stop it asked for still runs on the host.
#[tokio::test]
async fn repair_waits_for_what_still_runs() {
    let mut t = setup().await;
    let before = before_the_swap(&mut t).await;
    let mut target = t.target();
    target.state.link_wait = Duration::ZERO;
    t.incus.hold_next("stop:web:");
    t.incus.drop_link_after("PUT", "/1.0/instances/web/state");
    swap(&target, "web", "web-new", true).await.unwrap_err();
    t.env.reconnect(t.incus.handler()).await;

    let writes = t.writes();
    let id = t.start("web", "rollback").await;
    let asked = || t.env.fake.count("GET", "/1.0/operations?recursion=1");
    wait_until(|| asked() >= 2).await;
    assert_eq!(t.writes(), writes);
    t.incus.release();
    assert_eq!(t.finished(&id).await["state"], "success");
    assert_back(&t.incus, &before, &before["web"], "");
}

#[tokio::test]
async fn foreign_instance_in_the_way_of_a_repair_stops_it_first() {
    let mut t = setup().await;
    let (_, mut state) = new_one_runs(&mut t).await;
    state.insert("web-new".into(), foreign("web-new"));
    t.incus.set_instances(state.clone());
    assert_eq!(
        refused(&mut t, "web").await,
        "web-new is in the way; rename or delete it first"
    );

    // A cut short rollback, whose kept version has to become `web-old` again.
    let (mut t, before) = before_a_rollback(true).await;
    let states = cut_short(&mut t, &before, "web-old", Fails::Nothing).await;
    let mut state = (states.into_iter())
        .find(|s| s.contains_key("web-new") && !s.contains_key("web-old"))
        .unwrap();
    state.insert("web-old".into(), foreign("web-old"));
    t.incus.set_instances(state);
    assert_eq!(
        refused(&mut t, "web").await,
        "web-old is in the way; rename or delete it first"
    );

    // Where it isn't in the way, it is left alone.
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    let mut state = states[0].clone();
    state.insert("web-old".into(), foreign("web-old"));
    t.incus.set_instances(state);
    rolled_back(&mut t, "").await;
    assert_eq!(t.incus.instance("web"), before["web"]);
    assert_eq!(t.incus.instance("web-old"), foreign("web-old"));
}

/// While the link is lost in a repair, someone moves what is at a place away
/// and puts an instance of their own there.
#[tokio::test]
async fn foreign_instance_that_turns_up_in_a_repair_is_never_touched() {
    let mut t = setup().await;
    let (_, state) = new_one_runs(&mut t).await;
    for place in ["web", "web-old", "web-new"] {
        for status in ["Stopped", "Running"] {
            let mut foreign = foreign(place);
            foreign["status"] = status.into();
            for n in 0.. {
                t.incus.set_instances(state.clone());
                t.incus.fault_at(n, Fault::DropBefore);
                let id = t.start("web", "rollback").await;
                let job = t
                    .finished_with(&id, |incus| {
                        let mut instances = incus.instances();
                        if let Some(mut ours) = instances.remove(place) {
                            ours["name"] = "moved".into();
                            instances.insert("moved".into(), ours);
                        }
                        instances.insert(place.into(), foreign.clone());
                        incus.set_instances(instances);
                    })
                    .await;
                if t.incus.take_fault() {
                    assert_eq!(job["state"], "success", "{job}");
                    break;
                }
                let what = format!("{status} {place} at call {n}: {job}");
                assert_eq!(t.incus.instance(place), foreign, "{what}");
                let old = names(&t.incus, |i| digest(i) == OLD);
                assert_eq!(old.len(), 1, "{what}");
            }
        }
    }
}

#[tokio::test]
async fn rollback_during_an_update_is_409() {
    let mut t = setup().await;
    t.incus.hold_next("create:web-new:");
    let id = t.start("web", "update").await;
    wait_until(|| t.incus.is_holding()).await;
    let (status, body) = t.post("web", "rollback").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"],
        json!({"code": "conflict", "message": "an update or rollback of it is running"})
    );
    t.incus.release();
    assert_eq!(t.finished(&id).await["state"], "success");

    // And the other way round.
    t.incus.hold_next("stop:web:");
    let id = t.start("web", "rollback").await;
    wait_until(|| t.incus.is_holding()).await;
    let (status, _) = t.post("web", "update").await;
    assert_eq!(status, StatusCode::CONFLICT);
    t.incus.release();
    assert_eq!(t.finished(&id).await["state"], "success");
}

#[tokio::test]
async fn rollback_checks_its_target_and_the_csrf_header() {
    let hub = Hub::new().await;
    let host = hub.host("web-1", None).await;
    for (host, name, want, code) in [
        (host.as_str(), "web", StatusCode::CONFLICT, "host_offline"),
        ("nope", "web", StatusCode::NOT_FOUND, "not_found"),
        ("nope", "we_b", StatusCode::BAD_REQUEST, "bad_request"),
    ] {
        let url = format!("/api/v1/hosts/{host}/instances/{name}/oci/rollback");
        let (status, body) = hub.post(&url, json!({})).await;
        assert_eq!(status, want, "{body}");
        assert_eq!(body["error"]["code"], code);
    }
    let cookie = format!("__Host-session={}", hub.session);
    let url = "/api/v1/hosts/h1/instances/web/oci/rollback";
    let headers = [("cookie", cookie.as_str())];
    let (status, body) = hub.request(Method::POST, url, None, &headers, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "csrf");
}

#[tokio::test]
async fn a_rollback_gives_the_address_back() {
    let mut t = setup().await;
    fix_address(&t.incus, "web", 50);
    let first = t.incus.instance("web");
    t.updated().await;
    let updated = t.incus.instances();
    rolled_back(&mut t, "back").await;
    assert_eq!(t.incus.instance("web"), first);
    assert_put_aside(&t.incus, "web-old", 50, "back");
    rolled_back(&mut t, "forward").await;
    assert_eq!(t.incus.instances(), updated);
}

#[tokio::test]
async fn each_version_has_its_own_address() {
    let (mut t, _) = with_two_addresses().await;
    rolled_back(&mut t, "back").await;
    assert_address(&t.incus, "web", 50, "back");
    assert_put_aside(&t.incus, "web-old", 51, "back");
    rolled_back(&mut t, "forward").await;
    assert_address(&t.incus, "web", 51, "forward");
    assert_put_aside(&t.incus, "web-old", 50, "forward");
}

/// `web` has got another address since its update.
async fn with_two_addresses() -> (Test, Instances) {
    let mut t = setup().await;
    fix_address(&t.incus, "web", 50);
    t.updated().await;
    fix_address(&t.incus, "web", 51);
    let before = t.incus.instances();
    (t, before)
}

/// The version that is `web` has its own address, and the other one's is put
/// aside.
fn assert_addresses(incus: &FakeIncus, what: &str) {
    let (web, old) = match digest(&incus.instance("web")) == OLD {
        true => (50, 51),
        false => (51, 50),
    };
    assert_address(incus, "web", web, what);
    assert_put_aside(incus, "web-old", old, what);
}

#[tokio::test]
async fn a_repair_of_an_update_gives_the_address_back() {
    let mut t = setup().await;
    fix_address(&t.incus, "web", 50);
    let before = before_the_swap(&mut t).await;
    for fails in [Fails::Nothing, Fails::Start, Fails::Unmark] {
        let states = cut_short(&mut t, &before, "web-new", fails).await;
        for (i, state) in states.into_iter().enumerate() {
            if state.get("web") == Some(&before["web"]) {
                continue;
            }
            let what = format!("state {i}, fails: {fails:?}");
            t.incus.set_instances(state.clone());
            rolled_back(&mut t, &what).await;
            assert_back(&t.incus, &state, &before["web"], &what);
        }
    }
    let (before, states) = cut_updates(&mut t).await;
    cut_every_repair(&mut t, states, Cut::HubDies, |incus, state, what| {
        assert_back(incus, state, &before["web"], what);
    })
    .await;
}

#[tokio::test]
async fn a_repair_of_a_rollback_leaves_each_its_address() {
    let (mut t, before) = with_two_addresses().await;
    for fails in [Fails::Nothing, Fails::Start, Fails::Unmark] {
        let states = cut_short(&mut t, &before, "web-old", fails).await;
        for (i, state) in states.into_iter().enumerate() {
            let what = format!("state {i}, fails: {fails:?}");
            t.incus.set_instances(state);
            rolled_back(&mut t, &what).await;
            assert_one_of_two(&t.incus, &before, &what);
            assert_addresses(&t.incus, &what);
        }
    }
    let states = cut_short(&mut t, &before, "web-old", Fails::Nothing).await;
    cut_every_repair(&mut t, states, Cut::HubDies, |incus, _, what| {
        assert_addresses(incus, what);
    })
    .await;
}
