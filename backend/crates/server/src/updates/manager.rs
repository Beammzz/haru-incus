//! Update check cache, persistent run watcher, dry-build preview, rollback,
//! reboot, and sequential multi-host rollout orchestration.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
use crate::jobs::{Jobs, NewJob};

use super::store;
use super::{
    CleanupRun, CleanupState, FlakeInputStatus, HostCleanup, HostGeneration, HostUpdateSummary,
    RolloutState, RolloutSummary, UpdatePreview, UpdateRunDetail, UpdateRunKind, UpdateRunState,
    UpdateRunSummary, UpdateScope, UpdatesOverview,
};

/// Interval between background update checks for online, update-enabled hosts.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Hub-side RPC timeout for `host.update.check` (agent allows 5 min).
pub const CHECK_RPC_TIMEOUT: Duration = Duration::from_secs(310);
/// Hub-side RPC timeout for `host.update.preview` (agent allows 10 min, and says
/// more about it than we can).
pub const PREVIEW_RPC_TIMEOUT: Duration = Duration::from_secs(610);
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
/// How long to wait for `current_system == target_system`, for an agent that
/// knows the run, and for a rollout's next host to come online.
pub const VERIFY_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// How long a host may be out of reach while an update runs there: the build
/// goes on without the hub.
pub const UNREACHABLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a rollout waits for a busy host: longer than a preview may take.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(11 * 60);
const _: () = assert!(BUSY_TIMEOUT.as_secs() > PREVIEW_RPC_TIMEOUT.as_secs());
/// Maximum size of a run's stored log tail in SQLite (512 KiB).
pub const MAX_LOG_BYTES: usize = 512 * 1024;

/// The first protocol version with the update ops.
const UPDATES_SINCE: u32 = 3;

/// Configurable timings for [`Updates`] (lowered by integration tests).
#[derive(Debug, Clone, Copy)]
pub struct UpdateTiming {
    pub poll_interval: Duration,
    pub verify_timeout: Duration,
    pub unreachable_timeout: Duration,
    pub busy_timeout: Duration,
    pub check_interval: Duration,
    pub check_timeout: Duration,
    pub preview_timeout: Duration,
    pub status_timeout: Duration,
    pub start_timeout: Duration,
}

