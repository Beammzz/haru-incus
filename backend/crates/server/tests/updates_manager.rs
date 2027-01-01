//! Tests for the hub update manager: SQLite persistence, log tailing,
//! disconnect tolerance, system verification, hub restart recovery, and rollouts.

use std::sync::Arc;
use std::time::Duration;

use protocol::AgentMsg;
use serde_json::{Value, json};
use server::agents::registry::Registry;
use server::agents::rpc::LinkTiming;
use server::clock::Clock;
use server::events::AppEvent;
use server::hosts::status::HostStatus;
use server::updates::{
    MAX_LOG_BYTES, RolloutState, RolloutSummary, UpdateRunKind, UpdateRunState, UpdateRunSummary,
    UpdateScope, UpdateTiming, Updates, store,
};
use tokio::sync::broadcast;

mod common;

use common::hub::{Hub, TestAgent, res_ok};
use common::tls::AgentCert;
use common::updates::{
    check_reply, connect_host, connect_v2, fast_timing, res_err, setup_hub, setup_hub_with,
    update_hello,
};

/// The same database and events under a new registry, listener and manager, as
/// after a restart of the hub process. The caller drops the old agents and
/// calls `updates.spawn()`.
async fn restart_hub(mut hub: Hub, verify_timeout: Duration) -> Hub {
    hub.state.registry = Arc::new(Registry::new(
        hub.state.clock.clone(),
        LinkTiming::default(),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    hub.addr = listener.local_addr().unwrap();
    hub.server.abort();
    hub.server = tokio::spawn(server::agents::listener::serve_with(
        listener,
        hub.state.clone(),
        server::agents::listener::Limits::default(),
    ));
    hub.state.updates = Arc::new(
        Updates::new(
            hub.state.db.clone(),
            hub.state.registry.clone(),
            hub.state.jobs.clone(),
            hub.state.clock.clone(),
            hub.state.changes.clone(),
        )
        .with_timing(fast_timing(verify_timeout)),
    );
    hub
}

async fn wait_for_event<T>(
    rx: &mut broadcast::Receiver<AppEvent>,
    mut f: impl FnMut(&AppEvent) -> Option<T>,
) -> T {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if let Some(val) = f(&ev) {
                        return val;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("event stream ended: {e}"),
            }
        }
    })
    .await
    .expect("expected AppEvent within 5 s")
}

async fn run_check_for_host(
    hub: &Hub,
    host_id: &str,
    agent: &mut TestAgent,
    current_system: &str,
    kernel: &str,
    incus_ui_update: bool,
    other_update: bool,
) {
    let mut rx = hub.state.changes.subscribe();
    hub.state
        .updates
        .trigger_check(Some(host_id.to_owned()))
        .await
        .unwrap();
    let (req_id, op, _) = agent.req().await;
    assert_eq!(op, "host.update.check");
    agent
        .send(&res_ok(
            req_id,
            check_reply(current_system, kernel, incus_ui_update, other_update),
        ))
        .await;
    wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateStatus { host_id: id } if id == host_id => Some(()),
        _ => None,
    })
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let ov = hub.state.updates.summary().await.unwrap();
        let h = ov.hosts.iter().find(|h| h.host_id == host_id).unwrap();
        if !h.checking && h.checked_at.is_some() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "check did not settle"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn watcher_streams_logs_survives_agent_disconnect_and_verifies_system() {
    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert = AgentCert::new();
    let host_id = hub.host("homelab", Some(&cert)).await;
    let mut agent = connect_host(
        &hub,
        &host_id,
        &cert,
        "homelab",
        false,
        "/nix/store/old-system",
        "/nix/store/k-old",
    )
    .await;
    let mut rx = hub.state.changes.subscribe();

    let start_task = {
        let updates = hub.state.updates.clone();
        let host_id = host_id.clone();
        tokio::spawn(async move {
            updates
                .start_update(&host_id, UpdateScope::IncusUi, None, false)
                .await
        })
    };
    let (id, op, args) = agent.req().await;
    assert_eq!(op, "host.update.start");
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    assert_eq!(args["scope"], "incus_ui");
    agent.send(&res_ok(id, json!({ "run_id": run_id }))).await;
    assert_eq!(start_task.await.unwrap().unwrap(), run_id);

    // First status poll delivers chunk 1 while still running.
    let (id, op, args) = agent.req().await;
    assert_eq!(op, "host.update.status");
    assert_eq!(args["run_id"], run_id);
    assert_eq!(args["log_offset"], 0);
    let chunk1 = "==> Building\n";
    agent
        .send(&res_ok(
            id,
            json!({
                "run": {
                    "run_id": run_id,
                    "kind": "update",
                    "scope": "incus_ui",
                    "state": "running",
                    "started_at": 1700000000,
                    "finished_at": null,
                    "previous_system": "/nix/store/old-system",
                    "target_system": null,
                    "exit_code": null,
                    "error": null,
                },
                "log_chunk": chunk1,
                "next_offset": chunk1.len(),
                "truncated": false,
                "current_system": "/nix/store/old-system",
                "booted_kernel": "/nix/store/k-old",
                "current_kernel": "/nix/store/k-old",
            }),
        ))
        .await;

    let got_chunk = wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateLog {
            run_id: r,
            host_id: h,
            chunk,
        } if r == &run_id && h == &host_id => Some(chunk.clone()),
        _ => None,
    })
    .await;
    assert_eq!(got_chunk, chunk1);

    // Drop the agent link to simulate restart during switch-to-configuration.
    drop(agent);
    hub.wait_status(
        &host_id,
        HostStatus::Offline {
            last_seen: hub.clock.now(),
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mid = hub.state.updates.get_run(&run_id).await.unwrap().unwrap();
    assert_eq!(mid.state, UpdateRunState::Running);

    // Reconnect agent reporting runner succeeded and new target system live.
    let mut agent = connect_host(
        &hub,
        &host_id,
        &cert,
        "homelab",
        false,
        "/nix/store/new-system",
        "/nix/store/k-new",
    )
    .await;
    let chunk2 = "==> Succeeded: /nix/store/new-system\n";
    let (id, op, args) = agent.req().await;
    assert_eq!(op, "host.update.status");
    assert_eq!(args["log_offset"], chunk1.len());
    agent
        .send(&res_ok(
            id,
            json!({
                "run": {
                    "run_id": run_id,
                    "kind": "update",
                    "scope": "incus_ui",
                    "state": "succeeded",
                    "started_at": 1700000000,
                    "finished_at": 1700000020,
                    "previous_system": "/nix/store/old-system",
                    "target_system": "/nix/store/new-system",
                    "exit_code": 0,
                    "error": null,
                },
                "log_chunk": chunk2,
                "next_offset": chunk1.len() + chunk2.len(),
                "truncated": false,
                "current_system": "/nix/store/new-system",
                "booted_kernel": "/nix/store/k-old",
                "current_kernel": "/nix/store/k-new",
            }),
        ))
        .await;

    // Post-update check is triggered after run succeeds.
    let (check_id, check_op, _) = agent.req().await;
    assert_eq!(check_op, "host.update.check");
    agent
        .send(&res_ok(
            check_id,
            check_reply("/nix/store/new-system", "/nix/store/k-new", false, false),
        ))
        .await;

    wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRun { run }
            if run.id == run_id && run.state == UpdateRunState::Succeeded =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    let detail = hub.state.updates.get_run(&run_id).await.unwrap().unwrap();
    assert_eq!(detail.state, UpdateRunState::Succeeded);
    assert_eq!(
        detail.target_system.as_deref(),
        Some("/nix/store/new-system")
    );
    assert_eq!(detail.log, format!("{chunk1}{chunk2}"));
    assert!(detail.finished_at.is_some());
}

#[tokio::test]
async fn watcher_verifies_when_agent_does_not_restart_and_updates_host_system() {
    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert = AgentCert::new();
    let host_id = hub.host("phone-2", Some(&cert)).await;
    let mut agent = connect_host(
        &hub,
        &host_id,
        &cert,
        "phone-2",
        false,
        "/nix/store/sys-v1",
        "/nix/store/k-v1",
    )
    .await;
    let mut rx = hub.state.changes.subscribe();

    let start_task = {
        let updates = hub.state.updates.clone();
        let host_id = host_id.clone();
        tokio::spawn(async move {
            updates
                .start_update(&host_id, UpdateScope::All, None, false)
                .await
        })
    };
    let (id, op, args) = agent.req().await;
    assert_eq!(op, "host.update.start");
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    agent.send(&res_ok(id, json!({ "run_id": run_id }))).await;
    assert_eq!(start_task.await.unwrap().unwrap(), run_id);

    // First status: runner succeeded, live symlink not flipped yet -> verifying.
    let (id, op, _) = agent.req().await;
    assert_eq!(op, "host.update.status");
    agent
        .send(&res_ok(
            id,
            json!({
                "run": {
                    "run_id": run_id,
                    "kind": "update",
                    "scope": "all",
                    "state": "succeeded",
                    "started_at": 1700000000,
                    "finished_at": 1700000010,
                    "previous_system": "/nix/store/sys-v1",
                    "target_system": "/nix/store/sys-v2",
                    "exit_code": 0,
                    "error": null,
                },
                "log_chunk": "done\n",
                "next_offset": 5,
                "truncated": false,
                "current_system": "/nix/store/sys-v1",
                "booted_kernel": "/nix/store/k-v1",
                "current_kernel": "/nix/store/k-v1",
            }),
        ))
        .await;

    wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRun { run }
            if run.id == run_id && run.state == UpdateRunState::Verifying =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // Second status on the SAME connection (no reconnect/restart): symlink flipped.
    let (id, op, _) = agent.req().await;
    assert_eq!(op, "host.update.status");
    agent
        .send(&res_ok(
            id,
            json!({
                "run": {
                    "run_id": run_id,
                    "kind": "update",
                    "scope": "all",
                    "state": "succeeded",
                    "started_at": 1700000000,
                    "finished_at": 1700000010,
                    "previous_system": "/nix/store/sys-v1",
                    "target_system": "/nix/store/sys-v2",
                    "exit_code": 0,
                    "error": null,
                },
                "log_chunk": "",
                "next_offset": 5,
                "truncated": false,
                "current_system": "/nix/store/sys-v2",
                "booted_kernel": "/nix/store/k-v1",
                "current_kernel": "/nix/store/k-v2",
            }),
        ))
        .await;

    let (check_id, check_op, _) = agent.req().await;
    assert_eq!(check_op, "host.update.check");
    agent
        .send(&res_ok(
            check_id,
            check_reply("/nix/store/sys-v2", "/nix/store/k-v2", false, false),
        ))
        .await;

    wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRun { run }
            if run.id == run_id && run.state == UpdateRunState::Succeeded =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    let hello = hub.state.registry.host(&host_id).unwrap().hello.unwrap();
    assert_eq!(hello.system.as_deref(), Some("/nix/store/sys-v2"));
    assert_eq!(hello.booted_kernel.as_deref(), Some("/nix/store/k-v1"));
    assert_eq!(hello.current_kernel.as_deref(), Some("/nix/store/k-v2"));
}

#[tokio::test]
async fn watcher_fails_if_host_never_reports_target_system_within_timeout() {
    let hub = setup_hub(Duration::from_millis(120)).await;
    let cert = AgentCert::new();
    let host_id = hub.host("homelab", Some(&cert)).await;
    let mut agent = connect_host(
        &hub,
        &host_id,
        &cert,
        "homelab",
        false,
        "/nix/store/sys-v1",
        "/nix/store/k-v1",
    )
    .await;
    let mut rx = hub.state.changes.subscribe();

    let start_task = {
        let updates = hub.state.updates.clone();
        let host_id = host_id.clone();
        tokio::spawn(async move {
            updates
                .start_update(&host_id, UpdateScope::IncusUi, None, false)
                .await
        })
    };
    let (id, op, args) = agent.req().await;
    assert_eq!(op, "host.update.start");
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    agent.send(&res_ok(id, json!({ "run_id": run_id }))).await;
    assert_eq!(start_task.await.unwrap().unwrap(), run_id);

    let responder_run_id = run_id.clone();
    let responder = tokio::spawn(async move {
        loop {
            let Ok(Some(msg)) =
                tokio::time::timeout(Duration::from_millis(200), agent.next()).await
            else {
                break;
            };
            let tokio_tungstenite::tungstenite::Message::Text(text) = msg else {
                continue;
            };
            let protocol::HubMsg::Req { id, op, .. } = serde_json::from_str(&text).unwrap() else {
                continue;
            };
            if op == "host.update.status" {
                agent
                    .send(&res_ok(
                        id,
                        json!({
                            "run": {
                                "run_id": responder_run_id,
                                "kind": "update",
                                "scope": "incus_ui",
                                "state": "succeeded",
                                "started_at": 1700000000,
                                "finished_at": 1700000005,
                                "previous_system": "/nix/store/sys-v1",
                                "target_system": "/nix/store/sys-target",
                                "exit_code": 0,
                                "error": null,
                            },
                            "log_chunk": "",
                            "next_offset": 0,
                            "truncated": false,
                            "current_system": "/nix/store/sys-v1",
                            "booted_kernel": "/nix/store/k-v1",
                            "current_kernel": "/nix/store/k-v1",
                        }),
                    ))
                    .await;
            }
        }
    });

    let failed = wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRun { run } if run.id == run_id && run.state == UpdateRunState::Failed => {
            Some(run.clone())
        }
        _ => None,
    })
    .await;
    let _ = responder.await;
    assert!(
        failed
            .message
            .as_deref()
            .unwrap_or("")
            .contains("sys-target"),
        "expected failure message to mention target system, got {:?}",
        failed.message
    );
}

