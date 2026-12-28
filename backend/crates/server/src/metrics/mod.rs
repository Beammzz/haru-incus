//! What hosts and instances use: the numbers of now, the history behind the
//! Dashboard's graphs, and the export for Prometheus.

pub mod api;
pub mod export;
pub mod history;
pub mod instances;
pub mod settings;

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use crate::agents::registry::HubEvent;
use crate::app::AppState;
use crate::auth::session::unix;
use crate::hosts::status::HostStatus;
use crate::projects::Project;
use history::Sample;
use instances::{InstanceNow, Running};

/// How often samples are written: seldom, as the hub may run from a phone's flash.
pub const WRITE_EVERY: Duration = Duration::from_secs(60);

const PRUNE_EVERY: Duration = Duration::from_secs(3600);

/// Two readings of a counter closer than this give no rate: after a stall the
/// pushes of a link arrive at once.
const RATE_MIN: Duration = Duration::from_secs(5);

/// Nor do two that are further apart: that is a gap, not a rate of now.
const RATE_MAX: Duration = Duration::from_secs(60);

/// Samples kept in memory while the database can't be written.
const PENDING_MAX: usize = 20_000;

/// The latest push of a host that is online.
#[derive(Debug, Clone)]
pub struct HostNow {
    pub at: SystemTime,
    pub cpu: Option<f64>,
    pub memory_used: Option<u64>,
    pub memory_total: Option<u64>,
    pub disk_used: Option<u64>,
    pub disk_total: Option<u64>,
    /// Battery charge, 0 to 1, when the host has one.
    pub battery: Option<f64>,
    /// Bytes received and sent since the host started.
    pub net: Option<(u64, u64)>,
    /// The reading of `net` that the next rate starts from.
    base: Option<(SystemTime, (u64, u64))>,
}

#[derive(Default)]
struct Inner {
    hosts: HashMap<String, HostNow>,
    /// Not written yet, oldest first.
    pending: Vec<Sample>,
    /// By host.
    instances: HashMap<String, Running>,
    /// When Prometheus last read `/metrics`.
    last_read: Option<i64>,
}

#[derive(Default)]
pub struct Metrics {
    inner: Mutex<Inner>,
    /// Held while samples move from `pending` to the database, so a reader
    /// finds each of them once.
    moving: tokio::sync::Mutex<()>,
}

impl Metrics {
    /// A `stats` push of `host_id`.
    pub fn host_stats(&self, host_id: &str, data: &Value, now: SystemTime) {
        let number = |key: &str| data[key].as_u64();
        let net = number("net_rx").zip(number("net_tx"));
        let battery = data["battery_percent"]
            .as_f64()
            .map(|v| (v / 100.0).clamp(0.0, 1.0));
        let mut inner = self.inner.lock().unwrap();
        let earlier = inner.hosts.get(host_id).and_then(|h| h.base);
        let (rate, base) = match (earlier, net) {
            (Some((at, before)), Some(after)) => match now.duration_since(at) {
                Ok(gone) if gone < RATE_MIN => (None, earlier),
                Ok(gone) if gone <= RATE_MAX => (rates(before, after, gone), Some((now, after))),
                _ => (None, Some((now, after))),
            },
            (_, net) => (None, net.map(|n| (now, n))),
        };
        let host = HostNow {
            at: now,
            cpu: data["cpu_used"].as_f64().map(|v| v.clamp(0.0, 1.0)),
            memory_used: number("mem_used"),
            memory_total: number("mem_total"),
            disk_used: number("disk_used"),
            disk_total: number("disk_total"),
            battery,
            net,
            base,
        };
        let memory = host
            .memory_used
            .zip(host.memory_total)
            .filter(|(_, total)| *total > 0)
            .map(|(used, total)| (used as f64 / total as f64).min(1.0));
        inner.pending.push(Sample {
            host_id: host_id.to_owned(),
            at: unix(now),
            cpu: host.cpu,
            memory,
            battery,
            net_rx: rate.map(|r| r.0),
            net_tx: rate.map(|r| r.1),
        });
        let over = inner.pending.len().saturating_sub(PENDING_MAX);
        inner.pending.drain(..over);
        inner.hosts.insert(host_id.to_owned(), host);
    }

