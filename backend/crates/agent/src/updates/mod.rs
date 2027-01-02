//! NixOS flake update checks, dry-build previews, detached updates, and system generations.

pub mod cleanup;
pub mod flake;
pub mod generations;
pub mod runner;

use std::ffi::OsString;
use std::fs::DirBuilder;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use protocol::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;
use tokio::time::Instant;

use crate::info;
use crate::link::UpdateConfig;

pub use cleanup::{CleanupConfig, CleanupInfo};
pub use flake::{FlakeInputStatus, UpdatePreviewResult, UpdateScope};
pub use generations::Generation;
pub use runner::{ApplyArgs, RunKind, RunState, RunStatus, StatusReply, ToolBins};

/// Timeout for `host.update.check`: a phone with many inputs needs minutes.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Combined timeout for `host.update.preview` (flake update + dry-run build):
/// a slow phone took 3 min just to evaluate its system.
pub const PREVIEW_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Maximum tail bytes included from failed `nix` stderr in RPC error messages.
const MAX_ERR_STDERR: usize = 4096;

/// Result of `host.update.check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub configured: bool,
    pub flake: Option<String>,
    pub target: Option<String>,
    pub incus_ui_input: Option<String>,
    pub current_system: Option<String>,
    pub booted_kernel: Option<String>,
    pub current_kernel: Option<String>,
    pub reboot_needed: bool,
    pub allow_reboot: bool,
    pub reboot_note: Option<String>,
    pub inputs: Vec<FlakeInputStatus>,
    pub incus_ui_update: bool,
    pub any_update: bool,
    pub checked_at: i64,
}

#[derive(Deserialize)]
struct PreviewArgs {
    scope: UpdateScope,
}

#[derive(Deserialize)]
struct StartArgs {
    run_id: String,
    scope: UpdateScope,
}

#[derive(Deserialize)]
struct RollbackArgs {
    run_id: String,
    generation: Option<u32>,
}

#[derive(Deserialize)]
struct CleanupArgs {
    run_id: String,
    /// Those the user was asked about: others that are old by now stay.
    generations: Vec<u32>,
}

#[derive(Deserialize, Default)]
struct StatusArgs {
    run_id: Option<String>,
    log_offset: Option<u64>,
    max_bytes: Option<u64>,
}

/// Shared state for update RPC operations on a host.
pub struct Updates {
    check_lock: tokio::sync::Mutex<()>,
    preview_lock: tokio::sync::Mutex<()>,
    run_lock: tokio::sync::Mutex<()>,
    tools: ToolBins,
    self_exe: Option<PathBuf>,
}

impl Default for Updates {
    fn default() -> Self {
        Self::new()
    }
}

impl Updates {
    pub fn new() -> Self {
        Self::with_tools(ToolBins::default())
    }

    pub fn with_nix_bin(nix_bin: impl Into<PathBuf>) -> Self {
        Self::with_tools(ToolBins {
            nix: nix_bin.into(),
            ..ToolBins::default()
        })
    }

    pub fn with_tools(tools: ToolBins) -> Self {
        Self {
            check_lock: tokio::sync::Mutex::new(()),
            preview_lock: tokio::sync::Mutex::new(()),
            run_lock: tokio::sync::Mutex::new(()),
            tools,
            self_exe: None,
        }
    }

    /// Override the executable launched by `systemd-run` (used by tests).
    pub fn with_self_exe(mut self, exe: impl Into<PathBuf>) -> Self {
        self.self_exe = Some(exe.into());
        self
    }