#[tokio::test]
async fn hub_restart_resumes_active_run_and_continues_rollout_to_next_host() {
    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert_p1 = AgentCert::new();
    let cert_hl = AgentCert::new();
    let id_p1 = hub.host("phone-1", Some(&cert_p1)).await;
    let id_hl = hub.host("homelab", Some(&cert_hl)).await;

    // Persist an in-progress rollout (phone-1 -> homelab) and an active run for phone-1,
    // simulating hub state right after phone-1 restarted the hub mid-switch.
    let rollout_id = "rollout-resume-1";
    let run_p1 = "run-phone-1-resume";
    sqlx::query(
        "INSERT INTO update_rollouts (id, scope, state, host_ids, current_index, message, started_at, finished_at) \
         VALUES (?, 'incus_ui', 'running', ?, 0, NULL, 1700000000, NULL)",
    )
    .bind(rollout_id)
    .bind(serde_json::to_string(&vec![&id_p1, &id_hl]).unwrap())
    .execute(&hub.state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO host_update_runs \
         (id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, log, log_offset) \
         VALUES (?, ?, ?, 'update', 'incus_ui', 'verifying', '/nix/store/p1-old', '/nix/store/p1-new', NULL, 1700000000, NULL, 'prior\n', 6)",
    )
    .bind(run_p1)
    .bind(&id_p1)
    .bind(rollout_id)
    .execute(&hub.state.db)
    .await
    .unwrap();

    let hub_restarted = restart_hub(hub, Duration::from_secs(2)).await;
    let restarted_updates = hub_restarted.state.updates.clone();

    let mut agent_p1 = connect_host(
        &hub_restarted,
        &id_p1,
        &cert_p1,
        "phone-1",
        true,
        "/nix/store/p1-new",
        "/nix/store/k1",
    )
    .await;
    let mut agent_hl = connect_host(
        &hub_restarted,
        &id_hl,
        &cert_hl,
        "homelab",
        false,
        "/nix/store/hl-old",
        "/nix/store/k1",
    )
    .await;
    let mut rx = hub_restarted.state.changes.subscribe();

    restarted_updates.spawn();

    // Drain any initial check request on homelab before rollout starts it, and finish phone-1's resumed run.
    let (id, op, args) = agent_p1.req().await;
    if op == "host.update.check" {
        agent_p1
            .send(&res_ok(
                id,
                check_reply("/nix/store/p1-new", "/nix/store/k1", false, false),
            ))
            .await;
        let (id2, op2, args2) = agent_p1.req().await;
        assert_eq!(op2, "host.update.status");
        assert_eq!(args2["run_id"], run_p1);
        assert_eq!(args2["log_offset"], 6);
        agent_p1
            .send(&res_ok(
                id2,
                json!({
                    "run": {
                        "run_id": run_p1,
                        "kind": "update",
                        "scope": "incus_ui",
                        "state": "succeeded",
                        "started_at": 1700000000,
                        "finished_at": 1700000005,
                        "previous_system": "/nix/store/p1-old",
                        "target_system": "/nix/store/p1-new",
                        "exit_code": 0,
                        "error": null,
                    },
                    "log_chunk": "after\n",
                    "next_offset": 12,
                    "truncated": false,
                    "current_system": "/nix/store/p1-new",
                    "booted_kernel": "/nix/store/k1",
                    "current_kernel": "/nix/store/k1",
                }),
            ))
            .await;
    } else {
        assert_eq!(op, "host.update.status");
        assert_eq!(args["run_id"], run_p1);
        assert_eq!(args["log_offset"], 6);
        agent_p1
            .send(&res_ok(
                id,
                json!({
                    "run": {
                        "run_id": run_p1,
                        "kind": "update",
                        "scope": "incus_ui",
                        "state": "succeeded",
                        "started_at": 1700000000,
                        "finished_at": 1700000005,
                        "previous_system": "/nix/store/p1-old",
                        "target_system": "/nix/store/p1-new",
                        "exit_code": 0,
                        "error": null,
                    },
                    "log_chunk": "after\n",
                    "next_offset": 12,
                    "truncated": false,
                    "current_system": "/nix/store/p1-new",
                    "booted_kernel": "/nix/store/k1",
                    "current_kernel": "/nix/store/k1",
                }),
            ))
            .await;
    }

    // Rollout automatically proceeds to homelab after phone-1 succeeds.
    let run_hl = loop {
        let (hid, hop, hargs) = agent_hl.req().await;
        match hop.as_str() {
            "host.update.check" => {
                agent_hl
                    .send(&res_ok(
                        hid,
                        check_reply("/nix/store/hl-old", "/nix/store/k1", true, false),
                    ))
                    .await;
            }
            "host.update.start" => {
                let rid = hargs["run_id"].as_str().unwrap().to_owned();
                agent_hl.send(&res_ok(hid, json!({ "run_id": rid }))).await;
                break rid;
            }
            other => panic!("unexpected op on homelab: {other}"),
        }
    };
    let (sid, sop, sargs) = agent_hl.req().await;
    assert_eq!(sop, "host.update.status");
    assert_eq!(sargs["run_id"], run_hl);
    agent_hl
        .send(&res_ok(
            sid,
            json!({
                "run": {
                    "run_id": run_hl,
                    "kind": "update",
                    "scope": "incus_ui",
                    "state": "succeeded",
                    "started_at": 1700000010,
                    "finished_at": 1700000015,
                    "previous_system": "/nix/store/hl-old",
                    "target_system": "/nix/store/hl-new",
                    "exit_code": 0,
                    "error": null,
                },
                "log_chunk": "hl done\n",
                "next_offset": 8,
                "truncated": false,
                "current_system": "/nix/store/hl-new",
                "booted_kernel": "/nix/store/k1",
                "current_kernel": "/nix/store/k1",
            }),
        ))
        .await;

    let done = wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout }
            if rollout.id == rollout_id && rollout.state == RolloutState::Succeeded =>
        {
            Some(rollout.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(done.host_ids, vec![id_p1, id_hl]);
    let p1_detail = restarted_updates.get_run(run_p1).await.unwrap().unwrap();
    assert_eq!(p1_detail.log, "prior\nafter\n");
    assert_eq!(p1_detail.state, UpdateRunState::Succeeded);
}

#[tokio::test]
async fn rollout_order_puts_hub_first_for_incus_ui_and_last_for_non_incus_ui_all() {
    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert_p1 = AgentCert::new();
    let cert_hl = AgentCert::new();
    let cert_p2 = AgentCert::new();
    let id_p2 = hub.host("phone-2", Some(&cert_p2)).await;
    let id_p1 = hub.host("phone-1", Some(&cert_p1)).await;
    let id_hl = hub.host("homelab", Some(&cert_hl)).await;

    let mut agent_p1 = connect_host(
        &hub,
        &id_p1,
        &cert_p1,
        "phone-1",
        true,
        "/nix/store/p1",
        "/nix/store/k",
    )
    .await;
    let mut agent_hl = connect_host(
        &hub,
        &id_hl,
        &cert_hl,
        "homelab",
        false,
        "/nix/store/hl",
        "/nix/store/k",
    )
    .await;
    let mut agent_p2 = connect_host(
        &hub,
        &id_p2,
        &cert_p2,
        "phone-2",
        false,
        "/nix/store/p2",
        "/nix/store/k",
    )
    .await;

    // Case 1: scope == IncusUi -> hub host first, others alphabetical (homelab, phone-2).
    run_check_for_host(
        &hub,
        &id_p1,
        &mut agent_p1,
        "/nix/store/p1",
        "/nix/store/k",
        true,
        false,
    )
    .await;
    run_check_for_host(
        &hub,
        &id_hl,
        &mut agent_hl,
        "/nix/store/hl",
        "/nix/store/k",
        true,
        false,
    )
    .await;
    run_check_for_host(
        &hub,
        &id_p2,
        &mut agent_p2,
        "/nix/store/p2",
        "/nix/store/k",
        true,
        false,
    )
    .await;

    let mut rx = hub.state.changes.subscribe();
    let r1 = hub
        .state
        .updates
        .start_rollout(UpdateScope::IncusUi, false)
        .await
        .unwrap();
    let r1_started = wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout } if rollout.id == r1 => Some(rollout.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        r1_started.host_ids,
        vec![id_p1.clone(), id_hl.clone(), id_p2.clone()]
    );

    // Fail phone-1 quickly so rollout 1 finishes and releases the rollout lock.
    let (req_id, op, args) = agent_p1.req().await;
    assert_eq!(op, "host.update.start");
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    agent_p1
        .send(&res_ok(req_id, json!({ "run_id": run_id })))
        .await;
    let (sid, sop, _) = agent_p1.req().await;
    assert_eq!(sop, "host.update.status");
    agent_p1
        .send(&res_ok(
            sid,
            json!({
                "run": {
                    "run_id": run_id,
                    "kind": "update",
                    "scope": "incus_ui",
                    "state": "failed",
                    "started_at": 1700000000,
                    "finished_at": 1700000001,
                    "previous_system": "/nix/store/p1",
                    "target_system": null,
                    "exit_code": 1,
                    "error": "stop r1",
                },
                "log_chunk": "",
                "next_offset": 0,
                "truncated": false,
                "current_system": "/nix/store/p1",
                "booted_kernel": "/nix/store/k",
                "current_kernel": "/nix/store/k",
            }),
        ))
        .await;
    wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout }
            if rollout.id == r1 && rollout.state == RolloutState::Failed =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // Case 2: scope == All and hub has NO incus_ui update (only other inputs) -> hub last.
    run_check_for_host(
        &hub,
        &id_p1,
        &mut agent_p1,
        "/nix/store/p1",
        "/nix/store/k",
        false,
        true,
    )
    .await;
    run_check_for_host(
        &hub,
        &id_hl,
        &mut agent_hl,
        "/nix/store/hl",
        "/nix/store/k",
        false,
        true,
    )
    .await;
    run_check_for_host(
        &hub,
        &id_p2,
        &mut agent_p2,
        "/nix/store/p2",
        "/nix/store/k",
        false,
        true,
    )
    .await;

    let r2 = hub
        .state
        .updates
        .start_rollout(UpdateScope::All, false)
        .await
        .unwrap();
    let r2_started = wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout } if rollout.id == r2 => Some(rollout.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        r2_started.host_ids,
        vec![id_hl.clone(), id_p2.clone(), id_p1.clone()]
    );

    // Fail homelab so rollout 2 ends cleanly.
    let (req_id, op, args) = agent_hl.req().await;
    assert_eq!(op, "host.update.start");
    let run_id2 = args["run_id"].as_str().unwrap().to_owned();
    agent_hl
        .send(&res_ok(req_id, json!({ "run_id": run_id2 })))
        .await;
    let (sid, sop, _) = agent_hl.req().await;
    assert_eq!(sop, "host.update.status");
    agent_hl
        .send(&res_ok(
            sid,
            json!({
                "run": {
                    "run_id": run_id2,
                    "kind": "update",
                    "scope": "all",
                    "state": "failed",
                    "started_at": 1700000000,
                    "finished_at": 1700000001,
                    "previous_system": "/nix/store/hl",
                    "target_system": null,
                    "exit_code": 1,
                    "error": "stop r2",
                },
                "log_chunk": "",
                "next_offset": 0,
                "truncated": false,
                "current_system": "/nix/store/hl",
                "booted_kernel": "/nix/store/k",
                "current_kernel": "/nix/store/k",
            }),
        ))
        .await;
    wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout }
            if rollout.id == r2 && rollout.state == RolloutState::Failed =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // Case 3: scope == All and hub HAS an incus_ui update -> hub first.
    run_check_for_host(
        &hub,
        &id_p1,
        &mut agent_p1,
        "/nix/store/p1",
        "/nix/store/k",
        true,
        true,
    )
    .await;
    let r3 = hub
        .state
        .updates
        .start_rollout(UpdateScope::All, false)
        .await
        .unwrap();
    let r3_started = wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout } if rollout.id == r3 => Some(rollout.clone()),
        _ => None,
    })
    .await;
    assert_eq!(r3_started.host_ids, vec![id_p1, id_hl, id_p2]);
}

