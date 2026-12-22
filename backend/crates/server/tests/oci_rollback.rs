//! Rolling an OCI container back to the version its update kept, and repairing
//! a swap that a hub restart cut short, against a fake Incus that keeps state.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::oci::swap::swap;

mod common;

use common::hub::{Hub, wait_until};
use common::incus::{FakeIncus, Fault, LIST, PROFILE_SECRET};
use common::oci::{BACK, NEW, OLD, Test, mac, names, running, setup, with_a_kept_one};

const AGAIN: &str = "; rolling back again continues it";
const NO_KEPT: &str = "there is no kept version of web";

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
    calls.iter().rposition(|c| c.method == "PATCH").unwrap()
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
    let start = before["web"]["status"] == "Running";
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

/// `web` is just as `before`, and nothing unfinished is left.
fn assert_back(incus: &FakeIncus, before: &Value, what: &str) {
    assert_eq!(incus.instance("web"), *before, "{what}");
    assert_eq!(incus.instance("web-new"), Value::Null, "{what}");
    if incus.instance("web-old") != Value::Null {
        assert_kept(incus, what);
    }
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
    for mark in ["previous_of", "new_for", "autostart", "macs", "running"] {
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
    let mut t = updated().await;
    t.incus.edit("web", |web| web["status"] = "Stopped".into());
    rolled_back(&mut t, "").await;
    assert_eq!(digest(&t.incus.instance("web")), OLD);
    assert_eq!(running(&t.incus), [] as [&str; 0]);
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
    let edits: [(&str, Edit, &str); 4] = [
        (
            "web",
            |web| web["status"] = "Frozen".into(),
            "it is Frozen; start or stop it first",
        ),
        (
            "web",
            |web| web["ephemeral"] = true.into(),
            "an ephemeral container is deleted when it stops",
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
            assert_back(&t.incus, &before["web"], &what);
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
        t.incus.set_instances(state);
        rolled_back(&mut t, &format!("state {i}")).await;
        assert_back(&t.incus, &before["web"], &format!("state {i}"));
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
    check: impl Fn(&FakeIncus, &str),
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
                    !t.incus.take_fault()
                }
            };
            assert!(running(&t.incus).len() <= 1, "{what}");
            if !came {
                assert!(n > 5, "{n}");
                check(&t.incus, &what);
                break;
            }
            // Until its marks are gone, `web` is not all back.
            let web = t.incus.instance("web");
            let marked = web["config"].get("user.incusui.previous_of").is_some()
                || web["config"].get("user.incusui.new_for").is_some();
            if web == Value::Null || marked {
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
            check(&t.incus, &what);
        }
    }
}

/// The states a repair of an update starts from.
async fn cut_updates(t: &mut Test) -> (Instances, Vec<Instances>) {
    let before = before_the_swap(t).await;
    let mut states = cut_short(t, &before, "web-new", Fails::Nothing).await;
    states.retain(|state| {
        let web = state.get("web").map(|web| &web["config"]);
        web.is_none_or(|config| {
            config.get("user.incusui.previous_of").is_some()
                || config.get("user.incusui.new_for").is_some()
        })
    });
    assert!(states.len() > 5, "{}", states.len());
    (before, states)
}

#[tokio::test]
async fn repair_can_be_repaired() {
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    cut_every_repair(&mut t, states, Cut::HubDies, |incus, what| {
        assert_back(incus, &before["web"], what);
    })
    .await;
}

#[tokio::test]
async fn failed_repair_can_be_continued() {
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    cut_every_repair(&mut t, states, Cut::Fails, |incus, what| {
        assert_back(incus, &before["web"], what);
    })
    .await;
}

#[tokio::test]
async fn reboot_in_a_repair_leaves_the_old_version_running() {
    let mut t = setup().await;
    let (before, states) = cut_updates(&mut t).await;
    cut_every_repair(&mut t, states, Cut::HostReboots, |incus, what| {
        assert_back(incus, &before["web"], what);
    })
    .await;
}

#[tokio::test]
async fn repair_of_a_rollback_can_be_repaired() {
    let (mut t, before) = before_a_rollback(false).await;
    let states = cut_short(&mut t, &before, "web-old", Fails::Nothing).await;
    cut_every_repair(&mut t, states, Cut::HubDies, |incus, what| {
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
    assert_eq!(job["message"], format!("bad TOKEN=*** SHARED=***{AGAIN}"));
    rolled_back(&mut t, "again").await;
    assert_back(&t.incus, &before["web"], "again");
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
        assert_back(&t.incus, &before["web"], what);
    }

    // Without a version to bring back, nothing happens.
    let mut state = state.clone();
    state.remove("web-old");
    t.incus.set_instances(state);
    assert_eq!(refused(&mut t, "web").await, NO_KEPT);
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
    assert_back(&t.incus, &before["web"], "");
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
            // An unmarked `web` that is there from the start is rolled back,
            // so here it comes after the job has read ours.
            let first = if place == "web" { 2 } else { 0 };
            for n in first.. {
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
        json!({"code": "conflict", "message": "an update is already running"})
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