    /// Handle `host.update.check`. Never modifies `flake.lock` on disk.
    pub async fn handle_check(
        &self,
        root: &Path,
        update: Option<&UpdateConfig>,
    ) -> Result<Value, RpcError> {
        let Some(cfg) = update else {
            let (current_system, booted_kernel, current_kernel, reboot_needed) = live_system(root);
            let res = UpdateCheckResult {
                configured: false,
                flake: None,
                target: None,
                incus_ui_input: None,
                current_system,
                booted_kernel,
                current_kernel,
                reboot_needed,
                allow_reboot: false,
                reboot_note: None,
                inputs: Vec::new(),
                incus_ui_update: false,
                any_update: false,
                checked_at: now_unix(),
            };
            return Ok(serde_json::to_value(res).expect("UpdateCheckResult serializes"));
        };

        let _guard = self.check_lock.lock().await;
        let lock_path = cfg.flake.join("flake.lock");
        let old_lock = tokio::fs::read_to_string(&lock_path).await.map_err(|e| {
            rpc_err(
                "check_failed",
                format!("reading {}: {e}", lock_path.display()),
            )
        })?;

        let tmp = TempLockDir::create()
            .map_err(|e| rpc_err("check_failed", format!("creating temp lock dir: {e}")))?;
        let deadline = Instant::now() + CHECK_TIMEOUT;
        let args = flake_update_args(&cfg.flake, &tmp.lock_path, None);
        let out = run_nix(&self.tools.nix, &cfg.flake, &args, deadline, "5 min")
            .await
            .map_err(|msg| rpc_err("check_failed", msg))?;
        if !out.status.success() {
            return Err(rpc_err(
                "check_failed",
                format_nix_failure("nix flake update", out.status, &out.stderr),
            ));
        }

        let new_lock = read_updated_lock(&tmp.lock_path, &old_lock)
            .await
            .map_err(|e| rpc_err("check_failed", e))?;
        let inputs = flake::diff_locks(&old_lock, &new_lock)
            .map_err(|e| rpc_err("check_failed", format!("diffing flake.lock: {e:#}")))?;
        drop(tmp);

        let incus_ui_update = inputs
            .iter()
            .any(|i| i.name == cfg.incus_ui_input && i.update_available);
        let any_update = inputs.iter().any(|i| i.update_available);
        let (current_system, booted_kernel, current_kernel, reboot_needed) = live_system(root);

        let res = UpdateCheckResult {
            configured: true,
            flake: Some(cfg.flake.to_string_lossy().into_owned()),
            target: Some(cfg.target.clone()),
            incus_ui_input: Some(cfg.incus_ui_input.clone()),
            current_system,
            booted_kernel,
            current_kernel,
            reboot_needed,
            allow_reboot: cfg.allow_reboot,
            reboot_note: cfg.reboot_note.clone(),
            inputs,
            incus_ui_update,
            any_update,
            checked_at: now_unix(),
        };
        Ok(serde_json::to_value(res).expect("UpdateCheckResult serializes"))
    }

