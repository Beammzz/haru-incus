//! `/api/v1/hosts/{host}/projects`, and moving an instance to another project.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::auth::session;
use server::clock::Clock;
use server::rdp::store;

mod common;

use common::incus::{Fault, LIST, features, kept_as, wait_until_async};
use common::oci::{NEW, OLD, Test, setup, setup_without_cache, with_a_kept_one};

fn projects_url(t: &Test) -> String {
    format!("/api/v1/hosts/{}/projects", t.env.host)
}

async fn send(t: &Test, method: Method, url: &str, body: Option<Value>) -> (StatusCode, Value) {
    let hub = &t.env.hub;
    hub.request(method, url, Some(&hub.session), &[], body)
        .await
}

/// The job of an accepted write, ended.
async fn ended(t: &mut Test, (status, reply): (StatusCode, Value)) -> Value {
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    t.finished(reply["job_id"].as_str().unwrap()).await
}

async fn create(t: &mut Test, body: Value) -> Value {
    let reply = send(t, Method::POST, &projects_url(t), Some(body)).await;
    ended(t, reply).await
}

async fn delete(t: &Test, name: &str) -> (StatusCode, Value) {
    let url = format!("{}/{name}", projects_url(t));
    send(t, Method::DELETE, &url, None).await
}

async fn list(t: &Test) -> Vec<Value> {
    let (status, list) = t.env.hub.get(&projects_url(t)).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    list.as_array().unwrap().clone()
}

/// Move `web` from `from`.
async fn move_web(t: &Test, from: &str, to: &str) -> (StatusCode, Value) {
    let url = format!(
        "/api/v1/hosts/{}/instances/web/move?project={from}",
        t.env.host
    );
    t.env.hub.post(&url, json!({ "to": to })).await
}

/// Nothing changes while the request is refused; gives the message.
async fn move_refused(t: &Test, from: &str, to: &str, status: StatusCode) -> String {
    let before = t.incus.instances();
    let (got, reply) = move_web(t, from, to).await;
    assert_eq!(got, status, "{reply}");
    assert_eq!(t.incus.instances(), before);
    reply["error"]["message"].as_str().unwrap().to_owned()
}

/// `web` stopped, with its kept version, and a project `media`.
async fn with_media() -> Test {
    add_media(setup().await)
}

fn add_media(t: Test) -> Test {
    with_a_kept_one(&t.incus);
    let web = t.incus.instance("web")["config"]["volatile.uuid"].clone();
    t.incus.edit("web-old", |old| {
        old["config"]["user.incusui.successor"] = web;
    });
    t.incus.edit("web", |web| web["status"] = "Stopped".into());
    t.incus.add_project("media", false);
    t
}

#[tokio::test]
async fn the_list_says_what_is_in_each() {
    let t = setup().await;
    t.incus.add_project("media", true);
    t.incus.add_oci(&kept_as("media", "jelly"), NEW);
    t.incus.edit("media_jelly", |jelly| {
        jelly["config"]["limits.memory"] = "2GiB".into();
        jelly["config"]["limits.cpu"] = "2".into();
    });
    t.incus.add_image("media", "aa", true);
    t.incus.add_image("media", "bb", false);
    let none = json!({"limit": null, "given": 0});
    let list = list(&t).await;
    assert_eq!(list.len(), 2);
    assert_eq!(
        (
            &list[0]["name"],
            &list[0]["separate"],
            &list[0]["instances"]
        ),
        (&json!("default"), &json!(false), &json!(1))
    );
    assert_eq!(
        list[1],
        json!({
            "name": "media", "description": "", "separate": true, "instances": 1,
            // Not the image that Incus only cached, nor its own profile.
            "others": 1,
            "memory": {"limit": null, "given": 2147483648_u64},
            "cpus": {"limit": null, "given": 2},
            "disk": none,
        })
    );
}

