//! `/api/v1/hosts/{host}/instances/{name}/rename`, `/copy` and `/pool` against a
//! fake Incus that keeps state.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::auth::session::{self, unix};
use server::clock::Clock;
use server::incus;
use server::rdp::store::{self, RevokeEvent};

mod common;

use common::hub::wait_until;
use common::incus::{MoveCut, temporary_name};
use common::oci::{NEW, OLD, Test, setup, setup_without_cache, with_a_kept_one};

const WRITING: &str = "something else is running on it; try again";
const RENAMING: &str = "it is being renamed; try again when that is done";
const SWAPPING: &str = "an update or rollback of it is running";

fn instances_url(t: &Test) -> String {
    format!("/api/v1/hosts/{}/instances", t.env.host)
}

/// `name` is what follows `/instances/`, and may have a query.
async fn rename(t: &Test, name: &str, to: &str) -> (StatusCode, Value) {
    let (name, query) = name.split_once('?').unwrap_or((name, ""));
    let url = format!("{}/{name}/rename?{query}", instances_url(t));
    t.env.hub.post(&url, json!({ "to": to })).await
}

/// The job of an accepted rename, ended.
async fn renamed(t: &mut Test, name: &str, to: &str) -> Value {
    let (status, reply) = rename(t, name, to).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["kind"], "instance.rename");
    let asked = name.split('?').next().unwrap();
    assert_eq!(job["target"], asked);
    job
}

async fn succeeds(t: &mut Test, name: &str, to: &str) {
    let job = renamed(t, name, to).await;
    assert_eq!(job["state"], "success", "{job}");
}

/// The message of a rename that fails.
async fn fails(t: &mut Test, name: &str, to: &str) -> String {
    let job = renamed(t, name, to).await;
    assert_eq!(job["state"], "failure", "{job}");
    job["message"].as_str().unwrap().to_owned()
}

/// Nothing changes while the request is refused; gives the message.
async fn refused(t: &Test, name: &str, to: &str, status: StatusCode) -> String {
    let before = t.incus.instances();
    let writes = t.writes();
    let (got, reply) = rename(t, name, to).await;
    assert_eq!(got, status, "{name} -> {to}: {reply}");
    assert_eq!(t.incus.instances(), before);
    assert_eq!(t.writes(), writes);
    reply["error"]["message"].as_str().unwrap().to_owned()
}

fn stop(t: &Test, name: &str) {
    t.incus
        .edit(name, |instance| instance["status"] = "Stopped".into());
}

fn config(t: &Test, name: &str, key: &str) -> Value {
    t.incus.instance(name)["config"][key].clone()
}

fn all_names(t: &Test) -> Vec<String> {
    t.incus.instances().into_keys().collect()
}

/// `web`, stopped, with its kept version.
async fn with_kept() -> Test {
    keep_one(setup().await)
}

fn keep_one(t: Test) -> Test {
    with_a_kept_one(&t.incus);
    let web = config(&t, "web", "volatile.uuid");
    t.incus.edit("web-old", |old| {
        old["config"]["user.incusui.successor"] = web;
    });
    stop(&t, "web");
    t
}

#[tokio::test]
async fn rename_a_container() {
    let mut t = setup().await;
    stop(&t, "web");
    let mut expected = t.incus.instance("web");
    expected["name"] = "app".into();

    succeeds(&mut t, "web", "app").await;

    assert_eq!(all_names(&t), ["app"]);
    assert_eq!(t.incus.instance("app"), expected);
    assert_eq!(t.writes(), ["POST /1.0/instances/web app"]);
}

#[tokio::test]
async fn the_kept_version_follows() {
    let mut t = setup().await;
    t.updated().await;
    let id = t.env.action("web", json!({"action": "stop"})).await.1;
    t.finished(id["job_id"].as_str().unwrap()).await;
    let writes = t.writes().len();

    succeeds(&mut t, "web", "app").await;

    assert_eq!(all_names(&t), ["app", "app-old"]);
    assert_eq!(config(&t, "app-old", "user.incusui.previous_of"), "app");
    assert_eq!(
        config(&t, "app-old", "user.incusui.successor"),
        config(&t, "app", "volatile.uuid")
    );
    assert_eq!(
        t.writes()[writes..],
        [
            "POST /1.0/instances/web-old app-old",
            "PATCH /1.0/instances/app-old",
            "POST /1.0/instances/web app",
        ]
    );
    let job = {
        let id = t.start("app", "rollback").await;
        t.finished(&id).await
    };
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(config(&t, "app", "user.incusui.digest"), OLD);
    assert_eq!(config(&t, "app-old", "user.incusui.digest"), NEW);
    assert_eq!(config(&t, "app-old", "user.incusui.previous_of"), "app");
}

/// A `-old` that was kept for an earlier container of the name isn't taken.
#[tokio::test]
async fn a_version_of_an_earlier_container_stays() {
    let mut t = with_kept().await;
    t.incus.edit("web-old", |old| {
        old["config"]["user.incusui.successor"] = "another".into();
    });
    succeeds(&mut t, "web", "app").await;
    assert_eq!(all_names(&t), ["app", "web-old"]);
    assert_eq!(config(&t, "web-old", "user.incusui.previous_of"), "web");
}

#[tokio::test]
async fn refused_before_anything_moves() {
    let t = setup().await;
    let message = refused(&t, "web", "app", StatusCode::CONFLICT).await;
    assert_eq!(message, "web has to be stopped first");

    let t = with_kept().await;
    let message = refused(&t, "web-old", "app", StatusCode::CONFLICT).await;
    assert_eq!(message, "web-old is a version of web and can't be renamed");
    t.incus.add_oci("web-new", NEW);
    stop(&t, "web-new");
    t.incus.edit("web-new", |new| {
        new["config"]["user.incusui.new_for"] = "web".into();
    });
    let message = refused(&t, "web-new", "app", StatusCode::CONFLICT).await;
    assert_eq!(message, "web-new is a version of web and can't be renamed");
    let message = refused(&t, "web", "app", StatusCode::CONFLICT).await;
    assert_eq!(
        message,
        "an update of web was cut short: roll it back or update it again first"
    );

    // A swap cut short left its mark on the container.
    let t = with_kept().await;
    t.incus.edit("web", |web| {
        web["config"]["user.incusui.previous_of"] = "web".into();
    });
    let message = refused(&t, "web", "app", StatusCode::CONFLICT).await;
    assert_eq!(
        message,
        "the last update of web was cut short: roll it back first"
    );

    let t = with_kept().await;
    t.incus
        .edit("web-old", |old| old["status"] = "Running".into());
    let message = refused(&t, "web", "app", StatusCode::CONFLICT).await;
    assert_eq!(message, "web-old has to be stopped first");

    let t = with_kept().await;
    t.incus.add_oci("app", OLD);
    let message = refused(&t, "web", "app", StatusCode::CONFLICT).await;
    assert_eq!(message, "there is already an instance named app");

    // Another container's kept version, whether or not `web` has one to move.
    for t in [with_kept().await, setup().await] {
        stop(&t, "web");
        t.incus.add_oci("app-old", OLD);
        stop(&t, "app-old");
        t.incus.edit("app-old", |old| {
            old["config"]["user.incusui.previous_of"] = "app".into();
        });
        let message = refused(&t, "web", "app", StatusCode::CONFLICT).await;
        assert_eq!(message, "there is already an instance named app-old");
    }

    let t = with_kept().await;
    for to in ["", "1app", "app-", "a_b", "a/b", &"a".repeat(60)] {
        let message = refused(&t, "web", to, StatusCode::BAD_REQUEST).await;
        assert!(message.starts_with("to: "), "{to}: {message}");
    }
    let message = refused(&t, "web", "web", StatusCode::BAD_REQUEST).await;
    assert_eq!(message, "to: it has that name");
    refused(&t, "nothing", "app", StatusCode::NOT_FOUND).await;
    refused(&t, "web?project=a/b", "app", StatusCode::BAD_REQUEST).await;
    let (status, _) = t
        .env
        .hub
        .post(
            "/api/v1/hosts/none/instances/web/rename",
            json!({"to": "app"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Nothing is left locked.
    let mut t = t;
    succeeds(&mut t, "web", "app").await;
}

/// A plain instance whose name ends in `-old` can lose that ending.
#[tokio::test]
async fn its_own_name_is_not_in_the_way() {
    let mut t = setup().await;
    t.incus.add_oci("db-old", OLD);
    stop(&t, "db-old");
    succeeds(&mut t, "db-old", "db").await;
    assert_eq!(all_names(&t), ["db", "web"]);
}

#[tokio::test]
async fn a_failed_second_step_is_put_back() {
    for (method, part, text) in [
        ("GET", "rename:web-old:", "no room"),
        ("PATCH", "/1.0/instances/app-old", "no room"),
        ("GET", "rename:web:", "no room"),
    ] {
        let mut t = with_kept().await;
        let before = t.incus.instances();
        t.incus.fail_next(method, part, text);
        let message = fails(&mut t, "web", "app").await;
        assert_eq!(message, "no room", "{part}");
        assert_eq!(t.incus.instances(), before, "{part}");
    }
    // Incus quotes values in some of its errors.
    let mut t = with_kept().await;
    t.incus
        .fail_next("PATCH", "/1.0/instances/app-old", "bad value \"hush\"");
    assert_eq!(fails(&mut t, "web", "app").await, "bad value \"***\"");
}

/// Where going back fails too, the kept version keeps a mark of its container,
/// and asking again finishes the rename.
#[tokio::test]
async fn asking_again_finishes_a_rename_that_could_not_go_back() {
    for (method, part, of) in [
        // The mark is restored, then the rename back fails.
        ("GET", "rename:app-old:", "web"),
        // The mark can't be restored.
        ("PATCH", "/1.0/instances/app-old", "app"),
    ] {
        let mut t = with_kept().await;
        t.incus.hold_next("rename:web:");
        let (status, reply) = rename(&t, "web", "app").await;
        assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
        wait_until(|| t.incus.holds("rename:web:")).await;
        // Someone starts it meanwhile, so that its rename fails.
        t.incus.edit("web", |web| web["status"] = "Running".into());
        t.incus.fail_next(method, part, "no room");
        t.incus.release();
        let job = t.finished(reply["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failure", "{job}");
        assert_eq!(
            job["message"],
            "Renaming of running instance not allowed; going back failed: no room; \
             the kept version is app-old now; renaming web to app again finishes it",
            "{part}"
        );
        assert_eq!(all_names(&t), ["app-old", "web"], "{part}");
        assert_eq!(config(&t, "app-old", "user.incusui.previous_of"), of);

        stop(&t, "web");
        succeeds(&mut t, "web", "app").await;
        assert_eq!(all_names(&t), ["app", "app-old"]);
        assert_eq!(config(&t, "app-old", "user.incusui.previous_of"), "app");
    }
}

#[tokio::test]
async fn a_lost_link_is_waited_out() {
    for (method, part) in [
        // While an operation is followed.
        ("GET", "rename:web-old:"),
        ("GET", "rename:web:"),
        // Instead of the answer to a write.
        ("POST", "/1.0/instances/web-old"),
        ("PATCH", "/1.0/instances/app-old"),
    ] {
        let mut t = with_kept().await;
        t.incus.drop_link_after(method, part);
        succeeds(&mut t, "web", "app").await;
        assert_eq!(all_names(&t), ["app", "app-old"], "{part}");
        assert_eq!(config(&t, "app-old", "user.incusui.previous_of"), "app");
    }
}

/// Incus forgets its operations when it restarts: then nothing says whether the
/// rename is still to come, so nothing is moved back.
#[tokio::test]
async fn an_end_that_cannot_be_learned_moves_nothing_back() {
    for (held, said, left) in [
        (
            "rename:web-old:",
            "Operation not found; web-old may be renamed to app-old; web was not renamed; \
             renaming web to app again finishes it",
            ["web", "web-old"],
        ),
        (
            "rename:web:",
            "Operation not found; web may be renamed to app; its kept version is app-old now; \
             if web still has its name, renaming web to app again finishes it",
            ["app-old", "web"],
        ),
    ] {
        let mut t = with_kept().await;
        t.incus.hold_next(held);
        let (status, reply) = rename(&t, "web", "app").await;
        assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
        wait_until(|| t.incus.holds(held)).await;
        t.incus.reboot();
        let job = t.finished(reply["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failure", "{job}");
        assert_eq!(job["message"], said);
        assert_eq!(all_names(&t), left, "{held}");

        // The reboot started it again.
        stop(&t, "web");
        succeeds(&mut t, "web", "app").await;
        assert_eq!(all_names(&t), ["app", "app-old"]);
    }
}

#[tokio::test]
async fn the_project_asked_for() {
    let mut t = with_kept().await;
    t.incus.add_project("media", false);
    t.incus.add_oci("media_web", NEW);
    stop(&t, "media_web");
    let theirs = t.incus.instance("media_web");
    let ours = [t.incus.instance("web"), t.incus.instance("web-old")];

    succeeds(&mut t, "web", "app").await;
    assert_eq!(all_names(&t), ["app", "app-old", "media_web"]);
    assert_eq!(t.incus.instance("media_web"), theirs);

    succeeds(&mut t, "app", "web").await;
    assert_eq!(t.incus.instance("web"), ours[0]);
    assert_eq!(t.incus.instance("web-old"), ours[1]);

    succeeds(&mut t, "web?project=media", "app").await;
    assert_eq!(all_names(&t), ["media_app", "web", "web-old"]);
    assert_eq!(t.incus.instance("web"), ours[0]);
}

#[tokio::test]
async fn refused_while_updating() {
    let t = setup().await;
    t.incus.hold_next("create:web-new:");
    t.start_update("web").await;
    wait_until(|| t.incus.holds("create:web-new:")).await;
    stop(&t, "web");
    for (name, to) in [("web", "app"), ("web-old", "app"), ("db", "web")] {
        let message = refused(&t, name, to, StatusCode::CONFLICT).await;
        assert_eq!(message, SWAPPING, "{name} -> {to}");
    }
    t.incus.release();
}

/// Both names, and those of their versions, are the rename's until it ends.
#[tokio::test]
async fn nothing_touches_either_name_during_a_rename() {
    let mut t = with_kept().await;
    t.incus.hold_next("rename:web:");
    let (status, reply) = rename(&t, "web", "app").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("rename:web:")).await;

    let writes = t.writes();
    let url = instances_url(&t);
    for name in ["web", "web-old", "web-new", "app", "app-old", "app-new"] {
        let create = json!({
            "kind": "oci", "name": name, "registry": "docker.io", "image": "nginx",
            "tag": "alpine", "env": [], "ports": [], "volumes": [],
        });
        for (method, path, body) in [
            (
                Method::POST,
                format!("/{name}/actions"),
                Some(json!({"action": "start"})),
            ),
            (Method::DELETE, format!("/{name}"), None),
            (Method::POST, format!("/{name}/snapshots"), Some(json!({}))),
            (Method::POST, format!("/{name}/oci/update"), None),
            (Method::POST, format!("/{name}/oci/rollback"), None),
            (
                Method::POST,
                format!("/{name}/rename"),
                Some(json!({"to": "other"})),
            ),
            (
                Method::POST,
                "/other/rename".to_owned(),
                Some(json!({"to": name})),
            ),
            (Method::POST, String::new(), Some(create)),
        ] {
            let hub = &t.env.hub;
            let (status, reply) = hub
                .request(
                    method.clone(),
                    &format!("{url}{path}"),
                    Some(&hub.session),
                    &[],
                    body,
                )
                .await;
            assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {reply}");
            assert_eq!(reply["error"]["message"], RENAMING, "{method} {path}");
        }
    }
    assert_eq!(t.writes(), writes);
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    // And freed by the end.
    succeeds(&mut t, "app", "web").await;
}

/// As an operation of a hub that died: no lock of this one knows it.
async fn leftover_operation(t: &Test, name: &str) {
    t.incus.hold_next(&format!("snapshot:{name}:"));
    let path = format!("/1.0/instances/{name}/snapshots");
    let registry = &t.env.hub.state.registry;
    let body = Some(json!({"name": "left"}));
    incus::send(registry, &t.env.host, "POST", &path, body)
        .await
        .unwrap();
}

/// Put the instance at `from` at `to`, as a rename that was cut short did.
fn put_at(t: &Test, from: &str, to: &str) {
    let mut instances = t.incus.instances();
    let mut instance = instances.remove(from).unwrap();
    instance["name"] = to.into();
    instances.insert(to.to_owned(), instance);
    t.incus.set_instances(instances);
}

fn set_config(t: &Test, name: &str, key: &str, value: Value) {
    t.incus
        .edit(name, |instance| instance["config"][key] = value);
}

/// `web`, and `db-old`, a plain container by its name, with its kept version.
async fn with_db_old() -> Test {
    let t = setup().await;
    t.incus.add_oci("db-old", OLD);
    stop(&t, "db-old");
    t.incus.add_oci("db-old-old", NEW);
    stop(&t, "db-old-old");
    let successor = config(&t, "db-old", "volatile.uuid");
    set_config(&t, "db-old-old", "user.incusui.successor", successor);
    set_config(
        &t,
        "db-old-old",
        "user.incusui.previous_of",
        "db-old".into(),
    );
    set_config(&t, "db-old-old", "boot.autostart", "false".into());
    t
}

/// Incus can fail a rename after its database has the new name.
#[tokio::test]
async fn renamed_though_incus_says_it_failed() {
    for part in ["rename:web-old:", "rename:web:"] {
        let mut t = with_kept().await;
        t.incus.fail_after(part, "no room");
        let message = fails(&mut t, "web", "app").await;
        assert_eq!(message, "renamed to app, but Incus reported: no room");
        assert_eq!(all_names(&t), ["app", "app-old"], "{part}");
        assert_eq!(config(&t, "app-old", "user.incusui.previous_of"), "app");
    }
    let mut t = setup().await;
    stop(&t, "web");
    t.incus.fail_after("rename:web:", "no room");
    let message = fails(&mut t, "web", "app").await;
    assert_eq!(message, "renamed to app, but Incus reported: no room");
    assert_eq!(all_names(&t), ["app"]);
}

#[tokio::test]
async fn a_way_back_that_fails_after_renaming_counts() {
    let mut t = with_kept().await;
    let before = t.incus.instances();
    t.incus.hold_next("rename:web:");
    let (status, reply) = rename(&t, "web", "app").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("rename:web:")).await;
    t.incus.edit("web", |web| web["status"] = "Running".into());
    t.incus.fail_after("rename:app-old:", "no room");
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["message"], "Renaming of running instance not allowed");
    stop(&t, "web");
    assert_eq!(t.incus.instances(), before);
}

/// Where the host can't say whether the failed step is done, nothing moves.
#[tokio::test]
async fn a_failure_that_cannot_be_checked_moves_nothing_back() {
    let mut t = with_kept().await;
    t.incus.hold_next("rename:web:");
    let (status, reply) = rename(&t, "web", "app").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("rename:web:")).await;
    t.incus.edit("web", |web| web["status"] = "Running".into());
    t.incus
        .fail_next("GET", "/1.0/instances/web", "cannot read");
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["message"],
        "Renaming of running instance not allowed; web may be renamed to app; \
         its kept version is app-old now; if web still has its name, \
         renaming web to app again finishes it"
    );
    assert_eq!(all_names(&t), ["app-old", "web"]);
}

