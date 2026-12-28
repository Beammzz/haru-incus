//! `/api/v1/hosts/{host}/instances/{name}/rename` against a fake Incus that
//! keeps state.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::incus;

mod common;

use common::hub::wait_until;
use common::oci::{NEW, OLD, Test, setup, with_a_kept_one};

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
    let t = setup().await;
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