#[tokio::test]
async fn a_shared_one_uses_what_default_has() {
    let mut t = setup().await;
    let body = json!({"name": "media", "description": "films", "separate": false});
    let job = create(&mut t, body.clone()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(
        (&job["kind"], &job["target"]),
        (&json!("project.create"), &json!("media"))
    );
    let made = t.incus.project("media");
    assert_eq!(made["config"], features(false));
    assert_eq!(made["description"], "films");
    // The profile of `default` isn't written.
    assert_eq!(t.writes(), ["POST /1.0/projects media"]);

    let (status, reply) = send(&t, Method::POST, &projects_url(&t), Some(body)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
}

#[tokio::test]
async fn a_separate_one_gets_a_copy_of_the_default_profile() {
    let mut t = setup().await;
    let body = json!({"name": "lab", "description": "", "separate": true});
    let job = create(&mut t, body.clone()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(t.incus.project("lab")["config"], features(true));
    let profile = t.incus.profile("lab");
    assert_eq!(profile["devices"]["root"]["pool"], "default");
    assert!(profile["config"]["environment.SHARED"].is_string());

    // Without the profile nothing could be made in it.
    delete(&t, "lab").await;
    wait_until_async(|| async { t.incus.project("lab").is_null() }).await;
    t.incus
        .fail_next("PUT", "/1.0/profiles/default", "no space");
    let job = create(&mut t, body).await;
    assert_eq!(job["state"], "failure", "{job}");
    assert!(job["message"].as_str().unwrap().contains("no space"));
    assert_eq!(t.incus.project("lab"), Value::Null);
}

#[tokio::test]
async fn a_bad_name_is_refused() {
    let t = setup().await;
    let long = "a".repeat(41);
    for name in ["", "a b", "a_b", "-a", "a-", ".", "a/b", "é", &long] {
        let body = json!({"name": name, "description": "", "separate": false});
        let (status, reply) = send(&t, Method::POST, &projects_url(&t), Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {reply}");
    }
    assert!(t.writes().is_empty());
}

#[tokio::test]
async fn the_description_can_be_changed() {
    let mut t = setup().await;
    t.incus.add_project("media", false);
    let url = format!("{}/media", projects_url(&t));
    let body = Some(json!({"description": "films"}));
    let reply = send(&t, Method::PATCH, &url, body.clone()).await;
    let job = ended(&mut t, reply).await;
    assert_eq!(
        (&job["state"], &job["kind"]),
        (&json!("success"), &json!("project.update"))
    );
    let project = t.incus.project("media");
    assert_eq!(project["description"], "films");
    assert_eq!(project["config"], features(false));

    let url = format!("{}/nope", projects_url(&t));
    let (status, _) = send(&t, Method::PATCH, &url, body).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_an_empty_one_is_deleted() {
    let mut t = setup().await;
    let (status, _) = delete(&t, "default").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = delete(&t, "nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    t.incus.add_project("lab", true);
    t.incus.add_image("lab", "aa", true);
    t.incus.add_image("default", "aa", true);
    t.incus.add_oci(&kept_as("lab", "web"), OLD);
    let (status, reply) = delete(&t, "lab").await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    let why = reply["error"]["message"].as_str().unwrap();
    assert!(why.contains("web"), "{why}");

    let mut instances = t.incus.instances();
    instances.remove("lab_web");
    t.incus.set_instances(instances);
    t.incus.add_image("lab", "bb", false);
    let (status, reply) = delete(&t, "lab").await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert!(t.writes().is_empty());

    // Images that Incus only cached go with it, but not those of `default`.
    t.incus.add_project("lab2", true);
    t.incus.add_image("lab2", "aa", true);
    let reply = delete(&t, "lab2").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], "project.delete");
    assert_eq!(
        t.writes(),
        [
            "DELETE /1.0/images/aa?project=lab2",
            "DELETE /1.0/projects/lab2"
        ]
    );
    assert_eq!(t.incus.project("lab2"), Value::Null);
}

#[tokio::test]
async fn an_instance_moves_with_its_kept_version() {
    let mut t = with_media().await;
    let before = t.incus.instances();
    let reply = move_web(&t, "default", "media").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(
        (&job["kind"], &job["target"], &job["action"]),
        (&json!("instance.move"), &json!("web"), &json!("media"))
    );
    let after = t.incus.instances();
    assert_eq!(
        after.keys().collect::<Vec<_>>(),
        ["media_web", "media_web-old"]
    );
    assert_eq!(after["media_web"], before["web"]);
    let calls = t.env.fake.calls();
    let sent = calls.iter().find(|call| call.method == "POST").unwrap();
    assert_eq!(
        sent.body,
        json!({"name": "web-old", "migration": true, "project": "media"})
    );

    // And back; from there every request names the project.
    let reply = move_web(&t, "media", "default").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["project"], "media");
    assert_eq!(t.incus.instances(), before);
}

/// In another project the names of the profiles can mean other profiles, which
/// a change of a profile goes by: a move takes the host's turn, without waiting
/// long for it, and keeps it until its job ends.
#[tokio::test]
async fn a_move_takes_the_hosts_turn() {
    let mut t = with_media().await;
    t.env.hub.state.turn_wait = Duration::from_millis(50);
    let turn = t.env.hub.state.locks.host_wide(&t.env.host);
    let held = turn.lock().await;
    let why = move_refused(&t, "default", "media", StatusCode::CONFLICT).await;
    assert_eq!(
        why,
        "something else is being changed on this host; try again"
    );
    assert!(t.writes().is_empty());
    drop(held);

    t.incus.hold_next("move:web-old:");
    let reply = move_web(&t, "default", "media").await;
    assert_eq!(reply.0, StatusCode::ACCEPTED, "{}", reply.1);
    wait_until_async(|| async { t.incus.is_holding() }).await;
    assert!(turn.try_lock().is_err());
    t.incus.release();
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    wait_until_async(|| async { turn.try_lock().is_ok() }).await;
}

/// Longer than a session stays fresh.
const STALE: Duration = Duration::from_secs(11 * 60);

/// The card that every instance here gets from no profile.
fn eth0() -> Value {
    json!({"type": "nic", "name": "eth0", "network": "incusbr0"})
}

/// `web` stopped with its kept version, and a project `lab` with profiles of
/// its own, on a session that is no longer fresh.
async fn with_lab() -> Test {
    let t = with_media().await;
    t.incus.add_project("lab", true);
    t.env.hub.clock.advance(STALE);
    t
}

/// The move to `lab` is refused for the code, with nothing moved, and goes
/// through with one.
async fn needs_a_code(mut t: Test, what: &str) {
    let before = t.incus.instances();
    let (status, reply) = move_web(&t, "default", "lab").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{what}: {reply}");
    assert_eq!(reply["error"]["code"], "reauth_required", "{what}: {reply}");
    assert_eq!(t.incus.instances(), before, "{what}");
    assert!(t.writes().is_empty(), "{what}");

    let hub = &mut t.env.hub;
    hub.session = session::create(&hub.state.db, 1, hub.clock.now())
        .await
        .unwrap();
    let reply = move_web(&t, "default", "lab").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "success", "{what}: {job}");
}

/// What the names of its profiles and networks stand for in the target can give
/// an instance more of the host than it has.
#[tokio::test]
async fn a_move_that_opens_the_host_needs_a_fresh_code() {
    let t = with_lab().await;
    t.incus.set_in_profile("lab", "security.privileged", "true");
    needs_a_code(t, "privileged").await;

    let t = with_lab().await;
    let folder = json!({"type": "disk", "source": "/srv", "path": "/srv"});
    t.incus.add_to_profile("lab", "srv", folder);
    needs_a_code(t, "a folder of the host").await;

    // The same card, on a network that there takes one of the host's.
    let t = with_lab().await;
    t.incus.add_to_profile("lab", "eth0", eth0());
    t.incus.set_network("lab", "incusbr0", "physical");
    needs_a_code(t, "a card of the host").await;

    // Only the kept version gets it, as `web` sets the key itself.
    let t = with_lab().await;
    t.incus.edit("web", |web| {
        web["config"]["security.privileged"] = "false".into();
    });
    t.incus.set_in_profile("lab", "security.privileged", "true");
    needs_a_code(t, "the kept version").await;
}

#[tokio::test]
async fn a_move_that_opens_nothing_new_needs_no_code() {
    let mut t = with_lab().await;
    for project in ["default", "lab"] {
        t.incus
            .set_in_profile(project, "security.privileged", "true");
        t.incus.set_network(project, "incusbr0", "physical");
    }
    t.incus.add_to_profile("lab", "eth0", eth0());
    let reply = move_web(&t, "default", "lab").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "success", "{job}");
}

#[tokio::test]
async fn what_cannot_move_is_refused() {
    let t = with_media().await;
    let conflict = StatusCode::CONFLICT;
    move_refused(&t, "default", "default", StatusCode::BAD_REQUEST).await;
    move_refused(&t, "default", "a/b", StatusCode::BAD_REQUEST).await;
    move_refused(&t, "default", "nope", StatusCode::NOT_FOUND).await;
    move_refused(&t, "media", "default", StatusCode::NOT_FOUND).await;

    t.incus.edit("web", |web| web["status"] = "Running".into());
    let why = move_refused(&t, "default", "media", conflict).await;
    assert!(why.contains("stop"), "{why}");
    t.incus.edit("web", |web| web["status"] = "Stopped".into());

    // The name of either is taken there.
    let clean = t.incus.instances();
    for name in ["web", "web-old"] {
        t.incus.add_oci(&kept_as("media", name), OLD);
        let why = move_refused(&t, "default", "media", conflict).await;
        assert!(why.contains(name) && why.contains("media"), "{why}");
        t.incus.set_instances(clean.clone());
    }

    // An update that was cut short: before and after `web` was replaced.
    t.incus.add_oci("web-new", NEW);
    t.incus.edit("web-new", |new| {
        new["status"] = "Stopped".into();
        new["config"]["user.incusui.new_for"] = "web".into();
    });
    let why = move_refused(&t, "default", "media", conflict).await;
    assert!(why.contains("roll"), "{why}");
    t.incus.set_instances(clean.clone());
    for mark in ["user.incusui.new_for", "user.incusui.previous_of"] {
        t.incus
            .edit("web", |web| web["config"][mark] = "web".into());
        let why = move_refused(&t, "default", "media", conflict).await;
        assert!(why.contains("roll"), "{why}");
        t.incus.set_instances(clean.clone());
    }
}

/// `web-old` moved and `web` didn't: it goes back.
#[tokio::test]
async fn a_failed_move_leaves_both_where_they_were() {
    let mut t = with_media().await;
    let before = t.incus.instances();
    t.incus.fail_next("GET", "move:web:", "no space");
    let reply = move_web(&t, "default", "media").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "failure", "{job}");
    // Of two that move, it says which one can't.
    let why = job["message"].as_str().unwrap();
    assert!(
        why.starts_with("web: ") && why.contains("no space"),
        "{why}"
    );
    assert_eq!(t.incus.instances(), before);
}