/// The mark was never written, so there is nothing to restore before the name.
#[tokio::test]
async fn a_mark_that_cannot_be_written_does_not_keep_it_from_going_back() {
    let mut t = with_kept().await;
    let before = t.incus.instances();
    t.incus
        .fail_next("PATCH", "/1.0/instances/app-old", "no room");
    t.incus
        .fail_next("PATCH", "/1.0/instances/app-old", "still no room");
    assert_eq!(fails(&mut t, "web", "app").await, "no room");
    assert_eq!(t.incus.instances(), before);
}

/// As `incus copy` does: every `user.*` key comes with it.
fn copy(t: &Test, from: &str, to: &str) {
    let mut instances = t.incus.instances();
    let mut instance = instances[from].clone();
    instance["name"] = to.into();
    instance["config"]["volatile.uuid"] = format!("copy-{to}").into();
    instances.insert(to.to_owned(), instance);
    t.incus.set_instances(instances);
}

/// A rename that was cut short left the kept version under another name: it is
/// known by its `successor`, and comes along.
#[tokio::test]
async fn the_kept_version_comes_from_wherever_it_is() {
    for (at, of) in [
        // Cut short after the move, and after the mark.
        ("app-old", "web"),
        ("app-old", "app"),
        // Cut short twice: after the mark, then after the next move.
        ("db-old", "app"),
    ] {
        let mut t = with_kept().await;
        put_at(&t, "web-old", at);
        set_config(&t, at, "user.incusui.previous_of", of.into());
        succeeds(&mut t, "web", "data").await;
        assert_eq!(all_names(&t), ["data", "data-old"], "{at} {of}");
        assert_eq!(config(&t, "data-old", "user.incusui.previous_of"), "data");
        assert_eq!(
            config(&t, "data-old", "user.incusui.successor"),
            config(&t, "data", "volatile.uuid")
        );
    }

    // Where the instance's rename fails, it goes to its place again.
    let mut t = with_kept().await;
    let before = t.incus.instances();
    put_at(&t, "web-old", "app-old");
    t.incus.fail_next("GET", "rename:web:", "no room");
    assert_eq!(fails(&mut t, "web", "db").await, "no room");
    assert_eq!(t.incus.instances(), before);

    // Which of two it is, nobody can tell.
    put_at(&t, "web-old", "app-old");
    copy(&t, "app-old", "keep-old");
    let message = refused(&t, "web", "db", StatusCode::CONFLICT).await;
    assert_eq!(
        message,
        "app-old and keep-old are both marked as the kept version of web; delete one first"
    );
}

/// A copy of the kept version, or one that someone renamed to keep it, has its
/// marks too. A rename leaves no name without `-old`, so it isn't the rename's.
#[tokio::test]
async fn a_copy_or_a_renamed_kept_version_is_left_alone() {
    let mut t = with_kept().await;
    put_at(&t, "web-old", "backup");
    let backup = t.incus.instance("backup");
    succeeds(&mut t, "web", "db").await;
    assert_eq!(all_names(&t), ["backup", "db"]);
    assert_eq!(t.incus.instance("backup"), backup);

    // Nor does it get in the way of the one that a cut-short rename left.
    let mut t = with_kept().await;
    put_at(&t, "web-old", "app-old");
    copy(&t, "app-old", "backup");
    let backup = t.incus.instance("backup");
    succeeds(&mut t, "web", "db").await;
    assert_eq!(all_names(&t), ["backup", "db", "db-old"]);
    assert_eq!(t.incus.instance("backup"), backup);
}

/// A copy with a restored snapshot shares the uuid: the version stays with the
/// instance it is of.
#[tokio::test]
async fn a_rename_leaves_the_version_of_one_that_shares_its_uuid() {
    let mut t = with_kept().await;
    copy(&t, "web", "web2");
    succeeds(&mut t, "web2", "db").await;
    assert_eq!(all_names(&t), ["db", "web", "web-old"]);
}

/// One found under another name is held like the rest.
#[tokio::test]
async fn a_kept_version_elsewhere_is_locked_too() {
    let t = with_kept().await;
    put_at(&t, "web-old", "app-old");
    t.incus.hold_next("delete:app-old:");
    let hub = &t.env.hub;
    let url = format!("{}/app-old", instances_url(&t));
    let (status, delete) = hub.delete(&url).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{delete}");
    wait_until(|| t.incus.holds("delete:app-old:")).await;
    let message = refused(&t, "web", "db", StatusCode::CONFLICT).await;
    assert_eq!(message, WRITING);
    let mut t = with_kept().await;
    put_at(&t, "web-old", "app-old");
    t.incus.hold_next("rename:web:");
    let (status, reply) = rename(&t, "web", "db").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("rename:web:")).await;
    let url = format!("{}/app-old", instances_url(&t));
    let (status, body) = t.env.hub.delete(&url).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["message"], RENAMING);
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
}

/// `db-old` becomes `db`: the kept version gets the name it has, so it goes
/// after it.
#[tokio::test]
async fn an_instance_gives_its_name_to_its_kept_version() {
    let mut t = with_db_old().await;
    succeeds(&mut t, "db-old", "db").await;
    assert_eq!(all_names(&t), ["db", "db-old", "web"]);
    assert_eq!(config(&t, "db-old", "user.incusui.previous_of"), "db");
    assert_eq!(config(&t, "db-old", "user.incusui.digest"), NEW);
    assert_eq!(
        t.writes(),
        [
            "POST /1.0/instances/db-old db",
            "POST /1.0/instances/db-old-old db-old",
            "PATCH /1.0/instances/db-old",
        ]
    );

    for (method, part) in [
        ("GET", "rename:db-old:"),
        ("GET", "rename:db-old-old:"),
        ("PATCH", "/1.0/instances/db-old"),
    ] {
        let mut t = with_db_old().await;
        let before = t.incus.instances();
        t.incus.fail_next(method, part, "no room");
        assert_eq!(fails(&mut t, "db-old", "db").await, "no room", "{part}");
        assert_eq!(t.incus.instances(), before, "{part}");
    }

    // Left in between, any rename of it brings the kept version along.
    let mut t = with_db_old().await;
    t.incus.hold_next("rename:db-old-old:");
    let (status, reply) = rename(&t, "db-old", "db").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("rename:db-old-old:")).await;
    t.incus.reboot();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["message"],
        "Operation not found; db-old is db now; the kept version may not have followed; \
         renaming db to another name and back finishes it"
    );
    stop(&t, "db");
    succeeds(&mut t, "db", "data").await;
    succeeds(&mut t, "data", "db").await;
    assert_eq!(all_names(&t), ["db", "db-old", "web"]);
    assert_eq!(config(&t, "db-old", "user.incusui.previous_of"), "db");
}