    /// Handle `host.update.preview`. Never modifies `flake.lock` on disk.
    pub async fn handle_preview(
        &self,
        state_dir: &Path,
        update: Option<&UpdateConfig>,
        args: Value,
    ) -> Result<Value, RpcError> {
        let Some(cfg) = update else {
            return Err(rpc_err(
                "not_configured",
                "updates are not configured on this host",
            ));
        };
        let _guard = {
            let _run_guard = self.run_lock.lock().await;
            if let Some(active_id) =
                runner::reconcile_active(state_dir, &self.tools.systemctl).await
            {
                return Err(rpc_err(
                    "busy",
                    format!("update run {active_id} is already running"),
                ));
            }
            let Ok(guard) = self.preview_lock.try_lock() else {
                return Err(rpc_err(
                    "busy",
                    "another update or preview is already running",
                ));
            };
            guard
        };
        let PreviewArgs { scope } =
            serde_json::from_value(args).map_err(|e| rpc_err("bad_args", e.to_string()))?;

        let lock_path = cfg.flake.join("flake.lock");
        let old_lock = tokio::fs::read_to_string(&lock_path).await.map_err(|e| {
            rpc_err(
                "preview_failed",
                format!("reading {}: {e}", lock_path.display()),
            )
        })?;

        let tmp = TempLockDir::create()
            .map_err(|e| rpc_err("preview_failed", format!("creating temp lock dir: {e}")))?;
        let deadline = Instant::now() + PREVIEW_TIMEOUT;
        let only_input = match scope {
            UpdateScope::IncusUi => Some(cfg.incus_ui_input.as_str()),
            UpdateScope::All => None,
        };
        let update_args = flake_update_args(&cfg.flake, &tmp.lock_path, only_input);
        let update_out = run_nix(
            &self.tools.nix,
            &cfg.flake,
            &update_args,
            deadline,
            "10 min",
        )
        .await
        .map_err(|msg| rpc_err("preview_failed", msg))?;
        if !update_out.status.success() {
            return Err(rpc_err(
                "preview_failed",
                format_nix_failure("nix flake update", update_out.status, &update_out.stderr),
            ));
        }

        let new_lock = settle_lock(&tmp.lock_path, &old_lock)
            .await
            .map_err(|msg| rpc_err("preview_failed", msg))?;
        let inputs = flake::diff_locks(&old_lock, &new_lock)
            .map_err(|e| rpc_err("preview_failed", format!("diffing flake.lock: {e:#}")))?;

        let build_args = dry_run_build_args(&cfg.flake, &cfg.target, &tmp.lock_path);
        let build_out = run_nix(&self.tools.nix, &cfg.flake, &build_args, deadline, "10 min")
            .await
            .map_err(|msg| rpc_err("preview_failed", msg))?;
        if !build_out.status.success() {
            return Err(rpc_err(
                "preview_failed",
                format_nix_failure("nix build --dry-run", build_out.status, &build_out.stderr),
            ));
        }

        let stderr = String::from_utf8_lossy(&build_out.stderr);
        let summary = flake::parse_dry_run(&stderr);
        let res = UpdatePreviewResult {
            scope,
            inputs,
            to_build: summary.to_build,
            to_fetch: summary.to_fetch,
            download_size: summary.download_size,
            unpacked_size: summary.unpacked_size,
            raw_output: summary.raw_output,
        };
        Ok(serde_json::to_value(res).expect("UpdatePreviewResult serializes"))
    }

    /// Handle `host.update.start`.
    pub async fn handle_start(
        &self,
        state_dir: &Path,
        root: &Path,
        update: Option<&UpdateConfig>,
        args: Value,
    ) -> Result<Value, RpcError> {
        let Some(cfg) = update else {
            return Err(rpc_err(
                "not_configured",
                "updates are not configured on this host",
            ));
        };
        let StartArgs { run_id, scope } =
            serde_json::from_value(args).map_err(|e| rpc_err("bad_args", e.to_string()))?;
        if !runner::is_valid_run_id(&run_id) {
            return Err(rpc_err(
                "bad_args",
                format!("invalid run_id {run_id:?}: must match ^[A-Za-z0-9_-]{{1,64}}$"),
            ));
        }
        let _run_guard = self.run_lock.lock().await;
        let _preview_guard = self
            .preview_lock
            .try_lock()
            .map_err(|_| rpc_err("busy", "another update or preview is already running"))?;
        if let Some(active_id) = runner::reconcile_active(state_dir, &self.tools.systemctl).await {
            return Err(rpc_err(
                "busy",
                format!("update run {active_id} is already running"),
            ));
        }
        runner::launch_update(
            state_dir,
            root,
            cfg,
            &self.tools,
            self.self_exe.as_deref(),
            &run_id,
            scope,
        )
        .await?;
        Ok(serde_json::json!({ "run_id": run_id }))
    }

