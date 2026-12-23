//! Tests for the hub update manager: SQLite persistence, log tailing,
//! disconnect tolerance, system verification, hub restart recovery, and rollouts.

use std::sync::Arc;
use std::time::Duration;

use protocol::{AgentMsg, Hello, PROTOCOL_VERSION};
use serde_json::{Value, json};
use server::agents::registry::Registry;
use server::agents::rpc::LinkTiming;
use server::clock::Clock;
use server::events::AppEvent;
use server::hosts::status::HostStatus;
use server::updates::{
    MAX_LOG_BYTES, RolloutState, UpdateRunState, UpdateScope, UpdateTiming, Updates,
};
use tokio::sync::broadcast;

mod common;

use common::hub::{Hub, TestAgent, res_ok};
use common::tls::AgentCert;

fn fast_timing(verify_timeout: Duration) -> UpdateTiming {
    UpdateTiming {
        poll_interval: Duration::from_millis(20),
        verify_timeout,
        check_interval: Duration::from_secs(30 * 60),
        check_timeout: Duration::from_secs(5),
        preview_timeout: Duration::from_secs(5),
        status_timeout: Duration::from_secs(2),
    }
}

async fn setup_hub(verify_timeout: Duration) -> Hub {
    let mut hub = Hub::new().await;
    let updates = Arc::new(
        Updates::new(
            hub.state.db.clone(),
            hub.state.registry.clone(),
            hub.state.jobs.clone(),
            hub.state.clock.clone(),
            hub.state.changes.clone(),
        )
        .with_timing(fast_timing(verify_timeout)),
    );
    hub.state.updates = updates;
    hub
}

fn update_hello(hostname: &str, is_hub_host: bool, system: &str, kernel: &str) -> Hello {
    Hello {
        agent_version: "0.2.0".into(),
        protocol_version: PROTOCOL_VERSION,
        hostname: hostname.into(),
        arch: "aarch64".into(),
        os: "NixOS 26.05".into(),
        kernel: "6.12.0".into(),
        incus_version: "6.20".into(),
        system: Some(system.into()),
        booted_kernel: Some(kernel.into()),
        current_kernel: Some(kernel.into()),
        update_enabled: true,
        allow_reboot: true,
        reboot_note: None,
        is_hub_host,
    }
}

async fn connect_host(
    hub: &Hub,
    host_id: &str,
    cert: &AgentCert,
    name: &str,
    is_hub_host: bool,
    system: &str,
    kernel: &str,
) -> TestAgent {
    let mut agent = hub.raw_agent(cert).await;
    agent
        .send(&AgentMsg::Hello(update_hello(
            name,
            is_hub_host,
            system,
            kernel,
        )))
        .await;
    hub.wait_status(host_id, HostStatus::Online).await;
    agent
}

fn check_reply(
    current_system: &str,
    kernel: &str,
    incus_ui_update: bool,
    other_update: bool,
) -> Value {
    let mut inputs = vec![json!({
        "name": "incus-ui",
        "current_rev": "aaaa",
        "current_date": 1700000000,
        "latest_rev": if incus_ui_update { "bbbb" } else { "aaaa" },
        "latest_date": if incus_ui_update { 1700003600 } else { 1700000000 },
        "update_available": incus_ui_update,
    })];
    inputs.push(json!({
        "name": "nixpkgs",
        "current_rev": "1111",
        "current_date": 1700000000,
        "latest_rev": if other_update { "2222" } else { "1111" },
        "latest_date": if other_update { 1700003600 } else { 1700000000 },
        "update_available": other_update,
    }));
    json!({
        "configured": true,
        "flake": "/etc/nixos",
        "target": "host",
        "incus_ui_input": "incus-ui",
        "current_system": current_system,
        "booted_kernel": kernel,
        "current_kernel": kernel,
        "reboot_needed": false,
        "allow_reboot": true,
        "reboot_note": null,
        "inputs": inputs,
        "incus_ui_update": incus_ui_update,
        "any_update": incus_ui_update || other_update,
        "checked_at": 1700003600,
    })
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
                .start_update(&host_id, UpdateScope::IncusUi, None)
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
        tokio::spawn(async move { updates.start_update(&host_id, UpdateScope::All, None).await })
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
                .start_update(&host_id, UpdateScope::IncusUi, None)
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
         (id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, log) \
         VALUES (?, ?, ?, 'update', 'incus_ui', 'verifying', '/nix/store/p1-old', '/nix/store/p1-new', NULL, 1700000000, NULL, 'prior\n')",
    )
    .bind(run_p1)
    .bind(&id_p1)
    .bind(rollout_id)
    .execute(&hub.state.db)
    .await
    .unwrap();

    // New Updates instance represents a fresh hub process with empty in-memory state.
    let new_registry = Arc::new(Registry::new(
        hub.state.clock.clone(),
        LinkTiming::default(),
    ));
    let mut hub_restarted = hub;
    hub_restarted.state.registry = new_registry;
    let restarted_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    hub_restarted.addr = restarted_listener.local_addr().unwrap();
    hub_restarted.server.abort();
    hub_restarted.server = tokio::spawn(server::agents::listener::serve_with(
        restarted_listener,
        hub_restarted.state.clone(),
        server::agents::listener::Limits::default(),
    ));
    let restarted_updates = Arc::new(
        Updates::new(
            hub_restarted.state.db.clone(),
            hub_restarted.state.registry.clone(),
            hub_restarted.state.jobs.clone(),
            hub_restarted.state.clock.clone(),
            hub_restarted.state.changes.clone(),
        )
        .with_timing(fast_timing(Duration::from_secs(2))),
    );
    hub_restarted.state.updates = restarted_updates.clone();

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
        .start_rollout(UpdateScope::IncusUi)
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
        .start_rollout(UpdateScope::All)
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
        .start_rollout(UpdateScope::All)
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
        .start_rollout(UpdateScope::IncusUi)
        .await
        .unwrap();

    // Concurrent rollout must fail with 409 conflict.
    let err = hub
        .state
        .updates
        .start_rollout(UpdateScope::IncusUi)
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
                .start_update(&host_id, UpdateScope::IncusUi, None)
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
