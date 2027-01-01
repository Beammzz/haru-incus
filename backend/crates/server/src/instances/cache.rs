//! The instance list per host, in memory. A worker keeps it fresh: it
//! refreshes a host when its agent connects, on lifecycle events and every 30 s.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::broadcast::Sender;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use crate::agents::registry::HubEvent;
use crate::app::AppState;
use crate::events::{self, AppEvent};
use crate::hosts::status::HostStatus;
use crate::instances::model::{InstanceSummary, summaries};
use crate::instances::read;
use crate::rdp::store;

/// How often every online host is refreshed.
pub const REFRESH_EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Inner {
    hosts: HashMap<String, HostEntry>,
    /// Deleted hosts: a refresh that was in flight cannot bring them back.
    removed: HashSet<String>,
    /// Hosts with a refresh running; `true` when another was asked for meanwhile.
    refreshing: HashMap<String, bool>,
}

struct HostEntry {
    instances: Vec<InstanceSummary>,
    stale: bool,
}

/// The entries as `list` shows them: `stale` set from the host's flag.
fn visible(entry: &HostEntry) -> impl Iterator<Item = InstanceSummary> + '_ {
    entry.instances.iter().cloned().map(|mut i| {
        i.stale = entry.stale;
        i
    })
}

/// The order of [`Cache::list`].
fn by_name(i: &InstanceSummary) -> (&str, &str, &str) {
    (&i.host_name, &i.name, &i.project)
}

/// Its project and name: on a host, no other has both.
fn id(i: &InstanceSummary) -> (String, String) {
    (i.project.clone(), i.name.clone())
}

pub struct Cache {
    inner: Mutex<Inner>,
    /// Every change to what `list` shows goes out as `instance.updated` or
    /// `instance.removed`, sent with the lock held so they keep their order.
    changes: Sender<AppEvent>,
}

impl Default for Cache {
    fn default() -> Self {
        Self::new(events::channel())
    }
}

impl Cache {
    pub fn new(changes: Sender<AppEvent>) -> Self {
        Self {
            inner: Mutex::default(),
            changes,
        }
    }

    fn send(&self, event: AppEvent) {
        let _ = self.changes.send(event);
    }

    /// The cached instances (of `host` if given) by host name, name, then project, with
    /// `stale` set for a host that is offline or whose refresh failed.
    pub fn list(&self, host: Option<&str>) -> Vec<InstanceSummary> {
        let inner = self.inner.lock().unwrap();
        let mut all: Vec<InstanceSummary> = inner
            .hosts
            .iter()
            .filter(|(id, _)| host.is_none_or(|h| h == id.as_str()))
            .flat_map(|(_, e)| visible(e))
            .collect();
        all.sort_by(|a, b| by_name(a).cmp(&by_name(b)));
        all
    }

    /// A refresh succeeded.
    pub fn set(&self, host_id: &str, instances: Vec<InstanceSummary>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.removed.contains(host_id) {
            return;
        }
        let new = HostEntry {
            instances,
            stale: false,
        };
        let before: HashMap<_, InstanceSummary> = inner
            .hosts
            .get(host_id)
            .map(|old| visible(old).map(|i| (id(&i), i)).collect())
            .unwrap_or_default();
        let mut now = HashSet::new();
        for instance in visible(&new) {
            let id = id(&instance);
            let same = before.get(&id) == Some(&instance);
            now.insert(id);
            if !same {
                self.send(AppEvent::InstanceUpdated { instance });
            }
        }
        let gone = inner
            .hosts
            .get(host_id)
            .into_iter()
            .flat_map(|old| old.instances.iter().map(id))
            .filter(|id| !now.contains(id));
        for (project, name) in gone {
            self.send(AppEvent::InstanceRemoved {
                host_id: host_id.to_owned(),
                project,
                name,
            });
        }
        inner.hosts.insert(host_id.to_owned(), new);
    }

    /// Keep what is known about `host_id`, but flag it as possibly out of date.
    pub fn mark_stale(&self, host_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(e) = inner.hosts.get_mut(host_id)
            && !e.stale
        {
            e.stale = true;
            for instance in visible(e) {
                self.send(AppEvent::InstanceUpdated { instance });
            }
        }
    }

    /// The host was deleted.
    pub fn remove(&self, host_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(entry) = inner.hosts.remove(host_id) {
            for instance in entry.instances {
                self.send(AppEvent::InstanceRemoved {
                    host_id: host_id.to_owned(),
                    project: instance.project,
                    name: instance.name,
                });
            }
        }
        inner.removed.insert(host_id.to_owned());
    }

    /// Ask for a refresh of `host_id`. `true`: none is running, the caller
    /// must run one, then call [`Cache::finish`] until it says stop. `false`:
    /// one is running and will go again once it ends.
    fn begin(&self, host_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        match inner.refreshing.get_mut(host_id) {
            Some(again) => {
                *again = true;
                false
            }
            None => {
                inner.refreshing.insert(host_id.to_owned(), false);
                true
            }
        }
    }