    /// Handle `host.rollback`.
    pub async fn handle_rollback(
        &self,
        state_dir: &Path,
        root: &Path,
        update: Option<&UpdateConfig>,
        args: Value,
    ) -> Result<Value, RpcError> {
        let Some(cfg) = update else {
            return Err(rpc_err(
                "not_configured",
                "updates are not configured on this host",
            ));
        };
        let RollbackArgs { run_id, generation } =
            serde_json::from_value(args).map_err(|e| rpc_err("bad_args", e.to_string()))?;
        if !runner::is_valid_run_id(&run_id) {
            return Err(rpc_err(
                "bad_args",
                format!("invalid run_id {run_id:?}: must match ^[A-Za-z0-9_-]{{1,64}}$"),
            ));
        }
        let _run_guard = self.run_lock.lock().await;
        let _preview_guard = self
            .preview_lock
            .try_lock()
            .map_err(|_| rpc_err("busy", "another update or preview is already running"))?;
        if let Some(active_id) = runner::reconcile_active(state_dir, &self.tools.systemctl).await {
            return Err(rpc_err(
                "busy",
                format!("update run {active_id} is already running"),
            ));
        }
        let (target_generation, target_system) =
            runner::select_rollback_generation(state_dir, root, generation)?;
        runner::launch_rollback(
            state_dir,
            root,
            cfg,
            &self.tools,
            self.self_exe.as_deref(),
            &run_id,
            target_generation,
            target_system.clone(),
        )
        .await?;
        Ok(serde_json::json!({
            "run_id": run_id,
            "target_generation": target_generation,
            "target_system": target_system,
        }))
    }

    /// Handle `host.cleanup`.
    pub async fn handle_cleanup(
        &self,
        state_dir: &Path,
        root: &Path,
        update: Option<&UpdateConfig>,
        args: Value,
    ) -> Result<Value, RpcError> {
        let Some(cfg) = update else {
            return Err(rpc_err(
                "not_configured",
                "updates are not configured on this host",
            ));
        };
        let CleanupArgs {
            run_id,
            generations,
        } = serde_json::from_value(args).map_err(|e| rpc_err("bad_args", e.to_string()))?;
        if !runner::is_valid_run_id(&run_id) {
            return Err(rpc_err(
                "bad_args",
                format!("invalid run_id {run_id:?}: must match ^[A-Za-z0-9_-]{{1,64}}$"),
            ));
        }
        self.start_cleanup(state_dir, root, cfg, &run_id, Some(&generations))
            .await?;
        Ok(serde_json::json!({ "run_id": run_id }))
    }

    /// Start a cleanup of the generations in `asked`, or without it of all that
    /// are old, by the host itself.
    async fn start_cleanup(
        &self,
        state_dir: &Path,
        root: &Path,
        cfg: &UpdateConfig,
        run_id: &str,
        asked: Option<&[u32]>,
    ) -> Result<(), RpcError> {
        let _run_guard = self.run_lock.lock().await;
        let _preview_guard = self
            .preview_lock
            .try_lock()
            .map_err(|_| rpc_err("busy", "another update or preview is already running"))?;
        if let Some(active_id) = runner::reconcile_active(state_dir, &self.tools.systemctl).await {
            return Err(rpc_err(
                "busy",
                format!("update run {active_id} is already running"),
            ));
        }
        let mut old = cleanup::removable(root, cfg.cleanup.keep)
            .map_err(|e| rpc_err("cleanup_failed", format!("listing generations: {e:#}")))?;
        if let Some(asked) = asked {
            old.retain(|n| asked.contains(n));
        }
        runner::launch_cleanup(
            state_dir,
            root,
            &self.tools,
            self.self_exe.as_deref(),
            run_id,
            &old,
            asked.is_none(),
        )
        .await?;
        cleanup::stamp(&runner::updates_dir(state_dir), now_unix());
        Ok(())
    }

    /// Handle `host.cleanup.info`.
    pub async fn handle_cleanup_info(
        &self,
        state_dir: &Path,
        root: &Path,
        update: Option<&UpdateConfig>,
    ) -> Result<Value, RpcError> {
        let Some(cfg) = update else {
            return Err(rpc_err(
                "not_configured",
                "updates are not configured on this host",
            ));
        };
        let last = {
            let _run_guard = self.run_lock.lock().await;
            match runner::last_cleanup(state_dir) {
                Some(run) => {
                    Some(runner::settle_inactive(state_dir, &self.tools.systemctl, run).await)
                }
                None => None,
            }
        };
        let log = last.as_ref().map_or_else(String::new, |run| {
            runner::tail_log(state_dir, &run.run_id, 0, runner::DEFAULT_LOG_BYTES).0
        });
        let info = CleanupInfo {
            keep: cfg.cleanup.keep,
            automatic: cfg.cleanup.automatic,
            removable: cleanup::removable(root, cfg.cleanup.keep)
                .map_err(|e| rpc_err("cleanup_failed", format!("listing generations: {e:#}")))?,
            last,
            log,
        };
        Ok(serde_json::to_value(info).expect("CleanupInfo serializes"))
    }