    /// `host_id` is not online: nothing is known of now.
    pub fn host_gone(&self, host_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.hosts.remove(host_id);
        inner.instances.remove(host_id);
    }

    /// `host_id` was deleted.
    pub fn host_removed(&self, host_id: &str) {
        self.host_gone(host_id);
        let mut inner = self.inner.lock().unwrap();
        inner.pending.retain(|s| s.host_id != host_id);
    }

    /// The latest push of `host_id`, if it is online.
    pub fn host(&self, host_id: &str) -> Option<HostNow> {
        self.inner.lock().unwrap().hosts.get(host_id).cloned()
    }

    /// The instance list of `host_id` was read, with its state.
    pub fn instances_read(&self, host_id: &str, records: &Value, now: SystemTime) {
        let mut inner = self.inner.lock().unwrap();
        let before = inner.instances.remove(host_id).unwrap_or_default();
        let after = instances::read(&before, records, now);
        inner.instances.insert(host_id.to_owned(), after);
    }

    /// The instance list of `host_id` could not be read.
    pub fn instances_unknown(&self, host_id: &str) {
        self.inner.lock().unwrap().instances.remove(host_id);
    }

    /// The running instances of `host_id`, by name, then project.
    pub fn instances(&self, host_id: &str) -> Vec<(Project, String, InstanceNow)> {
        let inner = self.inner.lock().unwrap();
        let mut all: Vec<_> = inner
            .instances
            .get(host_id)
            .into_iter()
            .flatten()
            .map(|((project, name), now)| (project.clone(), name.clone(), now.clone()))
            .collect();
        all.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        all
    }

    pub fn last_read(&self) -> Option<i64> {
        self.inner.lock().unwrap().last_read
    }

    fn was_read(&self, at: i64) {
        self.inner.lock().unwrap().last_read = Some(at);
    }

    /// Write what is only in memory.
    pub async fn flush(&self, db: &SqlitePool) -> sqlx::Result<()> {
        let _moving = self.moving.lock().await;
        let samples = std::mem::take(&mut self.inner.lock().unwrap().pending);
        if samples.is_empty() {
            return Ok(());
        }
        let done = history::write(db, &samples).await;
        if done.is_err() {
            let mut inner = self.inner.lock().unwrap();
            let newer = std::mem::replace(&mut inner.pending, samples);
            inner.pending.extend(newer);
        }
        done
    }
}

/// Bytes a second in and out; `None` if a counter went back.
fn rates(before: (u64, u64), after: (u64, u64), gone: Duration) -> Option<(f64, f64)> {
    let rx = after.0.checked_sub(before.0)?;
    let tx = after.1.checked_sub(before.1)?;
    let secs = gone.as_secs_f64();
    Some((rx as f64 / secs, tx as f64 / secs))
}

/// Run `serving` until it ends or `stop` does, then write what is only in memory.
pub async fn serve_until<E>(
    state: &AppState,
    serving: impl Future<Output = Result<(), E>>,
    stop: impl Future<Output = Result<(), E>>,
) -> Result<(), E> {
    let done = tokio::select! {
        done = serving => done,
        done = stop => done,
    };
    if let Err(e) = state.metrics.flush(&state.db).await {
        tracing::warn!("writing metrics failed: {e}");
    }
    done
}

/// Start the worker that collects, writes and deletes samples.
pub fn spawn(state: AppState) -> JoinHandle<()> {
    // Subscribe before the task runs, so nothing in between is missed.
    let events = state.registry.subscribe();
    tokio::spawn(run(state, events))
}