#[tokio::test]
async fn rollout_stops_on_first_failure_and_rejects_concurrent_rollout() {
    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert_hl = AgentCert::new();
    let cert_p2 = AgentCert::new();
    let id_hl = hub.host("homelab", Some(&cert_hl)).await;
    let id_p2 = hub.host("phone-2", Some(&cert_p2)).await;

    let mut agent_hl = connect_host(
        &hub,
        &id_hl,
        &cert_hl,
        "homelab",
        false,
        "/nix/store/hl",
        "/nix/store/k",
    )
    .await;
    let mut agent_p2 = connect_host(
        &hub,
        &id_p2,
        &cert_p2,
        "phone-2",
        false,
        "/nix/store/p2",
        "/nix/store/k",
    )
    .await;

    run_check_for_host(
        &hub,
        &id_hl,
        &mut agent_hl,
        "/nix/store/hl",
        "/nix/store/k",
        true,
        false,
    )
    .await;
    run_check_for_host(
        &hub,
        &id_p2,
        &mut agent_p2,
        "/nix/store/p2",
        "/nix/store/k",
        true,
        false,
    )
    .await;

    let mut rx = hub.state.changes.subscribe();
    let rollout_id = hub
        .state
        .updates
        .start_rollout(UpdateScope::IncusUi, false)
        .await
        .unwrap();

    // Concurrent rollout must fail with 409 conflict.
    let err = hub
        .state
        .updates
        .start_rollout(UpdateScope::IncusUi, false)
        .await
        .unwrap_err();
    assert_eq!(err.code, "conflict");
    assert_eq!(err.status, axum::http::StatusCode::CONFLICT);

    // First host (homelab) starts and fails.
    let (req_id, op, args) = agent_hl.req().await;
    assert_eq!(op, "host.update.start");
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    agent_hl
        .send(&res_ok(req_id, json!({ "run_id": run_id })))
        .await;

    let (sid, sop, _) = agent_hl.req().await;
    assert_eq!(sop, "host.update.status");
    agent_hl
        .send(&res_ok(
            sid,
            json!({
                "run": {
                    "run_id": run_id,
                    "kind": "update",
                    "scope": "incus_ui",
                    "state": "failed",
                    "started_at": 1700000000,
                    "finished_at": 1700000002,
                    "previous_system": "/nix/store/hl",
                    "target_system": null,
                    "exit_code": 1,
                    "error": "build failed",
                },
                "log_chunk": "boom\n",
                "next_offset": 5,
                "truncated": false,
                "current_system": "/nix/store/hl",
                "booted_kernel": "/nix/store/k",
                "current_kernel": "/nix/store/k",
            }),
        ))
        .await;

    let failed = wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout }
            if rollout.id == rollout_id && rollout.state == RolloutState::Failed =>
        {
            Some(rollout.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(failed.current_index, 0);
    assert_eq!(failed.message.as_deref(), Some("build failed"));

    // Second host (phone-2) must never receive host.update.start.
    let p2_msg = tokio::time::timeout(Duration::from_millis(120), agent_p2.next()).await;
    assert!(
        p2_msg.is_err(),
        "second host should not be started after first host failed"
    );
}

#[tokio::test]
async fn stored_log_is_capped_at_512_kib_on_utf8_boundary() {
    let hub = setup_hub(Duration::from_secs(2)).await;
    let cert = AgentCert::new();
    let host_id = hub.host("homelab", Some(&cert)).await;
    let mut agent = connect_host(
        &hub,
        &host_id,
        &cert,
        "homelab",
        false,
        "/nix/store/old",
        "/nix/store/k",
    )
    .await;
    let mut rx = hub.state.changes.subscribe();

    let start_task = {
        let updates = hub.state.updates.clone();
        let host_id = host_id.clone();
        tokio::spawn(async move {
            updates
                .start_update(&host_id, UpdateScope::IncusUi, None, false)
                .await
        })
    };
    let (id, op, args) = agent.req().await;
    assert_eq!(op, "host.update.start");
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    agent.send(&res_ok(id, json!({ "run_id": run_id }))).await;
    assert_eq!(start_task.await.unwrap().unwrap(), run_id);

    // Send 600 KiB of 2-byte UTF-8 chars plus a unique ASCII tail marker.
    let tail = "TAIL_MARKER\n";
    let chunk1 = "é".repeat(150_000); // 300,000 bytes
    let chunk2 = format!("{}{tail}", "é".repeat(150_000)); // 300,012 bytes

    let (id1, op1, _) = agent.req().await;
    assert_eq!(op1, "host.update.status");
    agent
        .send(&res_ok(
            id1,
            json!({
                "run": {
                    "run_id": run_id,
                    "kind": "update",
                    "scope": "incus_ui",
                    "state": "running",
                    "started_at": 1700000000,
                    "finished_at": null,
                    "previous_system": "/nix/store/old",
                    "target_system": null,
                    "exit_code": null,
                    "error": null,
                },
                "log_chunk": chunk1,
                "next_offset": chunk1.len(),
                "truncated": true,
                "current_system": "/nix/store/old",
                "booted_kernel": "/nix/store/k",
                "current_kernel": "/nix/store/k",
            }),
        ))
        .await;

    let (id2, op2, _) = agent.req().await;
    assert_eq!(op2, "host.update.status");
    agent
        .send(&res_ok(
            id2,
            json!({
                "run": {
                    "run_id": run_id,
                    "kind": "update",
                    "scope": "incus_ui",
                    "state": "failed",
                    "started_at": 1700000000,
                    "finished_at": 1700000001,
                    "previous_system": "/nix/store/old",
                    "target_system": null,
                    "exit_code": 1,
                    "error": "stop",
                },
                "log_chunk": chunk2,
                "next_offset": chunk1.len() + chunk2.len(),
                "truncated": false,
                "current_system": "/nix/store/old",
                "booted_kernel": "/nix/store/k",
                "current_kernel": "/nix/store/k",
            }),
        ))
        .await;

    wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRun { run } if run.id == run_id && run.state == UpdateRunState::Failed => {
            Some(())
        }
        _ => None,
    })
    .await;

    let detail = hub.state.updates.get_run(&run_id).await.unwrap().unwrap();
    assert!(
        detail.log.len() <= MAX_LOG_BYTES,
        "len = {}",
        detail.log.len()
    );
    assert!(detail.log.ends_with(tail));
    assert!(detail.log.chars().all(|c| c == 'é' || tail.contains(c)));
}

