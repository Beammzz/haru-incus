//! Update check cache, persistent run watcher, dry-build preview, rollback,
//! reboot, and sequential multi-host rollout orchestration.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use protocol::RpcError;
use serde::Deserialize;
use serde_json::json;
use sqlx::SqlitePool;
use tokio::sync::Notify;
use tokio::sync::broadcast::Sender;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, MissedTickBehavior};

use crate::agents::registry::{HostView, HubEvent, Registry};
use crate::auth::session::unix;
use crate::clock::Clock;
use crate::error::ApiError;
use crate::events::AppEvent;
use crate::hosts::status::HostStatus;
use crate::jobs::Jobs;

use super::store;
use super::{
    FlakeInputStatus, HostGeneration, HostUpdateSummary, RolloutState, RolloutSummary,
    UpdatePreview, UpdateRunDetail, UpdateRunKind, UpdateRunState, UpdateRunSummary, UpdateScope,
    UpdatesOverview,
};

/// Interval between background update checks for online, update-enabled hosts.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Hub-side RPC timeout for `host.update.check` (agent allows 60 s).
pub const CHECK_RPC_TIMEOUT: Duration = Duration::from_secs(70);
/// Hub-side RPC timeout for `host.update.preview` (agent allows 180 s).
pub const PREVIEW_RPC_TIMEOUT: Duration = Duration::from_secs(180);
/// Hub-side RPC timeout for `host.update.start` and `host.rollback`.
pub const START_RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// Hub-side RPC timeout for `host.update.status`.
pub const STATUS_RPC_TIMEOUT: Duration = Duration::from_secs(15);
/// Hub-side RPC timeout for `host.generations`.
pub const GENERATIONS_RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// Hub-side RPC timeout for `host.reboot`.
pub const REBOOT_RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the watcher polls `host.update.status`.
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// How long to tolerate disconnects or wait for `current_system == target_system`.
pub const VERIFY_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// Maximum size of a run's stored log tail in SQLite (512 KiB).
pub const MAX_LOG_BYTES: usize = 512 * 1024;

/// Configurable timings for [`Updates`] (lowered by integration tests).
#[derive(Debug, Clone, Copy)]
pub struct UpdateTiming {
    pub poll_interval: Duration,
    pub verify_timeout: Duration,
    pub check_interval: Duration,
    pub check_timeout: Duration,
    pub preview_timeout: Duration,
    pub status_timeout: Duration,
}

