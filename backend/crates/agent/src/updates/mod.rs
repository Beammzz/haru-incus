//! NixOS flake update checks, dry-build previews, and system generations.

pub mod flake;
pub mod generations;

use std::ffi::OsString;
use std::fs::DirBuilder;
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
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

pub use flake::{FlakeInputStatus, UpdatePreviewResult, UpdateScope};
pub use generations::Generation;

/// Timeout for `host.update.check`.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// Combined timeout for `host.update.preview` (flake update + dry-run build).
pub const PREVIEW_TIMEOUT: Duration = Duration::from_secs(180);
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

/// Shared state for update RPC operations on a host.
pub struct Updates {
    check_lock: tokio::sync::Mutex<()>,
    preview_lock: tokio::sync::Mutex<()>,
    nix_bin: PathBuf,
}

impl Default for Updates {
    fn default() -> Self {
        Self::new()
    }
}

impl Updates {
    pub fn new() -> Self {
        Self::with_nix_bin("nix")
    }

    pub fn with_nix_bin(nix_bin: impl Into<PathBuf>) -> Self {
        Self {
            check_lock: tokio::sync::Mutex::new(()),
            preview_lock: tokio::sync::Mutex::new(()),
            nix_bin: nix_bin.into(),
        }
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
        let out = run_nix(&self.nix_bin, &args, deadline, "60 s")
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
        update: Option<&UpdateConfig>,
        args: Value,
    ) -> Result<Value, RpcError> {
        let Some(cfg) = update else {
            return Err(rpc_err(
                "not_configured",
                "updates are not configured on this host",
            ));
        };
        let Ok(_guard) = self.preview_lock.try_lock() else {
            return Err(rpc_err(
                "busy",
                "another update or preview is already running",
            ));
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
        let update_out = run_nix(&self.nix_bin, &update_args, deadline, "180 s")
            .await
            .map_err(|msg| rpc_err("preview_failed", msg))?;
        if !update_out.status.success() {
            return Err(rpc_err(
                "preview_failed",
                format_nix_failure("nix flake update", update_out.status, &update_out.stderr),
            ));
        }

        let new_lock = match tokio::fs::read_to_string(&tmp.lock_path).await {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                // Ensure `--reference-lock-file` exists even if nix wrote no lock changes.
                tokio::fs::write(&tmp.lock_path, old_lock.as_bytes())
                    .await
                    .map_err(|we| {
                        rpc_err(
                            "preview_failed",
                            format!("writing {}: {we}", tmp.lock_path.display()),
                        )
                    })?;
                old_lock.clone()
            }
            Err(e) => {
                return Err(rpc_err(
                    "preview_failed",
                    format!("reading {}: {e}", tmp.lock_path.display()),
                ));
            }
        };
        let inputs = flake::diff_locks(&old_lock, &new_lock)
            .map_err(|e| rpc_err("preview_failed", format!("diffing flake.lock: {e:#}")))?;

        let build_args = dry_run_build_args(&cfg.flake, &cfg.target, &tmp.lock_path);
        let build_out = run_nix(&self.nix_bin, &build_args, deadline, "180 s")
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

fn now_unix() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

fn flake_update_args(flake: &Path, output_lock: &Path, input: Option<&str>) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("flake"),
        OsString::from("update"),
        OsString::from("--flake"),
        flake.as_os_str().to_os_string(),
        OsString::from("--output-lock-file"),
        output_lock.as_os_str().to_os_string(),
    ];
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

async fn run_nix(
    nix_bin: &Path,
    args: &[OsString],
    deadline: Instant,
    timeout_label: &str,
) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(nix_bin);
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

fn format_nix_failure(op: &str, status: std::process::ExitStatus, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let tail = flake::truncate_tail_utf8(text.trim(), MAX_ERR_STDERR);
    if tail.is_empty() {
        format!("{op} exited with {status}")
    } else {
        format!("{op} exited with {status}: {tail}")
    }
}

/// Private 0700 temp directory holding a scratch `flake.lock`, removed on drop.
struct TempLockDir {
    dir: PathBuf,
    lock_path: PathBuf,
}

impl TempLockDir {
    fn create() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("incus-ui-lock-{pid}-{seq}"));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    let lock_path = dir.join("flake.lock");
                    return Ok(Self { dir, lock_path });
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
