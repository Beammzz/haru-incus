//! Instances of Incus projects other than `default`, against a fake Incus that
//! keeps state.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use futures_util::StreamExt;
use serde_json::{Value, json};
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};
use server::projects::Project;
use tokio_tungstenite::tungstenite::Message;

mod common;

use common::hub::{Auth, T, Ws, serve, try_connect_to, wait_until};
use common::incus::{FakeIncus, LIST, TOO_LARGE, env, kept_as, sync, wait_until_async};
use common::oci::{NEW, OLD, Test, setup};

/// A host with a `web` in `default` and one in `media`.
async fn two_webs() -> Test {
    let t = setup().await;
    t.incus.add_oci(&kept_as("media", "web"), OLD);
    // Both have the same port, which only one can have.
    t.incus.edit("media_web", |web| {
        web["devices"]["port-tcp-8080"]["listen"] = "tcp:0.0.0.0:8081".into();
    });
    t.env.fake.lifecycle("instance-created");
    t.env.wait_instances(2).await;
    t
}

fn projects(list: &[Value]) -> Vec<(&str, &str)> {
    list.iter()
        .map(|i| (i["project"].as_str().unwrap(), i["name"].as_str().unwrap()))
        .collect()
}

async fn next(ws: &mut Ws) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Message::Text(text) = ws.next().await.expect("the socket ended").unwrap() {
                return serde_json::from_str(&text).unwrap();
            }
        }
    })
    .await
    .expect("no message within 5 s")
}

/// The next message of this type.
async fn next_of(ws: &mut Ws, kind: &str) -> Value {
    loop {
        let message = next(ws).await;
        if message["type"] == kind {
            return message;
        }
    }
}

/// Do it to the `web` of `media`, and give the finished job.
async fn done(t: &Test, method: Method, path: &str, body: Option<Value>) -> Value {
    let hub = &t.env.hub;
    let url = format!("/api/v1/hosts/{}/instances/web{path}", t.env.host);
    let url = format!("{url}?project=media");
    let (status, reply) = hub
        .request(method, &url, Some(&hub.session), &[], body)
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{path}: {reply}");
    t.env.finished(reply["job_id"].as_str().unwrap()).await
}

#[test]
fn a_project_is_added_to_a_path() {
    let media = Project::named("my media").unwrap();
    assert_eq!(media.path("/1.0/x"), "/1.0/x?project=my%20media");
    assert_eq!(media.path("/1.0/x?a=1"), "/1.0/x?a=1&project=my%20media");
    assert_eq!(media.key("web"), "my media/web");
    let default = Project::default();
    assert_eq!(Project::named("default"), Some(default.clone()));
    assert_eq!(default.path("/1.0/x"), "/1.0/x");
    assert_eq!(default.key("web"), "web");
    for bad in ["", "a/b", "a\nb", &"a".repeat(64)] {
        assert_eq!(Project::named(bad), None, "{bad:?}");
    }
}

#[tokio::test]
async fn the_list_has_every_project() {
    let t = two_webs().await;
    let list = t.env.instances("").await;
    assert_eq!(projects(&list), [("default", "web"), ("media", "web")]);

    // One that is gone takes nothing of the other's.
    let addr = serve(&t.env.hub).await;
    let mut ws = try_connect_to(addr, "/api/v1/events", Auth::Bearer(&t.env.hub.session))
        .await
        .unwrap();
    let mut instances = t.incus.instances();
    instances.remove("media_web");
    t.incus.set_instances(instances);
    t.env.fake.lifecycle("instance-deleted");
    assert_eq!(
        next_of(&mut ws, "instance.removed").await,
        json!({"type": "instance.removed", "host_id": t.env.host, "project": "media", "name": "web"})
    );
    let list = t.env.instances("").await;
    assert_eq!(projects(&list), [("default", "web")]);
}

/// With enough snapshots the whole list is more than the agent passes on.
#[tokio::test]
async fn a_long_list_is_read_one_by_one_in_each_project() {
    let env = env(|call| match call.path.as_str() {
        LIST | "/1.0/instances/web?recursion=1" => (TOO_LARGE, Value::Null),
        "/1.0/instances?all-projects=true" => sync(json!([
            "/1.0/instances/web",
            "/1.0/instances/web?project=media",
        ])),
        "/1.0/instances/web" => sync(json!({"name": "web", "project": "default"})),
        "/1.0/instances/web?project=media" => sync(json!({"name": "web", "project": "media"})),
        "/1.0/instances/web/state" | "/1.0/instances/web/state?project=media" => sync(json!({})),
        path => panic!("unexpected {path}"),
    })
    .await;
    let list = env.wait_instances(2).await;
    assert_eq!(projects(&list), [("default", "web"), ("media", "web")]);
}

