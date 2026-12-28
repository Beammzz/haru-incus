//! `/api/v1/hosts/{host}/instances/{name}/rename` against a fake Incus that
//! keeps state.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

mod common;

use common::hub::wait_until;
use common::oci::{NEW, OLD, Test, setup, with_a_kept_one};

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
