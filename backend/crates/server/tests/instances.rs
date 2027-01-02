//! The instance cache, actions and jobs over the real agent listener. The
//! agent is a hand-rolled WebSocket client that plays Incus.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::hosts::status::HostStatus;
use server::instances::cache;
use server::instances::model::{InstanceSummary, Kind, summaries};
use server::instances::network::NetworkRole;

mod common;

use common::hub::{Hub, T, at, wait_until};
use common::incus::{
    Env, Fake, FakeIncus, LIST, NEVER, TOO_LARGE, env, fixture, incus, operation, sync,
    wait_until_async,
};
use common::tls::AgentCert;

#[test]
fn map_fixture_to_summaries() {
    let all = summaries("h1", "web-1", &fixture());
    let by = |name: &str| all.iter().find(|i| i.name == name).unwrap();
    assert_eq!(all.len(), 4);
    assert!(
        all.iter()
            .all(|i| i.host_id == "h1" && i.host_name == "web-1" && !i.stale)
    );

    let container = by("App-CT");
    assert_eq!(container.kind, Kind::Container);
    assert_eq!(container.status, "Running");
    // The global IPv4 of each NIC; not lo, link-local or IPv6.
    assert_eq!(container.ipv4, ["192.0.2.10", "192.0.2.11"]);
    let networks = |i: &InstanceSummary| -> Vec<(String, NetworkRole)> {
        let rows = i.networks.iter();
        rows.map(|n| (format!("{} {}", n.nic, n.address), n.role))
            .collect()
    };
    assert_eq!(
        networks(container),
        [
            ("eth0 192.0.2.10".into(), NetworkRole::Main),
            ("wt0 192.0.2.11".into(), NetworkRole::Vpn),
        ]
    );
    assert_eq!(
        container.image.as_deref(),
        Some("Debian trixie amd64 (20261218_05:24)")
    );

    let vm = by("Linux-VM");
    assert_eq!(vm.kind, Kind::Vm);
    assert_eq!(vm.ipv4, ["192.0.2.12"]);
    assert_eq!(
        networks(vm),
        [("enp5s0 192.0.2.12".into(), NetworkRole::Main)]
    );

    // Stopped: no state, no addresses, no image description.
    let windows = by("Win-VM");
    assert_eq!(
        (windows.kind, windows.status.as_str()),
        (Kind::Vm, "Stopped")
    );
    assert!(windows.ipv4.is_empty());
    assert_eq!(windows.image, None);

    // An OCI instance is a container to Incus; its config says what it is.
    let oci = by("oci-probe");
    assert_eq!(oci.kind, Kind::Oci);
    assert_eq!(oci.status, "Stopped");
    assert_eq!(
        oci.image.as_deref(),
        Some("docker.io/library/hello-world (OCI)")
    );

    let json = serde_json::to_value(oci).unwrap();
    assert_eq!(json["kind"], "oci");
    assert_eq!(serde_json::to_value(vm).unwrap()["kind"], "vm");
    assert_eq!(
        serde_json::to_value(container).unwrap()["kind"],
        "container"
    );
}

#[test]
fn summaries_carry_the_update_marks() {
    let mut records = fixture();
    records[0]["config"]["user.incusui.previous_of"] = "web".into();
    records[1]["config"]["user.incusui.new_for"] = "web".into();
    let all = summaries("h1", "web-1", &records);
    let marks: Vec<_> = all
        .iter()
        .take(3)
        .map(|i| {
            let json = serde_json::to_value(i).unwrap();
            (json["previous_of"].clone(), json["new_for"].clone())
        })
        .collect();
    let (web, none) = (serde_json::json!("web"), serde_json::Value::Null);
    assert_eq!(
        marks,
        [
            (web.clone(), none.clone()),
            (none.clone(), web),
            (none.clone(), none),
        ]
    );
}