#[tokio::test]
async fn an_action_stays_in_its_project() {
    let t = two_webs().await;
    let job = done(
        &t,
        Method::POST,
        "/actions",
        Some(json!({"action": "stop"})),
    )
    .await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(
        (&job["project"], &job["target"]),
        (&json!("media"), &json!("web"))
    );
    assert_eq!(
        t.writes(),
        ["PUT /1.0/instances/web/state?project=media stop"]
    );
    assert_eq!(t.incus.instance("media_web")["status"], "Stopped");
    assert_eq!(t.incus.instance("web")["status"], "Running");

    // The history has it too, and a job in `default` says nothing.
    let id = t.env.action("web", json!({"action": "stop"})).await.1["job_id"].clone();
    let own = t.env.finished(id.as_str().unwrap()).await;
    assert_eq!(own.get("project"), None);
    wait_until_async(|| async {
        let (_, page) = t.env.hub.get("/api/v1/tasks").await;
        let tasks = page["tasks"].as_array().unwrap();
        let project = |id: &Value| tasks.iter().find(|task| task["id"] == *id);
        project(&job["id"]).is_some_and(|task| task["project"] == "media")
            && project(&id).is_some_and(|task| task.get("project").is_none())
    })
    .await;
}

/// Every call of what a page of an instance does names the project.
#[tokio::test]
async fn every_request_names_the_project() {
    let mut t = two_webs().await;
    let before = t.incus.instance("web");
    let seen = t.env.fake.calls().len();
    let base = format!("/api/v1/hosts/{}/instances/web", t.env.host);
    for path in ["", "/snapshots", "/oci/update-check"] {
        let (status, body) = t.env.hub.get(&format!("{base}{path}?project=media")).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        if path.is_empty() {
            assert_eq!(body["summary"]["project"], "media");
        }
    }
    let snap = Some(json!({"name": "mine"}));
    done(&t, Method::POST, "/snapshots", snap).await;
    done(&t, Method::POST, "/snapshots/mine/restore", None).await;
    done(&t, Method::DELETE, "/snapshots/mine", None).await;
    for what in ["update", "rollback"] {
        let (_, reply) = t
            .env
            .hub
            .post(&format!("{base}/oci/{what}?project=media"), json!({}))
            .await;
        let job = t.finished(reply["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "success", "{what}: {job}");
        assert_eq!(job["project"], "media");
    }
    done(
        &t,
        Method::POST,
        "/actions",
        Some(json!({"action": "stop"})),
    )
    .await;
    done(&t, Method::DELETE, "", None).await;
    assert_eq!(t.incus.instance("media_web"), Value::Null);
    assert_eq!(t.incus.instance("web"), before);
    for call in &t.env.fake.calls()[seen..] {
        let alike = call.path == LIST || call.path.starts_with("/1.0/operations/");
        assert!(alike || call.path.contains("project=media"), "{call:?}");
    }
}

#[tokio::test]
async fn a_swap_locks_only_its_own_project() {
    let mut t = two_webs().await;
    t.incus.hold_next("stop:media_web:");
    let url = |what: &str| format!("{}?project=media", t.url("web", what));
    let (_, reply) = t.env.hub.post(&url("update"), json!({})).await;
    wait_until(|| t.incus.is_holding()).await;
    let (status, _) = t.env.hub.post(&url("rollback"), json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, reply2) = t.env.action("web", json!({"action": "restart"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply2}");
    let job = t.env.finished(reply2["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    t.incus.release();
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    let digest = |name: &str| t.incus.instance(name)["config"]["user.incusui.digest"].clone();
    assert_eq!(
        (digest("web"), digest("media_web")),
        (OLD.into(), NEW.into())
    );
    assert!(!t.incus.instance("media_web-old").is_null());
    assert!(t.incus.instance("web-old").is_null());
}

#[tokio::test]
async fn a_new_container_is_made_in_the_project() {
    let t = setup().await;
    let body = json!({
        "kind": "oci", "name": "api", "registry": "docker.io", "image": "nginx", "tag": "alpine",
        "env": [], "ports": [], "volumes": [],
    });
    let url = format!("/api/v1/hosts/{}/instances?project=media", t.env.host);
    let (status, reply) = t.env.hub.post(&url, body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = t.env.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(t.incus.instance("media_api")["status"], "Running");
    assert_eq!(t.env.fake.count("GET", "/1.0/profiles/default"), 0);
}

#[tokio::test]
async fn a_bad_project_is_refused() {
    let t = setup().await;
    let base = format!("/api/v1/hosts/{}", t.env.host);
    for path in ["/instances/web", "/options", "/instances/web/snapshots"] {
        for bad in ["a%2Fb", "", "a%0Ab", &"a".repeat(64)] {
            let (status, body) = t.env.hub.get(&format!("{base}{path}?project={bad}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {bad}: {body}");
            assert_eq!(body["error"]["code"], "bad_request");
        }
    }
}

#[tokio::test]
async fn usage_is_by_project() {
    let web = |project: &str, used: u64| {
        json!({
            "name": "web", "project": project, "last_used_at": "a",
            "state": {"status": "Running", "cpu": {"usage": 1}, "memory": {"usage": used}},
        })
    };
    let records = json!([web("default", 5), web("media", 7)]);
    let env = env(move |_| sync(records.clone())).await;
    env.wait_instances(2).await;
    let (_, usage) = env.hub.get("/api/v1/metrics/instances").await;
    let usage: Vec<_> = usage.as_array().unwrap().iter().collect();
    let used = |i: usize| {
        (
            usage[i]["project"].as_str(),
            usage[i]["memory_used"].as_u64(),
        )
    };
    assert_eq!(usage.len(), 2);
    assert_eq!(used(0), (Some("default"), Some(5)));
    assert_eq!(used(1), (Some("media"), Some(7)));
}

#[tokio::test]
async fn an_api_key_stays_in_default() {
    let t = two_webs().await;
    let hub = &t.env.hub;
    let key = NewKey {
        name: "all".into(),
        hosts: KeyHosts::All,
        permissions: Permissions {
            hosts: ReadLevel::Read,
            instances: Level::Write,
            settings: ReadLevel::Read,
            logs: ReadLevel::Read,
            system_logs: ReadLevel::Read,
            snippets: Level::Write,
            updates: Level::Write,
            delete: true,
            shell: true,
        },
        host_shell_until: Some(T as i64 + 1000),
        expires_at: T as i64 + 2000,
    };
    let (_, token) = store::create(&hub.state.db, &key, T as i64).await.unwrap();
    let addr = serve(hub).await;
    let mut ws = try_connect_to(addr, "/api/v1/events", Auth::Bearer(&token))
        .await
        .unwrap();

    for path in ["/instances", "/metrics/instances"] {
        let (status, list) = hub
            .api(Method::GET, &format!("/api/v1{path}"), Some(&token))
            .await;
        assert_eq!(status, StatusCode::OK);
        for entry in list.as_array().unwrap() {
            assert_eq!(entry["project"], "default", "{path}");
        }
    }
    let base = format!("/api/v1/hosts/{}", t.env.host);
    // The cache reads its list at any time.
    let calls = || {
        let calls = t.env.fake.calls();
        calls.iter().filter(|c| c.path != LIST).count()
    };
    let sent = calls();
    // However it is written.
    for query in [
        "project=media",
        "project=default&project=media",
        "p%72oject=media",
    ] {
        for (method, path) in [
            (Method::GET, "/instances/web"),
            (Method::GET, "/options"),
            (Method::POST, "/instances/web/actions"),
            (Method::DELETE, "/instances/web"),
            (Method::GET, "/instances/web/shell"),
            (Method::GET, "/instances/web/files"),
        ] {
            let (status, body) = hub
                .api(method, &format!("{base}{path}?{query}"), Some(&token))
                .await;
            let code = body["error"]["code"].as_str().unwrap_or_default();
            assert!(
                (status, code) == (StatusCode::FORBIDDEN, "key_forbidden"),
                "{path}?{query}: {status} {body}"
            );
        }
    }
    assert_eq!(calls(), sent);

    // It hears nothing of the job, and can't read it.
    let job = done(
        &t,
        Method::POST,
        "/actions",
        Some(json!({"action": "stop"})),
    )
    .await;
    let path = format!("/api/v1/jobs/{}", job["id"].as_str().unwrap());
    let (status, _) = hub.api(Method::GET, &path, Some(&token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    t.env.action("web", json!({"action": "stop"})).await;
    let heard = next_of(&mut ws, "job.updated").await;
    assert_eq!(heard["job"].get("project"), None, "{heard}");

    // Its own project it may name.
    let (status, _) = hub
        .api(
            Method::GET,
            &format!("{base}/instances/web?project=default"),
            Some(&token),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn events_name_the_project() {
    let incus = FakeIncus::default();
    let env = env(incus.handler()).await;
    let addr = serve(&env.hub).await;
    let mut ws = try_connect_to(addr, "/api/v1/events", Auth::Bearer(&env.hub.session))
        .await
        .unwrap();
    let send = |project: &str, action: &str, source: &str| {
        let data = json!({
            "type": "lifecycle", "project": project,
            "metadata": {"action": action, "source": source},
        });
        env.fake.events.send(data).unwrap();
    };
    send(
        "media",
        "instance-started",
        "/1.0/instances/web?project=media",
    );
    assert_eq!(
        next_of(&mut ws, "instance.changed").await,
        json!({"type": "instance.changed", "host_id": env.host, "project": "media", "name": "web"})
    );
    send("media", "storage-volume-created", "/1.0/x?project=media");
    next_of(&mut ws, "storage.changed").await;
}