/// Wherever the link is lost, the move is finished or undone.
#[tokio::test]
async fn a_lost_link_does_not_split_the_two() {
    // What is read before the answer isn't the job's.
    let mut t = with_media().await;
    let reply = move_web(&t, "default", "media").await;
    ended(&mut t, reply).await;
    let calls = t.env.fake.calls().into_iter();
    let reads = calls
        .filter(|call| call.path != LIST)
        .take_while(|call| call.method == "GET")
        .count();
    for fault in [Fault::DropBefore, Fault::DropAfter] {
        for n in 0.. {
            let mut t = with_media().await;
            t.incus.fault_at(reads + n, fault);
            let (status, reply) = move_web(&t, "default", "media").await;
            assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
            let job = t.finished(reply["job_id"].as_str().unwrap()).await;
            assert_eq!(job["state"], "success", "{fault:?} {n}: {job}");
            let after = t.incus.instances();
            assert_eq!(
                after.keys().collect::<Vec<_>>(),
                ["media_web", "media_web-old"],
                "{fault:?} {n}"
            );
            if t.incus.take_fault() {
                break;
            }
        }
    }
}

/// The hub died between the two moves: the kept one is there already.
#[tokio::test]
async fn a_move_cut_short_can_go_on() {
    let mut t = with_media().await;
    let mut instances = t.incus.instances();
    let old = instances.remove("web-old").unwrap();
    instances.insert("media_web-old".into(), old);
    t.incus.set_instances(instances);
    let reply = move_web(&t, "default", "media").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    let after = t.incus.instances();
    assert_eq!(
        after.keys().collect::<Vec<_>>(),
        ["media_web", "media_web-old"]
    );
}

