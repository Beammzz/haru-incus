//! `/api/v1/updates` and the per-host update routes, through HTTP.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::updates::UpdateScope;

mod common;

use common::hub::{Hub, TestAgent, hello, res_ok};
use common::tls::AgentCert;
use common::updates::{check_reply, connect_host, connect_v2, res_err, setup_hub};

const OLD: &str = "/nix/store/old-system";
const KERNEL: &str = "/nix/store/k-old";
const CSRF: (&str, &str) = ("X-Incus-UI", "1");

async fn hub() -> Hub {
    setup_hub(Duration::from_secs(5)).await
}

/// A configured v3 host with a live agent.
async fn online_host(hub: &Hub, name: &str) -> (String, AgentCert, TestAgent) {
    let cert = AgentCert::new();
    let id = hub.host(name, Some(&cert)).await;
    let agent = connect_host(hub, &id, &cert, name, false, OLD, KERNEL).await;
    (id, cert, agent)
}

/// An online host whose agent says it has no updates configured.
async fn unconfigured_host(hub: &Hub, name: &str) -> (String, TestAgent) {
    let cert = AgentCert::new();
    let id = hub.host(name, Some(&cert)).await;
    let agent = hub.agent(&id, &cert).await;
    (id, agent)
}

async fn v2_host(hub: &Hub, name: &str) -> (String, TestAgent) {
    let cert = AgentCert::new();
    let id = hub.host(name, Some(&cert)).await;
    let agent = connect_v2(hub, &id, &cert, OLD).await;
    (id, agent)
}

/// Answer the next request, which must be `op`, and return its arguments.
async fn answer(agent: &mut TestAgent, op: &str, data: Value) -> Value {
    let (id, got, args) = agent.req().await;
    assert_eq!(got, op, "{args}");
    agent.send(&res_ok(id, data)).await;
    args
}

async fn refuse(agent: &mut TestAgent, op: &str, code: &str, message: &str) {
    let (id, got, args) = agent.req().await;
    assert_eq!(got, op, "{args}");
    agent.send(&res_err(id, code, message)).await;
}

fn assert_error(reply: &(StatusCode, Value), status: StatusCode, code: &str) {
    assert_eq!(
        (reply.0, reply.1["error"]["code"].as_str()),
        (status, Some(code)),
        "{}",
        reply.1
    );
}

fn path(host: &str, rest: &str) -> String {
    format!("/api/v1/hosts/{host}/{rest}")
}

/// Every route that writes to a host, with a good body.
fn host_writes(host: &str) -> [(String, Option<Value>); 6] {
    [
        (path(host, "update/preview"), Some(json!({"scope": "all"}))),
        (path(host, "update"), Some(json!({"scope": "all"}))),
        (path(host, "rollback"), Some(json!({}))),
        (path(host, "cleanup"), Some(json!({"generations": []}))),
        (path(host, "reboot"), None),
        (path(host, "shutdown"), None),
    ]
}

async fn send(hub: &Hub, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    hub.request(Method::POST, path, Some(&hub.session), &[], body)
        .await
}