const OLD: &str = "/nix/store/old-system";
const NEW: &str = "/nix/store/new-system";
const KERNEL: &str = "/nix/store/k";

/// Host `name` with its agent connected, running `OLD`.
async fn online_host(hub: &Hub, name: &str) -> (String, AgentCert, TestAgent) {
    let cert = AgentCert::new();
    let host_id = hub.host(name, Some(&cert)).await;
    let agent = connect_host(hub, &host_id, &cert, name, false, OLD, KERNEL).await;
    (host_id, cert, agent)
}

/// Close the agent's link and wait until the hub has noticed.
async fn drop_link(hub: &Hub, host_id: &str, agent: TestAgent) {
    drop(agent);
    let last_seen = hub.clock.now();
    hub.wait_status(host_id, HostStatus::Offline { last_seen })
        .await;
}

/// The next request, which must be `op`.
async fn expect_op(agent: &mut TestAgent, op: &str) -> (u64, Value) {
    let (id, got, args) = agent.req().await;
    assert_eq!(got, op, "{args}");
    (id, args)
}

/// A `host.update.status` reply without new log output.
fn status_reply(state: &str, target: Option<&str>, current: &str) -> Value {
    json!({
        "run": {
            "state": state,
            "previous_system": OLD,
            "target_system": target,
            "error": (state == "failed").then_some("build failed"),
        },
        "log_chunk": "",
        "next_offset": 0,
        "truncated": false,
        "current_system": current,
        "booted_kernel": KERNEL,
        "current_kernel": KERNEL,
    })
}

fn with_log(mut reply: Value, chunk: &str, next_offset: usize) -> Value {
    reply["log_chunk"] = json!(chunk);
    reply["next_offset"] = json!(next_offset);
    reply
}

type Started = tokio::task::JoinHandle<Result<String, server::error::ApiError>>;

fn spawn_update(hub: &Hub, host_id: &str) -> Started {
    let (updates, host_id) = (hub.state.updates.clone(), host_id.to_owned());
    tokio::spawn(async move {
        updates
            .start_update(&host_id, UpdateScope::IncusUi, None, false)
            .await
    })
}

fn spawn_rollback(hub: &Hub, host_id: &str) -> Started {
    let (updates, host_id) = (hub.state.updates.clone(), host_id.to_owned());
    tokio::spawn(async move { updates.start_rollback(&host_id, None, false).await })
}

/// Wait until the run ends, and return it.
async fn ended_run(hub: &Hub, run_id: &str) -> server::updates::UpdateRunDetail {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let run = hub.state.updates.get_run(run_id).await.unwrap().unwrap();
            if !run.state.is_active() {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the run did not end within 5 s")
}

async fn run_count(hub: &Hub) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM host_update_runs")
        .fetch_one(&hub.state.db)
        .await
        .unwrap()
}

/// `call` is refused with `409 conflict` right away.
async fn expect_conflict(call: impl Future<Output = Result<String, server::error::ApiError>>) {
    let err = tokio::time::timeout(Duration::from_millis(500), call)
        .await
        .expect("not refused, it waits for the agent")
        .expect_err("not refused");
    assert_eq!(err.code, "conflict", "{}", err.message);
    assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_link_lost_after_the_start_was_received_keeps_the_run() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;

    let start = spawn_update(&hub, &host_id);
    let (_, args) = expect_op(&mut agent, "host.update.start").await;
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    // Stored before the agent can have acted on it.
    let run = hub.state.updates.get_run(&run_id).await.unwrap();
    assert_eq!(run.expect("no row yet").state, UpdateRunState::Running);

    drop_link(&hub, &host_id, agent).await;
    assert_eq!(start.await.unwrap().unwrap(), run_id);

    let mut agent = connect_host(&hub, &host_id, &cert, "homelab", false, OLD, KERNEL).await;
    let (id, args) = expect_op(&mut agent, "host.update.status").await;
    assert_eq!(args["run_id"], run_id);
    let reply = with_log(status_reply("succeeded", Some(NEW), NEW), "done\n", 5);
    agent.send(&res_ok(id, reply)).await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!(run.state, UpdateRunState::Succeeded);
    assert_eq!(run.log, "done\n");
}

#[tokio::test]
async fn an_unanswered_start_that_never_ran_fails_and_frees_the_host() {
    let hub = setup_hub(Duration::from_millis(150)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;

    let start = spawn_update(&hub, &host_id);
    expect_op(&mut agent, "host.update.start").await;
    drop_link(&hub, &host_id, agent).await;
    let run_id = start.await.unwrap().unwrap();

    let mut agent = connect_host(&hub, &host_id, &cert, "homelab", false, OLD, KERNEL).await;
    let agent = tokio::spawn(async move {
        loop {
            let (id, op, _) = agent.req().await;
            if op == "host.update.start" {
                return;
            }
            let mut reply = status_reply("running", None, OLD);
            reply["run"] = Value::Null;
            agent.send(&res_ok(id, reply)).await;
        }
    });
    assert_eq!(ended_run(&hub, &run_id).await.state, UpdateRunState::Failed);
    let _again = spawn_update(&hub, &host_id);
    agent.await.unwrap();
}

#[tokio::test]
async fn a_start_that_timed_out_keeps_the_run() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;

    let start = spawn_update(&hub, &host_id);
    let (_, args) = expect_op(&mut agent, "host.update.start").await;
    let run_id = start.await.unwrap().unwrap();
    assert_eq!(args["run_id"], run_id);
    let (id, args) = expect_op(&mut agent, "host.update.status").await;
    assert_eq!(args["run_id"], run_id);
    agent
        .send(&res_ok(id, status_reply("succeeded", Some(NEW), NEW)))
        .await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!(run.state, UpdateRunState::Succeeded);
}