impl Default for UpdateTiming {
    fn default() -> Self {
        Self {
            poll_interval: POLL_INTERVAL,
            verify_timeout: VERIFY_TIMEOUT,
            check_interval: CHECK_INTERVAL,
            check_timeout: CHECK_RPC_TIMEOUT,
            preview_timeout: PREVIEW_RPC_TIMEOUT,
            status_timeout: STATUS_RPC_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct AgentCheckResult {
    configured: bool,
    flake: Option<String>,
    target: Option<String>,
    incus_ui_input: Option<String>,
    current_system: Option<String>,
    booted_kernel: Option<String>,
    current_kernel: Option<String>,
    allow_reboot: bool,
    reboot_note: Option<String>,
    #[serde(default)]
    inputs: Vec<FlakeInputStatus>,
    #[serde(default)]
    incus_ui_update: bool,
    #[serde(default)]
    any_update: bool,
    checked_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AgentRunState {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, Deserialize)]
struct AgentRunStatus {
    state: AgentRunState,
    previous_system: Option<String>,
    target_system: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct AgentStatusReply {
    run: Option<AgentRunStatus>,
    #[serde(default)]
    log_chunk: String,
    #[serde(default)]
    next_offset: u64,
    #[serde(default)]
    truncated: bool,
    current_system: Option<String>,
    booted_kernel: Option<String>,
    current_kernel: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct AgentRollbackReply {
    target_system: Option<String>,
}

#[derive(Default)]
struct CachedCheck {
    result: Option<AgentCheckResult>,
    error: Option<String>,
    checking: bool,
}

#[derive(Default)]
struct Inner {
    checks: HashMap<String, CachedCheck>,
    watching: HashSet<String>,
    starting_hosts: HashSet<String>,
    rollout_running: bool,
}

/// Manages host update checks, active run log tailing, rollbacks, reboots,
/// and sequential multi-host rollouts.
pub struct Updates {
    db: SqlitePool,
    registry: Arc<Registry>,
    jobs: Arc<Jobs>,
    clock: Arc<dyn Clock>,
    changes: Sender<AppEvent>,
    timing: UpdateTiming,
    inner: Mutex<Inner>,
    run_changed: Notify,
}

impl Updates {
    pub fn new(
        db: SqlitePool,
        registry: Arc<Registry>,
        jobs: Arc<Jobs>,
        clock: Arc<dyn Clock>,
        changes: Sender<AppEvent>,
    ) -> Self {
        Self {
            db,
            registry,
            jobs,
            clock,
            changes,
            timing: UpdateTiming::default(),
            inner: Mutex::default(),
            run_changed: Notify::new(),
        }
    }

    /// Override polling, verification, and RPC timeouts (used by tests).
    pub fn with_timing(mut self, timing: UpdateTiming) -> Self {
        self.timing = timing;
        self
    }

    /// Resume unfinished DB runs/rollouts and start the background checker.
    pub fn spawn(self: &Arc<Self>) {
        // Subscribe before checking online hosts so no connect event is missed.
        let events = self.registry.subscribe();
        let this = self.clone();
        tokio::spawn(async move {
            this.resume_unfinished().await;
            this.check_unchecked_online().await;
            this.run_checker(events).await;
        });
    }

    async fn resume_unfinished(self: &Arc<Self>) {
        match store::list_active_runs(&self.db).await {
            Ok(runs) => {
                for run in runs {
                    self.spawn_watcher(run.id);
                }
            }
            Err(e) => tracing::warn!("updates: failed to load active runs on startup: {e:#}"),
        }

        match store::active_rollout(&self.db).await {
            Ok(Some(rollout)) => self.spawn_rollout(rollout.id),
            Ok(None) => {}
            Err(e) => tracing::warn!("updates: failed to load active rollout on startup: {e:#}"),
        }
    }

    async fn check_unchecked_online(self: &Arc<Self>) {
        let hosts = match self.list_db_hosts().await {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!("updates: failed to list hosts for initial check: {e:#}");
                return;
            }
        };
        let live = self.registry.snapshot();
        for (host_id, _) in hosts {
            if !is_checkable_host(live.get(&host_id)) {
                continue;
            }
            let already_checked = {
                let inner = self.inner.lock().unwrap();
                inner
                    .checks
                    .get(&host_id)
                    .is_some_and(|c| c.result.is_some() || c.error.is_some() || c.checking)
            };
            if already_checked {
                continue;
            }
            if self.has_active_run(&host_id).await {
                continue;
            }
            self.spawn_check(host_id);
        }
    }

    async fn run_checker(self: &Arc<Self>, mut events: tokio::sync::broadcast::Receiver<HubEvent>) {
        let period = self.timing.check_interval;
        let mut tick = tokio::time::interval_at(Instant::now() + period, period);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                ev = events.recv() => match ev {
                    Ok(HubEvent::HostStatus { host_id, status: HostStatus::Online }) => {
                        let view = self.registry.host(&host_id);
                        if !is_checkable_host(view.as_ref()) {
                            continue;
                        }
                        let never_checked = {
                            let inner = self.inner.lock().unwrap();
                            inner.checks.get(&host_id).is_none_or(|c| c.result.is_none() && c.error.is_none())
                        };
                        if never_checked && !self.has_active_run(&host_id).await {
                            self.spawn_check(host_id);
                        }
                    }
                    Ok(HubEvent::HostRemoved { host_id }) => {
                        self.inner.lock().unwrap().checks.remove(&host_id);
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => self.check_all_online().await,
                    Err(RecvError::Closed) => return,
                },
                _ = tick.tick() => self.check_all_online().await,
            }
        }
    }

    async fn check_all_online(self: &Arc<Self>) {
        let hosts = match self.list_db_hosts().await {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!("updates: failed to list hosts for periodic check: {e:#}");
                return;
            }
        };
        let live = self.registry.snapshot();
        for (host_id, _) in hosts {
            if !is_checkable_host(live.get(&host_id)) {
                continue;
            }
            if self.has_active_run(&host_id).await {
                continue;
            }
            self.spawn_check(host_id);
        }
    }

    async fn has_active_run(&self, host_id: &str) -> bool {
        matches!(
            store::active_run_for_host(&self.db, host_id).await,
            Ok(Some(_))
        )
    }

    fn spawn_check(self: &Arc<Self>, host_id: String) {
        {
            let mut inner = self.inner.lock().unwrap();
            let entry = inner.checks.entry(host_id.clone()).or_default();
            if entry.checking {
                return;
            }
            entry.checking = true;
        }
        self.emit(AppEvent::UpdateStatus {
            host_id: host_id.clone(),
        });
        let this = self.clone();
        tokio::spawn(async move {
            let reply = this
                .registry
                .call_timeout(
                    &host_id,
                    "host.update.check",
                    json!({}),
                    this.timing.check_timeout,
                )
                .await;
            match reply {
                Ok(val) => match serde_json::from_value::<AgentCheckResult>(val) {
                    Ok(res) => {
                        this.registry.update_host_system(
                            &host_id,
                            res.current_system.clone(),
                            res.booted_kernel.clone(),
                            res.current_kernel.clone(),
                        );
                        let mut inner = this.inner.lock().unwrap();
                        let entry = inner.checks.entry(host_id.clone()).or_default();
                        entry.result = Some(res);
                        entry.error = None;
                        entry.checking = false;
                    }
                    Err(e) => {
                        let mut inner = this.inner.lock().unwrap();
                        let entry = inner.checks.entry(host_id.clone()).or_default();
                        entry.error = Some(format!("invalid update check reply: {e}"));
                        entry.checking = false;
                    }
                },
                Err(err) => {
                    let mut inner = this.inner.lock().unwrap();
                    let entry = inner.checks.entry(host_id.clone()).or_default();
                    entry.error = Some(err.message);
                    entry.checking = false;
                }
            }
            this.emit(AppEvent::UpdateStatus { host_id });
        });
    }

    /// Return the current update overview for all hosts plus active/last rollout.
    pub async fn summary(&self) -> Result<UpdatesOverview, ApiError> {
        let hosts = self.list_db_hosts().await?;
        let live = self.registry.snapshot();
        let (mut active_runs, mut last_runs) = store::latest_runs_by_host(&self.db).await?;
        let active_rollout = store::active_rollout(&self.db).await?;
        let last_rollout = store::last_rollout(&self.db).await?;

        let summaries = {
            let inner = self.inner.lock().unwrap();
            hosts
                .into_iter()
                .map(|(host_id, host_name)| {
                    let view = live.get(&host_id);
                    let online = view.is_some_and(|v| matches!(v.status, HostStatus::Online));
                    let hello = view.and_then(|v| v.hello.as_ref());
                    let is_hub_host = hello.is_some_and(|h| h.is_hub_host);
                    let agent_too_old =
                        hello.is_some_and(|h| h.protocol_version < protocol::PROTOCOL_VERSION);
                    let cached = inner.checks.get(&host_id);
                    let check = cached.and_then(|c| c.result.as_ref());

                    let configured = if agent_too_old {
                        false
                    } else {
                        hello
                            .map(|h| h.update_enabled)
                            .or_else(|| check.map(|c| c.configured))
                            .unwrap_or(false)
                    };
                    let current_system = hello
                        .and_then(|h| h.system.clone())
                        .or_else(|| check.and_then(|c| c.current_system.clone()));
                    let booted_kernel = hello
                        .and_then(|h| h.booted_kernel.clone())
                        .or_else(|| check.and_then(|c| c.booted_kernel.clone()));
                    let current_kernel = hello
                        .and_then(|h| h.current_kernel.clone())
                        .or_else(|| check.and_then(|c| c.current_kernel.clone()));
                    let reboot_needed = booted_kernel.is_some()
                        && current_kernel.is_some()
                        && booted_kernel != current_kernel;
                    let allow_reboot = hello
                        .map(|h| h.allow_reboot)
                        .or_else(|| check.map(|c| c.allow_reboot))
                        .unwrap_or(false);
                    let reboot_note = hello
                        .and_then(|h| h.reboot_note.clone())
                        .or_else(|| check.and_then(|c| c.reboot_note.clone()));

                    HostUpdateSummary {
                        host_id: host_id.clone(),
                        host_name,
                        online,
                        is_hub_host,
                        agent_too_old,
                        configured,
                        checking: cached.is_some_and(|c| c.checking),
                        check_error: cached.and_then(|c| c.error.clone()),
                        checked_at: check.map(|c| c.checked_at),
                        flake: check.and_then(|c| c.flake.clone()),
                        target: check.and_then(|c| c.target.clone()),
                        incus_ui_input: check.and_then(|c| c.incus_ui_input.clone()),
                        current_system,
                        booted_kernel,
                        current_kernel,
                        reboot_needed,
                        allow_reboot,
                        reboot_note,
                        inputs: check.map(|c| c.inputs.clone()).unwrap_or_default(),
                        incus_ui_update: check.is_some_and(|c| c.incus_ui_update),
                        any_update: check.is_some_and(|c| c.any_update),
                        active_run: active_runs.remove(&host_id),
                        last_run: last_runs.remove(&host_id),
                    }
                })
                .collect()
        };

        Ok(UpdatesOverview {
            hosts: summaries,
            active_rollout,
            last_rollout,
        })
    }

    /// Trigger a background update check for one host or all online update-enabled hosts.
    pub async fn trigger_check(self: &Arc<Self>, host_id: Option<String>) -> Result<(), ApiError> {
        if let Some(id) = host_id {
            self.require_v3_online_host(&id).await?;
            self.spawn_check(id);
            return Ok(());
        }
        self.check_all_online().await;
        Ok(())
    }

    /// Run an on-demand dry-build preview on `host_id` for `scope`.
    pub async fn preview(
        &self,
        host_id: &str,
        scope: UpdateScope,
    ) -> Result<UpdatePreview, ApiError> {
        self.require_v3_online_host(host_id).await?;
        let val = self
            .registry
            .call_timeout(
                host_id,
                "host.update.preview",
                json!({ "scope": scope }),
                self.timing.preview_timeout,
            )
            .await
            .map_err(map_rpc_error)?;
        serde_json::from_value(val).map_err(|e| {
            api_err(
                StatusCode::BAD_GATEWAY,
                "agent_error",
                format!("invalid preview reply: {e}"),
            )
        })
    }

    /// Start a detached flake update on `host_id` and begin watching its logs and status.
    pub async fn start_update(
        self: &Arc<Self>,
        host_id: &str,
        scope: UpdateScope,
        rollout_id: Option<String>,
    ) -> Result<String, ApiError> {
        let view = self.require_v3_online_host(host_id).await?;
        let _start_guard = self.acquire_host_start(host_id)?;
        if store::active_run_for_host(&self.db, host_id)
            .await?
            .is_some()
        {
            return Err(api_err(
                StatusCode::CONFLICT,
                "conflict",
                "an update or rollback is already running on this host",
            ));
        }

        let run_id = generate_id("run")?;
        let previous_system = view.hello.and_then(|h| h.system);
        self.registry
            .call_timeout(
                host_id,
                "host.update.start",
                json!({ "run_id": run_id, "scope": scope }),
                START_RPC_TIMEOUT,
            )
            .await
            .map_err(map_rpc_error)?;

        let run = UpdateRunSummary {
            id: run_id.clone(),
            host_id: host_id.to_owned(),
            rollout_id,
            kind: UpdateRunKind::Update,
            scope: Some(scope),
            state: UpdateRunState::Running,
            previous_system,
            target_system: None,
            message: None,
            started_at: unix(self.clock.now()),
            finished_at: None,
        };
        store::insert_run(&self.db, &run).await?;
        self.emit(AppEvent::UpdateRun { run });
        self.run_changed.notify_waiters();
        self.spawn_watcher(run_id.clone());
        Ok(run_id)
    }

    /// Start a detached NixOS generation rollback on `host_id`.
    pub async fn start_rollback(
        self: &Arc<Self>,
        host_id: &str,
        generation: Option<u32>,
    ) -> Result<String, ApiError> {
        let view = self.require_v3_online_host(host_id).await?;
        let _start_guard = self.acquire_host_start(host_id)?;
        if store::active_run_for_host(&self.db, host_id)
            .await?
            .is_some()
        {
            return Err(api_err(
                StatusCode::CONFLICT,
                "conflict",
                "an update or rollback is already running on this host",
            ));
        }

        let run_id = generate_id("run")?;
        let previous_system = view.hello.and_then(|h| h.system);
        let reply = self
            .registry
            .call_timeout(
                host_id,
                "host.rollback",
                json!({ "run_id": run_id, "generation": generation }),
                START_RPC_TIMEOUT,
            )
            .await
            .map_err(map_rpc_error)?;
        let target_system = serde_json::from_value::<AgentRollbackReply>(reply)
            .ok()
            .and_then(|r| r.target_system);

        let run = UpdateRunSummary {
            id: run_id.clone(),
            host_id: host_id.to_owned(),
            rollout_id: None,
            kind: UpdateRunKind::Rollback,
            scope: None,
            state: UpdateRunState::Running,
            previous_system,
            target_system,
            message: None,
            started_at: unix(self.clock.now()),
            finished_at: None,
        };
        store::insert_run(&self.db, &run).await?;
        self.emit(AppEvent::UpdateRun { run });
        self.run_changed.notify_waiters();
        self.spawn_watcher(run_id.clone());
        Ok(run_id)
    }

    /// Start a sequential "Update all" rollout across eligible online hosts.
    pub async fn start_rollout(self: &Arc<Self>, scope: UpdateScope) -> Result<String, ApiError> {
        {
            let inner = self.inner.lock().unwrap();
            if inner.rollout_running {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "conflict",
                    "a rollout is already running",
                ));
            }
        }
        if store::active_rollout(&self.db).await?.is_some() {
            return Err(api_err(
                StatusCode::CONFLICT,
                "conflict",
                "a rollout is already running",
            ));
        }
        if store::any_active_run(&self.db).await? {
            return Err(api_err(
                StatusCode::CONFLICT,
                "conflict",
                "an update or rollback is already running",
            ));
        }

        let hosts = self.list_db_hosts().await?;
        let live = self.registry.snapshot();
        let ordered_ids = {
            let inner = self.inner.lock().unwrap();
            select_rollout_order(&hosts, &live, &inner.checks, scope)
        };
        if ordered_ids.is_empty() {
            return Err(api_err(
                StatusCode::CONFLICT,
                "conflict",
                "no online update-enabled hosts have updates available",
            ));
        }

        let rollout_id = generate_id("rollout")?;
        let rollout = RolloutSummary {
            id: rollout_id.clone(),
            scope,
            state: RolloutState::Running,
            host_ids: ordered_ids,
            current_index: 0,
            message: None,
            started_at: unix(self.clock.now()),
            finished_at: None,
        };
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.rollout_running {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "conflict",
                    "a rollout is already running",
                ));
            }
            inner.rollout_running = true;
        }
        if let Err(e) = store::insert_rollout(&self.db, &rollout).await {
            self.inner.lock().unwrap().rollout_running = false;
            return Err(e.into());
        }
        self.emit(AppEvent::UpdateRollout { rollout });
        let this = self.clone();
        let rid = rollout_id.clone();
        tokio::spawn(async move {
            this.run_rollout(rid).await;
        });
        Ok(rollout_id)
    }

    /// Return metadata and the stored log tail for a run.
    pub async fn get_run(&self, id: &str) -> Result<Option<UpdateRunDetail>, ApiError> {
        Ok(store::get_run(&self.db, id).await?)
    }

    /// List NixOS system generations live from the host's agent.
    pub async fn list_generations(&self, host_id: &str) -> Result<Vec<HostGeneration>, ApiError> {
        self.require_v3_online_host(host_id).await?;
        let val = self
            .registry
            .call_timeout(
                host_id,
                "host.generations",
                json!({}),
                GENERATIONS_RPC_TIMEOUT,
            )
            .await
            .map_err(map_rpc_error)?;
        serde_json::from_value(val).map_err(|e| {
            api_err(
                StatusCode::BAD_GATEWAY,
                "agent_error",
                format!("invalid generations reply: {e}"),
            )
        })
    }

    /// Schedule a reboot on `host_id` via a tracked background job.
    pub async fn reboot(&self, host_id: &str) -> Result<String, ApiError> {
        let view = self.require_v3_online_host(host_id).await?;
        let hello = view.hello.as_ref().ok_or(ApiError::HOST_OFFLINE)?;
        if !hello.update_enabled {
            return Err(api_err(
                StatusCode::CONFLICT,
                "not_configured",
                "updates are not configured on this host",
            ));
        }
        if !hello.allow_reboot {
            return Err(api_err(
                StatusCode::CONFLICT,
                "reboot_disabled",
                "reboot is disabled on this host",
            ));
        }
        if store::active_run_for_host(&self.db, host_id)
            .await?
            .is_some()
        {
            return Err(api_err(
                StatusCode::CONFLICT,
                "conflict",
                "an update or rollback is already running on this host",
            ));
        }
        let reg = self.registry.clone();
        let hid = host_id.to_owned();
        let job_id = self.jobs.spawn("host.reboot", host_id, async move {
            reg.call_timeout(&hid, "host.reboot", json!({}), REBOOT_RPC_TIMEOUT)
                .await
                .map(|_| ())
                .map_err(|e| e.message)
        });
        Ok(job_id)
    }

    fn spawn_watcher(self: &Arc<Self>, run_id: String) {
        {
            let mut inner = self.inner.lock().unwrap();
            if !inner.watching.insert(run_id.clone()) {
                return;
            }
        }
        let this = self.clone();
        tokio::spawn(async move {
            this.watch_run(run_id).await;
        });
    }

    fn spawn_rollout(self: &Arc<Self>, rollout_id: String) {
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.rollout_running {
                return;
            }
            inner.rollout_running = true;
        }
        let this = self.clone();
        tokio::spawn(async move {
            this.run_rollout(rollout_id).await;
        });
    }

    async fn watch_run(self: &Arc<Self>, run_id: String) {
        let _guard = WatchGuard {
            updates: self,
            run_id: &run_id,
        };
        let detail = match store::get_run(&self.db, &run_id).await {
            Ok(Some(d)) => d,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!("updates: failed to load run {run_id}: {e:#}");
                return;
            }
        };
        if !detail.state.is_active() {
            return;
        }

        let host_id = detail.host_id;
        let mut state = detail.state;
        let mut target_system = detail.target_system;
        let mut log_offset = detail.log.len() as u64;
        let mut unreachable_since: Option<Instant> = None;
        let mut verifying_since: Option<Instant> =
            (state == UpdateRunState::Verifying).then(Instant::now);

        loop {
            let reply = self
                .registry
                .call_timeout(
                    &host_id,
                    "host.update.status",
                    json!({ "run_id": run_id, "log_offset": log_offset }),
                    self.timing.status_timeout,
                )
                .await;

            match reply {
                Err(err) => {
                    if is_transient_rpc_error(&err) {
                        let now = Instant::now();
                        let since = *unreachable_since.get_or_insert(now);
                        let expired = now.duration_since(since) >= self.timing.verify_timeout
                            || verifying_since.is_some_and(|v| {
                                now.duration_since(v) >= self.timing.verify_timeout
                            });
                        if expired {
                            let msg = match state {
                                UpdateRunState::Verifying => {
                                    "host did not report target system within timeout".to_owned()
                                }
                                _ => format!(
                                    "host did not reconnect within timeout ({})",
                                    err.message
                                ),
                            };
                            self.finish_run(&run_id, UpdateRunState::Failed, None, Some(&msg))
                                .await;
                            return;
                        }
                    } else {
                        self.finish_run(&run_id, UpdateRunState::Failed, None, Some(&err.message))
                            .await;
                        return;
                    }
                }
                Ok(val) => {
                    let parsed: AgentStatusReply = match serde_json::from_value(val) {
                        Ok(p) => p,
                        Err(e) => {
                            let msg = format!("invalid status reply: {e}");
                            self.finish_run(&run_id, UpdateRunState::Failed, None, Some(&msg))
                                .await;
                            return;
                        }
                    };

                    let had_chunk = !parsed.log_chunk.is_empty();
                    if had_chunk {
                        if let Err(e) =
                            store::append_log(&self.db, &run_id, &parsed.log_chunk, MAX_LOG_BYTES)
                                .await
                        {
                            tracing::warn!("updates: failed to append log for {run_id}: {e:#}");
                        }
                        self.emit(AppEvent::UpdateLog {
                            run_id: run_id.clone(),
                            host_id: host_id.clone(),
                            chunk: parsed.log_chunk,
                        });
                    }
                    log_offset = parsed.next_offset.max(log_offset);

                    self.registry.update_host_system(
                        &host_id,
                        parsed.current_system.clone(),
                        parsed.booted_kernel.clone(),
                        parsed.current_kernel.clone(),
                    );

                    // Drain remaining log bytes before transitioning terminal states.
                    if parsed.truncated && had_chunk {
                        unreachable_since = None;
                        continue;
                    }

                    match parsed.run {
                        Some(r) => {
                            unreachable_since = None;
                            if r.target_system.is_some() {
                                target_system = r.target_system.clone();
                            }
                            match r.state {
                                AgentRunState::Running => {}
                                AgentRunState::Failed => {
                                    let msg = r
                                        .error
                                        .unwrap_or_else(|| "update failed on host".to_owned());
                                    self.finish_run(
                                        &run_id,
                                        UpdateRunState::Failed,
                                        target_system.as_deref(),
                                        Some(&msg),
                                    )
                                    .await;
                                    return;
                                }
                                AgentRunState::Succeeded => {
                                    if state == UpdateRunState::Running {
                                        state = UpdateRunState::Verifying;
                                        verifying_since = Some(Instant::now());
                                        if let Ok(Some(updated)) = store::update_run_progress(
                                            &self.db,
                                            &run_id,
                                            UpdateRunState::Verifying,
                                            r.previous_system.as_deref(),
                                            target_system.as_deref(),
                                            None,
                                            None,
                                        )
                                        .await
                                        {
                                            self.emit(AppEvent::UpdateRun { run: updated });
                                            self.run_changed.notify_waiters();
                                        }
                                    }

                                    let Some(ref target) = target_system else {
                                        self.finish_run(
                                            &run_id,
                                            UpdateRunState::Failed,
                                            None,
                                            Some("agent reported success without a target system"),
                                        )
                                        .await;
                                        return;
                                    };
                                    if parsed.current_system.as_deref() == Some(target.as_str()) {
                                        self.registry.update_host_system(
                                            &host_id,
                                            parsed.current_system,
                                            parsed.booted_kernel,
                                            parsed.current_kernel,
                                        );
                                        self.finish_run(
                                            &run_id,
                                            UpdateRunState::Succeeded,
                                            Some(target.as_str()),
                                            None,
                                        )
                                        .await;
                                        let view = self.registry.host(&host_id);
                                        if is_checkable_host(view.as_ref()) {
                                            self.spawn_check(host_id);
                                        }
                                        return;
                                    }
                                    if verifying_since
                                        .is_some_and(|v| v.elapsed() >= self.timing.verify_timeout)
                                    {
                                        let msg = format!(
                                            "host did not report target system {target} within timeout"
                                        );
                                        self.finish_run(
                                            &run_id,
                                            UpdateRunState::Failed,
                                            Some(target.as_str()),
                                            Some(&msg),
                                        )
                                        .await;
                                        return;
                                    }
                                }
                            }
                        }
                        None => {
                            if state == UpdateRunState::Verifying
                                && let Some(ref target) = target_system
                                && parsed.current_system.as_deref() == Some(target.as_str())
                            {
                                self.finish_run(
                                    &run_id,
                                    UpdateRunState::Succeeded,
                                    Some(target.as_str()),
                                    None,
                                )
                                .await;
                                let view = self.registry.host(&host_id);
                                if is_checkable_host(view.as_ref()) {
                                    self.spawn_check(host_id);
                                }
                                return;
                            }
                            let now = Instant::now();
                            let since = *unreachable_since.get_or_insert(now);
                            if now.duration_since(since) >= self.timing.verify_timeout
                                || verifying_since.is_some_and(|v| {
                                    now.duration_since(v) >= self.timing.verify_timeout
                                })
                            {
                                self.finish_run(
                                    &run_id,
                                    UpdateRunState::Failed,
                                    target_system.as_deref(),
                                    Some("agent lost track of the active update run"),
                                )
                                .await;
                                return;
                            }
                        }
                    }
                }
            }

            tokio::time::sleep(self.timing.poll_interval).await;
        }
    }

    async fn finish_run(
        &self,
        run_id: &str,
        state: UpdateRunState,
        target_system: Option<&str>,
        message: Option<&str>,
    ) {
        let finished_at = unix(self.clock.now());
        match store::update_run_progress(
            &self.db,
            run_id,
            state,
            None,
            target_system,
            message,
            Some(finished_at),
        )
        .await
        {
            Ok(Some(run)) => {
                self.emit(AppEvent::UpdateRun { run });
                self.run_changed.notify_waiters();
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("updates: failed to persist final state for {run_id}: {e:#}"),
        }
    }

    async fn run_rollout(self: &Arc<Self>, rollout_id: String) {
        let _guard = RolloutGuard { updates: self };
        let Some(rollout) = (match store::get_rollout(&self.db, &rollout_id).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("updates: failed to load rollout {rollout_id}: {e:#}");
                return;
            }
        }) else {
            return;
        };
        if rollout.state != RolloutState::Running {
            return;
        }

        let mut idx = rollout.current_index;
        let total = rollout.host_ids.len();

        while idx < total {
            let host_id = &rollout.host_ids[idx];
            if let Ok(Some(updated)) = store::update_rollout(
                &self.db,
                &rollout_id,
                RolloutState::Running,
                idx,
                None,
                None,
            )
            .await
            {
                self.emit(AppEvent::UpdateRollout { rollout: updated });
            }

            let existing =
                match store::latest_run_for_rollout_host(&self.db, &rollout_id, host_id).await {
                    Ok(r) => r,
                    Err(e) => {
                        self.finish_rollout(
                            &rollout_id,
                            RolloutState::Failed,
                            idx,
                            Some(&format!("database error: {e}")),
                        )
                        .await;
                        return;
                    }
                };

            let run_id = match existing {
                Some(run) if run.state == UpdateRunState::Succeeded => {
                    idx += 1;
                    continue;
                }
                Some(run) if run.state == UpdateRunState::Failed => {
                    let msg = run
                        .message
                        .unwrap_or_else(|| format!("update failed on host {host_id}"));
                    self.finish_rollout(&rollout_id, RolloutState::Failed, idx, Some(&msg))
                        .await;
                    return;
                }
                Some(run) => {
                    self.spawn_watcher(run.id.clone());
                    run.id
                }
                None => match self
                    .start_rollout_host(host_id, rollout.scope, &rollout_id)
                    .await
                {
                    Ok(rid) => rid,
                    Err(err) => {
                        self.finish_rollout(
                            &rollout_id,
                            RolloutState::Failed,
                            idx,
                            Some(&err.message),
                        )
                        .await;
                        return;
                    }
                },
            };

            match self.wait_for_run(&run_id).await {
                Ok(Some(run)) if run.state == UpdateRunState::Succeeded => {
                    idx += 1;
                }
                Ok(Some(run)) => {
                    let msg = run
                        .message
                        .unwrap_or_else(|| format!("update failed on host {host_id}"));
                    self.finish_rollout(&rollout_id, RolloutState::Failed, idx, Some(&msg))
                        .await;
                    return;
                }
                Ok(None) => {
                    self.finish_rollout(
                        &rollout_id,
                        RolloutState::Failed,
                        idx,
                        Some("update run disappeared"),
                    )
                    .await;
                    return;
                }
                Err(e) => {
                    self.finish_rollout(
                        &rollout_id,
                        RolloutState::Failed,
                        idx,
                        Some(&format!("database error: {e}")),
                    )
                    .await;
                    return;
                }
            }
        }

        self.finish_rollout(&rollout_id, RolloutState::Succeeded, total, None)
            .await;
    }

    async fn start_rollout_host(
        self: &Arc<Self>,
        host_id: &str,
        scope: UpdateScope,
        rollout_id: &str,
    ) -> Result<String, ApiError> {
        let mut offline_since: Option<Instant> = None;
        loop {
            match self
                .start_update(host_id, scope, Some(rollout_id.to_owned()))
                .await
            {
                Ok(run_id) => return Ok(run_id),
                Err(err) if err.code == "host_offline" => {
                    let since = *offline_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= self.timing.verify_timeout {
                        return Err(err);
                    }
                    tokio::time::sleep(self.timing.poll_interval).await;
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn wait_for_run(&self, run_id: &str) -> anyhow::Result<Option<UpdateRunDetail>> {
        loop {
            let notified = self.run_changed.notified();
            match store::get_run(&self.db, run_id).await? {
                Some(run) if run.state.is_active() => {
                    tokio::select! {
                        () = notified => {}
                        () = tokio::time::sleep(self.timing.poll_interval) => {}
                    }
                }
                other => return Ok(other),
            }
        }
    }

    async fn finish_rollout(
        &self,
        rollout_id: &str,
        state: RolloutState,
        current_index: usize,
        message: Option<&str>,
    ) {
        let finished_at = unix(self.clock.now());
        match store::update_rollout(
            &self.db,
            rollout_id,
            state,
            current_index,
            message,
            Some(finished_at),
        )
        .await
        {
            Ok(Some(rollout)) => self.emit(AppEvent::UpdateRollout { rollout }),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("updates: failed to persist final state for {rollout_id}: {e:#}")
            }
        }
    }

    async fn list_db_hosts(&self) -> Result<Vec<(String, String)>, sqlx::Error> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, name FROM hosts ORDER BY name")
                .fetch_all(&self.db)
                .await?;
        Ok(rows)
    }

    async fn require_v3_online_host(&self, host_id: &str) -> Result<HostView, ApiError> {
        let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM hosts WHERE id = ?")
            .bind(host_id)
            .fetch_optional(&self.db)
            .await?;
        if exists.is_none() {
            return Err(ApiError::HOST_NOT_FOUND);
        }
        let view = self.registry.host(host_id).ok_or(ApiError::HOST_OFFLINE)?;
        if !matches!(view.status, HostStatus::Online) {
            return Err(ApiError::HOST_OFFLINE);
        }
        let proto = view.hello.as_ref().map_or(0, |h| h.protocol_version);
        if proto < protocol::PROTOCOL_VERSION {
            return Err(api_err(
                StatusCode::CONFLICT,
                "agent_too_old",
                "this host's agent is too old for updates; update it",
            ));
        }
        Ok(view)
    }

    fn acquire_host_start<'a>(&'a self, host_id: &str) -> Result<StartGuard<'a>, ApiError> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.starting_hosts.insert(host_id.to_owned()) {
            return Err(api_err(
                StatusCode::CONFLICT,
                "conflict",
                "an update or rollback is already starting on this host",
            ));
        }
        Ok(StartGuard {
            updates: self,
            host_id: host_id.to_owned(),
        })
    }

    fn emit(&self, event: AppEvent) {
        let _ = self.changes.send(event);
    }
}