impl Default for UpdateTiming {
    fn default() -> Self {
        Self {
            poll_interval: POLL_INTERVAL,
            verify_timeout: VERIFY_TIMEOUT,
            unreachable_timeout: UNREACHABLE_TIMEOUT,
            busy_timeout: BUSY_TIMEOUT,
            check_interval: CHECK_INTERVAL,
            check_timeout: CHECK_RPC_TIMEOUT,
            preview_timeout: PREVIEW_RPC_TIMEOUT,
            status_timeout: STATUS_RPC_TIMEOUT,
            start_timeout: START_RPC_TIMEOUT,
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

#[derive(Debug, Clone, Deserialize)]
struct AgentCleanupInfo {
    keep: u32,
    automatic: bool,
    removable: Vec<u32>,
    last: Option<AgentCleanupRun>,
    log: String,
}

#[derive(Debug, Clone, Deserialize)]
struct AgentCleanupRun {
    state: CleanupState,
    started_at: i64,
    finished_at: Option<i64>,
    error: Option<String>,
    #[serde(default)]
    deleted: Vec<u32>,
    freed: Option<String>,
    #[serde(default)]
    automatic: bool,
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
        // On its own: it goes on until it could read what there is to resume.
        tokio::spawn(async move { this.resume_unfinished().await });
        let this = self.clone();
        tokio::spawn(async move {
            this.check_unchecked_online().await;
            this.run_checker(events).await;
        });
    }

    async fn resume_unfinished(self: &Arc<Self>) {
        let runs = self.until_done("loading the active runs", || {
            store::list_active_runs(&self.db)
        });
        for run in runs.await {
            self.spawn_watcher(run.id);
        }
        let rollout = self.until_done("loading the active rollout", || {
            store::active_rollout(&self.db)
        });
        if let Some(rollout) = rollout.await {
            self.spawn_rollout(rollout.id);
        }
    }

    /// Repeat `attempt` until the database does it, at growing intervals. For
    /// what an active run or rollout depends on: given up, it would stay active
    /// with nobody at it, and block every other one until the hub restarts.
    async fn until_done<T, F>(&self, what: &str, mut attempt: impl FnMut() -> F) -> T
    where
        F: Future<Output = anyhow::Result<T>>,
    {
        let longest = self.timing.poll_interval * 30;
        let mut pause = self.timing.poll_interval;
        loop {
            match attempt().await {
                Ok(done) => return done,
                Err(e) => tracing::warn!("updates: {what} failed, trying again: {e:#}"),
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(longest);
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
        self.check_online(|_| true).await;
    }

    async fn check_online(self: &Arc<Self>, allow: impl Fn(&str) -> bool) {
        let hosts = match self.list_db_hosts().await {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!("updates: failed to list hosts for periodic check: {e:#}");
                return;
            }
        };
        let live = self.registry.snapshot();
        for (host_id, _) in hosts {
            if !allow(&host_id) {
                continue;
            }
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
                    let agent_too_old = hello.is_some_and(|h| h.protocol_version < UPDATES_SINCE);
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
        self.trigger_check_for(host_id, |_| true).await
    }

    /// Trigger a background update check, restricted to hosts accepted by `allow`.
    pub async fn trigger_check_for(
        self: &Arc<Self>,
        host_id: Option<String>,
        allow: impl Fn(&str) -> bool,
    ) -> Result<(), ApiError> {
        if let Some(id) = host_id {
            if !allow(&id) {
                return Err(ApiError::HOST_NOT_FOUND);
            }
            self.require_v3_online_host(&id).await?;
            self.spawn_check(id);
            return Ok(());
        }
        self.check_online(allow).await;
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
        serde_json::from_value(val)
            .map_err(|e| ApiError::agent_error(format!("invalid preview reply: {e}")))
    }

    /// Start a detached flake update on `host_id` and begin watching its logs and status.
    /// `Ok` also when the agent's answer was lost: the run exists then, and the
    /// watcher finds out what became of it. `rollout_id` is only for the active
    /// rollout itself; anything else is refused while there is one. `by_key`:
    /// an API key starts it.
    pub async fn start_update(
        self: &Arc<Self>,
        host_id: &str,
        scope: UpdateScope,
        rollout_id: Option<String>,
        by_key: bool,
    ) -> Result<String, ApiError> {
        let mut run = self.new_run(host_id, UpdateRunKind::Update, by_key)?;
        run.scope = Some(scope);
        run.rollout_id = rollout_id;
        let args = json!({ "run_id": run.id, "scope": scope });
        let this = self.clone();
        uncancelled(async move { this.start_run(run, "host.update.start", args).await }).await
    }

    /// Start a detached NixOS generation rollback on `host_id`. A lost answer
    /// is treated as in [`Updates::start_update`].
    pub async fn start_rollback(
        self: &Arc<Self>,
        host_id: &str,
        generation: Option<u32>,
        by_key: bool,
    ) -> Result<String, ApiError> {
        let run = self.new_run(host_id, UpdateRunKind::Rollback, by_key)?;
        let args = json!({ "run_id": run.id, "generation": generation });
        let this = self.clone();
        uncancelled(async move { this.start_run(run, "host.rollback", args).await }).await
    }

    fn new_run(
        &self,
        host_id: &str,
        kind: UpdateRunKind,
        by_key: bool,
    ) -> Result<UpdateRunSummary, ApiError> {
        Ok(UpdateRunSummary {
            id: generate_id("run")?,
            host_id: host_id.to_owned(),
            rollout_id: None,
            kind,
            scope: None,
            state: UpdateRunState::Running,
            previous_system: None,
            target_system: None,
            message: None,
            started_at: unix(self.clock.now()),
            finished_at: None,
            by_key,
        })
    }

    /// Store `run`, then ask the agent to start it with `op`. The row comes
    /// first, so that no run can be going on a host without the hub knowing.
    async fn start_run(
        self: &Arc<Self>,
        mut run: UpdateRunSummary,
        op: &str,
        args: serde_json::Value,
    ) -> Result<String, ApiError> {
        let view = self.require_v3_online_host(&run.host_id).await?;
        let _claim = self
            .claim_host(&run.host_id, run.rollout_id.is_some())
            .await?;
        run.previous_system = view.hello.and_then(|h| h.system);
        store::insert_run(&self.db, &run).await?;

        let reply = self
            .registry
            .try_call(&run.host_id, op, args, self.timing.start_timeout)
            .await;
        let refused = match reply {
            Ok(reply) => {
                run.target_system = serde_json::from_value::<AgentRollbackReply>(reply)
                    .ok()
                    .and_then(|r| r.target_system);
                if run.target_system.is_some() {
                    self.store_progress(&run.id, run.state, None, run.target_system.as_deref())
                        .await;
                }
                None
            }
            Err(failure) if failure.unanswered => {
                tracing::warn!(
                    "updates: no answer to {op} for {}, watching it: {}",
                    run.id,
                    failure.error.message
                );
                None
            }
            Err(failure) => match store::delete_run(&self.db, &run.id).await {
                Ok(()) => return Err(map_rpc_error(failure.error)),
                Err(e) => {
                    // The watcher ends it, as the agent doesn't know the run.
                    tracing::warn!("updates: failed to delete refused run {}: {e:#}", run.id);
                    Some(map_rpc_error(failure.error))
                }
            },
        };

        let run_id = run.id.clone();
        self.emit(AppEvent::UpdateRun { run });
        self.run_changed.notify_waiters();
        self.spawn_watcher(run_id.clone());
        refused.map_or(Ok(run_id), Err)
    }

    /// Start a sequential "Update all" rollout across eligible online hosts.
    pub async fn start_rollout(
        self: &Arc<Self>,
        scope: UpdateScope,
        by_key: bool,
    ) -> Result<String, ApiError> {
        let this = self.clone();
        uncancelled(async move { this.begin_rollout(scope, by_key).await }).await
    }

    async fn begin_rollout(
        self: &Arc<Self>,
        scope: UpdateScope,
        by_key: bool,
    ) -> Result<String, ApiError> {
        // Before the claim, which would keep one from being resumed at startup.
        self.refuse_during_rollout().await?;
        let claim = self.claim_rollout()?;
        if store::any_active_run(&self.db).await? {
            return Err(ApiError::RUN_ACTIVE);
        }

        let hosts = self.list_db_hosts().await?;
        let live = self.registry.snapshot();
        let ordered_ids = {
            let inner = self.inner.lock().unwrap();
            select_rollout_order(&hosts, &live, &inner.checks, scope)
        };
        if ordered_ids.is_empty() {
            return Err(ApiError::NOTHING_TO_ROLL_OUT);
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
            by_key,
        };
        store::insert_rollout(&self.db, &rollout).await?;
        self.emit(AppEvent::UpdateRollout { rollout });
        let this = self.clone();
        let rid = rollout_id.clone();
        tokio::spawn(async move {
            this.run_rollout(rid, claim).await;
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
        serde_json::from_value(val)
            .map_err(|e| ApiError::agent_error(format!("invalid generations reply: {e}")))
    }

    /// What a cleanup would delete on `host_id`, and its last one.
    pub async fn cleanup_info(&self, host_id: &str) -> Result<HostCleanup, ApiError> {
        self.require_v3_online_host(host_id).await?;
        let val = self
            .registry
            .call_timeout(
                host_id,
                "host.cleanup.info",
                json!({}),
                GENERATIONS_RPC_TIMEOUT,
            )
            .await
            .map_err(map_cleanup_error)?;
        let info: AgentCleanupInfo = serde_json::from_value(val)
            .map_err(|e| ApiError::agent_error(format!("invalid cleanup reply: {e}")))?;
        let log = info.log;
        Ok(HostCleanup {
            keep: info.keep,
            automatic: info.automatic,
            removable: info.removable,
            last: info.last.map(|run| CleanupRun {
                state: run.state,
                automatic: run.automatic,
                started_at: run.started_at,
                finished_at: run.finished_at,
                deleted: run.deleted,
                freed: run.freed,
                error: run.error,
                log,
            }),
        })
    }

    /// Delete `generations` on `host_id`, and what nothing uses there. A job and
    /// not a run: a hub of an older release, back after a rollback, stops at a
    /// run of a kind that it doesn't know.
    pub async fn cleanup(
        self: &Arc<Self>,
        host_id: &str,
        generations: Vec<u32>,
        key: Option<i64>,
    ) -> Result<String, ApiError> {
        let this = self.clone();
        let host_id = host_id.to_owned();
        uncancelled(async move { this.begin_cleanup(&host_id, generations, key).await }).await
    }

    async fn begin_cleanup(
        self: &Arc<Self>,
        host_id: &str,
        generations: Vec<u32>,
        key: Option<i64>,
    ) -> Result<String, ApiError> {
        self.require_v3_online_host(host_id).await?;
        // Only until it runs: the agent refuses an update meanwhile, for which
        // "Update all" waits.
        let _claim = self.claim_host(host_id, false).await?;
        let run_id = generate_id("cleanup")?;
        let args = json!({ "run_id": run_id, "generations": generations });
        let reply = self
            .registry
            .try_call(host_id, "host.cleanup", args, self.timing.start_timeout)
            .await;
        // One whose answer was lost may run all the same.
        if let Err(failure) = reply
            && !failure.unanswered
        {
            return Err(map_cleanup_error(failure.error));
        }
        let this = self.clone();
        let host = host_id.to_owned();
        let job = NewJob::new("host.cleanup", host_id).key(key);
        Ok(self
            .jobs
            .spawn(job, async move { this.cleanup_end(&host, &run_id).await }))
    }

    /// Wait for the end of the cleanup `run_id`, which goes on without the hub.
    async fn cleanup_end(&self, host_id: &str, run_id: &str) -> Result<(), String> {
        let mut unreachable_since: Option<Instant> = None;
        let mut unknown_since: Option<Instant> = None;
        loop {
            let args = json!({ "run_id": run_id, "max_bytes": 0 });
            let reply = self
                .registry
                .call_timeout(
                    host_id,
                    "host.update.status",
                    args,
                    self.timing.status_timeout,
                )
                .await;
            match reply {
                Err(err) if is_transient_rpc_error(&err) => {
                    let since = unreachable_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= self.timing.unreachable_timeout {
                        return Err(format!(
                            "host did not reconnect within timeout ({})",
                            err.message
                        ));
                    }
                }
                Err(err) => return Err(err.message),
                Ok(val) => {
                    unreachable_since = None;
                    let status: AgentStatusReply = serde_json::from_value(val)
                        .map_err(|e| format!("invalid status reply: {e}"))?;
                    match status.run {
                        Some(run) => match run.state {
                            AgentRunState::Running => unknown_since = None,
                            AgentRunState::Succeeded => return Ok(()),
                            AgentRunState::Failed => {
                                return Err(run
                                    .error
                                    .unwrap_or_else(|| "the cleanup failed on the host".into()));
                            }
                        },
                        None => {
                            let since = unknown_since.get_or_insert_with(Instant::now);
                            if since.elapsed() >= self.timing.verify_timeout {
                                return Err("the host doesn't know of the cleanup".into());
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(self.timing.poll_interval).await;
        }
    }

    /// Schedule a reboot on `host_id` via a tracked background job.
    pub async fn reboot(&self, host_id: &str, key: Option<i64>) -> Result<String, ApiError> {
        self.power_action(host_id, "host.reboot", key).await
    }

    /// Schedule a shutdown on `host_id` via a tracked background job.
    pub async fn shutdown(&self, host_id: &str, key: Option<i64>) -> Result<String, ApiError> {
        self.power_action(host_id, "host.shutdown", key).await
    }

    async fn power_action(
        &self,
        host_id: &str,
        op: &'static str,
        key: Option<i64>,
    ) -> Result<String, ApiError> {
        let view = self.require_v3_online_host(host_id).await?;
        let hello = view.hello.as_ref().ok_or(ApiError::HOST_OFFLINE)?;
        if !hello.update_enabled {
            return Err(ApiError::NOT_CONFIGURED);
        }
        if !hello.allow_reboot {
            return Err(ApiError::REBOOT_DISABLED);
        }
        let _claim = self.claim_host(host_id, false).await?;
        let reg = self.registry.clone();
        let hid = host_id.to_owned();
        let job_id = self
            .jobs
            .spawn(NewJob::new(op, host_id).key(key), async move {
                reg.call_timeout(&hid, op, json!({}), REBOOT_RPC_TIMEOUT)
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

    /// Go on with a stored rollout.
    fn spawn_rollout(self: &Arc<Self>, rollout_id: String) {
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.rollout_running {
                return;
            }
            inner.rollout_running = true;
        }
        let claim = RolloutGuard {
            updates: self.clone(),
        };
        let this = self.clone();
        tokio::spawn(async move {
            this.run_rollout(rollout_id, claim).await;
        });
    }

    async fn watch_run(self: &Arc<Self>, run_id: String) {
        let _guard = WatchGuard {
            updates: self,
            run_id: &run_id,
        };
        let loading = format!("loading run {run_id}");
        let Some(detail) = self
            .until_done(&loading, || store::get_run(&self.db, &run_id))
            .await
        else {
            return;
        };
        if !detail.state.is_active() {
            return;
        }

        let host_id = detail.host_id;
        let mut state = detail.state;
        let mut target_system = detail.target_system;
        let mut log_offset = self
            .until_done(&loading, || store::log_offset(&self.db, &run_id))
            .await;
        let mut unstored_since: Option<Instant> = None;
        let mut unreachable_since: Option<Instant> = None;
        // Since the agent first said that it doesn't know the run.
        let mut unknown_since: Option<Instant> = None;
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
                        let unreachable = unreachable_since.get_or_insert_with(Instant::now);
                        // A build goes on without us, and may well outlast a
                        // long time offline.
                        let expired = match verifying_since {
                            Some(since) => since.elapsed() >= self.timing.verify_timeout,
                            None => unreachable.elapsed() >= self.timing.unreachable_timeout,
                        };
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
                    } else if err.code == "unknown_op" || self.agent_too_old(&host_id) {
                        // After a rollback, for example, to a system whose agent
                        // is from before updates: all it tells is its system.
                        unreachable_since = None;
                        let since = *verifying_since.get_or_insert_with(Instant::now);
                        if state == UpdateRunState::Running {
                            state = UpdateRunState::Verifying;
                            self.store_progress(&run_id, state, None, target_system.as_deref())
                                .await;
                        }
                        if let Some(target) = &target_system
                            && self.online_system(&host_id).as_ref() == Some(target)
                        {
                            self.succeed_run(&run_id, host_id, target).await;
                            return;
                        }
                        if since.elapsed() >= self.timing.verify_timeout {
                            let msg = match &target_system {
                                Some(target) => format!(
                                    "host did not report target system {target} within timeout"
                                ),
                                None => "the host's agent is now too old to report the run".into(),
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
                    unreachable_since = None;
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
                    let mut stored = true;
                    if had_chunk {
                        let next = parsed.next_offset.max(log_offset);
                        match store::append_log(
                            &self.db,
                            &run_id,
                            &parsed.log_chunk,
                            next,
                            MAX_LOG_BYTES,
                        )
                        .await
                        {
                            Ok(()) => {
                                log_offset = next;
                                unstored_since = None;
                                self.emit(AppEvent::UpdateLog {
                                    run_id: run_id.clone(),
                                    host_id: host_id.clone(),
                                    chunk: parsed.log_chunk,
                                });
                            }
                            Err(e) => {
                                tracing::warn!("updates: failed to append log for {run_id}: {e:#}");
                                stored = false;
                            }
                        }
                    }

                    self.registry.update_host_system(
                        &host_id,
                        parsed.current_system.clone(),
                        parsed.booted_kernel.clone(),
                        parsed.current_kernel.clone(),
                    );

                    // Drain remaining log bytes before transitioning terminal states.
                    if parsed.truncated && had_chunk && stored {
                        continue;
                    }
                    // Ask for the same output again, but don't let a log that
                    // cannot be stored keep the run from ending forever.
                    if !stored
                        && unstored_since.get_or_insert_with(Instant::now).elapsed()
                            < self.timing.verify_timeout
                    {
                        tokio::time::sleep(self.timing.poll_interval).await;
                        continue;
                    }

                    match parsed.run {
                        Some(r) => {
                            unknown_since = None;
                            let new_target =
                                r.target_system.is_some() && r.target_system != target_system;
                            if new_target {
                                target_system = r.target_system.clone();
                            }
                            match r.state {
                                AgentRunState::Running => {
                                    // Needed after a hub restart, if the agent
                                    // cannot tell it any more by then.
                                    if new_target {
                                        self.store_progress(
                                            &run_id,
                                            state,
                                            r.previous_system.as_deref(),
                                            target_system.as_deref(),
                                        )
                                        .await;
                                    }
                                }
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
                                        self.store_progress(
                                            &run_id,
                                            state,
                                            r.previous_system.as_deref(),
                                            target_system.as_deref(),
                                        )
                                        .await;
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
                                        self.succeed_run(&run_id, host_id, target).await;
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
                                self.succeed_run(&run_id, host_id, target).await;
                                return;
                            }
                            let unknown = unknown_since.get_or_insert_with(Instant::now);
                            if unknown.elapsed() >= self.timing.verify_timeout
                                || verifying_since
                                    .is_some_and(|v| v.elapsed() >= self.timing.verify_timeout)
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

    fn agent_too_old(&self, host_id: &str) -> bool {
        let hello = self.registry.host(host_id).and_then(|v| v.hello);
        hello.is_some_and(|h| h.protocol_version < UPDATES_SINCE)
    }

    /// The system the host's agent reported, if it is connected.
    fn online_system(&self, host_id: &str) -> Option<String> {
        self.registry
            .host(host_id)
            .filter(|v| matches!(v.status, HostStatus::Online))
            .and_then(|v| v.hello)
            .and_then(|h| h.system)
    }

    /// Store an active run's `state` and the systems known by now, and tell the app.
    async fn store_progress(
        &self,
        run_id: &str,
        state: UpdateRunState,
        previous_system: Option<&str>,
        target_system: Option<&str>,
    ) {
        match store::update_run_progress(
            &self.db,
            run_id,
            state,
            previous_system,
            target_system,
            None,
            None,
        )
        .await
        {
            Ok(Some(run)) => {
                self.emit(AppEvent::UpdateRun { run });
                self.run_changed.notify_waiters();
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("updates: failed to persist progress of {run_id}: {e:#}"),
        }
    }

    /// The host runs `target`: end the run and look for updates again.
    async fn succeed_run(self: &Arc<Self>, run_id: &str, host_id: String, target: &str) {
        self.finish_run(run_id, UpdateRunState::Succeeded, Some(target), None)
            .await;
        if is_checkable_host(self.registry.host(&host_id).as_ref()) {
            self.spawn_check(host_id);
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
        let written = self
            .until_done(&format!("storing the end of run {run_id}"), || {
                store::update_run_progress(
                    &self.db,
                    run_id,
                    state,
                    None,
                    target_system,
                    message,
                    Some(finished_at),
                )
            })
            .await;
        if let Some(run) = written {
            self.emit(AppEvent::UpdateRun { run });
            self.run_changed.notify_waiters();
        }
    }

    async fn run_rollout(self: &Arc<Self>, rollout_id: String, _claim: RolloutGuard) {
        let loading = format!("loading rollout {rollout_id}");
        let Some(rollout) = self
            .until_done(&loading, || store::get_rollout(&self.db, &rollout_id))
            .await
        else {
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

            let existing = self
                .until_done(&loading, || {
                    store::latest_run_for_rollout_host(&self.db, &rollout_id, host_id)
                })
                .await;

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
                None => match self.start_rollout_host(host_id, &rollout).await {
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
                Some(run) if run.state == UpdateRunState::Succeeded => {
                    idx += 1;
                }
                Some(run) => {
                    let msg = run
                        .message
                        .unwrap_or_else(|| format!("update failed on host {host_id}"));
                    self.finish_rollout(&rollout_id, RolloutState::Failed, idx, Some(&msg))
                        .await;
                    return;
                }
                None => {
                    self.finish_rollout(
                        &rollout_id,
                        RolloutState::Failed,
                        idx,
                        Some("update run disappeared"),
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
        rollout: &RolloutSummary,
    ) -> Result<String, ApiError> {
        let mut offline_since: Option<Instant> = None;
        let mut busy_since: Option<Instant> = None;
        loop {
            let err = match self
                .start_update(
                    host_id,
                    rollout.scope,
                    Some(rollout.id.clone()),
                    rollout.by_key,
                )
                .await
            {
                Ok(run_id) => return Ok(run_id),
                Err(err) => err,
            };
            match err.code {
                "host_offline" => {
                    let since = offline_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= self.timing.verify_timeout {
                        return Err(err);
                    }
                    tokio::time::sleep(self.timing.poll_interval).await;
                }
                // The agent is busy, such as with a preview.
                "conflict" => {
                    let since = busy_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= self.timing.busy_timeout {
                        let message =
                            format!("gave up waiting, the host is still busy: {}", err.message);
                        return Err(err.with_message(message));
                    }
                    // Every attempt writes to the database.
                    tokio::time::sleep(self.timing.poll_interval * 5).await;
                }
                _ => return Err(err),
            }
        }
    }

    async fn wait_for_run(&self, run_id: &str) -> Option<UpdateRunDetail> {
        let loading = format!("loading run {run_id}");
        loop {
            let notified = self.run_changed.notified();
            match self
                .until_done(&loading, || store::get_run(&self.db, run_id))
                .await
            {
                Some(run) if run.state.is_active() => {
                    tokio::select! {
                        () = notified => {}
                        () = tokio::time::sleep(self.timing.poll_interval) => {}
                    }
                }
                other => return other,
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
        let written = self
            .until_done(&format!("storing the end of rollout {rollout_id}"), || {
                store::update_rollout(
                    &self.db,
                    rollout_id,
                    state,
                    current_index,
                    message,
                    Some(finished_at),
                )
            })
            .await;
        if let Some(rollout) = written {
            self.emit(AppEvent::UpdateRollout { rollout });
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
        if proto < UPDATES_SINCE {
            return Err(ApiError::AGENT_TOO_OLD);
        }
        Ok(view)
    }

    async fn refuse_during_rollout(&self) -> Result<(), ApiError> {
        if store::active_rollout(&self.db).await?.is_some() {
            return Err(ApiError::ROLLOUT_ACTIVE);
        }
        Ok(())
    }

    /// Keep `host_id` for something that must not overlap with a run on it or,
    /// unless it is the rollout's own step, with a rollout.
    async fn claim_host(
        &self,
        host_id: &str,
        for_rollout: bool,
    ) -> Result<StartGuard<'_>, ApiError> {
        if !for_rollout {
            self.refuse_during_rollout().await?;
        }
        let claim = self.acquire_host_start(host_id, for_rollout)?;
        if store::active_run_for_host(&self.db, host_id)
            .await?
            .is_some()
        {
            return Err(ApiError::HOST_RUN_ACTIVE);
        }
        Ok(claim)
    }

    /// The other side of [`Updates::claim_rollout`]: both decide under the same
    /// lock, so only one of a rollout and a manual start gets through.
    fn acquire_host_start(
        &self,
        host_id: &str,
        for_rollout: bool,
    ) -> Result<StartGuard<'_>, ApiError> {
        let mut inner = self.inner.lock().unwrap();
        if inner.rollout_running && !for_rollout {
            return Err(ApiError::ROLLOUT_ACTIVE);
        }
        if !inner.starting_hosts.insert(host_id.to_owned()) {
            return Err(ApiError::HOST_RUN_STARTING);
        }
        Ok(StartGuard {
            updates: self,
            host_id: host_id.to_owned(),
        })
    }

    fn claim_rollout(self: &Arc<Self>) -> Result<RolloutGuard, ApiError> {
        let mut inner = self.inner.lock().unwrap();
        if inner.rollout_running {
            return Err(ApiError::ROLLOUT_ACTIVE);
        }
        if !inner.starting_hosts.is_empty() {
            return Err(ApiError::RUN_STARTING);
        }
        inner.rollout_running = true;
        Ok(RolloutGuard {
            updates: self.clone(),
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

struct RolloutGuard {
    updates: Arc<Updates>,
}

impl Drop for RolloutGuard {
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
    h.protocol_version >= UPDATES_SINCE && h.update_enabled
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

/// Run `fut` to its end even if the caller is dropped, as an HTTP handler is
/// when its client disconnects.
async fn uncancelled<T: Send + 'static>(
    fut: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(fut)
        .await
        .map_err(|e| ApiError::internal(format!("starting an update task: {e}")))?
}

/// An agent can take updates and be from before cleanups.
fn map_cleanup_error(err: RpcError) -> ApiError {
    match err.code.as_str() {
        "unknown_op" => ApiError::AGENT_OUTDATED,
        _ => map_rpc_error(err),
    }
}

fn map_rpc_error(err: RpcError) -> ApiError {
    match err.code.as_str() {
        "host_offline" => ApiError::HOST_OFFLINE,
        "timeout" => ApiError::HOST_TIMEOUT,
        "busy" => ApiError::conflict(err.message),
        "not_configured" => ApiError::NOT_CONFIGURED.with_message(err.message),
        "reboot_disabled" => ApiError::REBOOT_DISABLED.with_message(err.message),
        "not_found" => ApiError::not_found(err.message),
        "agent_too_old" => ApiError::AGENT_TOO_OLD.with_message(err.message),
        _ => ApiError::agent_error(err.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::rpc::LinkTiming;
    use crate::clock::SystemClock;

    /// The app shows what to do by the code: a host that is away isn't a broken one.
    #[test]
    fn an_agents_refusal_keeps_its_meaning() {
        for (from_agent, to_app) in [
            ("host_offline", ApiError::HOST_OFFLINE),
            ("timeout", ApiError::HOST_TIMEOUT),
            ("not_configured", ApiError::NOT_CONFIGURED),
            ("reboot_disabled", ApiError::REBOOT_DISABLED),
            ("agent_too_old", ApiError::AGENT_TOO_OLD),
            ("start_failed", ApiError::agent_error("")),
        ] {
            let got = map_rpc_error(RpcError {
                code: from_agent.into(),
                message: "why".into(),
            });
            assert_eq!((got.status, got.code), (to_app.status, to_app.code));
        }
    }

    /// The lock alone decides, before either side has a row in the database.
    #[tokio::test]
    async fn a_rollout_and_a_manual_start_exclude_each_other() {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let changes = tokio::sync::broadcast::channel(8).0;
        let db = crate::db::open_in_memory().await.unwrap();
        let updates = Arc::new(Updates::new(
            db.clone(),
            Arc::new(Registry::new(clock.clone(), LinkTiming::default())),
            Arc::new(Jobs::new(clock.clone(), changes.clone(), db)),
            clock,
            changes,
        ));

        let start = updates.acquire_host_start("homelab", false).unwrap();
        assert_eq!(updates.claim_rollout().err().unwrap().code, "conflict");
        drop(start);

        let rollout = updates.claim_rollout().unwrap();
        let manual = updates.acquire_host_start("phone-1", false);
        assert_eq!(manual.err().unwrap().code, "conflict");
        assert!(updates.acquire_host_start("homelab", true).is_ok());
        drop(rollout);
        assert!(updates.acquire_host_start("phone-1", false).is_ok());
    }
}