    /// Clean the host once a week, for as long as the agent runs.
    pub async fn clean_weekly(&self, state_dir: &Path, root: &Path, update: Option<&UpdateConfig>) {
        let Some(cfg) = update.filter(|cfg| cfg.cleanup.automatic) else {
            return;
        };
        loop {
            tokio::time::sleep(cleanup::LOOK_EVERY).await;
            self.clean_if_due(state_dir, root, cfg, now_unix()).await;
        }
    }

    /// Start an automatic cleanup if a week has passed at `now`. One that can't
    /// start, as during an update, is tried again the next time.
    pub async fn clean_if_due(&self, state_dir: &Path, root: &Path, cfg: &UpdateConfig, now: i64) {
        let dir = runner::updates_dir(state_dir);
        if let Err(e) = runner::ensure_updates_dir(&dir) {
            tracing::warn!("creating {}: {e}", dir.display());
            return;
        }
        if !cleanup::is_due(&dir, now) {
            return;
        }
        let run_id = format!("cleanup-{now}");
        match self
            .start_cleanup(state_dir, root, cfg, &run_id, None)
            .await
        {
            Ok(()) => tracing::info!("started the weekly cleanup {run_id}"),
            Err(e) => tracing::warn!("the weekly cleanup didn't start: {}", e.message),
        }
    }

    /// Handle `host.update.status` (reconciles stale active markers and tails logs).
    pub async fn handle_status(
        &self,
        state_dir: &Path,
        root: &Path,
        args: Value,
    ) -> Result<Value, RpcError> {
        let StatusArgs {
            run_id,
            log_offset,
            max_bytes,
        } = if args.is_null() {
            StatusArgs::default()
        } else {
            serde_json::from_value(args).map_err(|e| rpc_err("bad_args", e.to_string()))?
        };
        if let Some(id) = &run_id
            && !runner::is_valid_run_id(id)
        {
            return Err(rpc_err(
                "bad_args",
                format!("invalid run_id {id:?}: must match ^[A-Za-z0-9_-]{{1,64}}$"),
            ));
        }

        let run = {
            // Held until the run is settled, so that one just starting isn't
            // taken for one that nothing runs.
            let _run_guard = self.run_lock.lock().await;
            let systemctl = &self.tools.systemctl;
            let active = runner::reconcile_active(state_dir, systemctl).await;
            let run = match run_id {
                Some(id) => runner::load_run(state_dir, &id),
                None => runner::newest_run(state_dir),
            };
            match run {
                Some(run) if active.as_deref() != Some(run.run_id.as_str()) => {
                    Some(runner::settle_inactive(state_dir, systemctl, run).await)
                }
                run => run,
            }
        };
        let max_bytes = max_bytes
            .unwrap_or(runner::DEFAULT_LOG_BYTES)
            .min(runner::MAX_LOG_BYTES);
        let log_offset = log_offset.unwrap_or(0);
        let (log_chunk, next_offset, truncated) = match &run {
            Some(r) => runner::tail_log(state_dir, &r.run_id, log_offset, max_bytes),
            None => (String::new(), 0, false),
        };
        let (current_system, booted_kernel, current_kernel, _) = live_system(root);
        let reply = StatusReply {
            run,
            log_chunk,
            next_offset,
            truncated,
            current_system,
            booted_kernel,
            current_kernel,
        };
        Ok(serde_json::to_value(reply).expect("StatusReply serializes"))
    }