async fn run(state: AppState, mut events: Receiver<HubEvent>) {
    let mut write = tokio::time::interval_at(Instant::now() + WRITE_EVERY, WRITE_EVERY);
    write.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut prune = tokio::time::interval(PRUNE_EVERY);
    prune.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => on_event(&state, event),
                // The missed pushes are a gap. A missed end of a link is not:
                // whoever reads also asks the registry.
                Err(RecvError::Lagged(n)) => tracing::warn!("metrics: missed {n} events"),
                Err(RecvError::Closed) => return,
            },
            _ = write.tick() => {
                if let Err(e) = state.metrics.flush(&state.db).await {
                    tracing::warn!("writing metrics failed: {e}");
                }
            }
            _ = prune.tick() => {
                if let Err(e) = prune_old(&state).await {
                    tracing::warn!("deleting old metrics failed: {e}");
                }
            }
        }
    }
}

fn on_event(state: &AppState, event: HubEvent) {
    match event {
        HubEvent::HostStats { host_id, data } => {
            state.metrics.host_stats(&host_id, &data, state.clock.now());
        }
        HubEvent::HostStatus {
            status: HostStatus::Online,
            ..
        }
        | HubEvent::IncusEvent { .. } => {}
        HubEvent::HostStatus { host_id, .. } => state.metrics.host_gone(&host_id),
        HubEvent::HostRemoved { host_id } => state.metrics.host_removed(&host_id),
    }
}

async fn prune_old(state: &AppState) -> sqlx::Result<()> {
    let keep = settings::load(&state.db).await?.keep_days;
    history::prune(&state.db, unix(state.clock.now()), keep).await
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn at(ms: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_000 + ms)
    }

    /// The network rates of pushes at `(ms, rx, tx)`.
    fn net(pushes: &[(u64, u64, u64)]) -> Vec<Option<(f64, f64)>> {
        let m = Metrics::default();
        for (ms, rx, tx) in pushes {
            m.host_stats("a", &json!({"net_rx": rx, "net_tx": tx}), at(*ms));
        }
        let inner = m.inner.lock().unwrap();
        inner
            .pending
            .iter()
            .map(|s| s.net_rx.zip(s.net_tx))
            .collect()
    }

    #[test]
    fn network_rates_need_two_readings() {
        let got = net(&[(0, 1000, 0), (15_000, 16_000, 3000), (30_000, 16_000, 3000)]);
        assert_eq!(got, [None, Some((1000.0, 200.0)), Some((0.0, 0.0))]);
    }

    #[test]
    fn a_counter_that_starts_again_is_a_gap() {
        let got = net(&[(0, 9000, 9000), (15_000, 150, 150), (30_000, 300, 300)]);
        assert_eq!(got, [None, None, Some((10.0, 10.0))]);
    }

    #[test]
    fn pushes_that_arrive_together_are_no_peak() {
        let got = net(&[
            (0, 0, 0),
            (30_000, 30_000, 0),
            (30_010, 45_000, 0),
            (45_000, 60_000, 0),
        ]);
        assert_eq!(got, [None, Some((1000.0, 0.0)), None, Some((2000.0, 0.0))]);
    }

    #[test]
    fn readings_far_apart_are_a_gap() {
        assert_eq!(net(&[(0, 0, 0), (61_000, 61_000, 0)]), [None, None]);
    }

    #[test]
    fn a_push_without_the_new_numbers_still_counts() {
        let m = Metrics::default();
        m.host_stats("a", &json!({"mem_used": 1, "mem_total": 4}), at(0));
        m.host_stats(
            "a",
            &json!({"mem_used": 1, "mem_total": 0, "cpu_used": 7}),
            at(1),
        );
        let inner = m.inner.lock().unwrap();
        assert_eq!(
            (inner.pending[0].cpu, inner.pending[0].memory),
            (None, Some(0.25))
        );
        assert_eq!(
            (inner.pending[1].cpu, inner.pending[1].memory),
            (Some(1.0), None)
        );
    }
}
