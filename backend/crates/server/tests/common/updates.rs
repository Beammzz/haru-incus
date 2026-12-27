//! A hub with a fast update manager and agents that support updates.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use protocol::{AgentMsg, Hello, PROTOCOL_VERSION};
use serde_json::{Value, json};
use server::hosts::status::HostStatus;
use server::updates::{UpdateTiming, Updates};

use super::hub::{Hub, TestAgent, hello};
use super::tls::AgentCert;

pub fn fast_timing(verify_timeout: Duration) -> UpdateTiming {
    UpdateTiming {
        poll_interval: Duration::from_millis(20),
        verify_timeout,
        unreachable_timeout: Duration::from_secs(30),
        busy_timeout: Duration::from_secs(30),
        check_interval: Duration::from_secs(30 * 60),
        check_timeout: Duration::from_secs(5),
        preview_timeout: Duration::from_secs(5),
        status_timeout: Duration::from_secs(2),
        start_timeout: Duration::from_secs(1),
    }
}

pub async fn setup_hub(verify_timeout: Duration) -> Hub {
    setup_hub_with(fast_timing(verify_timeout)).await
}

pub async fn setup_hub_with(timing: UpdateTiming) -> Hub {
    let mut hub = Hub::new().await;
    let updates = Arc::new(
        Updates::new(
            hub.state.db.clone(),
            hub.state.registry.clone(),
            hub.state.jobs.clone(),
            hub.state.clock.clone(),
            hub.state.changes.clone(),
        )
        .with_timing(timing),
    );
    hub.state.updates = updates;
    hub
}

pub fn update_hello(hostname: &str, is_hub_host: bool, system: &str, kernel: &str) -> Hello {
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
        projects: true,
    }
}

pub async fn connect_host(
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

pub fn check_reply(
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

/// Connect as an agent from before updates existed, on `system`.
pub async fn connect_v2(hub: &Hub, host_id: &str, cert: &AgentCert, system: &str) -> TestAgent {
    let mut hello = hello(2);
    hello.system = Some(system.into());
    let mut agent = hub.raw_agent(cert).await;
    agent.send(&AgentMsg::Hello(hello)).await;
    hub.wait_status(host_id, HostStatus::Online).await;
    agent
}

pub fn res_err(id: u64, code: &str, message: &str) -> AgentMsg {
    AgentMsg::Res {
        id,
        ok: false,
        data: None,
        error: Some(protocol::RpcError {
            code: code.into(),
            message: message.into(),
        }),
    }
}