    /// Handle `host.reboot`.
    pub async fn handle_reboot(
        &self,
        state_dir: &Path,
        update: Option<&UpdateConfig>,
    ) -> Result<Value, RpcError> {
        self.check_power_action(state_dir, update).await?;
        runner::schedule_reboot(self.tools.systemctl.clone());
        Ok(serde_json::json!({}))
    }

    /// Handle `host.shutdown`.
    pub async fn handle_shutdown(
        &self,
        state_dir: &Path,
        update: Option<&UpdateConfig>,
    ) -> Result<Value, RpcError> {
        self.check_power_action(state_dir, update).await?;
        runner::schedule_poweroff(self.tools.systemctl.clone());
        Ok(serde_json::json!({}))
    }

    async fn check_power_action(
        &self,
        state_dir: &Path,
        update: Option<&UpdateConfig>,
    ) -> Result<(), RpcError> {
        let Some(cfg) = update else {
            return Err(rpc_err(
                "not_configured",
                "updates are not configured on this host",
            ));
        };
        if !cfg.allow_reboot {
            return Err(rpc_err(
                "reboot_disabled",
                "reboot is disabled on this host",
            ));
        }
        let _run_guard = self.run_lock.lock().await;
        if let Some(active_id) = runner::reconcile_active(state_dir, &self.tools.systemctl).await {
            return Err(rpc_err(
                "busy",
                format!("update run {active_id} is already running"),
            ));
        }
        Ok(())
    }

    /// Handle `host.generations` (read-only; works even when updates are disabled).
    pub fn handle_generations(&self, root: &Path) -> Result<Value, RpcError> {
        generations::list(root)
            .map(|list| serde_json::to_value(list).expect("generations serialize"))
            .map_err(|e| rpc_err("generations_failed", format!("{e:#}")))
    }
}

fn live_system(root: &Path) -> (Option<String>, Option<String>, Option<String>, bool) {
    let current_system = info::link_target(root, "run/current-system");
    let booted_system = info::link_target(root, "run/booted-system");
    let booted_kernel = kernel_for_system(root, "run/booted-system", booted_system.as_deref());
    let current_kernel = kernel_for_system(root, "run/current-system", current_system.as_deref());
    let reboot_needed =
        booted_kernel.is_some() && current_kernel.is_some() && booted_kernel != current_kernel;
    (current_system, booted_kernel, current_kernel, reboot_needed)
}

fn kernel_for_system(root: &Path, sys_rel: &str, target: Option<&str>) -> Option<String> {
    if let Some(rel) = target.and_then(|t| t.strip_prefix('/')) {
        return info::kernel_target(root, rel);
    }
    info::kernel_target(root, sys_rel)
}

pub(crate) fn now_unix() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

pub(crate) fn flake_update_args(
    flake: &Path,
    output_lock: &Path,
    input: Option<&str>,
) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("flake"),
        OsString::from("update"),
        OsString::from("--flake"),
        flake.as_os_str().to_os_string(),
        OsString::from("--output-lock-file"),
        output_lock.as_os_str().to_os_string(),
    ];
    // Nix doesn't see a lock that git doesn't track, and would then lock every
    // input anew, also when asked to update only one.
    // It refuses a path with a symlink in it here, unlike in `--flake`.
    if let Ok(current) = flake.join("flake.lock").canonicalize() {
        args.push(OsString::from("--reference-lock-file"));
        args.push(current.into_os_string());
    }
    if let Some(name) = input {
        args.push(OsString::from("--"));
        args.push(OsString::from(name));
    }
    args
}

fn dry_run_build_args(flake: &Path, target: &str, reference_lock: &Path) -> Vec<OsString> {
    let mut installable = flake.as_os_str().to_os_string();
    installable.push(format!(
        "#nixosConfigurations.{target}.config.system.build.toplevel"
    ));
    vec![
        OsString::from("build"),
        OsString::from("--reference-lock-file"),
        reference_lock.as_os_str().to_os_string(),
        OsString::from("--no-write-lock-file"),
        OsString::from("--dry-run"),
        OsString::from("--"),
        installable,
    ]
}