struct WatchGuard<'a> {
    updates: &'a Updates,
    run_id: &'a str,
}

impl Drop for WatchGuard<'_> {
    fn drop(&mut self) {
        self.updates
            .inner
            .lock()
            .unwrap()
            .watching
            .remove(self.run_id);
    }
}

struct StartGuard<'a> {
    updates: &'a Updates,
    host_id: String,
}

impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        self.updates
            .inner
            .lock()
            .unwrap()
            .starting_hosts
            .remove(&self.host_id);
    }
}

struct RolloutGuard<'a> {
    updates: &'a Updates,
}

impl Drop for RolloutGuard<'_> {
    fn drop(&mut self) {
        self.updates.inner.lock().unwrap().rollout_running = false;
    }
}

fn is_checkable_host(view: Option<&HostView>) -> bool {
    let Some(v) = view else { return false };
    if !matches!(v.status, HostStatus::Online) {
        return false;
    }
    let Some(h) = v.hello.as_ref() else {
        return false;
    };
    h.protocol_version >= protocol::PROTOCOL_VERSION && h.update_enabled
}

fn is_transient_rpc_error(err: &RpcError) -> bool {
    matches!(err.code.as_str(), "host_offline" | "timeout" | "busy")
}

/// Select online update-enabled hosts with updates available for `scope`,
/// placing the hub host first for `incus_ui` updates (including `all` when the
/// hub has an `incus_ui` update) and last otherwise. Remaining hosts are
/// sorted alphabetically by host name.
fn select_rollout_order(
    hosts: &[(String, String)],
    live: &HashMap<String, HostView>,
    checks: &HashMap<String, CachedCheck>,
    scope: UpdateScope,
) -> Vec<String> {
    let mut hub_hosts: Vec<(&str, &str)> = Vec::new();
    let mut other_hosts: Vec<(&str, &str)> = Vec::new();
    let mut hub_has_incus_ui = false;

    for (id, name) in hosts {
        let Some(view) = live.get(id) else { continue };
        if !is_checkable_host(Some(view)) {
            continue;
        }
        let Some(check) = checks.get(id).and_then(|c| c.result.as_ref()) else {
            continue;
        };
        let eligible = match scope {
            UpdateScope::IncusUi => check.incus_ui_update,
            UpdateScope::All => check.any_update,
        };
        if !eligible {
            continue;
        }
        if view.hello.as_ref().is_some_and(|h| h.is_hub_host) {
            if check.incus_ui_update {
                hub_has_incus_ui = true;
            }
            hub_hosts.push((name.as_str(), id.as_str()));
        } else {
            other_hosts.push((name.as_str(), id.as_str()));
        }
    }

    hub_hosts.sort();
    other_hosts.sort();

    let hub_first = scope == UpdateScope::IncusUi || hub_has_incus_ui;
    let mut ordered = Vec::with_capacity(hub_hosts.len() + other_hosts.len());
    if hub_first {
        ordered.extend(hub_hosts.into_iter().map(|(_, id)| id.to_owned()));
        ordered.extend(other_hosts.into_iter().map(|(_, id)| id.to_owned()));
    } else {
        ordered.extend(other_hosts.into_iter().map(|(_, id)| id.to_owned()));
        ordered.extend(hub_hosts.into_iter().map(|(_, id)| id.to_owned()));
    }
    ordered
}

fn generate_id(prefix: &str) -> Result<String, ApiError> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|e| ApiError::internal(format!("random bytes: {e}")))?;
    Ok(format!("{prefix}-{}", hex::encode(bytes)))
}

fn api_err(
    status: StatusCode,
    code: &'static str,
    message: impl Into<Cow<'static, str>>,
) -> ApiError {
    ApiError {
        status,
        code,
        message: message.into(),
    }
}

fn map_rpc_error(err: RpcError) -> ApiError {
    match err.code.as_str() {
        "host_offline" => ApiError::HOST_OFFLINE,
        "timeout" => ApiError::HOST_TIMEOUT,
        "busy" => api_err(StatusCode::CONFLICT, "conflict", err.message),
        "not_configured" => api_err(StatusCode::CONFLICT, "not_configured", err.message),
        "reboot_disabled" => api_err(StatusCode::CONFLICT, "reboot_disabled", err.message),
        "not_found" => api_err(StatusCode::NOT_FOUND, "not_found", err.message),
        "agent_too_old" => api_err(StatusCode::CONFLICT, "agent_too_old", err.message),
        _ => api_err(StatusCode::BAD_GATEWAY, "agent_error", err.message),
    }
}