#[tokio::test]
async fn a_refused_start_leaves_no_run() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;

    for spawn in [spawn_update, spawn_rollback] {
        let start = spawn(&hub, &host_id);
        let (id, _, _) = agent.req().await;
        agent.send(&res_err(id, "busy", "preview running")).await;
        expect_conflict(async { start.await.unwrap() }).await;
        assert_eq!(run_count(&hub).await, 0);
    }

    drop_link(&hub, &host_id, agent).await;
    let err = spawn_update(&hub, &host_id).await.unwrap().unwrap_err();
    assert_eq!(err.code, "host_offline");
    assert_eq!(run_count(&hub).await, 0);
}

#[tokio::test]
async fn a_client_that_leaves_during_a_start_does_not_lose_the_run() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;

    let start = spawn_update(&hub, &host_id);
    let (id, args) = expect_op(&mut agent, "host.update.start").await;
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    // What axum does to the handler when the client disconnects.
    start.abort();
    assert!(start.await.unwrap_err().is_cancelled());
    agent.send(&res_ok(id, json!({ "run_id": run_id }))).await;

    let watched = tokio::time::timeout(Duration::from_millis(500), agent.req()).await;
    let (id, op, args) = watched.expect("nothing watches the run");
    assert_eq!(
        (op.as_str(), &args["run_id"]),
        ("host.update.status", &json!(run_id))
    );
    agent
        .send(&res_ok(id, status_reply("succeeded", Some(NEW), NEW)))
        .await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!(run.state, UpdateRunState::Succeeded);
}

#[tokio::test]
async fn the_runs_of_a_keys_rollout_are_the_keys() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
    run_check_for_host(&hub, &host_id, &mut agent, OLD, KERNEL, true, false).await;
    let updates = &hub.state.updates;
    updates
        .start_rollout(UpdateScope::IncusUi, true)
        .await
        .unwrap();
    let (_, args) = expect_op(&mut agent, "host.update.start").await;
    let run = updates.get_run(args["run_id"].as_str().unwrap()).await;
    assert!(run.unwrap().unwrap().by_key);
    let rollout = store::active_rollout(&hub.state.db).await.unwrap().unwrap();
    assert!(rollout.by_key);
}

#[tokio::test]
async fn a_rollout_adopts_the_run_whose_start_was_not_answered() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;
    run_check_for_host(&hub, &host_id, &mut agent, OLD, KERNEL, true, false).await;
    let mut rx = hub.state.changes.subscribe();
    let updates = &hub.state.updates;
    let rollout_id = updates
        .start_rollout(UpdateScope::IncusUi, false)
        .await
        .unwrap();

    let (_, args) = expect_op(&mut agent, "host.update.start").await;
    let run_id = args["run_id"].as_str().unwrap().to_owned();
    drop_link(&hub, &host_id, agent).await;

    let mut agent = connect_host(&hub, &host_id, &cert, "homelab", false, OLD, KERNEL).await;
    let (id, args) = expect_op(&mut agent, "host.update.status").await;
    assert_eq!(args["run_id"], run_id);
    agent
        .send(&res_ok(id, status_reply("succeeded", Some(NEW), NEW)))
        .await;
    let ended = wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout } if rollout.state != RolloutState::Running => {
            Some(rollout.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(
        (ended.id, ended.state),
        (rollout_id, RolloutState::Succeeded)
    );
    assert_eq!(run_count(&hub).await, 1);
}

#[tokio::test]
async fn a_rollback_to_an_agent_without_updates_is_verified_by_its_hello() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;

    let start = spawn_rollback(&hub, &host_id);
    let (id, args) = expect_op(&mut agent, "host.rollback").await;
    let reply = json!({ "run_id": args["run_id"], "target_generation": 7, "target_system": NEW });
    agent.send(&res_ok(id, reply)).await;
    let run_id = start.await.unwrap().unwrap();
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent
        .send(&res_ok(id, status_reply("running", Some(NEW), OLD)))
        .await;
    drop_link(&hub, &host_id, agent).await;

    let mut agent = connect_v2(&hub, &host_id, &cert, NEW).await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent.send(&res_err(id, "unknown_op", "unknown op")).await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!((run.state, run.message), (UpdateRunState::Succeeded, None));
}

#[tokio::test]
async fn an_agent_without_updates_on_another_system_fails_the_run_after_the_timeout() {
    let hub = setup_hub(Duration::from_millis(150)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;

    let start = spawn_rollback(&hub, &host_id);
    let (id, _) = expect_op(&mut agent, "host.rollback").await;
    agent
        .send(&res_ok(id, json!({ "target_system": NEW })))
        .await;
    let run_id = start.await.unwrap().unwrap();
    drop_link(&hub, &host_id, agent).await;

    let mut agent = connect_v2(&hub, &host_id, &cert, OLD).await;
    let agent = tokio::spawn(async move {
        let mut polls = 0;
        while let Ok(Some(tokio_tungstenite::tungstenite::Message::Text(t))) =
            tokio::time::timeout(Duration::from_millis(300), agent.next()).await
        {
            let protocol::HubMsg::Req { id, .. } = serde_json::from_str(&t).unwrap() else {
                panic!("not a request: {t}");
            };
            polls += 1;
            agent.send(&res_err(id, "unknown_op", "unknown op")).await;
        }
        polls
    });
    let run = ended_run(&hub, &run_id).await;
    assert_eq!(run.state, UpdateRunState::Failed);
    let message = run.message.unwrap();
    assert!(message.contains(NEW), "{message}");
    assert!(agent.await.unwrap() > 1, "failed at the first poll");
}

#[tokio::test]
async fn an_unanswered_rollback_takes_its_target_from_the_agent() {
    let hub = setup_hub(Duration::from_secs(30)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;

    let start = spawn_rollback(&hub, &host_id);
    expect_op(&mut agent, "host.rollback").await;
    drop_link(&hub, &host_id, agent).await;
    let run_id = start.await.unwrap().unwrap();

    let mut agent = connect_host(&hub, &host_id, &cert, "homelab", false, OLD, KERNEL).await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent
        .send(&res_ok(id, status_reply("running", Some(NEW), OLD)))
        .await;
    // The next poll comes after the reply was taken in.
    expect_op(&mut agent, "host.update.status").await;
    let run = hub.state.updates.get_run(&run_id).await.unwrap().unwrap();
    assert_eq!(run.target_system.as_deref(), Some(NEW));

    // The target is stored: a restarted hub can verify the older agent by it.
    drop(agent);
    let hub = restart_hub(hub, Duration::from_secs(5)).await;
    let mut agent = connect_v2(&hub, &host_id, &cert, NEW).await;
    hub.state.updates.spawn();
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent.send(&res_err(id, "unknown_op", "unknown op")).await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!(run.state, UpdateRunState::Succeeded);
}

/// Fails with `agent_too_old` if updates need the hub's own protocol version
/// and that has moved on to 4.
#[tokio::test]
async fn a_version_3_agent_can_be_updated() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let cert = AgentCert::new();
    let host_id = hub.host("homelab", Some(&cert)).await;
    let mut hello = update_hello("homelab", false, OLD, KERNEL);
    hello.protocol_version = 3;
    let mut agent = hub.raw_agent(&cert).await;
    agent.send(&AgentMsg::Hello(hello)).await;
    hub.wait_status(&host_id, HostStatus::Online).await;

    let overview = hub.state.updates.summary().await.unwrap();
    assert!(!overview.hosts[0].agent_too_old);
    assert!(overview.hosts[0].configured);
    run_check_for_host(&hub, &host_id, &mut agent, OLD, KERNEL, true, false).await;
    let updates = &hub.state.updates;
    updates
        .start_rollout(UpdateScope::IncusUi, false)
        .await
        .unwrap();
    expect_op(&mut agent, "host.update.start").await;
}

#[tokio::test]
async fn a_capped_log_resumes_where_the_agent_left_off() {
    let hub = setup_hub(Duration::from_secs(30)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;
    let start = spawn_update(&hub, &host_id);
    let (id, _) = expect_op(&mut agent, "host.update.start").await;
    agent.send(&res_ok(id, json!({}))).await;
    let run_id = start.await.unwrap().unwrap();

    let chunk = "x".repeat(300_000);
    for sent in [0, 300_000, 600_000] {
        let (id, args) = expect_op(&mut agent, "host.update.status").await;
        assert_eq!(args["log_offset"], sent);
        let reply = status_reply("running", None, OLD);
        agent
            .send(&res_ok(id, with_log(reply, &chunk, sent + chunk.len())))
            .await;
    }
    expect_op(&mut agent, "host.update.status").await;

    drop(agent);
    let hub = restart_hub(hub, Duration::from_secs(5)).await;
    let mut agent = connect_host(&hub, &host_id, &cert, "homelab", false, OLD, KERNEL).await;
    hub.state.updates.spawn();
    let (id, args) = expect_op(&mut agent, "host.update.status").await;
    assert_eq!(args["log_offset"], 900_000);
    let reply = status_reply("failed", None, OLD);
    agent
        .send(&res_ok(id, with_log(reply, "end\n", 900_004)))
        .await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!(run.log.len(), MAX_LOG_BYTES);
    assert!(run.log.ends_with("xend\n"));
}

#[tokio::test]
async fn output_that_could_not_be_stored_is_asked_for_again() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
    let mut rx = hub.state.changes.subscribe();
    let start = spawn_update(&hub, &host_id);
    let (id, _) = expect_op(&mut agent, "host.update.start").await;
    sqlx::raw_sql(
        "CREATE TRIGGER no_log BEFORE UPDATE OF log ON host_update_runs \
         BEGIN SELECT RAISE(ABORT, 'no space'); END",
    )
    .execute(&hub.state.db)
    .await
    .unwrap();
    agent.send(&res_ok(id, json!({}))).await;
    let run_id = start.await.unwrap().unwrap();

    // The last poll of the run, so its end has to wait for the output too.
    let last = with_log(status_reply("failed", None, OLD), "boom\n", 5);
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent.send(&res_ok(id, last.clone())).await;
    let (id, args) = expect_op(&mut agent, "host.update.status").await;
    assert_eq!(args["log_offset"], 0);

    sqlx::raw_sql("DROP TRIGGER no_log")
        .execute(&hub.state.db)
        .await
        .unwrap();
    agent.send(&res_ok(id, last)).await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!(
        (run.state, run.log.as_str()),
        (UpdateRunState::Failed, "boom\n")
    );
    let mut chunks = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let AppEvent::UpdateLog { chunk, .. } = ev {
            chunks.push(chunk);
        }
    }
    assert_eq!(chunks, ["boom\n"]);
}