/// Check `host` through the API and wait until the result is listed.
async fn check(hub: &Hub, host: &str, agent: &mut TestAgent) {
    let (status, _) = hub
        .post("/api/v1/updates/check", json!({"host_id": host}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    answer(
        agent,
        "host.update.check",
        check_reply(OLD, KERNEL, true, false),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while listed(hub, host).await["checked_at"].is_null() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the check did not settle");
}

/// The entry of `host` in `GET /updates`.
async fn listed(hub: &Hub, host: &str) -> Value {
    let (status, body) = hub.get("/api/v1/updates").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["host_id"] == host)
        .unwrap_or_else(|| panic!("{host} not listed in {body}"))
        .clone()
}

#[tokio::test]
async fn list_updates_includes_configured_unconfigured_offline_and_v2_agents() {
    let hub = hub().await;
    assert_error(
        &hub.api(Method::GET, "/api/v1/updates", None).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
    let (configured, _, mut agent) = online_host(&hub, "homelab").await;
    let (unconfigured, _a) = unconfigured_host(&hub, "phone-1").await;
    let offline = hub.host("phone-2", None).await;
    let (old, _b) = v2_host(&hub, "phone-3").await;
    check(&hub, &configured, &mut agent).await;

    let (status, body) = hub.get("/api/v1/updates").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["hosts"].as_array().unwrap().len(), 4);
    assert_eq!(body["active_rollout"], Value::Null);
    assert_eq!(body["last_rollout"], Value::Null);

    for (id, online, configured, too_old) in [
        (&configured, true, true, false),
        (&unconfigured, true, false, false),
        (&offline, false, false, false),
        (&old, true, false, true),
    ] {
        let host = listed(&hub, id).await;
        assert_eq!(host["online"], online, "{host}");
        assert_eq!(host["configured"], configured, "{host}");
        assert_eq!(host["agent_too_old"], too_old, "{host}");
        assert_eq!(host["active_run"], Value::Null);
    }
    let checked = listed(&hub, &configured).await;
    assert_eq!(checked["incus_ui_update"], true);
    assert_eq!(checked["inputs"][0]["name"], "incus-ui");
}

#[tokio::test]
async fn check_triggers_a_refresh_and_validates_its_target() {
    let hub = hub().await;
    let (host, _, mut agent) = online_host(&hub, "homelab").await;
    let (old, _b) = v2_host(&hub, "phone-1").await;
    let offline = hub.host("phone-2", None).await;

    // No host id: every online, configured host.
    let (status, _) = hub.post("/api/v1/updates/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    answer(
        &mut agent,
        "host.update.check",
        check_reply(OLD, KERNEL, false, false),
    )
    .await;

    for (id, status, code) in [
        ("nope", StatusCode::NOT_FOUND, "not_found"),
        (&offline, StatusCode::CONFLICT, "host_offline"),
        (&old, StatusCode::CONFLICT, "agent_too_old"),
    ] {
        let reply = hub
            .post("/api/v1/updates/check", json!({"host_id": id}))
            .await;
        assert_error(&reply, status, code);
    }
    let reply = hub
        .post("/api/v1/updates/check", json!({"host_id": 7}))
        .await;
    assert_error(&reply, StatusCode::BAD_REQUEST, "bad_request");
    let cookie = format!("__Host-session={}", hub.session);
    let reply = hub
        .request(
            Method::POST,
            "/api/v1/updates/check",
            None,
            &[("Cookie", &cookie)],
            Some(json!({"host_id": host})),
        )
        .await;
    assert_error(&reply, StatusCode::FORBIDDEN, "csrf");
}

#[tokio::test]
async fn preview_requires_session_and_returns_dry_run_data() {
    let hub = hub().await;
    let (host, _, mut agent) = online_host(&hub, "homelab").await;
    let url = path(&host, "update/preview");
    let body = json!({"scope": "incus_ui"});
    let reply = hub
        .request(Method::POST, &url, None, &[], Some(body.clone()))
        .await;
    assert_error(&reply, StatusCode::UNAUTHORIZED, "unauthorized");

    // A preview changes nothing, so an old session will do.
    hub.clock.advance(Duration::from_secs(11 * 60));
    let data = json!({
        "scope": "incus_ui",
        "inputs": [],
        "to_build": ["incus-ui-0.2.0"],
        "to_fetch": ["glibc-2.40"],
        "download_size": "1.2 MiB",
        "unpacked_size": "4.5 MiB",
        "raw_output": "these derivations will be built",
    });
    let (reply, args) = tokio::join!(
        hub.post(&url, body),
        answer(&mut agent, "host.update.preview", data.clone())
    );
    assert_eq!(args, json!({"scope": "incus_ui"}));
    assert_eq!(reply, (StatusCode::OK, data));

    let reply = hub.post(&url, json!({"scope": "everything"})).await;
    assert_error(&reply, StatusCode::BAD_REQUEST, "bad_request");

    for (code, status, want) in [
        ("busy", StatusCode::CONFLICT, "conflict"),
        ("not_configured", StatusCode::CONFLICT, "not_configured"),
        ("nix_failed", StatusCode::BAD_GATEWAY, "agent_error"),
    ] {
        let (reply, ()) = tokio::join!(
            hub.post(&url, json!({"scope": "all"})),
            refuse(&mut agent, "host.update.preview", code, "the agent says")
        );
        assert_error(&reply, status, want);
        assert_eq!(reply.1["error"]["message"], "the agent says");
    }

    let (reply, _) = tokio::join!(
        hub.post(&url, json!({"scope": "all"})),
        answer(&mut agent, "host.update.preview", json!({"scope": 1}))
    );
    assert_error(&reply, StatusCode::BAD_GATEWAY, "agent_error");
}

#[tokio::test]
async fn update_rollback_rollout_reboot_and_shutdown_require_fresh_totp_and_csrf() {
    let hub = hub().await;
    let (host, _, mut agent) = online_host(&hub, "homelab").await;
    check(&hub, &host, &mut agent).await;
    let writes = [
        (path(&host, "update"), Some(json!({"scope": "incus_ui"}))),
        (path(&host, "rollback"), Some(json!({}))),
        (
            "/api/v1/updates/rollout".to_owned(),
            Some(json!({"scope": "incus_ui"})),
        ),
        (path(&host, "reboot"), None),
        (path(&host, "shutdown"), None),
        (path(&host, "cleanup"), Some(json!({"generations": [1]}))),
    ];
    let cookie = format!("__Host-session={}", hub.session);
    for (url, body) in &writes {
        let reply = hub
            .request(Method::POST, url, None, &[], body.clone())
            .await;
        assert_error(&reply, StatusCode::UNAUTHORIZED, "unauthorized");
        let headers = [("Cookie", cookie.as_str())];
        let reply = hub
            .request(Method::POST, url, None, &headers, body.clone())
            .await;
        assert_error(&reply, StatusCode::FORBIDDEN, "csrf");
    }
    hub.clock.advance(Duration::from_secs(11 * 60));
    for (url, body) in &writes {
        let headers = [("Cookie", cookie.as_str()), CSRF];
        let reply = hub
            .request(Method::POST, url, None, &headers, body.clone())
            .await;
        assert_error(&reply, StatusCode::FORBIDDEN, "reauth_required");
    }

    // With a fresh code again, each goes through. Nothing above reached the
    // agent, or the first request here would not be the reboot.
    let fresh = server::auth::session::create(&hub.state.db, 1, hub.state.clock.now())
        .await
        .unwrap();
    let post = |url: &str, body: Option<Value>| {
        let (url, fresh) = (url.to_owned(), fresh.clone());
        let hub = &hub;
        async move {
            hub.request(Method::POST, &url, Some(&fresh), &[], body)
                .await
        }
    };

    for (url, op) in [
        (&writes[3].0, "host.reboot"),
        (&writes[4].0, "host.shutdown"),
    ] {
        let (status, body) = post(url, None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let job = format!("/api/v1/jobs/{}", body["job_id"].as_str().unwrap());
        answer(&mut agent, op, json!({})).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while hub.api(Method::GET, &job, Some(&fresh)).await.1["state"] != "success" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the job of {op} did not succeed"));
    }

    let (reply, args) = tokio::join!(
        post(&writes[2].0, writes[2].1.clone()),
        answer(&mut agent, "host.update.start", json!({}))
    );
    assert_eq!(reply.0, StatusCode::ACCEPTED, "{}", reply.1);
    assert_eq!(args["scope"], "incus_ui");
    let rollout_id = reply.1["rollout_id"].as_str().unwrap();
    let (_, overview) = hub.api(Method::GET, "/api/v1/updates", Some(&fresh)).await;
    assert_eq!(overview["active_rollout"]["id"], rollout_id);

    // Nothing else may start while it runs.
    for (url, body) in &writes {
        let reply = post(url, body.clone()).await;
        assert_error(&reply, StatusCode::CONFLICT, "conflict");
        assert_eq!(reply.1["error"]["message"], "a rollout is already running");
    }
}

#[tokio::test]
async fn get_run_returns_log_and_404_for_unknown() {
    let hub = hub().await;
    let (host, _, mut agent) = online_host(&hub, "homelab").await;
    let update = path(&host, "update");
    let (reply, args) = tokio::join!(
        hub.post(&update, json!({"scope": "all"})),
        answer(&mut agent, "host.update.start", json!({}))
    );
    assert_eq!(reply.0, StatusCode::ACCEPTED, "{}", reply.1);
    assert_eq!(args["scope"], UpdateScope::All.as_str());
    let run_id = reply.1["run_id"].as_str().unwrap().to_owned();
    assert_eq!(args["run_id"], run_id);
    let url = format!("/api/v1/updates/runs/{run_id}");

    answer(
        &mut agent,
        "host.update.status",
        json!({
            "run": {"state": "running", "previous_system": OLD},
            "log_chunk": "==> Building\n",
            "next_offset": 13,
            "current_system": OLD,
        }),
    )
    .await;
    // The next poll comes after the chunk is stored.
    let (_, op, _) = agent.req().await;
    assert_eq!(op, "host.update.status");

    let (status, run) = hub.get(&url).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["id"], run_id);
    assert_eq!(run["host_id"], host);
    assert_eq!(run["kind"], "update");
    assert_eq!(run["scope"], "all");
    assert_eq!(run["state"], "running");
    assert_eq!(run["rollout_id"], Value::Null);
    assert_eq!(run["log"], "==> Building\n");

    assert_error(
        &hub.get("/api/v1/updates/runs/run-nope").await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    assert_error(
        &hub.api(Method::GET, &url, None).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );
}

#[tokio::test]
async fn a_start_whose_reply_is_lost_is_still_accepted() {
    let hub = hub().await;
    let (host, _, mut agent) = online_host(&hub, "homelab").await;
    // The agent receives the start and never answers.
    let update = path(&host, "update");
    let (reply, _) = tokio::join!(hub.post(&update, json!({"scope": "all"})), agent.req());
    assert_eq!(reply.0, StatusCode::ACCEPTED, "{}", reply.1);
    let run_id = reply.1["run_id"].as_str().unwrap();
    assert_eq!(listed(&hub, &host).await["active_run"]["id"], run_id);
}

#[tokio::test]
async fn generations_and_rollback_errors_map_cleanly() {
    let hub = hub().await;
    let (host, _, mut agent) = online_host(&hub, "homelab").await;
    let generations = path(&host, "generations");
    let data = json!([{
        "number": 12,
        "system": OLD,
        "created_at": 1700000000,
        "current": true,
        "booted": true,
        "kernel": "6.12.0",
        "nixos_version": null,
    }]);
    let (reply, _) = tokio::join!(
        hub.get(&generations),
        answer(&mut agent, "host.generations", data.clone())
    );
    assert_eq!(reply, (StatusCode::OK, data));
    assert_error(
        &hub.api(Method::GET, &generations, None).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    );

    let rollback = path(&host, "rollback");
    for (code, status, want) in [
        ("not_found", StatusCode::NOT_FOUND, "not_found"),
        ("not_configured", StatusCode::CONFLICT, "not_configured"),
        ("busy", StatusCode::CONFLICT, "conflict"),
    ] {
        let (reply, ()) = tokio::join!(
            hub.post(&rollback, json!({"generation": 3})),
            refuse(&mut agent, "host.rollback", code, "the agent says")
        );
        assert_error(&reply, status, want);
        assert_eq!(reply.1["error"]["message"], "the agent says");
    }
    // A refused start leaves no run behind.
    assert_eq!(listed(&hub, &host).await["last_run"], Value::Null);
    let reply = hub.post(&rollback, json!({"generation": -1})).await;
    assert_error(&reply, StatusCode::BAD_REQUEST, "bad_request");

    let (reply, args) = tokio::join!(
        hub.post(&rollback, json!({"generation": 3})),
        answer(
            &mut agent,
            "host.rollback",
            json!({"target_system": "/nix/store/gen-3"})
        )
    );
    assert_eq!(reply.0, StatusCode::ACCEPTED, "{}", reply.1);
    assert_eq!(args["generation"], 3);
    assert_eq!(listed(&hub, &host).await["active_run"]["kind"], "rollback");

    // What the hub refuses without asking the agent.
    let offline = hub.host("phone-1", None).await;
    let (old, _b) = v2_host(&hub, "phone-2").await;
    for (id, status, code) in [
        ("nope", StatusCode::NOT_FOUND, "not_found"),
        (&offline, StatusCode::CONFLICT, "host_offline"),
        (&old, StatusCode::CONFLICT, "agent_too_old"),
    ] {
        assert_error(&hub.get(&path(id, "generations")).await, status, code);
        for (url, body) in host_writes(id) {
            assert_error(&send(&hub, &url, body).await, status, code);
        }
    }
}

#[tokio::test]
async fn reboot_and_shutdown_are_refused_when_not_configured_or_disabled() {
    let hub = hub().await;
    let (unconfigured, _a) = unconfigured_host(&hub, "phone-1").await;
    for what in ["reboot", "shutdown"] {
        let reply = send(&hub, &path(&unconfigured, what), None).await;
        assert_error(&reply, StatusCode::CONFLICT, "not_configured");
    }

    let cert = AgentCert::new();
    let disabled = hub.host("phone-2", Some(&cert)).await;
    let mut hello = hello(protocol::PROTOCOL_VERSION);
    hello.update_enabled = true;
    let mut agent = hub.raw_agent(&cert).await;
    agent.send(&protocol::AgentMsg::Hello(hello)).await;
    hub.wait_status(&disabled, server::hosts::status::HostStatus::Online)
        .await;
    for what in ["reboot", "shutdown"] {
        let reply = send(&hub, &path(&disabled, what), None).await;
        assert_error(&reply, StatusCode::CONFLICT, "reboot_disabled");
    }
}

#[tokio::test]
async fn a_bad_body_is_refused_without_naming_fields_it_does_not_have() {
    let hub = hub().await;
    let (host, _, _agent) = online_host(&hub, "homelab").await;
    let rollback = path(&host, "rollback");
    for (url, body, names_scope) in [
        // Misspelled: must not roll back to the default generation.
        (rollback.as_str(), json!({"generaton": 3}), false),
        (&rollback, json!({"generation": "3"}), false),
        ("/api/v1/updates/check", json!({"host_id": 3}), false),
        (
            "/api/v1/updates/rollout",
            json!({"scope": "everything"}),
            true,
        ),
        (&path(&host, "update"), json!({}), true),
        (&path(&host, "update/preview"), json!({}), true),
    ] {
        let reply = hub.post(url, body).await;
        assert_error(&reply, StatusCode::BAD_REQUEST, "bad_request");
        let message = reply.1["error"]["message"].as_str().unwrap();
        assert_eq!(message.contains("scope"), names_scope, "{url}: {message}");
    }
    assert_eq!(listed(&hub, &host).await["last_run"], Value::Null);
}

/// The job `id`, once it has ended.
async fn ended_job(hub: &Hub, id: &Value) -> Value {
    let job = format!("/api/v1/jobs/{}", id.as_str().unwrap());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, body) = hub.get(&job).await;
            if body["state"] != "running" {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the job did not end")
}

#[tokio::test]
async fn a_cleanup_shows_what_would_go_and_ends_with_the_hosts_run() {
    let hub = hub().await;
    let (host, _, mut agent) = online_host(&hub, "homelab").await;
    let url = path(&host, "cleanup");
    let run = |state: &str, error: Option<&str>| {
        json!({
            "run_id": "c", "kind": "cleanup", "scope": null, "state": state,
            "started_at": 1700000000, "finished_at": 1700000060, "previous_system": OLD,
            "target_system": null, "exit_code": 0, "error": error,
            "deleted": [3, 1], "freed": "4.2 GiB",
        })
    };
    let info = json!({
        "keep": 5, "automatic": true, "removable": [3, 1],
        "last": run("succeeded", None), "log": "done",
    });
    let (reply, _) = tokio::join!(
        hub.get(&url),
        answer(&mut agent, "host.cleanup.info", info.clone())
    );
    assert_eq!(reply.0, StatusCode::OK, "{}", reply.1);
    assert_eq!(
        reply.1,
        json!({
            "keep": 5, "automatic": true, "removable": [3, 1],
            "last": {
                "state": "succeeded", "automatic": false, "started_at": 1700000000,
                "finished_at": 1700000060, "deleted": [3, 1], "freed": "4.2 GiB",
                "error": null, "log": "done",
            },
        })
    );

    for (end, error) in [("succeeded", None), ("failed", Some("no space"))] {
        let (reply, args) = tokio::join!(
            hub.post(&url, json!({"generations": [3, 1]})),
            answer(&mut agent, "host.cleanup", json!({}))
        );
        assert_eq!(reply.0, StatusCode::ACCEPTED, "{}", reply.1);
        assert_eq!(args["generations"], json!([3, 1]));
        for state in ["running", end] {
            let status = json!({ "run": run(state, error) });
            let asked = answer(&mut agent, "host.update.status", status).await;
            assert_eq!(asked["run_id"], args["run_id"]);
        }
        let job = ended_job(&hub, &reply.1["job_id"]).await;
        assert_eq!(job["kind"], "host.cleanup");
        assert_eq!(job["message"].as_str(), error, "{job}");
    }

    // A hub of an older release can't read a run of this kind.
    let host = listed(&hub, &host).await;
    assert_eq!(
        (&host["active_run"], &host["last_run"]),
        (&Value::Null, &Value::Null)
    );
}

#[tokio::test]
async fn a_cleanup_that_cannot_start_says_why() {
    let hub = hub().await;
    let (host, _, mut agent) = online_host(&hub, "homelab").await;
    let url = path(&host, "cleanup");
    for (from_agent, code) in [
        ("unknown_op", "agent_too_old"),
        ("not_configured", "not_configured"),
        ("busy", "conflict"),
    ] {
        let (reply, ()) = tokio::join!(
            hub.post(&url, json!({"generations": []})),
            refuse(&mut agent, "host.cleanup", from_agent, "why")
        );
        assert_error(&reply, StatusCode::CONFLICT, code);
    }
    let (reply, ()) = tokio::join!(
        hub.get(&url),
        refuse(&mut agent, "host.cleanup.info", "unknown_op", "why")
    );
    assert_error(&reply, StatusCode::CONFLICT, "agent_too_old");
    for bad in [
        json!({}),
        json!({"generations": [-1]}),
        json!({"generations": [], "all": 1}),
    ] {
        let reply = hub.post(&url, bad).await;
        assert_error(&reply, StatusCode::BAD_REQUEST, "bad_request");
    }
}