/// A `nix` command with the features it needs, which the host may not have
/// enabled. Every call of `nix` starts here (`nix-env` needs none).
pub(crate) fn nix_command(nix_bin: &Path) -> Command {
    let mut cmd = Command::new(nix_bin);
    cmd.args(["--extra-experimental-features", "nix-command flakes"]);
    cmd
}

/// A `nix` command that reads `flake`. Run as root, nix (libgit2) and git refuse
/// a repository of another user, except of the one `SUDO_UID` names. A service
/// has none, so name the flake's owner: the trust `sudo nixos-rebuild` gives.
pub(crate) fn flake_command(nix_bin: &Path, flake: &Path) -> Command {
    let mut cmd = nix_command(nix_bin);
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    if euid == 0
        && let Ok(meta) = std::fs::metadata(flake)
        && meta.uid() != euid
    {
        cmd.env("SUDO_UID", meta.uid().to_string());
    }
    cmd
}

async fn run_nix(
    nix_bin: &Path,
    flake: &Path,
    args: &[OsString],
    deadline: Instant,
    timeout_label: &str,
) -> Result<std::process::Output, String> {
    let mut cmd = flake_command(nix_bin, flake);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match tokio::time::timeout_at(deadline, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("running {}: {e}", nix_bin.display())),
        Err(_) => Err(format!("nix timed out after {timeout_label}")),
    }
}

async fn read_updated_lock(tmp_lock: &Path, fallback: &str) -> Result<String, String> {
    match tokio::fs::read_to_string(tmp_lock).await {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(fallback.to_owned()),
        Err(e) => Err(format!("reading {}: {e}", tmp_lock.display())),
    }
}

/// The lock to build with after a `nix flake update` that wrote `tmp_lock`,
/// also left there: `old` if nix wrote none, as it had nothing to change, and
/// with the entries of `old` for the inputs whose content is the same.
pub(crate) async fn settle_lock(tmp_lock: &Path, old: &str) -> Result<String, String> {
    let written = match tokio::fs::read_to_string(tmp_lock).await {
        Ok(text) => Some(text),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(format!("reading {}: {e}", tmp_lock.display())),
    };
    let settled = match &written {
        // One that can't be read is for nix to complain about.
        Some(new) => flake::keep_unchanged_pins(old, new).unwrap_or_else(|_| new.clone()),
        None => old.to_owned(),
    };
    if written.as_ref() != Some(&settled) {
        tokio::fs::write(tmp_lock, &settled)
            .await
            .map_err(|e| format!("writing {}: {e}", tmp_lock.display()))?;
    }
    Ok(settled)
}

pub(crate) fn format_nix_failure(
    op: &str,
    status: std::process::ExitStatus,
    stderr: &[u8],
) -> String {
    let text = String::from_utf8_lossy(stderr);
    let tail = flake::truncate_tail_utf8(text.trim(), MAX_ERR_STDERR);
    if tail.is_empty() {
        format!("{op} exited with {status}")
    } else {
        format!("{op} exited with {status}: {tail}")
    }
}

/// Private 0700 temp directory holding a scratch `flake.lock` and the link to
/// what was built with it, removed on drop.
pub(crate) struct TempLockDir {
    dir: PathBuf,
    pub(crate) lock_path: PathBuf,
    /// For `nix build --out-link`: no garbage collection takes the result
    /// while this exists.
    pub(crate) out_link: PathBuf,
}

impl TempLockDir {
    pub(crate) fn create() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("incus-ui-lock-{pid}-{seq}"));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    return Ok(Self {
                        lock_path: dir.join("flake.lock"),
                        out_link: dir.join("system"),
                        dir,
                    });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            "could not allocate unique temp lock directory",
        ))
    }
}

impl Drop for TempLockDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub(crate) fn rpc_err(code: &str, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.to_owned(),
        message: message.into(),
    }
}