/// On a database file the pool has several connections, unlike in memory.
#[tokio::test]
async fn logs_of_several_runs_are_stored_side_by_side() {
    let dir = std::env::temp_dir().join(format!("incus-ui-logs-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pool = server::db::open(&dir).await.unwrap();
    let names = ["homelab", "phone-1", "phone-2"];
    for name in names {
        sqlx::query("INSERT INTO hosts (id, name, created_at) VALUES (?, ?, 0)")
            .bind(name)
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO host_update_runs (id, host_id, kind, state, started_at) \
             VALUES (?, ?, 'update', 'running', 0)",
        )
        .bind(name)
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
    }

    let mut writers = tokio::task::JoinSet::new();
    for name in names {
        let pool = pool.clone();
        writers.spawn(async move {
            for _ in 0..50 {
                store::append_log(&pool, name, "line\n", 5, MAX_LOG_BYTES).await?;
            }
            anyhow::Ok(())
        });
    }
    let results = writers.join_all().await;
    pool.close().await;
    std::fs::remove_dir_all(&dir).unwrap();
    for result in results {
        result.unwrap();
    }
}

#[tokio::test]
async fn nothing_else_is_started_while_a_rollout_is_active() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (homelab, _cert, mut agent) = online_host(&hub, "homelab").await;
    let (phone, _cert, mut agent_phone) = online_host(&hub, "phone-2").await;
    run_check_for_host(&hub, &homelab, &mut agent, OLD, KERNEL, true, false).await;
    let mut rx = hub.state.changes.subscribe();
    let updates = &hub.state.updates;
    updates
        .start_rollout(UpdateScope::IncusUi, false)
        .await
        .unwrap();
    let (id, _) = expect_op(&mut agent, "host.update.start").await;

    expect_conflict(updates.start_update(&phone, UpdateScope::All, None, false)).await;
    expect_conflict(updates.start_rollback(&phone, None, false)).await;
    expect_conflict(updates.reboot(&phone, None)).await;
    let quiet = tokio::time::timeout(Duration::from_millis(100), agent_phone.next()).await;
    assert!(quiet.is_err(), "the other host was asked something");

    // Allowed again once it is over.
    agent.send(&res_err(id, "start_failed", "no systemd")).await;
    wait_for_event(&mut rx, |ev| match ev {
        AppEvent::UpdateRollout { rollout } => {
            (rollout.state == RolloutState::Failed).then_some(())
        }
        _ => None,
    })
    .await;
    let _start = spawn_update(&hub, &phone);
    expect_op(&mut agent_phone, "host.update.start").await;
}

#[tokio::test]
async fn a_rollout_and_a_reboot_are_refused_while_a_run_is_starting() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (homelab, _cert, mut agent) = online_host(&hub, "homelab").await;
    let (phone, _cert, mut agent_phone) = online_host(&hub, "phone-2").await;
    run_check_for_host(&hub, &homelab, &mut agent, OLD, KERNEL, true, false).await;
    let updates = &hub.state.updates;

    let _start = spawn_update(&hub, &phone);
    expect_op(&mut agent_phone, "host.update.start").await;
    // The agent has not answered yet.
    expect_conflict(updates.start_rollout(UpdateScope::IncusUi, false)).await;
    expect_conflict(updates.reboot(&phone, None)).await;
    assert!(updates.summary().await.unwrap().last_rollout.is_none());
}

async fn sql(hub: &Hub, statements: &'static str) {
    sqlx::raw_sql(statements)
        .execute(&hub.state.db)
        .await
        .unwrap();
}

/// Longer than a few attempts at anything.
async fn a_while() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

/// Start an update that the agent takes, and return its run.
async fn started_run(hub: &Hub, host_id: &str, agent: &mut TestAgent) -> String {
    let start = spawn_update(hub, host_id);
    let (id, _) = expect_op(agent, "host.update.start").await;
    agent.send(&res_ok(id, json!({}))).await;
    start.await.unwrap().unwrap()
}

/// Start a rollout to `host_id` alone.
async fn started_rollout(hub: &Hub, host_id: &str, agent: &mut TestAgent) -> String {
    run_check_for_host(hub, host_id, agent, OLD, KERNEL, true, false).await;
    let updates = &hub.state.updates;
    updates
        .start_rollout(UpdateScope::IncusUi, false)
        .await
        .unwrap()
}

/// Wait until the newest rollout ends, and return it.
async fn ended_rollout(hub: &Hub) -> RolloutSummary {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let rollout = store::last_rollout(&hub.state.db).await.unwrap().unwrap();
            if rollout.state != RolloutState::Running {
                return rollout;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the rollout did not end within 5 s")
}

#[tokio::test]
async fn the_end_of_a_run_is_written_as_soon_as_that_works() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
    let run_id = started_run(&hub, &host_id, &mut agent).await;
    sql(
        &hub,
        "CREATE TRIGGER no_end BEFORE UPDATE OF state ON host_update_runs \
         WHEN NEW.finished_at IS NOT NULL BEGIN SELECT RAISE(ABORT, 'no space'); END",
    )
    .await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent
        .send(&res_ok(id, status_reply("failed", None, OLD)))
        .await;
    a_while().await;
    let run = hub.state.updates.get_run(&run_id).await.unwrap().unwrap();
    assert_eq!(run.state, UpdateRunState::Running);

    sql(&hub, "DROP TRIGGER no_end").await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!(run.state, UpdateRunState::Failed);
    assert_eq!(run.message.as_deref(), Some("build failed"));
    // The host can be updated again, without a restart of the hub.
    started_run(&hub, &host_id, &mut agent).await;
}

#[tokio::test]
async fn the_end_of_a_rollout_is_written_as_soon_as_that_works() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
    started_rollout(&hub, &host_id, &mut agent).await;
    let (id, _) = expect_op(&mut agent, "host.update.start").await;
    sql(
        &hub,
        "CREATE TRIGGER no_end BEFORE UPDATE OF state ON update_rollouts \
         WHEN NEW.finished_at IS NOT NULL BEGIN SELECT RAISE(ABORT, 'no space'); END",
    )
    .await;
    agent.send(&res_err(id, "start_failed", "no systemd")).await;
    a_while().await;

    sql(&hub, "DROP TRIGGER no_end").await;
    let rollout = ended_rollout(&hub).await;
    assert_eq!(rollout.state, RolloutState::Failed);
    assert_eq!(rollout.message.as_deref(), Some("no systemd"));
    started_run(&hub, &host_id, &mut agent).await;
}

/// Breaks all that is read before the first poll, one after the other.
#[tokio::test]
async fn a_run_that_cannot_be_loaded_is_watched_as_soon_as_it_can() {
    for (broken, repaired) in [
        (
            "ALTER TABLE host_update_runs RENAME TO away",
            "ALTER TABLE away RENAME TO host_update_runs",
        ),
        (
            "ALTER TABLE host_update_runs RENAME COLUMN log_offset TO away",
            "ALTER TABLE host_update_runs RENAME COLUMN away TO log_offset",
        ),
    ] {
        let hub = setup_hub(Duration::from_secs(5)).await;
        let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
        let start = spawn_update(&hub, &host_id);
        let (id, _) = expect_op(&mut agent, "host.update.start").await;
        sql(&hub, broken).await;
        agent.send(&res_ok(id, json!({}))).await;
        let run_id = start.await.unwrap().unwrap();
        a_while().await;
        sql(&hub, repaired).await;

        let poll = expect_op(&mut agent, "host.update.status");
        let poll = tokio::time::timeout(Duration::from_secs(5), poll).await;
        let (_, args) = poll.expect("nothing watches the run");
        assert_eq!(args["run_id"], run_id);
    }
}

