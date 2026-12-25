//! `GET /api/v1/tasks`: the history of what people started.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use futures_util::StreamExt;
use serde_json::{Value, json};
use server::clock::Clock;
use server::jobs::{JobStatus, NewJob};
use server::keys::access::{KeyHosts, Level, Permissions};
use server::keys::store::{self, NewKey};
use server::updates::{UpdateRunKind, UpdateRunState, UpdateRunSummary, UpdateScope};
use tokio::sync::oneshot;

mod common;

use common::hub::{Auth, Hub, serve, try_connect_to, wait_until};
use common::tls::AgentCert;
use common::updates::{connect_host, setup_hub};

const TASKS: &str = "/api/v1/tasks";

async fn tasks(hub: &Hub, query: &str) -> Value {
    let (status, body) = hub.get(&format!("{TASKS}{query}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn ids(page: &Value) -> Vec<String> {
    let tasks = page["tasks"].as_array().unwrap();
    tasks
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect()
}

/// A job as the hub that ran it left it in the database.
async fn row(hub: &Hub, id: &str, state: &str, started_at: i64) {
    sqlx::query(
        "INSERT INTO jobs (id, kind, host_id, host_name, target, state, started_at) \
         VALUES (?, 'instance.action', 'gone', 'homelab', 'web', ?, ?)",
    )
    .bind(id)
    .bind(state)
    .bind(started_at)
    .execute(&hub.state.db)
    .await
    .unwrap();
}

fn run(id: &str, host_id: &str, started_at: i64, by_key: bool) -> UpdateRunSummary {
    UpdateRunSummary {
        id: id.into(),
        host_id: host_id.into(),
        rollout_id: None,
        kind: UpdateRunKind::Update,
        scope: Some(UpdateScope::All),
        state: UpdateRunState::Succeeded,
        previous_system: None,
        target_system: None,
        message: None,
        started_at,
        finished_at: Some(started_at + 5),
        by_key,
    }
}

async fn add_run(hub: &Hub, run: &UpdateRunSummary) {
    server::updates::store::insert_run(&hub.state.db, run)
        .await
        .unwrap();
}

/// Wait until the end of job `id` is in the database.
async fn written(hub: &Hub, id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state: Option<String> = sqlx::query_scalar("SELECT state FROM jobs WHERE id = ?")
                .bind(id)
                .fetch_optional(&hub.state.db)
                .await
                .unwrap();
            if state.is_some_and(|s| s != "running") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the job's end was not written within 5 s");
}

async fn key(hub: &Hub) -> String {
    let now = server::auth::session::unix(hub.clock.now());
    let new = NewKey {
        name: "robot".into(),
        hosts: KeyHosts::All,
        permissions: Permissions {
            instances: Level::Write,
            updates: Level::Write,
            ..Permissions::default()
        },
        host_shell_until: None,
        expires_at: now + 24 * 60 * 60,
    };
    store::create(&hub.state.db, &new, now).await.unwrap().1
}

#[tokio::test]
async fn a_job_is_kept_with_its_end() {
    let hub = Hub::new().await;
    let host = hub.host("homelab", None).await;
    let now = server::auth::session::unix(hub.clock.now());
    let (end, ended) = oneshot::channel::<()>();
    let job = NewJob::new("instance.action", &host)
        .action("start")
        .target("web");
    let id = hub.state.jobs.spawn(job, async {
        ended.await.unwrap();
        Ok(())
    });
    let mut task = json!({
        "id": id, "kind": "instance.action", "action": "start", "host_id": host,
        "host_name": "homelab", "target": "web", "state": "running", "started_at": now,
    });
    assert_eq!(tasks(&hub, "").await, json!({"tasks": [task]}));

    hub.clock.advance(Duration::from_secs(3));
    end.send(()).unwrap();
    written(&hub, &id).await;
    task["state"] = json!("success");
    task["finished_at"] = json!(now + 3);
    assert_eq!(tasks(&hub, "").await, json!({"tasks": [task]}));

    // Also once the hub has forgotten the job itself.
    hub.clock.advance(Duration::from_secs(2 * 60 * 60));
    assert!(hub.state.jobs.get(&id).is_none());
    let failing = NewJob::new("instance.create", &host).target("db");
    let long = format!("no luck{}", "é".repeat(4000));
    let failed = hub.state.jobs.spawn(failing, async { Err(long) });
    written(&hub, &failed).await;
    let page = tasks(&hub, "").await;
    assert_eq!(page["tasks"][1], task);
    assert_eq!(page["tasks"][0]["state"], "failure");
    let message = page["tasks"][0]["message"].as_str().unwrap();
    assert!(message.starts_with("no luck") && message.len() <= 4096);
}

#[tokio::test]
async fn jobs_and_runs_are_one_list_newest_first() {
    let hub = Hub::new().await;
    let host = hub.host("homelab", None).await;
    row(&hub, "a", "success", 10).await;
    row(&hub, "c", "success", 20).await;
    row(&hub, "e", "failure", 30).await;
    add_run(&hub, &run("b-1", &host, 20, false)).await;
    add_run(&hub, &run("d", &host, 20, false)).await;

    let mut all = Vec::new();
    let mut query = "?limit=2".to_owned();
    for _ in 0..3 {
        let page = tasks(&hub, &query).await;
        all.extend(ids(&page));
        match page["next"].as_str() {
            Some(next) => query = format!("?limit=2&before={next}"),
            None => query.clear(),
        }
    }
    assert!(query.is_empty(), "the third page is the last");
    assert_eq!(all, ["e", "d", "c", "b-1", "a"]);

    let page = tasks(&hub, "?limit=2").await;
    assert_eq!(
        page["tasks"][1],
        json!({
            "id": "d", "kind": "host.update", "action": "all", "host_id": host,
            "host_name": "homelab", "state": "success", "started_at": 20, "finished_at": 25,
        })
    );
    assert_eq!(tasks(&hub, "?limit=5").await["next"], Value::Null);
}

#[tokio::test]
async fn limits() {
    let hub = Hub::new().await;
    for i in 0..60 {
        row(&hub, &format!("j{i}"), "success", i).await;
    }
    assert_eq!(ids(&tasks(&hub, "").await).len(), 50);
    assert_eq!(ids(&tasks(&hub, "?limit=200").await).len(), 60);
    for query in ["limit=0", "limit=201", "limit=x", "before=x", "before=x-1"] {
        let (status, body) = hub.get(&format!("{TASKS}?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(body["error"]["code"], "bad_request", "{query}");
    }
}

#[tokio::test]
async fn only_the_newest_are_kept() {
    let hub = Hub::new().await;
    let host = hub.host("homelab", None).await;
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10000) \
         INSERT INTO jobs (id, kind, host_id, host_name, state, started_at) \
         SELECT 'j' || i, 'instance.action', 'h', 'homelab', 'success', i FROM n",
    )
    .execute(&hub.state.db)
    .await
    .unwrap();
    let id = hub
        .state
        .jobs
        .spawn(NewJob::new("instance.action", &host), async { Ok(()) });
    written(&hub, &id).await;
    let (count, first): (i64, i64) = sqlx::query_as("SELECT COUNT(*), MIN(started_at) FROM jobs")
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_eq!((count, first), (10_000, 2));
}

#[tokio::test]
async fn a_restart_interrupts_running_jobs() {
    let hub = Hub::new().await;
    // What the hub before this one left.
    row(&hub, "cut-off", "running", 20).await;
    row(&hub, "done", "success", 10).await;
    let page = tasks(&hub, "").await;
    assert_eq!(page["tasks"][0]["state"], "interrupted");
    assert!(page["tasks"][0]["message"].is_string());
    assert_eq!(page["tasks"][0]["finished_at"], Value::Null);
    assert_eq!(page["tasks"][1]["state"], "success");
}

#[tokio::test]
async fn what_a_key_starts_is_no_task() {
    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert = AgentCert::new();
    let host = hub.host("phone-1", Some(&cert)).await;
    let mut agent = connect_host(&hub, &host, &cert, "phone-1", false, "/sys/a", "6.12").await;
    let key = key(&hub).await;
    let mut changes = hub.state.changes.subscribe();
    let mut next = async |kind: &str| loop {
        let event = serde_json::to_value(changes.recv().await.unwrap()).unwrap();
        if event["type"] == kind {
            return event;
        }
    };

    let action = format!("/api/v1/hosts/{host}/instances/web/actions");
    let start = json!({"action": "start"});
    let (status, _) = hub
        .request(Method::POST, &action, Some(&key), &[], Some(start.clone()))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let event = next("job.updated").await;
    assert_eq!(event["job"]["by_key"], true, "{event}");
    agent.req().await;

    let update = format!("/api/v1/hosts/{host}/update");
    let scope = Some(json!({"scope": "all"}));
    let ((status, res), _) = tokio::join!(
        hub.request(Method::POST, &update, Some(&key), &[], scope),
        agent.req(),
    );
    assert_eq!(status, StatusCode::ACCEPTED, "{res}");
    let event = next("update.run").await;
    assert_eq!(event["run"]["by_key"], true, "{event}");
    assert_eq!(tasks(&hub, "").await, json!({"tasks": []}));

    // A person's say nothing about it.
    let (status, res) = hub.post(&action, start).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{res}");
    let person = loop {
        let event = next("job.updated").await;
        if event["job"]["id"] == res["job_id"] {
            break event;
        }
    };
    assert_eq!(person["job"]["by_key"], Value::Null);
    assert_eq!(person["job"]["action"], "start");
    assert_eq!(person["job"]["target"], "web");
    assert_eq!(
        ids(&tasks(&hub, "").await),
        [res["job_id"].as_str().unwrap()]
    );
}

#[tokio::test]
async fn keys_cant_read_tasks() {
    let hub = Hub::new().await;
    let key = key(&hub).await;
    let (status, body) = hub.api(Method::GET, TASKS, Some(&key)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "key_forbidden");
    let (status, _) = hub.api(Method::GET, TASKS, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn history_outlives_its_host() {
    let hub = Hub::new().await;
    let host = hub.host("homelab", None).await;
    let job = NewJob::new("instance.delete", &host).target("web");
    let id = hub.state.jobs.spawn(job, async { Ok(()) });
    written(&hub, &id).await;
    let (status, _) = hub
        .api(
            Method::DELETE,
            &format!("/api/v1/hosts/{host}"),
            Some(&hub.session),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let page = tasks(&hub, "").await;
    assert_eq!(page["tasks"][0]["id"], json!(id));
    assert_eq!(page["tasks"][0]["host_name"], "homelab");
}

#[tokio::test]
async fn a_broken_database_doesnt_stop_a_job() {
    let hub = Hub::new().await;
    let host = hub.host("homelab", None).await;
    let addr = serve(&hub).await;
    let mut events = try_connect_to(addr, "/api/v1/events", Auth::Bearer(&hub.session))
        .await
        .unwrap();
    // Wait for the stream to be on.
    events.next().await.unwrap().unwrap();
    sqlx::query("DROP TABLE jobs")
        .execute(&hub.state.db)
        .await
        .unwrap();
    let id = hub
        .state
        .jobs
        .spawn(NewJob::new("instance.action", &host), async { Ok(()) });
    wait_until(|| hub.state.jobs.get(&id).unwrap().status == JobStatus::Success).await;
    let mut states = Vec::new();
    while states.len() < 2 {
        let message = events.next().await.unwrap().unwrap();
        let Ok(event) = serde_json::from_slice::<Value>(&message.into_data()) else {
            continue;
        };
        if event["type"] == "job.updated" {
            states.push(event["job"]["state"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(states, ["running", "success"]);
}

#[tokio::test]
async fn a_stale_row_shows_the_live_state() {
    let hub = Hub::new().await;
    let host = hub.host("homelab", None).await;
    // An end that cannot be written.
    sqlx::query("CREATE TRIGGER t BEFORE UPDATE ON jobs BEGIN SELECT RAISE(FAIL, 'full'); END")
        .execute(&hub.state.db)
        .await
        .unwrap();
    let jobs = &hub.state.jobs;
    let id = jobs.spawn(NewJob::new("instance.action", &host), async { Ok(()) });
    wait_until(|| jobs.get(&id).unwrap().status == JobStatus::Success).await;
    let page = tasks(&hub, "").await;
    assert_eq!(page["tasks"][0]["state"], "success", "{page}");
}