#[tokio::test]
async fn waits_for_an_operation_that_was_left_running() {
    // Before the first write.
    let mut t = with_kept().await;
    leftover_operation(&t, "web").await;
    let writes = t.writes();
    let (status, reply) = rename(&t, "web", "app").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(t.writes(), writes);
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");

    // And before going back.
    let mut t = with_kept().await;
    t.incus.hold_next("rename:web:");
    let (status, reply) = rename(&t, "web", "app").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("rename:web:")).await;
    leftover_operation(&t, "app-old").await;
    t.incus.edit("web", |web| web["status"] = "Running".into());
    let writes = t.writes();
    t.incus.release_only("rename:web:");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(t.writes(), writes);
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["message"], "Renaming of running instance not allowed");
    assert_eq!(all_names(&t), ["web", "web-old"]);
}

/// Incus cleans up after a crashed container by the name it had.
#[tokio::test]
async fn waits_for_the_cleanup_of_a_crashed_container() {
    let mut t = setup().await;
    let hook_wait = t.env.hub.state.hook_wait;
    t.env.hub.state.hook_wait = Duration::from_secs(60);
    // They come once the request has read what it needs.
    t.incus.set_hook_timing(Some([8, 1, 1]));
    t.incus.crash("web");
    succeeds(&mut t, "web", "app").await;
    assert_eq!(config(&t, "app", "volatile.last_state.power"), "STOPPED");

    // After a power loss none come, and it stays like that.
    let mut t = setup().await;
    t.incus.set_hook_timing(None);
    t.incus.crash("web");
    let began = Instant::now();
    succeeds(&mut t, "web", "app").await;
    assert!(began.elapsed() >= hook_wait);
}

// Copy, `.../{name}/copy`.

const COPYING: &str = "it is being copied; try again when that is done";
/// Longer than a session stays fresh.
const STALE: Duration = Duration::from_secs(3600);

/// `name` is what follows `/instances/`, and may have a query. Snapshots stay
/// behind unless `body` says otherwise: the fixture's one holds its volume and
/// its port.
async fn post_copy(t: &Test, name: &str, mut body: Value) -> (StatusCode, Value) {
    let (name, query) = name.split_once('?').unwrap_or((name, ""));
    let url = format!("{}/{name}/copy?{query}", instances_url(t));
    if body.get("snapshots").is_none() {
        body["snapshots"] = false.into();
    }
    t.env.hub.post(&url, body).await
}

/// The job of an accepted copy, ended.
async fn copied(t: &mut Test, name: &str, body: Value) -> Value {
    let (status, reply) = post_copy(t, name, body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["kind"], "instance.copy");
    assert_eq!(job["target"], name.split('?').next().unwrap());
    job
}

async fn copies(t: &mut Test, name: &str, body: Value) {
    let job = copied(t, name, body).await;
    assert_eq!(job["state"], "success", "{job}");
}

/// The message of a copy that fails.
async fn copy_fails(t: &mut Test, name: &str, body: Value) -> String {
    let job = copied(t, name, body).await;
    assert_eq!(job["state"], "failure", "{job}");
    job["message"].as_str().unwrap().to_owned()
}

/// Nothing changes while the request is refused; gives the error.
async fn copy_refused(t: &Test, name: &str, body: Value, status: StatusCode) -> Value {
    let before = t.incus.instances();
    let writes = t.writes();
    let (got, reply) = post_copy(t, name, body.clone()).await;
    assert_eq!(got, status, "{name} {body}: {reply}");
    assert_eq!(t.incus.instances(), before);
    assert_eq!(t.writes(), writes);
    reply["error"].clone()
}

fn set_device(t: &Test, instance: &str, device: &str, props: Value) {
    t.incus.edit(instance, |i| i["devices"][device] = props);
}

fn keys(map: &Value) -> Vec<&str> {
    let map = map.as_object().unwrap();
    map.keys().map(String::as_str).collect()
}

fn marks(t: &Test, name: &str) -> Vec<String> {
    let instance = t.incus.instance(name);
    let keys = keys(&instance["config"]).into_iter();
    let marks = keys.filter(|key| key.starts_with("user.incusui."));
    marks.map(str::to_owned).collect()
}

/// The body of the create that the hub sent.
fn request(t: &Test) -> (String, Value) {
    let calls = t.env.fake.calls();
    let mut sent = calls.iter().rev();
    let call = sent.find(|c| c.method == "POST" && c.path.starts_with("/1.0/instances"));
    let call = call.unwrap();
    (call.path.clone(), call.body.clone())
}

#[tokio::test]
async fn the_request() {
    let mut t = setup().await;
    copies(&mut t, "web", json!({"to": "app"})).await;
    // Incus can't leave a device out, but the request's of a name wins.
    let body = json!({
        "name": "app", "description": "my site",
        "source": {"type": "copy", "source": "web", "project": "default", "instance_only": true},
        "config": {"boot.autostart": "false"},
        "devices": {"port-tcp-8080": {"type": "none"}, "vol-0": {"type": "none"}},
    });
    assert_eq!(request(&t), ("/1.0/instances".to_owned(), body));
    // It is written once more, and not started.
    assert_eq!(
        t.writes(),
        ["POST /1.0/instances app", "PUT /1.0/instances/app update"]
    );
    assert_eq!(t.incus.instance("app")["devices"], json!({}));
    assert_eq!(t.incus.instance("app")["snapshots"], json!([]));

    t.incus.add_project("media", false);
    let keep = json!(["port-tcp-8080", "vol-0"]);
    let body = json!({"to": "app", "project": "media", "snapshots": true, "keep": keep});
    copies(&mut t, "web", body).await;
    let (path, sent) = request(&t);
    assert_eq!(path, "/1.0/instances?project=media");
    assert_eq!(
        sent["source"],
        json!({"type": "copy", "source": "web", "project": "default", "instance_only": false})
    );
    assert_eq!(sent.get("devices"), None);
    assert_eq!(t.incus.instance("media_app")["snapshots"], json!(["snap0"]));
    assert_eq!(
        t.writes().last().unwrap(),
        "PUT /1.0/instances/app?project=media update"
    );
}

#[tokio::test]
async fn then_it_is_cleaned() {
    let mut t = setup().await;
    let disk = |source: &str, path: &str| json!({"type": "disk", "source": source, "path": path});
    set_device(&t, "web", "host", disk("/srv", "/srv"));
    set_device(&t, "web", "tmp", disk("tmpfs:", "/tmp"));
    set_device(
        &t,
        "web",
        "agent",
        json!({"type": "disk", "source": "agent:config"}),
    );
    let nic = json!({
        "type": "nic", "name": "eth0", "network": "incusbr0", "hwaddr": "00:16:3e:11:22:33",
        "host_name": "veth-web", "ipv4.address": "192.0.2.10", "ipv6.address": "2001:db8::10",
        "ipv4.routes": "198.51.100.0/24", "ipv6.routes": "2001:db8:1::/64",
        "ipv4.routes.external": "203.0.113.0/24", "ipv6.routes.external": "2001:db8:2::/64",
        "ipv4.address.external": "203.0.113.10", "ipv6.address.external": "2001:db8:3::10",
    });
    set_device(&t, "web", "eth0", nic);
    // A gateway goes with its CIDR address: alone it keeps the copy from starting.
    let routed = json!({
        "type": "nic", "nictype": "ipvlan", "parent": "eth9",
        "ipv4.address": "192.0.2.20/24", "ipv4.gateway": "192.0.2.1",
        "ipv6.address": "2001:db8::20/64", "ipv6.gateway": "none",
    });
    set_device(&t, "web", "eth2", routed);
    let routed =
        json!({"type": "nic", "nictype": "ipvlan", "parent": "eth9", "ipv6.gateway": "none"});
    let auto = json!({
        "type": "nic", "nictype": "ipvlan", "parent": "eth9",
        "ipv4.address": "192.0.2.30", "ipv4.gateway": "auto",
    });
    set_device(&t, "web", "eth3", auto);
    let auto =
        json!({"type": "nic", "nictype": "ipvlan", "parent": "eth9", "ipv4.gateway": "auto"});
    // Not an address: it keeps the card without one.
    let dark = json!({
        "type": "nic", "network": "incusbr0", "ipv4.address": "none", "ipv6.address": "none",
    });
    set_device(&t, "web", "eth1", dark.clone());
    let web = t.incus.instance("web");

    copies(&mut t, "web", json!({"to": "app", "keep": ["vol-0"]})).await;

    assert_eq!(t.incus.instance("web"), web);
    // Nothing of it is ever the source's, also should the job stop here.
    let card = json!({"type": "nic", "name": "eth0", "network": "incusbr0"});
    let none = json!({"type": "none"});
    assert_eq!(
        request(&t).1["devices"],
        json!({
            "eth0": card, "eth1": dark, "eth2": routed, "eth3": auto,
            "host": none, "port-tcp-8080": none,
        })
    );
    let app = t.incus.instance("app");
    assert_eq!(app["status"], "Stopped");
    assert_eq!(marks(&t, "app"), [""; 0]);
    assert_eq!(
        keys(&app["devices"]),
        ["agent", "eth0", "eth1", "eth2", "eth3", "tmp", "vol-0"]
    );
    assert_eq!(app["devices"]["eth2"], routed);
    assert_eq!(app["devices"]["eth3"], auto);
    assert_eq!(app["devices"]["eth1"], dark);
    assert_eq!(app["devices"]["vol-0"], web["devices"]["vol-0"]);
    assert_eq!(app["devices"]["eth0"], card);
    assert_eq!(app["config"]["boot.autostart"], "true");
    for key in ["environment.TOKEN", "image.description", "oci.entrypoint"] {
        assert_eq!(app["config"][key], web["config"][key], "{key}");
    }
    // Its own, not the source's.
    assert_eq!(app["config"].get("volatile.eth0.hwaddr"), None);
    assert_eq!(app["config"].get("volatile.last_state.power"), None);
    assert_ne!(
        app["config"]["volatile.uuid"],
        web["config"]["volatile.uuid"]
    );
    assert_eq!(app["profiles"], web["profiles"]);

    // One that the source doesn't set, the copy doesn't either.
    t.incus.edit("web", |web| {
        web["config"]
            .as_object_mut()
            .unwrap()
            .remove("boot.autostart");
    });
    copies(&mut t, "web", json!({"to": "other"})).await;
    assert_eq!(
        t.incus.instance("other")["config"].get("boot.autostart"),
        None
    );
}

#[tokio::test]
async fn a_failed_clean_up_deletes_the_copy() {
    // The operation fails, and Incus refuses the write at once.
    for (method, part, text, said) in [
        ("GET", "update:app:", "no room", "no room"),
        ("PUT", "/1.0/instances/app", "bad \"hush\"", "bad \"***\""),
    ] {
        let mut t = setup().await;
        let before = t.incus.instances();
        t.incus.fail_next(method, part, text);
        let message = copy_fails(&mut t, "web", json!({"to": "app"})).await;
        assert_eq!(message, format!("{said}; the copy was deleted"));
        assert_eq!(t.incus.instances(), before);
        assert_eq!(t.writes().last().unwrap(), "DELETE /1.0/instances/app");
    }

    // A copy has the protection of its source.
    let mut t = setup().await;
    set_config(&t, "web", "security.protection.delete", "true".into());
    let before = t.incus.instances();
    t.incus.fail_next("GET", "update:app:", "no room");
    let message = copy_fails(&mut t, "web", json!({"to": "app"})).await;
    assert_eq!(message, "no room; the copy was deleted");
    assert_eq!(t.incus.instances(), before);

    let mut t = setup().await;
    t.incus.fail_next("GET", "update:app:", "no room");
    t.incus.fail_next("GET", "delete:app:", "it is busy");
    let message = copy_fails(&mut t, "web", json!({"to": "app"})).await;
    assert_eq!(
        message,
        "no room; deleting the copy failed: it is busy; app is not cleaned up: delete it"
    );
}