#[tokio::test]
async fn a_hub_that_cannot_read_its_runs_at_startup_resumes_them_later() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
    let rollout = RolloutSummary {
        id: "rollout-1".into(),
        scope: UpdateScope::IncusUi,
        state: RolloutState::Running,
        host_ids: vec![host_id.clone()],
        current_index: 0,
        message: None,
        started_at: 1,
        finished_at: None,
        by_key: false,
    };
    store::insert_rollout(&hub.state.db, &rollout)
        .await
        .unwrap();
    let run = UpdateRunSummary {
        id: "run-1".into(),
        host_id,
        rollout_id: Some(rollout.id),
        kind: UpdateRunKind::Update,
        scope: Some(UpdateScope::IncusUi),
        state: UpdateRunState::Running,
        previous_system: None,
        target_system: None,
        message: None,
        started_at: 1,
        finished_at: None,
        by_key: false,
    };
    store::insert_run(&hub.state.db, &run).await.unwrap();
    sql(
        &hub,
        "ALTER TABLE host_update_runs RENAME TO away; \
         ALTER TABLE update_rollouts RENAME TO away_too",
    )
    .await;
    hub.state.updates.spawn();
    a_while().await;
    sql(
        &hub,
        "ALTER TABLE away RENAME TO host_update_runs; \
         ALTER TABLE away_too RENAME TO update_rollouts",
    )
    .await;

    let agent = tokio::spawn(async move {
        loop {
            let (id, op, _) = agent.req().await;
            let reply = match op.as_str() {
                "host.update.status" => status_reply("succeeded", Some(NEW), NEW),
                "host.update.check" => check_reply(NEW, KERNEL, false, false),
                other => panic!("unexpected {other}"),
            };
            agent.send(&res_ok(id, reply)).await;
        }
    });
    assert_eq!(ended_rollout(&hub).await.state, RolloutState::Succeeded);
    agent.abort();
}

#[tokio::test]
async fn a_rollout_outlives_a_database_that_cannot_be_read_for_a_moment() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
    started_rollout(&hub, &host_id, &mut agent).await;
    let (id, _) = expect_op(&mut agent, "host.update.start").await;
    agent.send(&res_ok(id, json!({}))).await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;

    sql(&hub, "ALTER TABLE host_update_runs RENAME TO away").await;
    a_while().await;
    sql(&hub, "ALTER TABLE away RENAME TO host_update_runs").await;
    agent
        .send(&res_ok(id, status_reply("succeeded", Some(NEW), NEW)))
        .await;
    let rollout = ended_rollout(&hub).await;
    assert_eq!(
        (rollout.state, rollout.message),
        (RolloutState::Succeeded, None)
    );
}

#[tokio::test]
async fn a_rollout_waits_for_a_busy_host() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
    started_rollout(&hub, &host_id, &mut agent).await;
    for _ in 0..3 {
        let (id, _) = expect_op(&mut agent, "host.update.start").await;
        agent.send(&res_err(id, "busy", "preview running")).await;
    }
    let (id, _) = expect_op(&mut agent, "host.update.start").await;
    agent.send(&res_ok(id, json!({}))).await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent
        .send(&res_ok(id, status_reply("succeeded", Some(NEW), NEW)))
        .await;
    assert_eq!(ended_rollout(&hub).await.state, RolloutState::Succeeded);
    assert_eq!(run_count(&hub).await, 1);
}

#[tokio::test]
async fn a_rollout_gives_up_on_a_host_that_stays_busy() {
    let hub = setup_hub_with(UpdateTiming {
        busy_timeout: Duration::from_millis(150),
        ..fast_timing(Duration::from_secs(5))
    })
    .await;
    let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
    started_rollout(&hub, &host_id, &mut agent).await;
    let agent = tokio::spawn(async move {
        loop {
            let (id, _) = expect_op(&mut agent, "host.update.start").await;
            agent.send(&res_err(id, "busy", "preview running")).await;
        }
    });
    let rollout = ended_rollout(&hub).await;
    agent.abort();
    assert_eq!(rollout.state, RolloutState::Failed);
    assert_eq!(
        rollout.message.as_deref(),
        Some("gave up waiting, the host is still busy: preview running")
    );
    assert_eq!(run_count(&hub).await, 0);
}

#[tokio::test]
async fn a_host_offline_for_long_during_a_build_keeps_its_run() {
    let hub = setup_hub(Duration::from_millis(100)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;
    let run_id = started_run(&hub, &host_id, &mut agent).await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent
        .send(&res_ok(id, status_reply("running", None, OLD)))
        .await;
    drop_link(&hub, &host_id, agent).await;
    tokio::time::sleep(Duration::from_millis(400)).await;

    let mut agent = connect_host(&hub, &host_id, &cert, "homelab", false, OLD, KERNEL).await;
    // It may not know the run for a moment: that time is counted on its own.
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    let mut unknown = status_reply("running", None, OLD);
    unknown["run"] = Value::Null;
    agent.send(&res_ok(id, unknown)).await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    agent
        .send(&res_ok(id, status_reply("succeeded", Some(NEW), NEW)))
        .await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!((run.state, run.message), (UpdateRunState::Succeeded, None));
}

#[tokio::test]
async fn a_host_that_does_not_come_back_fails_its_run() {
    // While it builds, and while the new system is verified.
    for (state, unreachable, verify) in [("running", 200, 5000), ("succeeded", 5000, 200)] {
        let hub = setup_hub_with(UpdateTiming {
            unreachable_timeout: Duration::from_millis(unreachable),
            ..fast_timing(Duration::from_millis(verify))
        })
        .await;
        let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
        let run_id = started_run(&hub, &host_id, &mut agent).await;
        let (id, _) = expect_op(&mut agent, "host.update.status").await;
        agent
            .send(&res_ok(id, status_reply(state, Some(NEW), OLD)))
            .await;
        expect_op(&mut agent, "host.update.status").await;
        drop_link(&hub, &host_id, agent).await;
        let gone = std::time::Instant::now();
        let run = ended_run(&hub, &run_id).await;
        assert_eq!(run.state, UpdateRunState::Failed);
        assert!(gone.elapsed() < Duration::from_secs(3), "{state}");
        let message = run.message.unwrap();
        let said = match state {
            "running" => "host did not reconnect within timeout",
            _ => "host did not report target system within timeout",
        };
        assert!(message.starts_with(said), "{state}: {message}");
    }
}

/// Else the app shows no update until someone asks for a check.
#[tokio::test]
async fn hosts_are_checked_without_being_asked_to() {
    let found = check_reply(OLD, KERNEL, true, false);
    // One that is there as the hub starts, and one that connects later.
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (_, _cert, mut first) = online_host(&hub, "homelab").await;
    hub.state.updates.spawn();
    let (id, _) = expect_op(&mut first, "host.update.check").await;
    first.send(&res_ok(id, found.clone())).await;
    let (_, _cert, mut second) = online_host(&hub, "phone-1").await;
    expect_op(&mut second, "host.update.check").await;

    // And again, as time goes on.
    let hub = setup_hub_with(UpdateTiming {
        check_interval: Duration::from_millis(300),
        ..fast_timing(Duration::from_secs(5))
    })
    .await;
    let (_, _cert, mut agent) = online_host(&hub, "homelab").await;
    hub.state.updates.spawn();
    for _ in 0..3 {
        let (id, _) = expect_op(&mut agent, "host.update.check").await;
        agent.send(&res_ok(id, found.clone())).await;
    }
}

/// The new system's agent is one that was restarted.
#[tokio::test]
async fn an_agent_that_restarts_while_its_system_is_verified_keeps_the_run() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (host_id, cert, mut agent) = online_host(&hub, "homelab").await;
    let run_id = started_run(&hub, &host_id, &mut agent).await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    let switching = status_reply("succeeded", Some(NEW), OLD);
    agent.send(&res_ok(id, switching)).await;
    expect_op(&mut agent, "host.update.status").await;
    drop_link(&hub, &host_id, agent).await;
    a_while().await;
    let run = hub.state.updates.get_run(&run_id).await.unwrap().unwrap();
    assert_eq!(run.state, UpdateRunState::Verifying, "{:?}", run.message);

    let mut agent = connect_host(&hub, &host_id, &cert, "homelab", false, NEW, KERNEL).await;
    let (id, _) = expect_op(&mut agent, "host.update.status").await;
    let done = status_reply("succeeded", Some(NEW), NEW);
    agent.send(&res_ok(id, done)).await;
    let run = ended_run(&hub, &run_id).await;
    assert_eq!((run.state, run.message), (UpdateRunState::Succeeded, None));
}

/// A slip here would stop the checks, or a rollout would wait for ever.
#[test]
fn the_times_are_what_the_documentation_says() {
    let timing = UpdateTiming::default();
    let minutes = |n: u64| Duration::from_secs(n * 60);
    assert_eq!(timing.check_interval, minutes(30));
    assert_eq!(timing.verify_timeout, minutes(3));
    assert_eq!(timing.unreachable_timeout, minutes(30));
    assert_eq!(timing.busy_timeout, minutes(11));
}

#[tokio::test]
async fn the_overview_says_which_host_needs_a_reboot() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    for (name, booted, current, needed) in [
        ("same", Some("/k1"), Some("/k1"), false),
        ("other", Some("/k1"), Some("/k2"), true),
        ("unknown", None, Some("/k1"), false),
        ("gone", Some("/k1"), None, false),
    ] {
        let cert = AgentCert::new();
        let host_id = hub.host(name, Some(&cert)).await;
        let mut hello = update_hello(name, false, OLD, KERNEL);
        hello.booted_kernel = booted.map(str::to_owned);
        hello.current_kernel = current.map(str::to_owned);
        let mut agent = hub.raw_agent(&cert).await;
        agent.send(&AgentMsg::Hello(hello)).await;
        hub.wait_status(&host_id, HostStatus::Online).await;
        let overview = hub.state.updates.summary().await.unwrap();
        let host = overview.hosts.iter().find(|h| h.host_id == host_id);
        assert_eq!(host.unwrap().reboot_needed, needed, "{name}");
    }
}