#[tokio::test]
async fn connecting_agent_fills_the_cache() {
    let env = env(incus(|_| panic!("unexpected request"))).await;
    let list = env.wait_instances(4).await;
    let names: Vec<_> = list.iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["App-CT", "Linux-VM", "Win-VM", "oci-probe"]);
    assert_eq!(list[0]["host_id"], env.host.as_str());
    assert_eq!(list[0]["host_name"], "web-1");
    assert_eq!(list[0]["stale"], false);

    // `host` filters by id; an unknown host has nothing.
    assert_eq!(env.instances(&format!("?host={}", env.host)).await.len(), 4);
    assert!(env.instances("?host=nope").await.is_empty());
    // Signed-in users only.
    let (status, _) = env.hub.api(Method::GET, "/api/v1/instances", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn offline_host_entries_are_stale() {
    let env = env(incus(|_| panic!("unexpected request"))).await;
    env.wait_instances(4).await;
    let cert2 = AgentCert::new();
    let other = env.hub.host("web-2", Some(&cert2)).await;

    // The link drops: the entries stay, flagged.
    env.hub.clock.advance(Duration::from_secs(31));
    env.hub.state.registry.sweep();
    env.hub
        .wait_status(&env.host, HostStatus::Offline { last_seen: at(T) })
        .await;
    wait_until_async(|| async { env.instances("").await.iter().all(|i| i["stale"] == true) }).await;
    let list = env.instances("").await;
    assert_eq!(list.len(), 4);
    assert_eq!(env.instances(&format!("?host={}", env.host)).await.len(), 4);
    assert!(env.instances(&format!("?host={other}")).await.is_empty());

    // Deleting the host drops its entries.
    let (status, _) = env
        .hub
        .api(
            Method::DELETE,
            &format!("/api/v1/hosts/{}", env.host),
            Some(&env.hub.session),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    wait_until_async(|| async { env.instances("").await.is_empty() }).await;
}

#[tokio::test]
async fn reconnecting_host_is_fresh_again() {
    let hub = Hub::new().await;
    cache::spawn_every(hub.state.clone(), NEVER);
    let cert = AgentCert::new();
    let host = hub.host("web-1", Some(&cert)).await;
    let first = Fake::new(
        hub.agent(&host, &cert).await,
        incus(|_| panic!("unexpected")),
    );
    let env = Env {
        hub,
        host,
        cert,
        fake: first,
    };
    env.wait_instances(4).await;

    env.hub.clock.advance(Duration::from_secs(31));
    env.hub.state.registry.sweep();
    wait_until_async(|| async { env.instances("").await.iter().all(|i| i["stale"] == true) }).await;

    let agent = env.hub.agent(&env.host, &env.cert).await;
    let _second = Fake::new(agent, incus(|_| panic!("unexpected")));
    wait_until_async(|| async {
        let list = env.instances("").await;
        list.len() == 4 && list.iter().all(|i| i["stale"] == false)
    })
    .await;
}

#[tokio::test]
async fn failed_refresh_flags_the_entries_stale() {
    let logs = common::capture_logs();
    let broken = Arc::new(Mutex::new(false));
    let flag = broken.clone();
    let env = env(move |call| {
        assert_eq!(call.path, LIST);
        if *flag.lock().unwrap() {
            (
                500,
                json!({"type": "error", "error": "boom", "error_code": 500}),
            )
        } else {
            sync(fixture())
        }
    })
    .await;
    env.wait_instances(4).await;
    *broken.lock().unwrap() = true;
    env.fake.lifecycle("instance-started");
    wait_until_async(|| async { env.instances("").await.iter().all(|i| i["stale"] == true) }).await;
    assert_eq!(env.instances("").await.len(), 4);
    // The reason is in the log, not lost.
    let log = logs.text();
    assert!(
        log.contains("WARN") && log.contains("incus_error") && log.contains("boom"),
        "{log}"
    );
    assert!(log.contains(&env.host), "{log}");
}

/// With enough snapshots the whole list is more than the agent passes on.
#[tokio::test]
async fn a_list_that_is_too_large_is_read_one_by_one() {
    let env = env(|call| {
        assert_eq!(call.method, "GET");
        if call.path.contains("recursion") {
            return (TOO_LARGE, Value::Null);
        }
        let all = fixture();
        let all = all.as_array().unwrap();
        let Some(path) = call.path.strip_prefix("/1.0/instances/") else {
            let names = all.iter().map(|r| r["name"].as_str().unwrap());
            let paths = names.chain(["gone"]).map(|n| format!("/1.0/instances/{n}"));
            return sync(paths.collect());
        };
        let name = path.trim_end_matches("/state");
        let Some(record) = all.iter().find(|r| r["name"] == name) else {
            let body = json!({"type": "error", "error": "Instance not found", "error_code": 404});
            return (404, body);
        };
        if path != name {
            return sync(record["state"].clone());
        }
        let mut record = record.clone();
        let fields = record.as_object_mut().unwrap();
        fields.remove("state");
        fields.remove("snapshots");
        sync(record)
    })
    .await;
    let list = env.wait_instances(4).await;
    let whole = summaries(&env.host, "web-1", &fixture());
    for instance in &list {
        let same = whole.iter().find(|i| instance["name"] == i.name.as_str());
        assert_eq!(*instance, serde_json::to_value(same.unwrap()).unwrap());
    }

    let url = format!("/api/v1/hosts/{}/instances/App-CT", env.host);
    let (status, detail) = env.hub.get(&url).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["running"]["processes"], 20);
}

#[tokio::test]
async fn lifecycle_event_triggers_refresh() {
    let two = Arc::new(AtomicUsize::new(0));
    let n = two.clone();
    let env = env(move |call| {
        assert_eq!(call.path, LIST);
        let mut all = fixture();
        all.as_array_mut()
            .unwrap()
            .truncate(1 + n.load(Ordering::SeqCst));
        sync(all)
    })
    .await;
    env.wait_instances(1).await;

    // Other events change nothing.
    let before = env.fake.count("GET", LIST);
    env.fake
        .events
        .send(json!({"type": "operation", "metadata": {"status": "Running"}}))
        .unwrap();
    // A new instance appears after a lifecycle event, without waiting 30 s.
    two.store(2, Ordering::SeqCst);
    env.fake.lifecycle("instance-created");
    let list = env.wait_instances(3).await;
    assert_eq!(list[2]["name"], "Win-VM");
    assert_eq!(env.fake.count("GET", LIST), before + 1);
}

#[tokio::test]
async fn lifecycle_bursts_do_not_pile_up_refreshes() {
    let env = env(incus(|_| panic!("unexpected request"))).await;
    env.wait_instances(4).await;
    let before = env.fake.count("GET", LIST);
    for _ in 0..50 {
        env.fake.lifecycle("instance-updated");
    }
    wait_until_async(|| async { env.fake.count("GET", LIST) > before }).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let refreshes = env.fake.count("GET", LIST) - before;
    assert!(refreshes < 50, "{refreshes} refreshes for 50 events");
}

#[tokio::test]
async fn periodic_refresh_runs() {
    let hub = Hub::new().await;
    cache::spawn_every(hub.state.clone(), Duration::from_millis(100));
    let cert = AgentCert::new();
    let host = hub.host("web-1", Some(&cert)).await;
    let agent = hub.agent(&host, &cert).await;
    let fake = Fake::new(agent, incus(|_| panic!("unexpected request")));
    wait_until(|| fake.count("GET", LIST) >= 3).await;
}

#[tokio::test]
async fn action_on_offline_host_is_409_now() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let host = hub.host("web-1", Some(&cert)).await;
    let path = format!("/api/v1/hosts/{host}/instances/web/actions");

    // Never connected.
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(1),
        hub.post(&path, json!({"action": "start", "force": false})),
    )
    .await
    .expect("must answer at once");
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "host_offline");

    // Connected, then gone.
    let agent = hub.agent(&host, &cert).await;
    drop(agent);
    hub.wait_status(&host, HostStatus::Offline { last_seen: at(T) })
        .await;
    let (status, body) = hub
        .post(&path, json!({"action": "stop", "force": true}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "host_offline");

    // An unknown host is another thing.
    let (status, body) = hub
        .post(
            "/api/v1/hosts/nope/instances/web/actions",
            json!({"action": "start"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn action_requests_are_validated() {
    let env = env(incus(|_| panic!("unexpected request"))).await;
    for (name, body) in [
        ("web", json!({"action": "explode"})),
        ("web", json!({})),
        ("web", json!({"action": "start", "force": "yes"})),
        ("..", json!({"action": "start"})),
        ("a%2Fb", json!({"action": "start"})),
        ("with%20space", json!({"action": "start"})),
        (&"a".repeat(64), json!({"action": "start"})),
    ] {
        let (status, body) = env.action(name, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}");
        assert_eq!(body["error"]["code"], "bad_request");
    }
    // Nothing reached Incus.
    env.wait_instances(4).await;
    assert!(env.fake.calls().iter().all(|c| c.method == "GET"));

    // Cookie writes need the CSRF header, like the other writes.
    let (status, _) = env
        .hub
        .request(
            Method::POST,
            &format!("/api/v1/hosts/{}/instances/web/actions", env.host),
            None,
            &[("cookie", &format!("__Host-session={}", env.hub.session))],
            Some(json!({"action": "start"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// The record a start or restart reads first.
fn web() -> (u16, serde_json::Value) {
    sync(json!({"name": "web", "config": {}}))
}

fn state_path(name: &str) -> String {
    format!("/1.0/instances/{name}/state")
}

#[tokio::test]
async fn start_action_creates_job_that_succeeds() {
    let waits = Arc::new(AtomicUsize::new(0));
    let polls = waits.clone();
    let env = env(incus(move |call| {
        match (call.method.as_str(), call.path.as_str()) {
            ("PUT", "/1.0/instances/web/state") => (
                202,
                json!({
                    "type": "async", "status_code": 100,
                    "operation": "/1.0/operations/op1", "metadata": {"id": "op1"},
                }),
            ),
            ("GET", "/1.0/operations/op1/wait?timeout=30") => {
                // The first poll comes back still running.
                match polls.fetch_add(1, Ordering::SeqCst) {
                    0 => operation(103, ""),
                    _ => operation(200, ""),
                }
            }
            ("GET", "/1.0/instances/web") => web(),
            other => panic!("unexpected request {other:?}"),
        }
    }))
    .await;

    // `force` means nothing for start.
    let (status, body) = env
        .action("web", json!({"action": "start", "force": true}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let job_id = body["job_id"].as_str().unwrap();
    let job = env.finished(job_id).await;
    assert_eq!(job["state"], "success");
    assert_eq!(job["id"], job_id);
    assert_eq!(job["kind"], "instance.action");
    assert_eq!(job["host_id"], env.host.as_str());
    assert_eq!(waits.load(Ordering::SeqCst), 2);

    let put = env
        .fake
        .calls()
        .into_iter()
        .find(|c| c.method == "PUT")
        .unwrap();
    assert_eq!(put.path, state_path("web"));
    assert_eq!(put.body["action"], "start");
    assert_eq!(put.body["force"], false);
}

#[tokio::test]
async fn stop_and_restart_send_their_action_and_force() {
    let env = env(incus(|call| match call.method.as_str() {
        "PUT" => sync(json!({})),
        "GET" if call.path == "/1.0/instances/web" => web(),
        _ => panic!("unexpected request {call:?}"),
    }))
    .await;
    for (action, force) in [("stop", true), ("stop", false), ("restart", true)] {
        let (status, body) = env
            .action("web", json!({"action": action, "force": force}))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        // A sync reply needs no waiting.
        let job = env.finished(body["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "success");
    }
    let puts: Vec<_> = env
        .fake
        .calls()
        .into_iter()
        .filter(|c| c.method == "PUT")
        .collect();
    let sent: Vec<_> = puts
        .iter()
        .map(|c| {
            (
                c.body["action"].as_str().unwrap().to_owned(),
                c.body["force"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        sent,
        [
            ("stop".to_owned(), true),
            ("stop".to_owned(), false),
            ("restart".to_owned(), true)
        ]
    );
    // A missing `force` is false.
    let (status, _) = env.action("web", json!({"action": "stop"})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_until(|| env.fake.count("PUT", &state_path("web")) == 4).await;
    assert_eq!(env.fake.calls().last().unwrap().body["force"], false);
}

#[tokio::test]
async fn freeze_and_unfreeze_reach_incus() {
    let fake = FakeIncus::default();
    fake.add_oci("web", "sha256:aaaaaaaaaaaa");
    let env = env(fake.handler()).await;
    for (action, status) in [("freeze", "Frozen"), ("unfreeze", "Running")] {
        // `force` means nothing for these.
        let (code, body) = env
            .action("web", json!({"action": action, "force": true}))
            .await;
        assert_eq!(code, StatusCode::ACCEPTED, "{body}");
        let job = env.finished(body["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "success", "{job}");
        assert_eq!(fake.instance("web")["status"], status);
        let calls = env.fake.calls();
        let put = calls.iter().rfind(|c| c.method == "PUT").unwrap();
        assert_eq!(put.path, state_path("web"));
        let sent = json!({"action": action, "force": false, "timeout": 60});
        assert_eq!(put.body, sent);
        // What the list of tasks calls it by.
        let (_, tasks) = env.hub.get("/api/v1/tasks").await;
        assert!(
            tasks.to_string().contains(&format!("\"{action}\"")),
            "{tasks}"
        );
    }
}

#[tokio::test]
async fn pausing_a_stopped_one_fails_with_the_text_of_incus() {
    let fake = FakeIncus::default();
    fake.add_oci("web", "sha256:aaaaaaaaaaaa");
    fake.edit("web", |web| web["status"] = "Stopped".into());
    let env = env(fake.handler()).await;
    let (_, body) = env.action("web", json!({"action": "freeze"})).await;
    let job = env.finished(body["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "The instance isn't running");
}

#[tokio::test]
async fn failed_operation_sets_job_failure_with_message() {
    let env = env(incus(|call| match call.method.as_str() {
        "PUT" => (
            202,
            json!({"type": "async", "operation": "/1.0/operations/op9", "metadata": {}}),
        ),
        "GET" => operation(
            400,
            "Failed to run: /proc/self/exe forkstart: exit status 1",
        ),
        _ => panic!("unexpected request {call:?}"),
    }))
    .await;
    let (status, body) = env.action("web", json!({"action": "start"})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let job = env.finished(body["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(
        job["message"],
        "Failed to run: /proc/self/exe forkstart: exit status 1"
    );
}

#[tokio::test]
async fn incus_error_reply_fails_the_job_with_its_text() {
    let env = env(incus(|call| match call.method.as_str() {
        "PUT" => (
            400,
            json!({"type": "error", "error": "The instance is already running", "error_code": 400}),
        ),
        "GET" if call.path == "/1.0/instances/web" => web(),
        _ => panic!("unexpected request {call:?}"),
    }))
    .await;
    let (_, body) = env.action("web", json!({"action": "start"})).await;
    let job = env.finished(body["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "The instance is already running");
}

#[tokio::test]
async fn host_lost_while_waiting_fails_the_job() {
    let env = env(incus(|call| match call.method.as_str() {
        "PUT" => (
            202,
            json!({"type": "async", "operation": "/1.0/operations/op1", "metadata": {}}),
        ),
        // The operation never ends.
        _ => operation(103, ""),
    }))
    .await;
    let (_, body) = env.action("web", json!({"action": "start"})).await;
    let job_id = body["job_id"].as_str().unwrap();
    wait_until(|| env.fake.count("GET", "/1.0/operations/op1/wait?timeout=30") >= 2).await;

    env.hub.state.registry.remove(&env.host);
    let job = env.finished(job_id).await;
    assert_eq!(job["state"], "failure");
    assert_eq!(job["message"], "the host's agent is not connected");
}

#[tokio::test]
async fn finished_jobs_are_forgotten_after_an_hour() {
    let env = env(incus(|_| sync(json!({})))).await;
    let (_, body) = env.action("web", json!({"action": "start"})).await;
    let job_id = body["job_id"].as_str().unwrap().to_owned();
    env.finished(&job_id).await;

    let path = format!("/api/v1/jobs/{job_id}");
    env.hub.clock.advance(Duration::from_secs(3599));
    assert_eq!(env.hub.get(&path).await.0, StatusCode::OK);
    env.hub.clock.advance(Duration::from_secs(1));
    let (status, body) = env.hub.get(&path).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
    assert_eq!(
        env.hub.get("/api/v1/jobs/nope").await.0,
        StatusCode::NOT_FOUND
    );
}