/// The answer to the write of the clean up is lost: the host says whether it
/// was made.
#[tokio::test]
async fn a_clean_up_whose_end_is_lost() {
    // Made all the same.
    for (method, part) in [("PUT", "/1.0/instances/app"), ("GET", "update:app:")] {
        let mut t = setup().await;
        t.incus.drop_link_after(method, part);
        copies(&mut t, "web", json!({"to": "app"})).await;
        assert_eq!(marks(&t, "app"), [""; 0], "{part}");
    }

    // Incus restarted before it was made.
    let mut t = setup().await;
    t.incus.hold_next("update:app:");
    let (status, reply) = post_copy(&t, "web", json!({"to": "app"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("update:app:")).await;
    t.incus.reboot();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["message"], "Operation not found; the copy was deleted");
    assert_eq!(all_names(&t), ["web"]);

    // Someone else's instance has the name by then: it stays.
    let mut t = setup().await;
    t.incus.hold_next("update:app:");
    let (status, reply) = post_copy(&t, "web", json!({"to": "app"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("update:app:")).await;
    t.incus.add_oci("app", NEW);
    stop(&t, "app");
    // So that the reboot doesn't start it.
    set_config(&t, "app", "boot.autostart", "false".into());
    let theirs = t.incus.instance("app");
    t.incus.reboot();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["message"],
        "Operation not found; app is another instance by now, and was left as it is"
    );
    assert_eq!(t.incus.instance("app")["config"], theirs["config"]);
    assert_eq!(t.incus.instance("app")["devices"], theirs["devices"]);
}

/// Only what Incus made for the job is deleted, and only its end shows that.
#[tokio::test]
async fn a_failed_copy_deletes_nothing() {
    let writes_of = |t: &Test| t.writes();
    let only_the_create = ["POST /1.0/instances app"];

    let mut t = setup().await;
    t.incus.fail_next("GET", "copy:app:", "no space");
    assert_eq!(
        copy_fails(&mut t, "web", json!({"to": "app"})).await,
        "no space"
    );
    assert_eq!(all_names(&t), ["web"]);
    assert_eq!(writes_of(&t), only_the_create);

    // Made, and then failed.
    let mut t = setup().await;
    t.incus.fail_after("copy:app:", "no space");
    assert_eq!(
        copy_fails(&mut t, "web", json!({"to": "app"})).await,
        "no space; there is an instance app: it was not cleaned up, so if it is this copy, \
         delete it"
    );
    // Not cleaned up, it still has nothing of the source's.
    let none = json!({"type": "none"});
    assert_eq!(
        t.incus.instance("app")["devices"],
        json!({"port-tcp-8080": none, "vol-0": none})
    );
    assert_eq!(writes_of(&t), only_the_create);

    // Someone else's instance took the name while Incus worked.
    let mut t = setup().await;
    t.incus.hold_next("copy:app:");
    let (status, reply) = post_copy(&t, "web", json!({"to": "app"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("copy:app:")).await;
    t.incus.add_oci("app", NEW);
    let theirs = t.incus.instance("app");
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    let message = job["message"].as_str().unwrap();
    assert!(
        message.starts_with("Instance \"app\" already exists; "),
        "{message}"
    );
    assert_eq!(t.incus.instance("app"), theirs);
    assert_eq!(writes_of(&t), only_the_create);

    // The answer to the create is lost, so nothing says which operation it is.
    let mut t = setup().await;
    t.incus.drop_link_after("POST", "/1.0/instances");
    let message = copy_fails(&mut t, "web", json!({"to": "app"})).await;
    let said = "; there is an instance app now that may be this copy: it was not cleaned up; \
                delete it and copy again";
    assert!(message.ends_with(said), "{message}");
    assert_eq!(writes_of(&t), only_the_create);

    // Incus restarted, and forgot the operation.
    let mut t = setup().await;
    t.incus.hold_next("copy:app:");
    let (status, reply) = post_copy(&t, "web", json!({"to": "app"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("copy:app:")).await;
    t.incus.reboot();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["message"],
        "Operation not found; app may have been made: if it is there, it was not cleaned up; \
         delete it"
    );
    assert_eq!(writes_of(&t), only_the_create);
}

#[tokio::test]
async fn a_lost_link_while_copying_is_waited_out() {
    let mut t = setup().await;
    t.incus.drop_link_after("GET", "copy:app:");
    copies(&mut t, "web", json!({"to": "app"})).await;
    assert_eq!(marks(&t, "app"), [""; 0]);
}

#[tokio::test]
async fn a_copy_with_a_host_path_kept_needs_a_fresh_code() {
    async fn asks(t: &Test, name: &str, body: Value) {
        let error = copy_refused(t, name, body, StatusCode::FORBIDDEN).await;
        assert_eq!(error["code"], "reauth_required", "{error}");
    }
    let disk = json!({"type": "disk", "source": "/srv", "path": "/srv"});

    let mut t = setup().await;
    set_device(&t, "web", "host", disk.clone());
    t.env.hub.clock.advance(STALE);
    asks(&t, "web", json!({"to": "app", "keep": ["host"]})).await;
    // Left out, it isn't in the copy.
    copies(&mut t, "web", json!({"to": "app", "keep": ["vol-0"]})).await;

    // A proxy that listens inside reaches ports that only the host sees.
    let proxy = json!({
        "type": "proxy", "bind": "instance",
        "listen": "tcp:127.0.0.1:80", "connect": "tcp:127.0.0.1:80",
    });
    set_device(&t, "web", "in", proxy);
    asks(&t, "web", json!({"to": "other", "keep": ["in"]})).await;

    // What isn't shared comes along whatever is kept.
    let t = setup().await;
    set_config(&t, "web", "security.privileged", "true".into());
    t.env.hub.clock.advance(STALE);
    asks(&t, "web", json!({"to": "app"})).await;

    // What hands over hardware of the host is left out, unless it is kept.
    let mut t = setup().await;
    set_device(&t, "web", "gpu", json!({"type": "gpu"}));
    let card = json!({"type": "nic", "nictype": "physical", "parent": "eth1"});
    set_device(&t, "web", "lan", card);
    t.env.hub.clock.advance(STALE);
    asks(&t, "web", json!({"to": "app", "keep": ["gpu"]})).await;
    asks(&t, "web", json!({"to": "app", "keep": ["lan"]})).await;
    copies(&mut t, "web", json!({"to": "app"})).await;
    assert_eq!(t.incus.instance("app")["devices"], json!({}));

    // A card of the host, by the type of its network alone.
    let t = setup().await;
    set_device(
        &t,
        "web",
        "eth1",
        json!({"type": "nic", "network": "uplink"}),
    );
    t.incus.set_network("default", "uplink", "physical");
    t.env.hub.clock.advance(STALE);
    asks(&t, "web", json!({"to": "app", "keep": ["eth1"]})).await;

    // With a fresh code it is kept.
    let mut t = setup().await;
    set_device(&t, "web", "host", disk.clone());
    copies(&mut t, "web", json!({"to": "app", "keep": ["host"]})).await;
    assert_eq!(t.incus.instance("app")["devices"]["host"], disk);
}

/// The profiles that apply to the copy are those of its project.
#[tokio::test]
async fn the_profiles_of_the_copys_project_decide_the_code() {
    let disk = json!({"type": "disk", "source": "/srv", "path": "/srv"});
    let mut t = setup().await;
    t.incus.add_project("media", true);
    t.incus.add_to_profile("media", "host", disk.clone());
    t.env.hub.clock.advance(STALE);
    let body = json!({"to": "app", "project": "media"});
    let error = copy_refused(&t, "web", body, StatusCode::FORBIDDEN).await;
    assert_eq!(error["code"], "reauth_required", "{error}");
    copies(&mut t, "web", json!({"to": "app"})).await;

    let mut t = setup().await;
    t.incus.add_project("media", true);
    t.incus.add_to_profile("default", "host", disk);
    t.env.hub.clock.advance(STALE);
    let error = copy_refused(&t, "web", json!({"to": "app"}), StatusCode::FORBIDDEN).await;
    assert_eq!(error["code"], "reauth_required", "{error}");
    copies(&mut t, "web", json!({"to": "app", "project": "media"})).await;
}

/// A card on a managed physical network is one of the host's, and has no
/// `nictype` to say so.
#[tokio::test]
async fn a_card_on_a_physical_network_is_left_out() {
    let none = json!({"type": "none"});
    let card = json!({"type": "nic", "network": "uplink"});
    let mut t = setup().await;
    set_device(&t, "web", "lan", card.clone());
    t.incus.set_network("default", "uplink", "physical");
    t.incus.take_snapshot("web", "snap1");

    // A snapshot holds it too.
    let keep = json!(["port-tcp-8080", "vol-0"]);
    let body = json!({"to": "app", "snapshots": true, "keep": keep});
    let error = copy_refused(&t, "web", body, StatusCode::BAD_REQUEST).await;
    assert_eq!(
        error["message"],
        "snapshots have lan, which the copy goes without: keep them, or copy without snapshots"
    );

    t.env.hub.clock.advance(STALE);
    // Left out, so it needs no code.
    copies(&mut t, "web", json!({"to": "app"})).await;
    assert_eq!(request(&t).1["devices"]["lan"], none);
    assert_eq!(t.incus.instance("app")["devices"], json!({}));

    // It can be kept, and then comes along.
    let mut t = setup().await;
    set_device(&t, "web", "lan", card.clone());
    t.incus.set_network("default", "uplink", "physical");
    let keep = json!(["lan", "port-tcp-8080", "vol-0"]);
    let body = json!({"to": "app", "snapshots": true, "keep": keep});
    copies(&mut t, "web", body).await;
    assert_eq!(t.incus.instance("app")["devices"]["lan"], card);

    // Physical in the copy's project or in the source's is enough, also where the
    // other one sees no network of the name.
    for (physical, other, kind) in [
        ("media", "default", "bridge"),
        ("default", "media", "bridge"),
        ("default", "media", ""),
    ] {
        let mut t = setup().await;
        t.incus.add_project("media", true);
        set_device(&t, "web", "lan", card.clone());
        t.incus.set_network(physical, "uplink", "physical");
        t.incus.set_network(other, "uplink", kind);
        copies(&mut t, "web", json!({"to": "app", "project": "media"})).await;
        assert_eq!(
            t.incus.instance("media_app")["devices"],
            json!({}),
            "{physical} {kind}"
        );
    }
}

/// Where the profiles of the copy's project have a device of the name, a `none`
/// stays: without it, theirs would show on a copy whose source never used it.
#[tokio::test]
async fn a_mask_stays_over_a_device_of_the_profiles() {
    let none = json!({"type": "none"});
    let mut t = setup().await;
    let disk = json!({"type": "disk", "source": "/srv", "path": "/srv"});
    set_device(&t, "web", "host", disk.clone());
    // One that masks on the source stays as it is.
    set_device(&t, "web", "eth0", none.clone());
    t.incus.add_project("media", true);
    t.incus.add_to_profile("media", "host", disk);
    t.env.hub.clock.advance(STALE);

    // The profile's host path isn't in the copy, so it needs no code.
    copies(&mut t, "web", json!({"to": "app", "project": "media"})).await;

    assert_eq!(
        t.incus.instance("media_app")["devices"],
        json!({"eth0": none, "host": none})
    );
}

/// A snapshot keeps its devices, and Incus can't change them: restoring one on
/// the copy would bring back what was left out.
#[tokio::test]
async fn snapshots_that_hold_what_is_left_out() {
    let mut t = setup().await;
    let error = |message: &str| json!({"code": "bad_request", "message": message});
    for (keep, named) in [
        (json!([]), "port-tcp-8080, vol-0"),
        (json!(["vol-0"]), "port-tcp-8080"),
    ] {
        let body = json!({"to": "app", "snapshots": true, "keep": keep});
        let got = copy_refused(&t, "web", body, StatusCode::BAD_REQUEST).await;
        let message = format!(
            "snapshots have {named}, which the copy goes without: keep them, or copy without \
             snapshots"
        );
        assert_eq!(got, error(&message));
    }
    let keep = json!(["port-tcp-8080", "vol-0"]);
    let body = json!({"to": "app", "snapshots": true, "keep": keep});
    copies(&mut t, "web", body.clone()).await;

    // One that the instance doesn't have any more can't be kept.
    let disk = json!({"type": "disk", "source": "/srv", "path": "/srv"});
    set_device(&t, "web", "old", disk);
    t.incus.take_snapshot("web", "snap1");
    t.incus.edit("web", |web| {
        web["devices"].as_object_mut().unwrap().remove("old");
    });
    let mut body = body;
    body["to"] = "other".into();
    let got = copy_refused(&t, "web", body, StatusCode::BAD_REQUEST).await;
    let message = "snapshots have old, which the copy goes without: copy without snapshots";
    assert_eq!(got, error(message));
    copies(&mut t, "web", json!({"to": "other"})).await;
}

/// Projects that don't share their volumes have others under the same names.
#[tokio::test]
async fn a_kept_volume_needs_the_same_volumes() {
    let mut t = setup().await;
    let disk = json!({"type": "disk", "source": "/srv", "path": "/srv"});
    set_device(&t, "web", "host", disk);
    // Their own volumes, and those of `default`.
    t.incus.add_project("media", true);
    t.incus.add_project("shared", false);

    let body = json!({"to": "app", "project": "media", "keep": ["vol-0"]});
    let error = copy_refused(&t, "web", body, StatusCode::BAD_REQUEST).await;
    assert_eq!(
        error["message"],
        "keep: vol-0 can't go along: default and media don't share their volumes, so in media \
         it would be another one"
    );
    // A host path is the same everywhere.
    let body = json!({"to": "app", "project": "media", "keep": ["host"]});
    copies(&mut t, "web", body).await;
    let body = json!({"to": "app", "project": "shared", "keep": ["vol-0"]});
    copies(&mut t, "web", body).await;
    // Out of a project with its own volumes, and within it.
    let own = json!({"type": "disk", "pool": "default", "source": "media-data", "path": "/m"});
    set_device(&t, "media_app", "data", own);
    let body = json!({"to": "back", "project": "default", "keep": ["data"]});
    let error = copy_refused(&t, "app?project=media", body, StatusCode::BAD_REQUEST).await;
    assert_eq!(
        error["message"],
        "keep: data can't go along: media and default don't share their volumes, so in default \
         it would be another one"
    );
    let body = json!({"to": "more", "keep": ["data", "host"]});
    copies(&mut t, "app?project=media", body).await;
}

/// A volume that is part of its instance can't be left out of a copy, nor kept.
#[tokio::test]
async fn a_dependent_volume_is_refused() {
    let t = setup().await;
    let disk = json!({
        "type": "disk", "pool": "default", "source": "web-scratch", "path": "/scratch",
        "dependent": "true",
    });
    set_device(&t, "web", "scratch", disk);
    for keep in [json!([]), json!(["scratch"])] {
        let body = json!({"to": "app", "keep": keep});
        let error = copy_refused(&t, "web", body, StatusCode::BAD_REQUEST).await;
        assert_eq!(
            error["message"],
            "web has volumes that are part of it (scratch), which HaruIncus can't copy"
        );
    }
}

#[tokio::test]
async fn taken_name() {
    let mut t = setup().await;
    t.incus.add_oci("app", OLD);
    for to in ["app", "web"] {
        let error = copy_refused(&t, "web", json!({ "to": to }), StatusCode::CONFLICT).await;
        assert_eq!(
            error["message"],
            format!("there is already an instance named {to}")
        );
    }
    // Each project has its own names.
    t.incus.add_project("media", false);
    t.incus.add_oci("media_db", OLD);
    let body = json!({"to": "db", "project": "media"});
    copy_refused(&t, "web", body, StatusCode::CONFLICT).await;
    copies(&mut t, "web", json!({"to": "web", "project": "media"})).await;
    copies(&mut t, "web?project=media", json!({"to": "data"})).await;
    let (_, sent) = request(&t);
    assert_eq!(sent["source"]["project"], "media");
    // The copy went to its source's project.
    assert_eq!(
        all_names(&t),
        ["app", "media_data", "media_db", "media_web", "web"]
    );
}

#[tokio::test]
async fn a_kept_version_can_be_copied() {
    let mut t = with_kept().await;
    for (key, value) in [
        ("limits.memory", "1"),
        ("limits.cpu", "1"),
        (
            "user.incusui.limits",
            r#"{"limits.memory":"512MiB","limits.cpu":""}"#,
        ),
    ] {
        set_config(&t, "web-old", key, value.into());
    }
    let old = t.incus.instance("web-old");

    copies(&mut t, "web-old", json!({"to": "app"})).await;

    assert_eq!(t.incus.instance("web-old"), old);
    assert_eq!(marks(&t, "app"), [""; 0]);
    let config = &t.incus.instance("app")["config"];
    // What it had before it was put aside.
    assert_eq!(config["boot.autostart"], "true");
    assert_eq!(config["limits.memory"], "512MiB");
    assert_eq!(config.get("limits.cpu"), None);

    // One that set none of its own gets none.
    t.incus.edit("web-old", |old| {
        let config = old["config"].as_object_mut().unwrap();
        config.remove("user.incusui.autostart");
    });
    copies(&mut t, "web-old", json!({"to": "other"})).await;
    assert_eq!(
        t.incus.instance("other")["config"].get("boot.autostart"),
        None
    );

    // A name whose `-old` is the source.
    let mut t = setup().await;
    t.incus.add_oci("db-old", OLD);
    copies(&mut t, "db-old", json!({"to": "db"})).await;
    assert_eq!(all_names(&t), ["db", "db-old", "web"]);
}

#[tokio::test]
async fn the_pool_of_its_root_disk() {
    let mut t = setup().await;
    copies(&mut t, "web", json!({"to": "app", "pool": "fast"})).await;
    let root = json!({"type": "disk", "path": "/", "pool": "fast"});
    assert_eq!(request(&t).1["devices"]["root"], root);
    assert_eq!(t.incus.instance("app")["devices"], json!({"root": root}));

    // Its own root disk, with the rest of it.
    let own = json!({"type": "disk", "path": "/", "pool": "default", "size": "5GiB"});
    set_device(&t, "web", "zdisk", own);
    copies(&mut t, "web", json!({"to": "other", "pool": "fast"})).await;
    let root = json!({"type": "disk", "path": "/", "pool": "fast", "size": "5GiB"});
    assert_eq!(request(&t).1["devices"]["zdisk"], root);
    assert_eq!(t.incus.instance("other")["devices"], json!({"zdisk": root}));
}

#[tokio::test]
async fn a_copy_refused_before_anything_is_made() {
    let t = setup().await;
    for to in ["", "1app", "app-", "a_b", "a/b", &"a".repeat(60)] {
        let error = copy_refused(&t, "web", json!({ "to": to }), StatusCode::BAD_REQUEST).await;
        let message = error["message"].as_str().unwrap();
        assert!(message.starts_with("to: "), "{to}: {message}");
    }
    let body = json!({"to": "app", "project": "a/b"});
    copy_refused(&t, "web", body, StatusCode::BAD_REQUEST).await;
    copy_refused(
        &t,
        "web?project=a/b",
        json!({"to": "app"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let body = json!({"to": "app", "project": "none"});
    copy_refused(&t, "web", body, StatusCode::NOT_FOUND).await;
    copy_refused(&t, "nothing", json!({"to": "app"}), StatusCode::NOT_FOUND).await;
    // A name that no own shared device has.
    for keep in ["eth0", "none"] {
        let body = json!({"to": "app", "keep": [keep]});
        let error = copy_refused(&t, "web", body, StatusCode::BAD_REQUEST).await;
        assert_eq!(
            error["message"],
            format!("keep: web has no device of its own that can be left out named {keep}")
        );
    }
    // The project lacks a profile of the source.
    t.incus
        .edit("web", |web| web["profiles"] = json!(["default", "lan"]));
    copy_refused(&t, "web", json!({"to": "app"}), StatusCode::NOT_FOUND).await;
    let (status, _) = t
        .env
        .hub
        .post(
            "/api/v1/hosts/none/instances/web/copy",
            json!({"to": "app", "snapshots": true}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Nothing is left locked.
    let mut t = t;
    t.incus
        .edit("web", |web| web["profiles"] = json!(["default"]));
    copies(&mut t, "web", json!({"to": "app"})).await;
}

/// The new name and those of its versions are the copy's until it is cleaned
/// up. The source is only written to.
#[tokio::test]
async fn nothing_touches_the_copy_until_it_is_cleaned() {
    let mut t = setup().await;
    // Made, and not yet cleaned up.
    t.incus.hold_next("update:app:");
    let (status, reply) = post_copy(&t, "web", json!({"to": "app"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("update:app:")).await;

    let writes = t.writes();
    let url = instances_url(&t);
    for name in ["app", "app-old", "app-new"] {
        let create = json!({
            "kind": "oci", "name": name, "registry": "docker.io", "image": "nginx",
            "tag": "alpine", "env": [], "ports": [], "volumes": [],
        });
        for (method, path, body) in [
            (
                Method::POST,
                format!("/{name}/actions"),
                Some(json!({"action": "start"})),
            ),
            (Method::DELETE, format!("/{name}"), None),
            (Method::POST, format!("/{name}/snapshots"), Some(json!({}))),
            (Method::POST, format!("/{name}/oci/update"), None),
            (Method::POST, format!("/{name}/oci/rollback"), None),
            (
                Method::POST,
                format!("/{name}/rename"),
                Some(json!({"to": "other"})),
            ),
            (
                Method::POST,
                "/web/copy".to_owned(),
                Some(json!({"to": name, "snapshots": true})),
            ),
            (Method::POST, String::new(), Some(create)),
        ] {
            let hub = &t.env.hub;
            let (status, reply) = hub
                .request(
                    method.clone(),
                    &format!("{url}{path}"),
                    Some(&hub.session),
                    &[],
                    body,
                )
                .await;
            assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {reply}");
            assert_eq!(reply["error"]["message"], COPYING, "{method} {path}");
        }
    }
    // Neither renamed nor, while the copy is made, updated to the end.
    let message = refused(&t, "web", "data", StatusCode::CONFLICT).await;
    assert_eq!(message, WRITING);
    assert_eq!(t.writes(), writes);
    let (status, stop) = t.env.action("web", json!({"action": "stop"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{stop}");

    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    // And freed by the end.
    succeeds(&mut t, "app", "data").await;
}

// Move to another pool, `.../{name}/pool`.

/// `name` is what follows `/instances/`, and may have a query.
async fn post_pool(t: &Test, name: &str, pool: &str) -> (StatusCode, Value) {
    let (name, query) = name.split_once('?').unwrap_or((name, ""));
    let url = format!("{}/{name}/pool?{query}", instances_url(t));
    t.env.hub.post(&url, json!({ "pool": pool })).await
}

/// The job of an accepted move to a pool, ended.
async fn pooled(t: &mut Test, name: &str, pool: &str) -> Value {
    let (status, reply) = post_pool(t, name, pool).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["kind"], "instance.pool");
    assert_eq!(job["action"], pool);
    assert_eq!(job["target"], name.split('?').next().unwrap());
    job
}

async fn moves(t: &mut Test, name: &str, pool: &str) {
    let job = pooled(t, name, pool).await;
    assert_eq!(job["state"], "success", "{job}");
}

/// The message of a move to a pool that fails.
async fn move_fails(t: &mut Test, name: &str, pool: &str) -> String {
    let job = pooled(t, name, pool).await;
    assert_eq!(job["state"], "failure", "{job}");
    job["message"].as_str().unwrap().to_owned()
}

/// Nothing changes while the request is refused; gives the message.
async fn move_refused(t: &Test, name: &str, pool: &str, status: StatusCode) -> String {
    let before = t.incus.instances();
    let writes = t.writes();
    let (got, reply) = post_pool(t, name, pool).await;
    assert_eq!(got, status, "{name} -> {pool}: {reply}");
    assert_eq!(t.incus.instances(), before);
    assert_eq!(t.writes(), writes);
    reply["error"]["message"].as_str().unwrap().to_owned()
}

/// The pool of the root disk: its own, else the profile's.
fn pool_of(t: &Test, name: &str) -> String {
    let instance = t.incus.instance(name);
    assert!(!instance.is_null(), "no {name}");
    let pool = instance["devices"]["root"]["pool"].as_str();
    pool.unwrap_or("default").to_owned()
}

/// The pools of `web` and `web-old`.
fn pools(t: &Test) -> [String; 2] {
    [pool_of(t, "web"), pool_of(t, "web-old")]
}

/// `web`, stopped, with its kept version, on a host with the pools `default`
/// and `fast`.
async fn two_pools() -> Test {
    let t = with_kept().await;
    t.incus.add_pool("fast");
    t
}

/// The writes of a move to a pool, as [`Test::writes`] gives them.
fn moved(names: &[&str]) -> Vec<String> {
    let write = |name: &&str| format!("POST /1.0/instances/{name} {name}");
    names.iter().map(write).collect()
}

/// The name Incus would give the copy while it moves `name`.
fn temp_of(t: &Test, name: &str) -> String {
    temporary_name(config(t, name, "volatile.uuid").as_str().unwrap())
}

/// `config` without what a move by Incus changes.
fn unchanged(t: &Test, name: &str) -> Value {
    let mut config = t.incus.instance(name)["config"].clone();
    let config_map = config.as_object_mut().unwrap();
    config_map.remove("volatile.apply_template");
    config
}

#[tokio::test]
async fn moves_it_and_its_kept_version() {
    let mut t = two_pools().await;
    let before = [unchanged(&t, "web"), unchanged(&t, "web-old")];
    let snapshots = t.incus.instance("web")["snapshots"].clone();

    moves(&mut t, "web", "fast").await;

    assert_eq!(all_names(&t), ["web", "web-old"]);
    assert_eq!(pools(&t), ["fast", "fast"]);
    assert_eq!([unchanged(&t, "web"), unchanged(&t, "web-old")], before);
    assert_eq!(t.incus.instance("web")["snapshots"], snapshots);
    assert_eq!(t.writes(), moved(&["web-old", "web"]));
    let calls = t.env.fake.calls();
    let body = &calls.iter().rfind(|c| c.method == "POST").unwrap().body;
    assert_eq!(
        *body,
        json!({"name": "web", "migration": true, "pool": "fast"})
    );

    // And back, with the own root disk that the first move gave each.
    moves(&mut t, "web", "default").await;
    assert_eq!(pools(&t), ["default", "default"]);

    // One without a kept version.
    let mut t = setup().await;
    t.incus.add_pool("fast");
    stop(&t, "web");
    moves(&mut t, "web", "fast").await;
    assert_eq!(all_names(&t), ["web"]);
    assert_eq!(t.writes(), moved(&["web"]));
}

/// The uuid stays, so the kept version is still its container's.
#[tokio::test]
async fn rollback_works_after_a_move() {
    let mut t = setup().await;
    t.incus.add_pool("fast");
    t.updated().await;
    let id = t.env.action("web", json!({"action": "stop"})).await.1;
    t.finished(id["job_id"].as_str().unwrap()).await;

    moves(&mut t, "web", "fast").await;
    assert_eq!(pools(&t), ["fast", "fast"]);
    let id = t.start("web", "rollback").await;
    let job = t.finished(&id).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(config(&t, "web", "user.incusui.digest"), OLD);
    assert_eq!(pools(&t), ["fast", "fast"]);
}

#[tokio::test]
async fn back_on_failure() {
    // The kept version doesn't go: nothing else is tried.
    let mut t = two_pools().await;
    let before = t.incus.instances();
    t.incus.fail_next("GET", "pool:web-old:", "no room");
    assert_eq!(move_fails(&mut t, "web", "fast").await, "no room");
    assert_eq!(t.incus.instances(), before);
    assert_eq!(t.writes(), moved(&["web-old"]));

    // The instance doesn't: the kept version goes back.
    let mut t = two_pools().await;
    t.incus.fail_next("GET", "pool:web:", "no room");
    assert_eq!(move_fails(&mut t, "web", "fast").await, "no room");
    assert_eq!(pools(&t), ["default", "default"]);
    assert_eq!(t.writes(), moved(&["web-old", "web", "web-old"]));

    // Without a kept version there is nothing to put back.
    let mut t = setup().await;
    t.incus.add_pool("fast");
    stop(&t, "web");
    let before = t.incus.instances();
    t.incus.fail_next("GET", "pool:web:", "bad value \"hush\"");
    assert_eq!(move_fails(&mut t, "web", "fast").await, "bad value \"***\"");
    assert_eq!(t.incus.instances(), before);
}

/// Where going back fails too, asking again moves what is left.
#[tokio::test]
async fn asking_again_finishes_a_move_that_could_not_go_back() {
    let mut t = two_pools().await;
    t.incus.hold_next("pool:web:");
    let (status, reply) = post_pool(&t, "web", "fast").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("pool:web:")).await;
    // Someone starts it meanwhile, so that its move fails.
    t.incus.edit("web", |web| web["status"] = "Running".into());
    t.incus.fail_next("GET", "pool:web-old:", "no room");
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["message"],
        "Live storage pool changes aren't supported for containers; going back failed: \
         no room; the kept version is on fast now; moving web to fast again finishes it"
    );
    assert_eq!(pools(&t), ["default", "fast"]);

    stop(&t, "web");
    let writes = t.writes().len();
    moves(&mut t, "web", "fast").await;
    assert_eq!(pools(&t), ["fast", "fast"]);
    assert_eq!(t.writes()[writes..], moved(&["web"]));
}

/// Incus forgets its operations when it restarts: then nothing says whether the
/// move is still to come, so nothing is moved back.
#[tokio::test]
async fn an_unknown_end_of_a_move_moves_nothing_back() {
    for (held, said, left) in [
        (
            "pool:web-old:",
            "Operation not found; web-old may be moved to fast; web was not moved; \
             moving web to fast again finishes it",
            ["default", "default"],
        ),
        (
            "pool:web:",
            "Operation not found; web may be moved to fast; its kept version is on fast now; \
             if web isn't there, moving web to fast again finishes it",
            ["default", "fast"],
        ),
    ] {
        let mut t = two_pools().await;
        t.incus.hold_next(held);
        let (status, reply) = post_pool(&t, "web", "fast").await;
        assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
        wait_until(|| t.incus.holds(held)).await;
        t.incus.reboot();
        let job = t.finished(reply["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failure", "{job}");
        assert_eq!(job["message"], said);
        assert_eq!(pools(&t), left, "{held}");

        // The reboot started it again.
        stop(&t, "web");
        moves(&mut t, "web", "fast").await;
        assert_eq!(pools(&t), ["fast", "fast"]);
    }

    // Without a kept version.
    let mut t = setup().await;
    t.incus.add_pool("fast");
    stop(&t, "web");
    t.incus.hold_next("pool:web:");
    let (_, reply) = post_pool(&t, "web", "fast").await;
    wait_until(|| t.incus.holds("pool:web:")).await;
    t.incus.reboot();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["message"],
        "Operation not found; web may be moved to fast"
    );
}

/// Incus can fail a move after it is done.
#[tokio::test]
async fn moved_though_incus_says_it_failed() {
    for part in ["pool:web-old:", "pool:web:"] {
        let mut t = two_pools().await;
        t.incus.fail_after(part, "no room");
        let message = move_fails(&mut t, "web", "fast").await;
        assert_eq!(message, "moved to fast, but Incus reported: no room");
        assert_eq!(pools(&t), ["fast", "fast"], "{part}");
    }
}

/// Incus copies to a temporary name, deletes the source, then renames. Where
/// only the last part is missing, the job does it.
#[tokio::test]
async fn a_copy_left_under_its_temporary_name_gets_the_name_back() {
    for name in ["web-old", "web"] {
        let mut t = two_pools().await;
        let uuid = config(&t, name, "volatile.uuid");
        t.incus.cut_move(name, MoveCut::AfterDelete);
        let message = move_fails(&mut t, "web", "fast").await;
        assert_eq!(
            message,
            "moved to fast, but Incus reported: Failed to rename the copy"
        );
        assert_eq!(all_names(&t), ["web", "web-old"], "{name}");
        assert_eq!(pools(&t), ["fast", "fast"], "{name}");
        assert_eq!(config(&t, name, "volatile.uuid"), uuid);
    }

    // Where that fails too, the message says where it is, and asking again
    // finishes it: the kept version tells whose it is.
    for name in ["web-old", "web"] {
        let mut t = two_pools().await;
        let temp = temp_of(&t, name);
        t.incus.cut_move(name, MoveCut::AfterDelete);
        t.incus
            .fail_next("GET", &format!("rename:{temp}:"), "still no room");
        let message = move_fails(&mut t, "web", "fast").await;
        assert_eq!(
            message,
            format!(
                "Failed to rename the copy; {name} is on fast now, under the name {temp}: \
                 moving web to fast again finishes it"
            )
        );
        moves(&mut t, "web", "fast").await;
        assert_eq!(all_names(&t), ["web", "web-old"], "{name}");
        assert_eq!(pools(&t), ["fast", "fast"], "{name}");
    }
}

/// Without a kept version nothing tells whose it is, so a rename does it.
#[tokio::test]
async fn a_rename_finishes_a_move_without_a_kept_version() {
    let mut t = setup().await;
    t.incus.add_pool("fast");
    stop(&t, "web");
    let temp = temp_of(&t, "web");
    t.incus.cut_move("web", MoveCut::AfterDelete);
    t.incus
        .fail_next("GET", &format!("rename:{temp}:"), "still no room");
    let message = move_fails(&mut t, "web", "fast").await;
    assert_eq!(
        message,
        format!(
            "Failed to rename the copy; web is on fast now, under the name {temp}: \
             renaming {temp} to web finishes it"
        )
    );
    move_refused(&t, "web", "fast", StatusCode::NOT_FOUND).await;
    succeeds(&mut t, &temp, "web").await;
    assert_eq!(all_names(&t), ["web"]);
    assert_eq!(pool_of(&t, "web"), "fast");
}

/// Incus leaves such a copy on the pool it was moving to, so one elsewhere is
/// not this move's, and keeps its name.
#[tokio::test]
async fn a_temporary_name_on_another_pool_is_not_taken() {
    // As the kept version.
    let mut t = two_pools().await;
    let temp = temp_of(&t, "web-old");
    put_at(&t, "web-old", &temp);
    moves(&mut t, "web", "fast").await;
    assert_eq!(all_names(&t), [temp.as_str(), "web"]);
    assert_eq!(pool_of(&t, &temp), "default");

    // As the instance.
    let t = two_pools().await;
    let temp = temp_of(&t, "web");
    put_at(&t, "web", &temp);
    move_refused(&t, "web", "fast", StatusCode::NOT_FOUND).await;
}

/// Where the delete of the source failed, the copy stays and is in the way. It
/// may be the only whole one, so it is left for the person to delete.
#[tokio::test]
async fn a_copy_left_beside_its_source_is_not_deleted() {
    for name in ["web-old", "web"] {
        let mut t = two_pools().await;
        let temp = temp_of(&t, name);
        t.incus.cut_move(name, MoveCut::AfterCopy);
        let message = move_fails(&mut t, "web", "fast").await;
        assert_eq!(message, "Failed to delete the source");
        assert_eq!(pools(&t), ["default", "default"], "{name}");
        let left = t.incus.instance(&temp);
        assert!(!left.is_null(), "{name}");

        let writes = t.writes();
        let message = move_fails(&mut t, "web", "fast").await;
        assert_eq!(
            message,
            format!(
                "{temp} is left from a move of {name} that was cut short: if {name} is whole, \
                 delete {temp} and move web again"
            )
        );
        assert_eq!(t.writes(), writes);
        assert_eq!(t.incus.instance(&temp), left);

        let url = format!("{}/{temp}", instances_url(&t));
        let (_, delete) = t.env.hub.delete(&url).await;
        t.finished(delete["job_id"].as_str().unwrap()).await;
        moves(&mut t, "web", "fast").await;
        assert_eq!(pools(&t), ["fast", "fast"], "{name}");
    }
}

#[tokio::test]
async fn a_lost_link_while_moving_is_waited_out() {
    for (method, part) in [
        ("GET", "pool:web-old:"),
        ("GET", "pool:web:"),
        // Instead of the answer to a write.
        ("POST", "/1.0/instances/web-old"),
    ] {
        let mut t = two_pools().await;
        t.incus.drop_link_after(method, part);
        moves(&mut t, "web", "fast").await;
        assert_eq!(pools(&t), ["fast", "fast"], "{part}");
    }
    let mut t = setup().await;
    t.incus.add_pool("fast");
    stop(&t, "web");
    t.incus.drop_link_after("POST", "/1.0/instances/web");
    moves(&mut t, "web", "fast").await;
    assert_eq!(pool_of(&t, "web"), "fast");
}

/// The kept version is found as a rename finds it, and nothing else is taken
/// for it.
#[tokio::test]
async fn the_kept_version_moves_from_wherever_it_is() {
    // A rename that was cut short left it.
    let mut t = two_pools().await;
    put_at(&t, "web-old", "app-old");
    moves(&mut t, "web", "fast").await;
    assert_eq!(all_names(&t), ["app-old", "web"]);
    assert_eq!(pool_of(&t, "app-old"), "fast");
    assert_eq!(config(&t, "app-old", "user.incusui.previous_of"), "web");

    // A copy of it, and one renamed to keep it.
    let mut t = two_pools().await;
    copy(&t, "web-old", "backup");
    copy(&t, "web-old", "spare-old");
    set_config(&t, "spare-old", "user.incusui.successor", "another".into());
    moves(&mut t, "web", "fast").await;
    assert_eq!(pool_of(&t, "backup"), "default");
    assert_eq!(pool_of(&t, "spare-old"), "default");
    assert_eq!(t.writes(), moved(&["web-old", "web"]));
    let mut t = two_pools().await;
    put_at(&t, "web-old", "backup");
    moves(&mut t, "web", "fast").await;
    assert_eq!(pool_of(&t, "backup"), "default");

    // One of an earlier container of the name.
    let mut t = two_pools().await;
    set_config(&t, "web-old", "user.incusui.successor", "another".into());
    moves(&mut t, "web", "fast").await;
    assert_eq!(pools(&t), ["fast", "default"]);
}

#[tokio::test]
async fn a_move_refused_before_anything_moves() {
    let t = setup().await;
    t.incus.add_pool("fast");
    let message = move_refused(&t, "web", "fast", StatusCode::CONFLICT).await;
    assert_eq!(message, "web has to be stopped first");

    let t = two_pools().await;
    let message = move_refused(&t, "web", "default", StatusCode::BAD_REQUEST).await;
    assert_eq!(message, "pool: it is on that pool already");
    for pool in ["none", "", "fast/x", ".."] {
        let message = move_refused(&t, "web", pool, StatusCode::NOT_FOUND).await;
        assert_eq!(message, "no such pool", "{pool}");
    }
    let message = move_refused(&t, "web-old", "fast", StatusCode::CONFLICT).await;
    assert_eq!(message, "web-old is a version of web: move that one");
    t.incus
        .edit("web-old", |old| old["status"] = "Running".into());
    let message = move_refused(&t, "web", "fast", StatusCode::CONFLICT).await;
    assert_eq!(message, "web-old has to be stopped first");

    let t = two_pools().await;
    t.incus.add_oci("web-new", NEW);
    stop(&t, "web-new");
    set_config(&t, "web-new", "user.incusui.new_for", "web".into());
    let message = move_refused(&t, "web-new", "fast", StatusCode::CONFLICT).await;
    assert_eq!(message, "web-new is a version of web: move that one");
    let message = move_refused(&t, "web", "fast", StatusCode::CONFLICT).await;
    assert_eq!(
        message,
        "an update of web was cut short: roll it back or update it again first"
    );

    let t = two_pools().await;
    set_config(&t, "web", "user.incusui.previous_of", "web".into());
    let message = move_refused(&t, "web", "fast", StatusCode::CONFLICT).await;
    assert_eq!(
        message,
        "the last update of web was cut short: roll it back first"
    );

    let t = two_pools().await;
    move_refused(&t, "nothing", "fast", StatusCode::NOT_FOUND).await;
    move_refused(&t, "web?project=a/b", "fast", StatusCode::BAD_REQUEST).await;
    let (status, _) = t
        .env
        .hub
        .post(
            "/api/v1/hosts/none/instances/web/pool",
            json!({"pool": "fast"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Nothing is left locked.
    let mut t = t;
    moves(&mut t, "web", "fast").await;
}

/// The locks of a rollback: the name and those of its versions, and a kept
/// version that is found elsewhere.
#[tokio::test]
async fn nothing_touches_it_while_it_moves() {
    let mut t = two_pools().await;
    put_at(&t, "web-old", "app-old");
    t.incus.hold_next("pool:web:");
    let (status, reply) = post_pool(&t, "web", "fast").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    wait_until(|| t.incus.holds("pool:web:")).await;

    let writes = t.writes();
    let url = instances_url(&t);
    for name in ["web", "web-old", "web-new", "app-old"] {
        for (method, path, body) in [
            (
                Method::POST,
                format!("/{name}/actions"),
                Some(json!({"action": "start"})),
            ),
            (Method::DELETE, format!("/{name}"), None),
            (Method::POST, format!("/{name}/snapshots"), Some(json!({}))),
            (
                Method::POST,
                format!("/{name}/rename"),
                Some(json!({"to": "other"})),
            ),
            (
                Method::POST,
                format!("/{name}/pool"),
                Some(json!({"pool": "fast"})),
            ),
        ] {
            let hub = &t.env.hub;
            let (status, reply) = hub
                .request(
                    method.clone(),
                    &format!("{url}{path}"),
                    Some(&hub.session),
                    &[],
                    body,
                )
                .await;
            assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {reply}");
            assert_eq!(reply["error"]["message"], SWAPPING, "{method} {path}");
        }
    }
    assert_eq!(t.writes(), writes);
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    // And freed by the end.
    moves(&mut t, "web", "default").await;
}

#[tokio::test]
async fn the_project_whose_instance_moves() {
    let mut t = two_pools().await;
    t.incus.add_project("media", false);
    t.incus.add_oci("media_web", NEW);
    stop(&t, "media_web");
    let theirs = t.incus.instance("media_web");

    moves(&mut t, "web", "fast").await;
    assert_eq!(t.incus.instance("media_web"), theirs);

    let ours = [t.incus.instance("web"), t.incus.instance("web-old")];
    moves(&mut t, "web?project=media", "fast").await;
    assert_eq!(pool_of(&t, "media_web"), "fast");
    assert_eq!([t.incus.instance("web"), t.incus.instance("web-old")], ours);
}

#[tokio::test]
async fn a_move_waits_for_what_was_left_running() {
    // A move of the kept version that a dead hub started.
    let mut t = two_pools().await;
    t.incus.hold_next("pool:web-old:");
    let registry = &t.env.hub.state.registry;
    let body = Some(json!({"name": "web-old", "migration": true, "pool": "fast"}));
    let path = "/1.0/instances/web-old";
    incus::send(registry, &t.env.host, "POST", path, body)
        .await
        .unwrap();
    let writes = t.writes();
    let (status, reply) = post_pool(&t, "web", "fast").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(t.writes(), writes);
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(t.writes()[writes.len()..], moved(&["web"]));

    // And before going back.
    let mut t = two_pools().await;
    t.incus.hold_next("pool:web:");
    let (_, reply) = post_pool(&t, "web", "fast").await;
    wait_until(|| t.incus.holds("pool:web:")).await;
    leftover_operation(&t, "web-old").await;
    t.incus.edit("web", |web| web["status"] = "Running".into());
    let writes = t.writes();
    t.incus.release_only("pool:web:");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(t.writes(), writes);
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["message"],
        "Live storage pool changes aren't supported for containers"
    );
    assert_eq!(pools(&t), ["default", "default"]);
}

/// Incus cleans up after a crashed container by the name it had.
#[tokio::test]
async fn a_move_waits_for_the_cleanup_of_a_crashed_container() {
    let mut t = setup().await;
    t.incus.add_pool("fast");
    t.env.hub.state.hook_wait = Duration::from_secs(60);
    // They come once the request has read what it needs.
    t.incus.set_hook_timing(Some([8, 1, 1]));
    t.incus.crash("web");
    moves(&mut t, "web", "fast").await;
    assert_eq!(config(&t, "web", "volatile.last_state.power"), "STOPPED");
}

/// Export and import, with a hand-rolled agent that keeps to
/// `docs/specs/spec-agent.md`.
mod file {
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::{Method, Request, Response, StatusCode, header};
    use http_body_util::BodyExt;
    use protocol::{AgentMsg, HubMsg, RpcError};
    use serde_json::{Value, json};
    use server::app::router;
    use server::auth::session;
    use server::clock::Clock;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;
    use tower::ServiceExt;

    use super::common::hub::{Hub, TestAgent, res_ok};
    use super::common::incus::{operation, sync};
    use super::common::tls::AgentCert;

    const OPERATION: &str = "/1.0/operations/0a-1b";
    const WAIT: &str = "/1.0/operations/0a-1b/wait?timeout=30";
    const ALL: &str = "/1.0/instances?recursion=1&all-projects=true";
    const MAC: &str = "00:16:3e:aa:bb:cc";
    const OWN: &str = "00:16:3e:11:22:33";

    struct Setup {
        hub: Hub,
        agent: TestAgent,
        host: String,
        /// How Incus's operation goes.
        ends: (u16, Value),
        /// Whether the instance is there.
        made: bool,
        /// The writes that Incus was asked for.
        writes: Vec<(String, String, Value)>,
    }

    async fn setup() -> Setup {
        let mut hub = Hub::new().await;
        hub.state.session_check = Duration::from_millis(100);
        let cert = AgentCert::new();
        let host = hub.host("homelab", Some(&cert)).await;
        let agent = hub.agent(&host, &cert).await;
        Setup {
            hub,
            agent,
            host,
            ends: operation(200, ""),
            made: false,
            writes: Vec::new(),
        }
    }

    type Answer = JoinHandle<Response<Body>>;

    /// The instance as Incus has it after the import.
    fn imported() -> Value {
        json!({"name": "web", "project": "default", "config": {
            "user.incusui.previous_of": "web",
            "user.incusui.image": "docker.io/library/nginx",
            "volatile.eth0.hwaddr": MAC,
            "volatile.eth1.hwaddr": OWN,
            "volatile.last_state.power": "RUNNING",
        }, "devices": {
            "lan": {"type": "nic", "nictype": "bridged", "parent": "br0", "hwaddr": MAC.to_uppercase()},
            "dmz": {"type": "nic", "nictype": "bridged", "parent": "br0", "hwaddr": OWN},
        }, "expanded_devices": {}})
    }

    impl Setup {
        fn send(&self, method: Method, rest: &str, size: Option<u64>, body: &str) -> Answer {
            let mut request = Request::builder()
                .method(method)
                .uri(format!("/api/v1/hosts/{}/{rest}", self.host))
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", self.hub.session),
                );
            if let Some(size) = size {
                request = request.header(header::CONTENT_LENGTH, size);
            }
            let app = router(self.hub.state.clone());
            let request = request.body(Body::from(body.to_owned())).unwrap();
            tokio::spawn(async move { app.oneshot(request).await.unwrap() })
        }

        fn export(&self) -> Answer {
            self.send(Method::GET, "instances/web/export", None, "")
        }

        fn import(&self, size: Option<u64>) -> Answer {
            let rest = "instance-imports/web?pool=tank";
            self.send(Method::PUT, rest, size, "hello")
        }

        async fn reply(&mut self, id: u64, args: &Value) {
            let path = args["path"].as_str().unwrap().to_owned();
            let method = args["method"].as_str().unwrap().to_owned();
            let missing = (404, json!({"type": "error", "error": "not found"}));
            let (status, body) = match (method.as_str(), path.as_str()) {
                ("GET", "/1.0/instances/web") if self.made => sync(imported()),
                ("GET", "/1.0/storage-pools/tank/resources") => {
                    sync(json!({"space": {"total": 1000, "used": 900}}))
                }
                ("GET", ALL) => sync(json!([
                    imported(),
                    {"name": "web", "project": "media", "config": {},
                        "expanded_devices": {"eth0": {"type": "nic", "hwaddr": MAC}}},
                ])),
                ("GET", WAIT) => {
                    self.made = self.ends == operation(200, "");
                    self.ends.clone()
                }
                ("GET", _) => missing,
                _ => {
                    self.writes.push((method, path, args["body"].clone()));
                    sync(json!({}))
                }
            };
            let data = json!({"status": status, "body": body});
            self.agent.send(&res_ok(id, data)).await;
        }

        /// Answer what the hub asks Incus until it opens a stream.
        async fn opening(&mut self) -> (u32, String, Value) {
            loop {
                match self.agent.msg().await {
                    HubMsg::Req { id, args, .. } => self.reply(id, &args).await,
                    HubMsg::StreamOpen {
                        stream_id,
                        kind,
                        args,
                    } => return (stream_id, kind, args),
                    HubMsg::StreamAck { .. } | HubMsg::StreamClose { .. } => {}
                    other => panic!("expected stream_open, got {other:?}"),
                }
            }
        }

        async fn opened(&mut self) -> (u32, String, Value) {
            let (stream_id, kind, args) = self.opening().await;
            self.agent.send(&AgentMsg::StreamOpened { stream_id }).await;
            (stream_id, kind, args)
        }

        async fn close(&mut self, stream_id: u32, error: Option<&str>) {
            let error = error.map(|message| RpcError {
                code: "incus_error".into(),
                message: message.into(),
            });
            let close = AgentMsg::StreamClose {
                stream_id,
                code: None,
                error,
            };
            self.agent.send(&close).await;
        }

        /// The answer to a request that opens no stream.
        async fn refused(&mut self, mut answer: Answer) -> (u16, String) {
            let res = loop {
                tokio::select! {
                    res = &mut answer => break res.unwrap(),
                    msg = self.agent.msg() => match msg {
                        HubMsg::Req { id, args, .. } => self.reply(id, &args).await,
                        other => panic!("unexpected {other:?}"),
                    },
                }
            };
            error_of(res).await
        }

        /// Upload `hello` and give the job that follows, ended.
        async fn imported(&mut self) -> Value {
            let answer = self.import(Some(5));
            let (id, kind, args) = self.opened().await;
            assert_eq!(kind, "backup.import");
            assert_eq!(args, json!({"name": "web", "pool": "tank", "size": 5}));
            let (_, bytes) = self.agent.next_binary().await;
            assert_eq!(bytes, b"hello");
            self.agent.binary(id, &5u32.to_be_bytes()).await;
            let line = format!("{}\n", json!({"operation": OPERATION}));
            self.agent.binary(id, line.as_bytes()).await;
            self.close(id, None).await;
            let res = answer.await.unwrap();
            assert_eq!(res.status(), StatusCode::ACCEPTED);
            let id = json_of(res).await["job_id"].as_str().unwrap().to_owned();
            for _ in 0..500 {
                let (_, job) = self.hub.get(&format!("/api/v1/jobs/{id}")).await;
                if job["state"] != "running" {
                    assert_eq!(job["kind"], "instance.import");
                    return job;
                }
                let soon = timeout(Duration::from_millis(10), self.agent.msg()).await;
                if let Ok(HubMsg::Req { id, args, .. }) = soon {
                    self.reply(id, &args).await;
                }
            }
            panic!("the job never finished");
        }
    }

    async fn json_of(res: Response<Body>) -> Value {
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn error_of(res: Response<Body>) -> (u16, String) {
        let status = res.status().as_u16();
        let body = json_of(res).await;
        (
            status,
            body["error"]["message"].as_str().unwrap().to_owned(),
        )
    }

    #[tokio::test]
    async fn both_need_a_fresh_code() {
        let mut s = setup().await;
        s.hub.clock.advance(session::FRESH);
        for answer in [s.export(), s.import(Some(5))] {
            assert_eq!(s.refused(answer).await.0, 403);
        }
    }

    #[tokio::test]
    async fn an_export_is_a_download_that_holds_the_instance() {
        let mut s = setup().await;
        let answer = s.export();
        let (id, kind, args) = s.opened().await;
        assert_eq!(kind, "backup.export");
        assert_eq!(args, json!({"name": "web", "snapshots": false}));
        s.agent.binary(id, b"gzip").await;
        let res = answer.await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(!res.headers().contains_key(header::CONTENT_LENGTH));
        let date = time::OffsetDateTime::from_unix_timestamp(
            s.hub
                .clock
                .now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64,
        )
        .unwrap()
        .date();
        let name = format!(
            "web%2D{:04}{:02}{:02}%2Etar%2Egz",
            date.year(),
            u8::from(date.month()),
            date.day()
        );
        assert_eq!(
            res.headers()[header::CONTENT_DISPOSITION],
            format!("attachment; filename*=UTF-8''{name}")
        );
        // A later failure cuts the body.
        s.close(id, Some("broke off")).await;
        assert!(res.into_body().collect().await.is_err());
    }

    #[tokio::test]
    async fn an_export_that_fails_at_once_is_an_error_reply() {
        let mut s = setup().await;
        let answer = s.export();
        let (id, ..) = s.opened().await;
        s.close(id, Some("no such volume")).await;
        let got = error_of(answer.await.unwrap()).await;
        assert_eq!(got, (502, "no such volume".to_owned()));
    }

    #[tokio::test]
    async fn an_import_is_refused_before_the_stream() {
        let mut s = setup().await;
        let answer = s.import(None);
        assert_eq!(s.refused(answer).await.0, 411);
        let answer = s.import(Some(101));
        let (status, message) = s.refused(answer).await;
        assert_eq!(status, 400, "{message}");
        assert!(message.starts_with("the pool has only"), "{message}");
        s.made = true;
        let answer = s.import(Some(5));
        let got = s.refused(answer).await;
        assert_eq!(
            got,
            (409, "there is already an instance named web".to_owned())
        );
    }

    #[tokio::test]
    async fn an_import_is_cleaned_up_and_not_started() {
        let mut s = setup().await;
        let job = s.imported().await;
        assert_eq!(job["state"], "success", "{job}");
        let config = json!({"config": {
            "boot.autostart": "false",
            "user.incusui.previous_of": "",
            "user.incusui.image": "",
            "volatile.eth0.hwaddr": "",
        }, "devices": {
            "lan": {"type": "nic", "nictype": "bridged", "parent": "br0"},
        }});
        let patch = ("PATCH".to_owned(), "/1.0/instances/web".to_owned(), config);
        assert_eq!(s.writes, [patch]);
    }

    #[tokio::test]
    async fn incuss_refusal_is_the_jobs_without_settings() {
        for (why, shown) in [
            ("No space left on device", "No space left on device"),
            (
                "Invalid value for environment.TOKEN: hunter2",
                "Incus refused a setting in the file; the host's Incus log says which",
            ),
        ] {
            let mut s = setup().await;
            s.ends = operation(400, why);
            let job = s.imported().await;
            assert_eq!(job["state"], "failure", "{job}");
            assert_eq!(job["message"], shown);
            assert!(s.writes.is_empty());
        }
    }

    #[tokio::test]
    async fn an_import_cut_after_its_last_byte_says_it_may_have_been_made() {
        let mut s = setup().await;
        let answer = s.import(Some(5));
        let (id, kind, _) = s.opened().await;
        assert_eq!(kind, "backup.import");
        let (_, bytes) = s.agent.next_binary().await;
        assert_eq!(bytes, b"hello");
        // Stream drops with a non-refusal error after all 5 bytes were taken.
        let close = AgentMsg::StreamClose {
            stream_id: id,
            code: None,
            error: Some(RpcError {
                code: "timeout".into(),
                message: "link dropped".into(),
            }),
        };
        s.agent.send(&close).await;
        let (status, message) = error_of(answer.await.unwrap()).await;
        assert_eq!(status, 504, "{message}");
        assert!(message.contains("may have been made"), "{message}");
        assert!(message.contains("was not cleaned up"), "{message}");
    }

    #[tokio::test]
    async fn a_failed_clean_up_patch_says_it_was_not_cleaned_up() {
        let mut s = setup().await;
        let answer = s.import(Some(5));
        let (id, ..) = s.opened().await;
        let (_, bytes) = s.agent.next_binary().await;
        assert_eq!(bytes, b"hello");
        s.agent.binary(id, &5u32.to_be_bytes()).await;
        let line = format!("{}\n", json!({"operation": OPERATION}));
        s.agent.binary(id, line.as_bytes()).await;
        s.close(id, None).await;
        let res = answer.await.unwrap();
        assert_eq!(res.status(), StatusCode::ACCEPTED);
        let job_id = json_of(res).await["job_id"].as_str().unwrap().to_owned();
        for _ in 0..500 {
            let (_, job) = s.hub.get(&format!("/api/v1/jobs/{job_id}")).await;
            if job["state"] != "running" {
                assert_eq!(job["state"], "failure", "{job}");
                let message = job["message"].as_str().unwrap();
                assert!(message.contains("patch refused"), "{message}");
                assert!(message.contains("not cleaned up"), "{message}");
                return;
            }
            if let Ok(HubMsg::Req { id, args, .. }) =
                timeout(Duration::from_millis(10), s.agent.msg()).await
            {
                if args["method"] == "PATCH" {
                    let body = json!({"type": "error", "error": "patch refused"});
                    let data = json!({"status": 500, "body": body});
                    s.agent.send(&res_ok(id, data)).await;
                } else {
                    s.reply(id, &args).await;
                }
            }
        }
        panic!("the job never finished");
    }

    #[tokio::test]
    async fn a_parked_import_gets_its_own_limits_back() {
        let mut s = setup().await;
        let answer = s.import(Some(5));
        let (id, ..) = s.opened().await;
        let (_, bytes) = s.agent.next_binary().await;
        assert_eq!(bytes, b"hello");
        s.agent.binary(id, &5u32.to_be_bytes()).await;
        let line = format!("{}\n", json!({"operation": OPERATION}));
        s.agent.binary(id, line.as_bytes()).await;
        s.close(id, None).await;
        let res = answer.await.unwrap();
        assert_eq!(res.status(), StatusCode::ACCEPTED);
        let job_id = json_of(res).await["job_id"].as_str().unwrap().to_owned();
        let mut parked = imported();
        parked["config"]["user.incusui.limits"] =
            json!(r#"{"limits.memory":"512MiB","limits.cpu":"2"}"#);
        for _ in 0..500 {
            let (_, job) = s.hub.get(&format!("/api/v1/jobs/{job_id}")).await;
            if job["state"] != "running" {
                assert_eq!(job["state"], "success", "{job}");
                assert_eq!(s.writes.len(), 1);
                let config = &s.writes[0].2["config"];
                assert_eq!(config["limits.memory"], "512MiB");
                assert_eq!(config["limits.cpu"], "2");
                assert_eq!(config["user.incusui.limits"], "");
                assert_eq!(config["boot.autostart"], "false");
                return;
            }
            if let Ok(HubMsg::Req { id, args, .. }) =
                timeout(Duration::from_millis(10), s.agent.msg()).await
            {
                if args["method"] == "GET" && args["path"] == "/1.0/instances/web" && s.made {
                    let data = json!({"status": 200, "body": sync(parked.clone()).1});
                    s.agent.send(&res_ok(id, data)).await;
                } else {
                    s.reply(id, &args).await;
                }
            }
        }
        panic!("the job never finished");
    }

    #[tokio::test]
    async fn an_export_ends_when_its_session_ends() {
        let mut s = setup().await;
        let answer = s.export();
        let (id, ..) = s.opened().await;
        s.agent.binary(id, b"gzip").await;
        let res = answer.await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        // Sign out while the download is streaming.
        crate::common::hub::logout(&s.hub, &s.hub.session).await;
        // The body ends in an error instead of looking complete.
        let body = timeout(Duration::from_secs(2), res.into_body().collect())
            .await
            .expect("export did not end after logout");
        assert!(body.is_err());
    }
}

/// The saved `.rdp` files for `name` in `project`, and what was announced.
async fn rdp_files(t: &Test, project: &str, name: &str) -> usize {
    let list = server::rdp::store::list_tokens(&t.env.hub.state.db, &t.env.host, project, name);
    list.await.unwrap().len()
}

/// A `.rdp` file is for one instance, not for what gets its name later, nor
/// may it follow the instance unseen.
#[tokio::test]
async fn a_rename_revokes_the_rdp_files_of_its_names() {
    let mut t = keep_one(setup_without_cache().await);
    let state = t.env.hub.state.clone();
    for name in ["web", "web-old", "app", "db"] {
        let host = &t.env.host;
        let saved = store::create_saved_token(&state.db, host, "default", name, 3389, "a", 0, None);
        saved.await.unwrap();
    }
    let host = t.env.host.clone();
    let quick = |name: &str| {
        let (host, name) = (host.clone(), name.to_owned());
        let hash = session::token_hash(&t.env.hub.session);
        let now = unix(t.env.hub.clock.now());
        state
            .rdp
            .mint_quick(host, "default".into(), name, 3389, now, hash)
            .0
    };
    let (web, db) = (quick("web"), quick("db"));
    let mut revoked = state.rdp.subscribe_revokes();

    succeeds(&mut t, "web", "app").await;

    for (name, left) in [("web", 0), ("web-old", 0), ("app", 0), ("db", 1)] {
        assert_eq!(rdp_files(&t, "default", name).await, left, "{name}");
    }
    let now = unix(t.env.hub.clock.now());
    assert!(
        state
            .rdp
            .resolve_token(&state.db, now, &web)
            .await
            .is_none()
    );
    assert!(state.rdp.resolve_token(&state.db, now, &db).await.is_some());
    // Who is connected hears of it.
    let mut heard = Vec::new();
    while let Ok(event) = revoked.try_recv() {
        match event {
            RevokeEvent::Instance { instance, .. } => heard.push(instance),
            other => panic!("unexpected {other:?}"),
        }
    }
    for name in ["web", "web-old"] {
        assert!(heard.iter().any(|h| h == name), "{heard:?}");
    }
    assert!(!heard.iter().any(|h| h == "db"), "{heard:?}");
}

/// Refused or not, a rename that can't revoke them changes nothing.
#[tokio::test]
async fn a_rename_that_cannot_revoke_does_nothing() {
    let mut t = with_kept().await;
    let db = t.env.hub.state.db.clone();
    sqlx::query("ALTER TABLE rdp_tokens RENAME TO elsewhere")
        .execute(&db)
        .await
        .unwrap();
    let before = t.incus.instances();
    let message = fails(&mut t, "web", "app").await;
    assert!(message.contains(".rdp"), "{message}");
    assert_eq!(t.incus.instances(), before);
    assert_eq!(t.writes(), [] as [&str; 0]);
}

/// Refused before it starts, it takes nobody's access.
#[tokio::test]
async fn a_refused_rename_keeps_the_rdp_files() {
    let t = setup().await;
    let db = &t.env.hub.state.db;
    let saved = store::create_saved_token(db, &t.env.host, "default", "web", 3389, "a", 0, None);
    saved.await.unwrap();
    // It runs.
    refused(&t, "web", "app", StatusCode::CONFLICT).await;
    assert_eq!(rdp_files(&t, "default", "web").await, 1);
}