/// The hub may be restarted between the end of a run and the next host.
#[tokio::test]
async fn a_restarted_hub_goes_on_from_a_run_that_had_ended() {
    for (state, message) in [("succeeded", None), ("failed", Some("build failed"))] {
        let hub = setup_hub(Duration::from_secs(5)).await;
        let (first, _cert, _agent) = online_host(&hub, "phone-1").await;
        let (second, _cert, mut agent) = online_host(&hub, "homelab").await;
        sqlx::query(
            "INSERT INTO update_rollouts (id, scope, state, host_ids, current_index, started_at) \
             VALUES ('r', 'incus_ui', 'running', ?, 0, 1700000000)",
        )
        .bind(serde_json::to_string(&[&first, &second]).unwrap())
        .execute(&hub.state.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_update_runs \
             (id, host_id, rollout_id, kind, scope, state, message, started_at, finished_at, log, log_offset) \
             VALUES ('run', ?, 'r', 'update', 'incus_ui', ?, ?, 1700000000, 1700000005, '', 0)",
        )
        .bind(&first)
        .bind(state)
        .bind(message)
        .execute(&hub.state.db)
        .await
        .unwrap();

        hub.state.updates.spawn();
        if state == "succeeded" {
            loop {
                let (id, op, _) = agent.req().await;
                match op.as_str() {
                    "host.update.check" => {
                        let reply = check_reply(OLD, KERNEL, true, false);
                        agent.send(&res_ok(id, reply)).await;
                    }
                    "host.update.start" => agent.send(&res_ok(id, json!({}))).await,
                    _ => {
                        let reply = status_reply("succeeded", Some(NEW), NEW);
                        agent.send(&res_ok(id, reply)).await;
                        break;
                    }
                }
            }
        }
        let rollout = ended_rollout(&hub).await;
        assert_eq!(rollout.message.as_deref(), message);
        let (ended, runs) = match state {
            "succeeded" => (RolloutState::Succeeded, 2),
            _ => (RolloutState::Failed, 1),
        };
        assert_eq!((rollout.state, run_count(&hub).await), (ended, runs));
    }
}

/// Such as one that restarts just then.
#[tokio::test]
async fn a_rollout_waits_for_a_host_that_is_away_but_not_for_ever() {
    for comes_back in [true, false] {
        let verify = Duration::from_millis(if comes_back { 5000 } else { 300 });
        let hub = setup_hub(verify).await;
        let (first, _cert, mut agent) = online_host(&hub, "a").await;
        let (second, cert, mut away) = online_host(&hub, "b").await;
        run_check_for_host(&hub, &first, &mut agent, OLD, KERNEL, true, false).await;
        started_rollout(&hub, &second, &mut away).await;
        let (id, _) = expect_op(&mut agent, "host.update.start").await;
        drop_link(&hub, &second, away).await;
        agent.send(&res_ok(id, json!({}))).await;
        let (id, _) = expect_op(&mut agent, "host.update.status").await;
        let done = status_reply("succeeded", Some(NEW), NEW);
        agent.send(&res_ok(id, done.clone())).await;
        ended_run_of(&hub, &first).await;
        if comes_back {
            a_while().await;
            let mut back = connect_host(&hub, &second, &cert, "b", false, OLD, KERNEL).await;
            let (id, _) = expect_op(&mut back, "host.update.start").await;
            back.send(&res_ok(id, json!({}))).await;
            let (id, _) = expect_op(&mut back, "host.update.status").await;
            back.send(&res_ok(id, done)).await;
            assert_eq!(ended_rollout(&hub).await.state, RolloutState::Succeeded);
        } else {
            assert_eq!(ended_rollout(&hub).await.state, RolloutState::Failed);
            assert_eq!(run_count(&hub).await, 1);
        }
    }
}

/// Wait until the host's only run has succeeded.
async fn ended_run_of(hub: &Hub, host_id: &str) {
    let run_id: String = sqlx::query_scalar("SELECT id FROM host_update_runs WHERE host_id = ?")
        .bind(host_id)
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_eq!(
        ended_run(hub, &run_id).await.state,
        UpdateRunState::Succeeded
    );
}

/// An agent forgets a run when its state directory is lost, or after a rollback
/// to one that prunes more. The system it reports still tells how it went.
#[tokio::test]
async fn a_run_that_the_agent_forgot_is_judged_by_its_system() {
    for (current, ended) in [
        (NEW, UpdateRunState::Succeeded),
        (OLD, UpdateRunState::Failed),
    ] {
        let hub = setup_hub(Duration::from_millis(300)).await;
        let (host_id, _cert, mut agent) = online_host(&hub, "homelab").await;
        let run_id = started_run(&hub, &host_id, &mut agent).await;
        let (id, _) = expect_op(&mut agent, "host.update.status").await;
        let verifying = status_reply("succeeded", Some(NEW), OLD);
        agent.send(&res_ok(id, verifying)).await;
        let mut forgotten = status_reply("running", None, OLD);
        forgotten["run"] = Value::Null;
        // It may still be switching.
        let (id, _) = expect_op(&mut agent, "host.update.status").await;
        agent.send(&res_ok(id, forgotten.clone())).await;
        forgotten["current_system"] = json!(current);
        let agent = tokio::spawn(async move {
            loop {
                let (id, _) = expect_op(&mut agent, "host.update.status").await;
                agent.send(&res_ok(id, forgotten.clone())).await;
            }
        });
        let run = ended_run(&hub, &run_id).await;
        agent.abort();
        assert_eq!(run.state, ended, "{current}");
        let message = (ended == UpdateRunState::Failed)
            .then_some("agent lost track of the active update run");
        assert_eq!(run.message.as_deref(), message);
    }
}

#[tokio::test]
async fn a_rollout_is_refused_while_a_run_goes_on() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (homelab, _cert, mut agent) = online_host(&hub, "homelab").await;
    run_check_for_host(&hub, &homelab, &mut agent, OLD, KERNEL, true, false).await;
    started_run(&hub, &homelab, &mut agent).await;
    let updates = &hub.state.updates;
    expect_conflict(updates.start_rollout(UpdateScope::IncusUi, false)).await;
}

/// A restarted hub has the rollout only in its database until it resumes it.
#[tokio::test]
async fn a_stored_rollout_keeps_others_from_starting() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (homelab, _cert, _agent) = online_host(&hub, "homelab").await;
    sql(
        &hub,
        "INSERT INTO update_rollouts (id, scope, state, host_ids, current_index, started_at) \
         VALUES ('r', 'incus_ui', 'running', '[]', 0, 1700000000)",
    )
    .await;
    let updates = &hub.state.updates;
    expect_conflict(updates.start_update(&homelab, UpdateScope::All, None, false)).await;
    expect_conflict(updates.start_rollout(UpdateScope::IncusUi, false)).await;
}

#[tokio::test]
async fn a_host_that_cannot_be_updated_is_not_checked() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    hub.state.updates.spawn();
    let old_cert = AgentCert::new();
    let old_id = hub.host("old", Some(&old_cert)).await;
    let old = connect_v2(&hub, &old_id, &old_cert, OLD).await;
    let cert = AgentCert::new();
    let host_id = hub.host("off", Some(&cert)).await;
    let mut hello = update_hello("off", false, OLD, KERNEL);
    hello.update_enabled = false;
    let mut off = hub.raw_agent(&cert).await;
    off.send(&AgentMsg::Hello(hello)).await;
    hub.wait_status(&host_id, HostStatus::Online).await;
    for mut agent in [old, off] {
        let quiet = tokio::time::timeout(Duration::from_millis(200), agent.next()).await;
        assert!(quiet.is_err(), "asked for a check");
    }
}

#[tokio::test]
async fn old_runs_and_rollouts_are_forgotten() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let host_id = hub.host("homelab", None).await;
    let other = hub.host("phone", None).await;
    let run = |i: i64, host_id: &str, state| UpdateRunSummary {
        id: format!("{host_id}-{i}"),
        host_id: host_id.into(),
        rollout_id: None,
        kind: UpdateRunKind::Update,
        scope: Some(UpdateScope::IncusUi),
        state,
        previous_system: None,
        target_system: None,
        message: None,
        started_at: i,
        finished_at: None,
        by_key: false,
    };
    let rollout = |i: i64, state| RolloutSummary {
        id: format!("rollout-{i}"),
        scope: UpdateScope::IncusUi,
        state,
        host_ids: vec![],
        current_index: 0,
        message: None,
        started_at: i,
        finished_at: (state != RolloutState::Running).then_some(i),
        by_key: false,
    };
    let db = &hub.state.db;
    let old = run(0, &other, UpdateRunState::Succeeded);
    store::insert_run(db, &old).await.unwrap();
    for i in 0..60 {
        // One that runs is kept, however old.
        let (ran, rolled) = match i {
            0 => (UpdateRunState::Verifying, RolloutState::Running),
            _ => (UpdateRunState::Failed, RolloutState::Failed),
        };
        store::insert_run(db, &run(i, &host_id, ran)).await.unwrap();
        store::insert_rollout(db, &rollout(i, rolled))
            .await
            .unwrap();
    }
    for (query, kept) in [
        (
            "SELECT started_at FROM host_update_runs WHERE host_id = ?",
            51,
        ),
        ("SELECT started_at FROM update_rollouts WHERE id != ?", 51),
    ] {
        let mut left: Vec<i64> = sqlx::query_scalar(query)
            .bind(&host_id)
            .fetch_all(db)
            .await
            .unwrap();
        left.sort_unstable();
        assert_eq!(left.len(), kept);
        assert_eq!((left[0], left[1], left[50]), (0, 10, 59));
    }
    assert!(store::get_run(db, &old.id).await.unwrap().is_some());
}