    /// A refresh ended. `true`: another was asked for meanwhile, run it.
    fn finish(&self, host_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        match inner.refreshing.get_mut(host_id) {
            Some(again) if *again => {
                *again = false;
                true
            }
            _ => {
                inner.refreshing.remove(host_id);
                false
            }
        }
    }
}

/// Start the worker that keeps `state.instances` fresh.
pub fn spawn(state: AppState) -> JoinHandle<()> {
    spawn_every(state, REFRESH_EVERY)
}

/// [`spawn`] with its own refresh period (tests).
pub fn spawn_every(state: AppState, period: Duration) -> JoinHandle<()> {
    // Subscribe before the task runs, so no event between the call and the
    // first poll is missed.
    let events = state.registry.subscribe();
    tokio::spawn(run(state, events, period))
}

async fn run(
    state: AppState,
    mut events: tokio::sync::broadcast::Receiver<HubEvent>,
    period: Duration,
) {
    let mut tick = tokio::time::interval_at(Instant::now() + period, period);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => on_event(&state, event),
                // Missed some: look at everything again.
                Err(RecvError::Lagged(_)) => refresh_all(&state).await,
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => refresh_all(&state).await,
        }
    }
}

fn on_event(state: &AppState, event: HubEvent) {
    match event {
        HubEvent::HostStatus {
            host_id,
            status: HostStatus::Online,
        } => trigger(state, &host_id),
        HubEvent::HostStatus { host_id, .. } => mark_stale(state, &host_id),
        HubEvent::HostRemoved { host_id } => state.instances.remove(&host_id),
        HubEvent::IncusEvent { host_id, data } if data["type"] == "lifecycle" => {
            trigger(state, &host_id)
        }
        HubEvent::IncusEvent { .. } | HubEvent::HostStats { .. } => {}
    }
}

/// Refresh the online hosts, flag the others.
async fn refresh_all(state: &AppState) {
    let ids: Vec<(String,)> = match sqlx::query_as("SELECT id FROM hosts")
        .fetch_all(&state.db)
        .await
    {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!("instance refresh: listing hosts failed: {e}");
            return;
        }
    };
    for (id,) in ids {
        match state.registry.host(&id).map(|h| h.status) {
            Some(HostStatus::Online) => trigger(state, &id),
            _ => mark_stale(state, &id),
        }
    }
}

/// Refresh `host_id` in the background, at most one at a time per host; a
/// request that comes in meanwhile makes one more run after it.
fn trigger(state: &AppState, host_id: &str) {
    if !state.instances.begin(host_id) {
        return;
    }
    let state = state.clone();
    let host_id = host_id.to_owned();
    tokio::spawn(async move {
        loop {
            refresh(&state, &host_id).await;
            if !state.instances.finish(&host_id) {
                break;
            }
        }
    });
}

/// The list of `host_id` could not be read again.
fn mark_stale(state: &AppState, host_id: &str) {
    state.instances.mark_stale(host_id);
    state.metrics.instances_unknown(host_id);
}

async fn refresh(state: &AppState, host_id: &str) {
    let list = read::list(&state.registry, host_id).await;
    let name: Result<Option<(String,)>, _> = sqlx::query_as("SELECT name FROM hosts WHERE id = ?")
        .bind(host_id)
        .fetch_optional(&state.db)
        .await;
    match (list, name) {
        (Ok(metadata), Ok(Some((name,)))) => {
            let now = state.clock.now();
            state.metrics.instances_read(host_id, &metadata, now);
            state
                .instances
                .set(host_id, summaries(host_id, &name, &metadata));
            let records = metadata.as_array().map_or(&[][..], Vec::as_slice);
            store::revoke_gone(state, host_id, records).await;
        }
        // Deleted meanwhile: nothing to keep.
        (_, Ok(None)) => {}
        (list, name) => {
            if let Err(e) = list {
                tracing::warn!(
                    "instance refresh of host {host_id} failed ({}): {}",
                    e.code,
                    e.message
                );
            }
            if let Err(e) = name {
                tracing::warn!("instance refresh of host {host_id}: reading its name failed: {e}");
            }
            mark_stale(state, host_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_during_a_refresh_collapse_into_one_more() {
        let cache = Cache::default();
        assert!(cache.begin("h"));
        // Three asks while it runs: one more run, not three.
        assert!(!cache.begin("h"));
        assert!(!cache.begin("h"));
        assert!(!cache.begin("h"));
        assert!(cache.finish("h"));
        assert!(!cache.finish("h"));
        // Idle again, and other hosts are independent.
        assert!(cache.begin("h"));
        assert!(cache.begin("other"));
    }

    #[test]
    fn removed_host_stays_gone() {
        let cache = Cache::default();
        cache.remove("h");
        cache.set("h", Vec::new());
        cache.mark_stale("h");
        assert!(cache.list(Some("h")).is_empty());
        assert!(cache.inner.lock().unwrap().hosts.is_empty());
    }
}
