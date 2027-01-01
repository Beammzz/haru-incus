//! `GET /metrics`: the numbers of now, for Prometheus.

use std::fmt::Write as _;

use axum::extract::State;
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};

use super::settings;
use crate::app::AppState;
use crate::auth::extract;
use crate::auth::session::{token_hash, unix};
use crate::error::ApiError;
use crate::hosts::status::HostStatus;

/// Not in `openapi.json`: it is for Prometheus, not for the app.
pub async fn metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let settings = settings::load(&state.db).await?;
    if !settings.export {
        return Err(ApiError::NO_SUCH_ENDPOINT);
    }
    let (token, from_cookie) = extract::token(&headers)?;
    if from_cookie || settings.token_hash != Some(token_hash(token)) {
        return Err(ApiError::UNAUTHORIZED);
    }
    let text = text(&state).await?;
    state.metrics.was_read(unix(state.clock.now()));
    let headers = [
        (
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        ),
        (header::CACHE_CONTROL, "no-store"),
    ];
    Ok((headers, text).into_response())
}

/// A metric with its lines, which must stay together.
struct Family {
    name: &'static str,
    kind: &'static str,
    help: &'static str,
    lines: String,
}

impl Family {
    const fn new(name: &'static str, kind: &'static str, help: &'static str) -> Self {
        Self {
            name,
            kind,
            help,
            lines: String::new(),
        }
    }

    fn add(&mut self, labels: &str, value: Option<impl std::fmt::Display>) {
        if let Some(value) = value {
            let _ = writeln!(self.lines, "{}{{{labels}}} {value}", self.name);
        }
    }
}

/// A label's value, as the text format wants it.
fn escaped(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

async fn text(state: &AppState) -> Result<String, ApiError> {
    // One whose agent never enrolled has nothing to be up.
    let hosts: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, name FROM hosts WHERE agent_fingerprint IS NOT NULL ORDER BY name",
    )
    .fetch_all(&state.db)
    .await?;
    let gauge = |name, help| Family::new(name, "gauge", help);
    let counter = |name, help| Family::new(name, "counter", help);
    let mut up = gauge("incusui_host_up", "Whether the host's agent is connected.");
    let mut host = [
        gauge(
            "incusui_host_cpu_ratio",
            "Part of all cores in use, over 15 seconds.",
        ),
        gauge("incusui_host_memory_bytes", "Memory in use."),
        gauge("incusui_host_memory_total_bytes", "Memory of the host."),
        gauge(
            "incusui_host_disk_bytes",
            "Space in use on the root filesystem.",
        ),
        gauge(
            "incusui_host_disk_total_bytes",
            "Size of the root filesystem.",
        ),
        counter(
            "incusui_host_network_receive_bytes_total",
            "Bytes received on the network hardware.",
        ),
        counter(
            "incusui_host_network_transmit_bytes_total",
            "Bytes sent on the network hardware.",
        ),
    ];
    let mut battery = gauge(
        "incusui_host_battery_ratio",
        "Charge of the battery, of a host that has one.",
    );
    let mut instance = [
        counter("incusui_instance_cpu_seconds_total", "CPU time used."),
        gauge("incusui_instance_memory_bytes", "Memory in use."),
        counter(
            "incusui_instance_network_receive_bytes_total",
            "Bytes received on the Incus NICs.",
        ),
        counter(
            "incusui_instance_network_transmit_bytes_total",
            "Bytes sent on the Incus NICs.",
        ),
    ];
    for (id, name) in hosts {
        let labels = format!("host=\"{}\"", escaped(&name));
        let online = is_online(state, &id);
        up.add(&labels, Some(u8::from(online)));
        if !online {
            continue;
        }
        if let Some(now) = state.metrics.host(&id) {
            let whole = [
                now.memory_used,
                now.memory_total,
                now.disk_used,
                now.disk_total,
                now.net.map(|n| n.0),
                now.net.map(|n| n.1),
            ];
            host[0].add(&labels, now.cpu);
            battery.add(&labels, now.battery);
            for (family, value) in host[1..].iter_mut().zip(whole) {
                family.add(&labels, value);
            }
        }
        for (project, name, now) in state.metrics.instances(&id) {
            let mut labels = format!("{labels},instance=\"{}\"", escaped(&name));
            // Not for `default`, so that its series from before go on.
            if let Some(project) = project.told() {
                let _ = write!(labels, ",project=\"{}\"", escaped(&project));
            }
            instance[0].add(&labels, Some(now.cpu_ns as f64 / 1e9));
            instance[1].add(&labels, Some(now.memory_used));
            instance[2].add(&labels, now.net.map(|n| n.0));
            instance[3].add(&labels, now.net.map(|n| n.1));
        }
    }
    let mut out = String::new();
    for f in [&up, &battery].into_iter().chain(&host).chain(&instance) {
        if !f.lines.is_empty() {
            let _ = write!(
                out,
                "# HELP {0} {1}\n# TYPE {0} {2}\n{3}",
                f.name, f.help, f.kind, f.lines
            );
        }
    }
    Ok(out)
}

pub(super) fn is_online(state: &AppState, host_id: &str) -> bool {
    state
        .registry
        .host(host_id)
        .is_some_and(|h| h.status == HostStatus::Online)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_escaped() {
        assert_eq!(escaped("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }
}