#[tokio::test]
async fn a_move_locks_its_names_in_both() {
    let mut t = with_media().await;
    t.incus.hold_next("move:web-old:");
    let (_, reply) = move_web(&t, "default", "media").await;
    wait_until_async(|| async { t.incus.is_holding() }).await;
    for project in ["default", "media"] {
        let url = format!("{}?project={project}", t.url("web", "rollback"));
        let (status, reply) = t.env.hub.post(&url, json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{project}: {reply}");
    }
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
}

/// A `.rdp` file opens an instance of one project.
#[tokio::test]
async fn a_move_revokes_the_rdp_files() {
    let mut t = add_media(setup_without_cache().await);
    let (db, host) = (t.env.hub.state.db.clone(), t.env.host.clone());
    let files = [
        ("default", "web", 0),
        ("default", "web-old", 0),
        ("media", "web", 0),
        ("default", "db", 1),
        ("media", "db", 1),
    ];
    for (project, name, _) in files {
        store::create_saved_token(&db, &host, project, name, 3389, "a", 0, None)
            .await
            .unwrap();
    }
    let mut revoked = t.env.hub.state.rdp.subscribe_revokes();
    let reply = move_web(&t, "default", "media").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "success", "{job}");
    for (project, name, left) in files {
        let list = store::list_tokens(&db, &host, project, name).await.unwrap();
        assert_eq!(list.len(), left, "{project} {name}");
    }
    assert!(revoked.try_recv().is_ok(), "nobody connected was told");
}

#[tokio::test]
async fn a_move_that_cannot_revoke_does_nothing() {
    let mut t = with_media().await;
    let db = t.env.hub.state.db.clone();
    sqlx::query("ALTER TABLE rdp_tokens RENAME TO elsewhere")
        .execute(&db)
        .await
        .unwrap();
    let before = t.incus.instances();
    let reply = move_web(&t, "default", "media").await;
    let job = ended(&mut t, reply).await;
    assert_eq!(job["state"], "failure", "{job}");
    assert!(job["message"].as_str().unwrap().contains(".rdp"), "{job}");
    assert_eq!(t.incus.instances(), before);
}
