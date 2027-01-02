//! Detached update/rollback/cleanup runner (`incus-ui-agent apply-update`), status and
//! log tailing, `systemd-run` launching, stale-active reconciliation, and reboot.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{DirBuilder, OpenOptions, Permissions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use protocol::RpcError;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::flake::UpdateScope;
use super::{
    TempLockDir, cleanup, flake_command, flake_update_args, generations, nix_command, now_unix,
    rpc_err, settle_lock,
};
use crate::info;
use crate::link::UpdateConfig;
use crate::pulse;

/// Number of newest runs retained under `<state_dir>/updates/`.
pub const MAX_KEPT_RUNS: usize = 10;
/// Default `max_bytes` for `host.update.status` log reads (64 KiB).
pub const DEFAULT_LOG_BYTES: u64 = 65_536;
/// Maximum `max_bytes` accepted by `host.update.status` log reads (256 KiB).
pub const MAX_LOG_BYTES: u64 = 262_144;
/// Delay before `systemctl reboot` runs so the RPC reply returns cleanly.
pub const REBOOT_DELAY: Duration = Duration::from_secs(1);

/// How long a new system has to reach the hub before the one before is put
/// back. Less than the hub waits for a host that is gone (30 min).
pub const LINK_WAIT: Duration = Duration::from_secs(10 * 60);

const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(5);
const SYSTEMD_RUN_TIMEOUT: Duration = Duration::from_secs(15);
const UNIT_PREFIX: &str = "incus-ui-update-";

/// Kind of detached run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    Update,
    Rollback,
    Cleanup,
}

/// Lifecycle state of a detached run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Succeeded,
    Failed,
}

/// Persisted status stored in `<state_dir>/updates/<run_id>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStatus {
    pub run_id: String,
    pub kind: RunKind,
    pub scope: Option<UpdateScope>,
    pub state: RunState,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub previous_system: Option<String>,
    pub target_system: Option<String>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    /// The target's agent didn't reach the hub, so the system before was put back.
    #[serde(default)]
    pub lost_hub: bool,
    /// The generations that a cleanup deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<u32>,
    /// What a cleanup freed, as nix says it, such as `4.2 GiB`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freed: Option<String>,
    /// The host started it by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic: bool,
}

impl RunStatus {
    /// A run that starts now.
    fn new(run_id: &str, kind: RunKind, root: &Path) -> Self {
        Self {
            run_id: run_id.to_owned(),
            kind,
            scope: None,
            state: RunState::Running,
            started_at: now_unix(),
            finished_at: None,
            previous_system: info::link_target(root, "run/current-system"),
            target_system: None,
            exit_code: None,
            error: None,
            lost_hub: false,
            deleted: Vec::new(),
            freed: None,
            automatic: false,
        }
    }
}

/// Reply payload for `host.update.status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReply {
    pub run: Option<RunStatus>,
    pub log_chunk: String,
    pub next_offset: u64,
    pub truncated: bool,
    pub current_system: Option<String>,
    pub booted_kernel: Option<String>,
    pub current_kernel: Option<String>,
}

/// External CLI binaries used by the updater (injectable for parallel tests).
#[derive(Debug, Clone)]
pub struct ToolBins {
    pub nix: PathBuf,
    pub nix_env: PathBuf,
    pub systemd_run: PathBuf,
    pub systemctl: PathBuf,
}

impl Default for ToolBins {
    fn default() -> Self {
        Self {
            nix: PathBuf::from("nix"),
            nix_env: PathBuf::from("nix-env"),
            systemd_run: std::env::var_os("INCUS_UI_SYSTEMD_RUN")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("systemd-run")),
            systemctl: PathBuf::from("systemctl"),
        }
    }
}

/// Arguments for the internal `incus-ui-agent apply-update` subcommand.
#[derive(Debug, Clone)]
pub struct ApplyArgs {
    pub state_dir: PathBuf,
    pub run_id: String,
    pub kind: RunKind,
    pub scope: Option<UpdateScope>,
    pub flake: Option<PathBuf>,
    pub target: Option<String>,
    pub incus_ui_input: String,
    pub generation: Option<u32>,
    /// What a cleanup deletes.
    pub generations: Vec<u32>,
    pub root: PathBuf,
    /// How long the new system has to reach the hub.
    pub link_wait: Duration,
}

/// Validate a run ID matches `^[A-Za-z0-9_-]{1,64}$`.
pub fn is_valid_run_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validate a Nix configuration or flake input identifier (`^[A-Za-z0-9._-]{1,128}$`).
pub fn is_valid_nix_ident(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn updates_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("updates")
}

fn status_path(dir: &Path, run_id: &str) -> PathBuf {
    dir.join(format!("{run_id}.json"))
}

fn log_path(dir: &Path, run_id: &str) -> PathBuf {
    dir.join(format!("{run_id}.log"))
}

fn active_path(dir: &Path) -> PathBuf {
    dir.join("active")
}

fn unit_name(run_id: &str) -> String {
    format!("{UNIT_PREFIX}{run_id}")
}

pub(super) fn ensure_updates_dir(dir: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Replace `path` in one step by a file with `bytes`, `mode` and, if given, the
/// `owner` (uid and gid).
fn write_atomic(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    owner: Option<(u32, u32)>,
) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "path has no parent"))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let pid = std::process::id();
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.incus-ui-{pid}-{seq}.tmp"));

    let res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        if let Some((uid, gid)) = owner {
            fchown(&f, Some(uid), Some(gid))?;
        }
        // Last: until it has its owner, `mode` could let the wrong ones read it.
        f.set_permissions(Permissions::from_mode(mode))?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn read_status(dir: &Path, run_id: &str) -> Option<RunStatus> {
    let text = std::fs::read_to_string(status_path(dir, run_id)).ok()?;
    serde_json::from_str(&text).ok()
}

fn read_active(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(active_path(dir)).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn clear_active_if(dir: &Path, run_id: &str) {
    if read_active(dir).as_deref() == Some(run_id) {
        let _ = std::fs::remove_file(active_path(dir));
    }
}

fn write_status(dir: &Path, status: &RunStatus) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(status).expect("RunStatus serializes");
    write_atomic(&status_path(dir, &status.run_id), &json, 0o600, None)
}

/// Store how a run ended. If that fails, as on a full disk, it stays `active`:
/// the agent then settles it once its unit is gone.
fn write_final_status(dir: &Path, status: &RunStatus) -> std::io::Result<()> {
    write_status(dir, status)?;
    clear_active_if(dir, &status.run_id);
    Ok(())
}

/// What systemd says about the unit of a run.
enum UnitState {
    Running,
    /// With the state it told, such as `inactive`, also for an unknown unit.
    Stopped(String),
    /// systemd could not be asked.
    Unknown,
}

async fn unit_state(systemctl: &Path, run_id: &str) -> UnitState {
    let unit = unit_name(run_id);
    let mut cmd = Command::new(systemctl);
    cmd.args(["is-active", "--", &unit])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = match tokio::time::timeout(SYSTEMCTL_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            tracing::warn!("failed to invoke {} for {unit}: {e}", systemctl.display());
            return UnitState::Unknown;
        }
        Err(_) => {
            tracing::warn!("{} is-active {unit} timed out", systemctl.display());
            return UnitState::Unknown;
        }
    };
    let state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    match state.as_str() {
        "active" | "activating" => UnitState::Running,
        // Even an unknown unit has a state.
        "" => {
            tracing::warn!(
                "{} is-active {unit} told no state: {}",
                systemctl.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
            UnitState::Unknown
        }
        _ => UnitState::Stopped(state),
    }
}

/// End a run whose unit has stopped (`unit_state`) but whose status may still
/// say `running`. Returns how it ended, also if that can't be stored.
fn settle_stopped(dir: &Path, run_id: &str, unit_state: &str) -> Option<RunStatus> {
    // Read only now: it may have finished while systemd was asked.
    let Some(mut status) = read_status(dir, run_id) else {
        clear_active_if(dir, run_id);
        return None;
    };
    if status.state != RunState::Running {
        clear_active_if(dir, run_id);
        return Some(status);
    }
    let unit = unit_name(run_id);
    status.state = RunState::Failed;
    status.finished_at = Some(now_unix());
    status.error = Some(format!("unit {unit} is no longer active ({unit_state})"));
    if let Err(e) = write_final_status(dir, &status) {
        tracing::warn!("failed to store the end of run {run_id}: {e}");
    }
    Some(status)
}

/// `run` as it really is, if it isn't the active one: `failed` where the status
/// says `running` but nothing runs it.
pub(crate) async fn settle_inactive(
    state_dir: &Path,
    systemctl: &Path,
    run: RunStatus,
) -> RunStatus {
    if run.state != RunState::Running {
        return run;
    }
    match unit_state(systemctl, &run.run_id).await {
        UnitState::Stopped(state) => {
            settle_stopped(&updates_dir(state_dir), &run.run_id, &state).unwrap_or(run)
        }
        UnitState::Running | UnitState::Unknown => run,
    }
}

/// Reconcile the `active` marker against `systemctl is-active`.
/// Returns `Some(run_id)` if a run is genuinely active, or `None` otherwise.
pub(crate) async fn reconcile_active(state_dir: &Path, systemctl: &Path) -> Option<String> {
    let dir = updates_dir(state_dir);
    let run_id = read_active(&dir)?;
    if !is_valid_run_id(&run_id) {
        let _ = std::fs::remove_file(active_path(&dir));
        return None;
    }

    // Never treat an already-finished run as busy even if `active` hasn't been unlinked yet.
    if let Some(status) = read_status(&dir, &run_id)
        && status.state != RunState::Running
    {
        clear_active_if(&dir, &run_id);
        return None;
    }

    match unit_state(systemctl, &run_id).await {
        UnitState::Stopped(state) => {
            settle_stopped(&dir, &run_id, &state);
            None
        }
        UnitState::Running | UnitState::Unknown => Some(run_id),
    }
}

fn file_mtime(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(UNIX_EPOCH)
}

fn run_sort_key(dir: &Path, run_id: &str, started_at: i64) -> (i64, SystemTime, String) {
    let mtime = file_mtime(&status_path(dir, run_id));
    (started_at, mtime, run_id.to_owned())
}

fn list_runs(dir: &Path) -> Vec<(RunStatus, SystemTime)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(run_id) = name_str.strip_suffix(".json") else {
            continue;
        };
        if !is_valid_run_id(run_id) {
            continue;
        }
        let path = entry.path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(status) = serde_json::from_str::<RunStatus>(&text) else {
            continue;
        };
        out.push((status, file_mtime(&path)));
    }
    out
}

pub(crate) fn newest_run(state_dir: &Path) -> Option<RunStatus> {
    let dir = updates_dir(state_dir);
    if let Some(active_id) = read_active(&dir)
        && is_valid_run_id(&active_id)
        && let Some(status) = read_status(&dir, &active_id)
    {
        return Some(status);
    }
    list_runs(&dir)
        .into_iter()
        .max_by(|(a, ma), (b, mb)| {
            (a.started_at, *ma, &a.run_id).cmp(&(b.started_at, *mb, &b.run_id))
        })
        .map(|(s, _)| s)
}

/// The newest cleanup, also one that runs.
pub(crate) fn last_cleanup(state_dir: &Path) -> Option<RunStatus> {
    list_runs(&updates_dir(state_dir))
        .into_iter()
        .map(|(run, _)| run)
        .filter(|run| run.kind == RunKind::Cleanup)
        .max_by_key(|run| run.started_at)
}

pub(crate) fn load_run(state_dir: &Path, run_id: &str) -> Option<RunStatus> {
    read_status(&updates_dir(state_dir), run_id)
}

fn prune_runs(dir: &Path, keep_id: &str, max_kept: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let active_id = read_active(dir);
    let is_cleanup =
        |id: &str| read_status(dir, id).is_some_and(|run| run.kind == RunKind::Cleanup);
    let keeps_cleanup = is_cleanup(keep_id);
    let mut runs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(run_id) = name_str.strip_suffix(".json") else {
            continue;
        };
        if !is_valid_run_id(run_id) || run_id == keep_id {
            continue;
        }
        if active_id.as_deref() == Some(run_id) {
            continue;
        }
        // Of the cleanups only the last one stays, and it takes no place from
        // the updates: those tell which system lost the hub.
        if is_cleanup(run_id) != keeps_cleanup {
            continue;
        }
        let started_at = read_status(dir, run_id).map_or(0, |s| s.started_at);
        runs.push(run_sort_key(dir, run_id, started_at));
    }
    runs.sort_by(|a, b| b.cmp(a));
    for (_, _, old_id) in runs.into_iter().skip(max_kept.saturating_sub(1)) {
        let _ = std::fs::remove_file(status_path(dir, &old_id));
        let _ = std::fs::remove_file(log_path(dir, &old_id));
    }
}

/// Read up to `max_bytes` from `<state_dir>/updates/<run_id>.log` starting at `offset`,
/// avoiding splitting a valid UTF-8 codepoint at the chunk boundary.
pub(crate) fn tail_log(
    state_dir: &Path,
    run_id: &str,
    offset: u64,
    max_bytes: u64,
) -> (String, u64, bool) {
    let path = log_path(&updates_dir(state_dir), run_id);
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return (String::new(), 0, false),
        Err(_) => return (String::new(), offset, false),
    };
    let file_len = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => return (String::new(), offset, false),
    };
    if offset >= file_len {
        return (String::new(), file_len, false);
    }
    let to_read = (file_len - offset).min(max_bytes) as usize;
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return (String::new(), offset, false);
    }
    let mut buf = vec![0u8; to_read];
    let mut filled = 0usize;
    while filled < to_read {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    buf.truncate(filled);
    let end_offset = offset + buf.len() as u64;
    let (chunk, next_offset) = match std::str::from_utf8(&buf) {
        Ok(s) => (s.to_owned(), end_offset),
        Err(e) if e.error_len().is_none() && end_offset < file_len => {
            let valid = e.valid_up_to();
            let s = std::str::from_utf8(&buf[..valid])
                .expect("prefix up to valid_up_to is valid UTF-8")
                .to_owned();
            (s, offset + valid as u64)
        }
        Err(_) => (String::from_utf8_lossy(&buf).into_owned(), end_offset),
    };
    let truncated = next_offset < file_len;
    (chunk, next_offset, truncated)
}

fn flag_arg(flag: &str, value: impl AsRef<std::ffi::OsStr>) -> OsString {
    let mut arg = OsString::from(flag);
    arg.push("=");
    arg.push(value);
    arg
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn launch_update(
    state_dir: &Path,
    root: &Path,
    cfg: &UpdateConfig,
    tools: &ToolBins,
    self_exe: Option<&Path>,
    run_id: &str,
    scope: UpdateScope,
) -> Result<(), RpcError> {
    let status = RunStatus {
        scope: Some(scope),
        ..RunStatus::new(run_id, RunKind::Update, root)
    };
    let scope_arg = match scope {
        UpdateScope::IncusUi => "incus_ui",
        UpdateScope::All => "all",
    };
    // Pass values with `--flag=<value>` so clap never parses hyphen-prefixed IDs,
    // Nix identifiers, or paths as separate options.
    let mut sub_args = vec![
        OsString::from("apply-update"),
        flag_arg("--state-dir", state_dir),
        flag_arg("--run-id", run_id),
        flag_arg("--kind", "update"),
        flag_arg("--scope", scope_arg),
        flag_arg("--flake", &cfg.flake),
        flag_arg("--target", &cfg.target),
        flag_arg("--incus-ui-input", &cfg.incus_ui_input),
        flag_arg("--root", root),
        flag_arg("--link-wait", cfg.link_wait.as_secs().to_string()),
    ];
    launch_detached(
        state_dir,
        tools,
        self_exe,
        status,
        &mut sub_args,
        "start_failed",
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn launch_rollback(
    state_dir: &Path,
    root: &Path,
    cfg: &UpdateConfig,
    tools: &ToolBins,
    self_exe: Option<&Path>,
    run_id: &str,
    generation: u32,
    target_system: String,
) -> Result<(), RpcError> {
    let status = RunStatus {
        target_system: Some(target_system),
        ..RunStatus::new(run_id, RunKind::Rollback, root)
    };
    let mut sub_args = vec![
        OsString::from("apply-update"),
        flag_arg("--state-dir", state_dir),
        flag_arg("--run-id", run_id),
        flag_arg("--kind", "rollback"),
        flag_arg("--generation", generation.to_string()),
        flag_arg("--root", root),
        flag_arg("--link-wait", cfg.link_wait.as_secs().to_string()),
    ];
    launch_detached(
        state_dir,
        tools,
        self_exe,
        status,
        &mut sub_args,
        "rollback_failed",
    )
    .await
}

/// Start a cleanup that deletes `generations`, and then what nothing uses.
pub(crate) async fn launch_cleanup(
    state_dir: &Path,
    root: &Path,
    tools: &ToolBins,
    self_exe: Option<&Path>,
    run_id: &str,
    generations: &[u32],
    automatic: bool,
) -> Result<(), RpcError> {
    let status = RunStatus {
        automatic,
        ..RunStatus::new(run_id, RunKind::Cleanup, root)
    };
    let mut sub_args = vec![
        OsString::from("apply-update"),
        flag_arg("--state-dir", state_dir),
        flag_arg("--run-id", run_id),
        flag_arg("--kind", "cleanup"),
        flag_arg("--root", root),
    ];
    sub_args.extend(
        generations
            .iter()
            .map(|n| flag_arg("--delete-generation", n.to_string())),
    );
    launch_detached(
        state_dir,
        tools,
        self_exe,
        status,
        &mut sub_args,
        "cleanup_failed",
    )
    .await
}

async fn launch_detached(
    state_dir: &Path,
    tools: &ToolBins,
    self_exe: Option<&Path>,
    mut status: RunStatus,
    sub_args: &mut Vec<OsString>,
    fail_code: &str,
) -> Result<(), RpcError> {
    let dir = updates_dir(state_dir);
    ensure_updates_dir(&dir)
        .map_err(|e| rpc_err(fail_code, format!("creating {}: {e}", dir.display())))?;
    if status_path(&dir, &status.run_id).exists() {
        return Err(rpc_err(
            "already_exists",
            format!("run {} already exists", status.run_id),
        ));
    }

    let exe = match self_exe {
        Some(p) => p.to_path_buf(),
        None => std::env::current_exe()
            .map_err(|e| rpc_err(fail_code, format!("resolving current executable: {e}")))?,
    };

    write_status(&dir, &status)
        .map_err(|e| rpc_err(fail_code, format!("writing status file: {e}")))?;
    if let Err(e) = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(log_path(&dir, &status.run_id))
    {
        let _ = std::fs::remove_file(status_path(&dir, &status.run_id));
        return Err(rpc_err(fail_code, format!("creating log file: {e}")));
    }
    if let Err(e) = write_atomic(&active_path(&dir), status.run_id.as_bytes(), 0o600, None) {
        let _ = std::fs::remove_file(status_path(&dir, &status.run_id));
        let _ = std::fs::remove_file(log_path(&dir, &status.run_id));
        return Err(rpc_err(fail_code, format!("writing active marker: {e}")));
    }
    let kept = match status.kind {
        RunKind::Cleanup => 1,
        RunKind::Update | RunKind::Rollback => MAX_KEPT_RUNS,
    };
    prune_runs(&dir, &status.run_id, kept);

    let mut cmd = Command::new(&tools.systemd_run);
    cmd.arg(format!("--unit={}", unit_name(&status.run_id)))
        .arg("--collect")
        .arg("--no-block")
        // If nix is killed for want of memory, the updater goes on and says so.
        .arg("--property=OOMPolicy=continue");
    if status.kind == RunKind::Cleanup {
        // It reads the whole store: the instances go first.
        cmd.arg("--property=Nice=19")
            .arg("--property=IOSchedulingClass=idle");
    }
    // A transient service gets the service manager's environment, not ours, so
    // hand on the PATH that has `nix`, `nix-env` and `git`.
    if let Some(path) = std::env::var_os("PATH") {
        cmd.arg(flag_arg("--setenv=PATH", path));
    }
    cmd.arg("--")
        .arg(&exe)
        .args(sub_args.drain(..))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let launch_err = match tokio::time::timeout(SYSTEMD_RUN_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => return Ok(()),
        Ok(Ok(out)) => {
            let err = super::format_nix_failure("systemd-run", out.status, &out.stderr);
            (out.status.code(), err)
        }
        Ok(Err(e)) => (
            None,
            format!("running {}: {e}", tools.systemd_run.display()),
        ),
        // systemd may have the unit queued all the same. If not, the run is
        // failed as soon as systemd says that there is no such unit.
        Err(_) => {
            tracing::warn!(
                "{} timed out for run {}",
                tools.systemd_run.display(),
                status.run_id
            );
            return Ok(());
        }
    };

    status.state = RunState::Failed;
    status.finished_at = Some(now_unix());
    status.exit_code = launch_err.0;
    status.error = Some(launch_err.1.clone());
    let _ = write_final_status(&dir, &status);
    let _ = append_log_line(
        &log_path(&dir, &status.run_id),
        &format!("==> Failed: {}", launch_err.1),
    );
    Err(rpc_err(fail_code, launch_err.1))
}

struct RunFailure {
    message: String,
    exit_code: Option<i32>,
}

impl RunFailure {
    fn msg(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: Some(1),
        }
    }
}

/// Execute `incus-ui-agent apply-update` and persist status + logs under `<state_dir>/updates/`.
pub async fn apply(args: ApplyArgs, tools: &ToolBins) -> anyhow::Result<()> {
    anyhow::ensure!(
        is_valid_run_id(&args.run_id),
        "invalid --run-id {:?}: must match ^[A-Za-z0-9_-]{{1,64}}$",
        args.run_id
    );
    let dir = updates_dir(&args.state_dir);
    ensure_updates_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let log_file_path = log_path(&dir, &args.run_id);
    let mut log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log_file_path)
        .with_context(|| format!("opening {}", log_file_path.display()))?;

    let mut status = read_status(&dir, &args.run_id).unwrap_or_else(|| RunStatus {
        scope: args.scope,
        ..RunStatus::new(&args.run_id, args.kind, &args.root)
    });
    status.state = RunState::Running;
    status.finished_at = None;
    status.exit_code = None;
    status.error = None;
    let _ = write_status(&dir, &status);
    let _ = write_atomic(&active_path(&dir), args.run_id.as_bytes(), 0o600, None);

    let mut old_lock = None;
    let outcome = match args.kind {
        RunKind::Update => run_update(&args, tools, &mut status, &mut log_file, &mut old_lock)
            .await
            .map(Some),
        RunKind::Rollback => run_rollback(&args, tools, &mut status, &mut log_file)
            .await
            .map(Some),
        RunKind::Cleanup => run_cleanup(&args, tools, &mut status, &mut log_file)
            .await
            .map(|()| None),
    };
    let lost = loses_the_hub(&args, &status, &mut log_file).await;
    let outcome = if lost {
        status.lost_hub = true;
        Err(undo(&args, tools, &status, old_lock, &mut log_file).await)
    } else {
        outcome
    };

    match outcome {
        Ok(target_system) => {
            status.state = RunState::Succeeded;
            status.finished_at = Some(now_unix());
            status.exit_code = Some(0);
            status.error = None;
            let _ = match &target_system {
                Some(system) => writeln!(log_file, "==> Succeeded: {system}"),
                None => writeln!(log_file, "==> Succeeded"),
            };
            status.target_system = target_system;
            let _ = log_file.flush();
            write_final_status(&dir, &status)
                .with_context(|| format!("writing final status for {}", args.run_id))?;
            Ok(())
        }
        Err(fail) => {
            status.state = RunState::Failed;
            status.finished_at = Some(now_unix());
            status.exit_code = fail.exit_code;
            status.error = Some(fail.message.clone());
            let _ = writeln!(log_file, "==> Failed: {}", fail.message);
            let _ = log_file.flush();
            if let Err(e) = write_final_status(&dir, &status) {
                tracing::error!("writing final status for {}: {e}", args.run_id);
            }
            anyhow::bail!("{}", fail.message)
        }
    }
}

async fn run_update(
    args: &ApplyArgs,
    tools: &ToolBins,
    status: &mut RunStatus,
    log: &mut std::fs::File,
    replaced_lock: &mut Option<OldLock>,
) -> Result<String, RunFailure> {
    let scope = args
        .scope
        .ok_or_else(|| RunFailure::msg("--scope is required for --kind update"))?;
    let flake = args
        .flake
        .as_deref()
        .ok_or_else(|| RunFailure::msg("--flake is required for --kind update"))?;
    let target = args
        .target
        .as_deref()
        .ok_or_else(|| RunFailure::msg("--target is required for --kind update"))?;
    if !is_valid_nix_ident(target) {
        return Err(RunFailure::msg(format!("invalid --target {target:?}")));
    }
    if !is_valid_nix_ident(&args.incus_ui_input) {
        return Err(RunFailure::msg(format!(
            "invalid --incus-ui-input {:?}",
            args.incus_ui_input
        )));
    }

    let previous_system = info::link_target(&args.root, "run/current-system");
    status.previous_system = previous_system.clone();
    write_line(log, "==> Recording current system");
    if let Some(prev) = &previous_system {
        write_line(log, &format!("previous system: {prev}"));
    }

    let lock_path = flake.join("flake.lock");
    let old_lock = std::fs::read_to_string(&lock_path)
        .map_err(|e| RunFailure::msg(format!("reading {}: {e}", lock_path.display())))?;
    let (lock_mode, lock_owner) = lock_mode_and_owner(flake, &lock_path)
        .map_err(|e| RunFailure::msg(format!("reading {}: {e}", lock_path.display())))?;

    let tmp = TempLockDir::create()
        .map_err(|e| RunFailure::msg(format!("creating temp lock dir: {e}")))?;
    let only_input = match scope {
        UpdateScope::IncusUi => Some(args.incus_ui_input.as_str()),
        UpdateScope::All => None,
    };

    write_line(log, "==> Updating flake lock (temporary copy)");
    let update_args = flake_update_args(flake, &tmp.lock_path, only_input);
    let update_exit =
        run_logged_cmd(flake_command(&tools.nix, flake), &update_args, log, None).await?;
    if !update_exit.success() {
        return Err(RunFailure {
            message: format!("nix flake update exited with {update_exit}"),
            exit_code: update_exit.code(),
        });
    }

    let new_lock = settle_lock(&tmp.lock_path, &old_lock)
        .await
        .map_err(RunFailure::msg)?;

    write_line(log, "==> Building system configuration");
    let build_args = real_build_args(flake, target, &tmp);
    let mut build_stdout = Vec::new();
    let build_exit = run_logged_cmd(
        flake_command(&tools.nix, flake),
        &build_args,
        log,
        Some(&mut build_stdout),
    )
    .await?;
    if !build_exit.success() {
        return Err(RunFailure {
            message: format!("nix build exited with {build_exit}"),
            exit_code: build_exit.code(),
        });
    }
    let store_path = parse_out_path(&build_stdout)
        .ok_or_else(|| RunFailure::msg("nix build produced no output store path"))?;

    if let Some(prev) = &previous_system {
        write_line(log, "==> Diffing closures (best-effort)");
        let diff_args = vec![
            OsString::from("store"),
            OsString::from("diff-closures"),
            OsString::from("--"),
            OsString::from(prev),
            OsString::from(&store_path),
        ];
        match run_logged_cmd(nix_command(&tools.nix), &diff_args, log, None).await {
            Ok(s) if s.success() => {}
            Ok(s) => write_line(
                log,
                &format!("warning: nix store diff-closures exited with {s}"),
            ),
            Err(f) => write_line(
                log,
                &format!("warning: nix store diff-closures failed: {}", f.message),
            ),
        }
    }

    if new_lock != old_lock {
        write_line(log, "==> Updating flake.lock");
        write_atomic(&lock_path, new_lock.as_bytes(), lock_mode, Some(lock_owner))
            .map_err(|e| RunFailure::msg(format!("replacing {}: {e}", lock_path.display())))?;
        *replaced_lock = Some(OldLock {
            path: lock_path.clone(),
            old: old_lock,
            new: new_lock,
            mode: lock_mode,
            owner: lock_owner,
        });
    } else {
        write_line(log, "==> flake.lock unchanged");
    }

    let profile = args.root.join("nix/var/nix/profiles/system");
    write_line(log, "==> Setting system profile");
    let nix_env_args = vec![
        OsString::from("-p"),
        profile.as_os_str().to_os_string(),
        OsString::from("--set"),
        OsString::from(&store_path),
    ];
    let env_exit = run_logged_cmd(Command::new(&tools.nix_env), &nix_env_args, log, None).await?;
    if !env_exit.success() {
        return Err(RunFailure {
            message: format!("nix-env --set exited with {env_exit}"),
            exit_code: env_exit.code(),
        });
    }

    switch(args, Path::new(&store_path), &store_path, status, log).await?;
    Ok(store_path)
}

async fn run_rollback(
    args: &ApplyArgs,
    tools: &ToolBins,
    status: &mut RunStatus,
    log: &mut std::fs::File,
) -> Result<String, RunFailure> {
    let generation = args
        .generation
        .ok_or_else(|| RunFailure::msg("--generation is required for --kind rollback"))?;
    let profiles_dir = args.root.join("nix/var/nix/profiles");
    let link_path = profiles_dir.join(format!("system-{generation}-link"));
    let target_system = std::fs::read_link(&link_path)
        .map_err(|e| RunFailure::msg(format!("resolving {}: {e}", link_path.display())))?
        .to_string_lossy()
        .into_owned();
    status.target_system = Some(target_system.clone());

    write_line(log, &format!("==> Rolling back to generation {generation}"));
    write_line(log, &format!("target system: {target_system}"));

    let profile = profiles_dir.join("system");
    let nix_env_args = vec![
        OsString::from("-p"),
        profile.as_os_str().to_os_string(),
        OsString::from("--switch-generation"),
        OsString::from(generation.to_string()),
    ];
    let env_exit = run_logged_cmd(Command::new(&tools.nix_env), &nix_env_args, log, None).await?;
    if !env_exit.success() {
        return Err(RunFailure {
            message: format!("nix-env --switch-generation exited with {env_exit}"),
            exit_code: env_exit.code(),
        });
    }

    let resolved_target = if Path::new(&target_system).is_relative() {
        profiles_dir.join(&target_system)
    } else {
        PathBuf::from(&target_system)
    };
    switch(args, &resolved_target, &target_system, status, log).await?;
    Ok(target_system)
}

/// Delete `args.generations`, then everything in the store that nothing uses.
async fn run_cleanup(
    args: &ApplyArgs,
    tools: &ToolBins,
    status: &mut RunStatus,
    log: &mut std::fs::File,
) -> Result<(), RunFailure> {
    let profiles_dir = args.root.join("nix/var/nix/profiles");
    let current = generations::list(&args.root)
        .map_err(|e| RunFailure::msg(format!("listing generations: {e:#}")))?
        .into_iter()
        .find(|g| g.current)
        .ok_or_else(|| RunFailure::msg("the current generation isn't known"))?;

    if args.generations.is_empty() {
        write_line(log, "==> No old generations to delete");
    } else {
        let numbers: Vec<String> = args.generations.iter().map(u32::to_string).collect();
        write_line(
            log,
            &format!("==> Deleting generations {}", numbers.join(", ")),
        );
        let mut nix_env_args = vec![
            OsString::from("-p"),
            profiles_dir.join("system").into_os_string(),
            OsString::from("--delete-generations"),
        ];
        nix_env_args.extend(numbers.into_iter().map(OsString::from));
        let exit = run_logged_cmd(Command::new(&tools.nix_env), &nix_env_args, log, None).await?;
        if !exit.success() {
            return Err(RunFailure {
                message: format!("nix-env --delete-generations exited with {exit}"),
                exit_code: exit.code(),
            });
        }
        status.deleted = args.generations.clone();
    }

    // Before their files go: an entry in the boot menu for a generation that is
    // gone wouldn't boot. Also with nothing deleted now, as this may have failed
    // the last time.
    write_line(log, "==> Updating the boot menu");
    let bin = profiles_dir
        .join(&current.system)
        .join("bin/switch-to-configuration");
    let exit = run_logged_cmd(Command::new(&bin), &["boot".into()], log, None).await?;
    if !exit.success() {
        return Err(RunFailure {
            message: format!(
                "updating the boot menu exited with {exit}, so the Nix store was left as it is"
            ),
            exit_code: exit.code(),
        });
    }

    write_line(log, "==> Deleting what nothing uses from the Nix store");
    // Else it logs every path, on a disk that may be full.
    let gc_args = ["store", "gc", "--quiet"].map(OsString::from);
    let mut said = Vec::new();
    let exit = run_logged_cmd(nix_command(&tools.nix), &gc_args, log, Some(&mut said)).await?;
    if !exit.success() {
        return Err(RunFailure {
            message: format!("nix store gc exited with {exit}"),
            exit_code: exit.code(),
        });
    }
    status.freed = cleanup::freed(&said);
    Ok(())
}

/// Switch to `target_system`, found at `path`, which the profile has by now.
async fn switch(
    args: &ApplyArgs,
    path: &Path,
    target_system: &str,
    status: &mut RunStatus,
    log: &mut std::fs::File,
) -> Result<(), RunFailure> {
    write_line(log, "==> Switching system configuration");
    // Stored already now: the switch may restart or replace the agent.
    status.target_system = Some(target_system.to_owned());
    let _ = write_status(&updates_dir(&args.state_dir), status);

    let bin = path.join("bin/switch-to-configuration");
    let exit = run_logged_cmd(Command::new(&bin), &["switch".into()], log, None).await?;
    if exit.success() {
        return Ok(());
    }
    // Its exit codes for what failed after the system was switched.
    let live = info::link_target(&args.root, "run/current-system");
    let failed = match exit.code() {
        _ if live.as_deref() != Some(target_system) => None,
        Some(2) => Some("part of its activation failed"),
        Some(4) => Some("some units failed to start or restart"),
        _ => None,
    };
    Err(RunFailure {
        message: match failed {
            Some(what) => {
                format!("the new system is active, but {what}; the log has the details")
            }
            None => format!("switch-to-configuration exited with {exit}"),
        },
        exit_code: exit.code(),
    })
}

/// The `flake.lock` that an update has replaced.
struct OldLock {
    path: PathBuf,
    old: String,
    new: String,
    mode: u32,
    owner: (u32, u32),
}

/// Whether the host went live on another system whose agent doesn't reach the
/// hub within `link_wait`. Nobody could mend that from the app.
async fn loses_the_hub(args: &ApplyArgs, status: &RunStatus, log: &mut std::fs::File) -> bool {
    let live = info::link_target(&args.root, "run/current-system");
    let (Some(live), Some(target)) = (live, &status.target_system) else {
        return false;
    };
    if live != *target || status.previous_system.as_ref() == Some(target) {
        return false;
    }
    // One that doesn't write it can't be told from one that is lost.
    let Some(file) = pulse::link_file_of(Path::new(target)) else {
        return false;
    };
    write_line(log, "==> Waiting for the agent to reach the hub");
    // What is there can be from the agent before. This one writes it again.
    let _ = std::fs::remove_file(&file);
    let deadline = Instant::now() + args.link_wait;
    while !file.exists() {
        if Instant::now() >= deadline {
            return true;
        }
        tokio::time::sleep(Duration::from_secs(1).min(args.link_wait)).await;
    }
    false
}

/// Go back to the system before. The result is why, for the run.
async fn undo(
    args: &ApplyArgs,
    tools: &ToolBins,
    status: &RunStatus,
    lock: Option<OldLock>,
    log: &mut std::fs::File,
) -> RunFailure {
    let mins = args.link_wait.as_secs() / 60;
    let why = format!("the agent of the new system didn't reach the hub in {mins} min");
    let Some(previous) = &status.previous_system else {
        return RunFailure::msg(format!("{why}, and the system before isn't known"));
    };
    write_line(log, &format!("==> No link. Going back to {previous}"));
    if let Some(lock) = lock
        // Not one that somebody has changed since.
        && std::fs::read_to_string(&lock.path).is_ok_and(|now| now == lock.new)
        && let Err(e) = write_atomic(&lock.path, lock.old.as_bytes(), lock.mode, Some(lock.owner))
    {
        write_line(
            log,
            &format!("warning: restoring {}: {e}", lock.path.display()),
        );
    }
    let profile = args.root.join("nix/var/nix/profiles/system");
    let set = [
        OsString::from("-p"),
        profile.into_os_string(),
        OsString::from("--set"),
        OsString::from(previous),
    ];
    let set = run_logged_cmd(Command::new(&tools.nix_env), &set, log, None).await;
    let bin = Path::new(previous).join("bin/switch-to-configuration");
    // Also if the profile couldn't be set: what runs now is what counts.
    let switched = run_logged_cmd(Command::new(&bin), &["switch".into()], log, None).await;
    let problem = match (set, switched) {
        (Ok(set), _) if !set.success() => format!("nix-env --set exited with {set}"),
        (Err(e), _) | (_, Err(e)) => e.message,
        (_, Ok(exit)) if !exit.success() => format!("its switch exited with {exit}"),
        _ => return RunFailure::msg(format!("{why}, so the system before is back")),
    };
    RunFailure::msg(format!("{why}; going back to the system before: {problem}"))
}

/// The mode and the owner (uid and gid) for the new `flake.lock`: those of the
/// old one, or else of the flake's directory, so that who could change it by
/// hand still can.
fn lock_mode_and_owner(flake: &Path, lock: &Path) -> std::io::Result<(u32, (u32, u32))> {
    let (mode, meta) = match std::fs::metadata(lock) {
        Ok(meta) => (meta.permissions().mode() & 0o777, meta),
        Err(e) if e.kind() == ErrorKind::NotFound => (0o644, std::fs::metadata(flake)?),
        Err(e) => return Err(e),
    };
    Ok((mode, (meta.uid(), meta.gid())))
}

fn real_build_args(flake: &Path, target: &str, tmp: &TempLockDir) -> Vec<OsString> {
    let mut installable = flake.as_os_str().to_os_string();
    installable.push(format!(
        "#nixosConfigurations.{target}.config.system.build.toplevel"
    ));
    vec![
        OsString::from("build"),
        OsString::from("--reference-lock-file"),
        tmp.lock_path.as_os_str().to_os_string(),
        OsString::from("--no-write-lock-file"),
        OsString::from("--out-link"),
        tmp.out_link.as_os_str().to_os_string(),
        OsString::from("--print-out-paths"),
        OsString::from("--"),
        installable,
    ]
}

fn parse_out_path(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let last = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    if last.starts_with('/') && !last.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Some(last.to_owned())
    } else {
        None
    }
}

async fn run_logged_cmd(
    mut cmd: Command,
    args: &[OsString],
    log: &mut std::fs::File,
    mut stdout_capture: Option<&mut Vec<u8>>,
) -> Result<std::process::ExitStatus, RunFailure> {
    let bin = PathBuf::from(cmd.as_std().get_program());
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| RunFailure::msg(format!("running {}: {e}", bin.display())))?;

    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    let mut out_buf = [0u8; 8192];
    let mut err_buf = [0u8; 8192];
    let mut out_done = false;
    let mut err_done = false;

    while !out_done || !err_done {
        tokio::select! {
            res = stdout.read(&mut out_buf), if !out_done => {
                match res {
                    Ok(0) => out_done = true,
                    Ok(n) => {
                        let chunk = &out_buf[..n];
                        if let Some(cap) = stdout_capture.as_deref_mut() {
                            cap.extend_from_slice(chunk);
                        }
                        let _ = log.write_all(chunk);
                        let _ = log.flush();
                    }
                    Err(_) => out_done = true,
                }
            }
            res = stderr.read(&mut err_buf), if !err_done => {
                match res {
                    Ok(0) => err_done = true,
                    Ok(n) => {
                        let _ = log.write_all(&err_buf[..n]);
                        let _ = log.flush();
                    }
                    Err(_) => err_done = true,
                }
            }
        }
    }

    child
        .wait()
        .await
        .map_err(|e| RunFailure::msg(format!("waiting for {}: {e}", bin.display())))
}

fn write_line(log: &mut std::fs::File, line: &str) {
    let _ = writeln!(log, "{line}");
    let _ = log.flush();
}

fn append_log_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{line}")?;
    f.flush()
}

/// The systems that were undone for losing the hub, and haven't worked since.
fn systems_without_hub(dir: &Path) -> HashSet<String> {
    let mut runs: Vec<_> = list_runs(dir).into_iter().map(|(run, _)| run).collect();
    runs.sort_by_key(|run| run.started_at);
    let mut lost = HashSet::new();
    for run in runs {
        let Some(system) = run.target_system else {
            continue;
        };
        if run.lost_hub {
            lost.insert(system);
        } else if run.state == RunState::Succeeded {
            lost.remove(&system);
        }
    }
    lost
}

pub(crate) fn select_rollback_generation(
    state_dir: &Path,
    root: &Path,
    requested: Option<u32>,
) -> Result<(u32, String), RpcError> {
    let gens = generations::list(root)
        .map_err(|e| rpc_err("rollback_failed", format!("listing generations: {e:#}")))?;
    let chosen = match requested {
        Some(num) => gens.into_iter().find(|g| g.number == num),
        // Newest first: the one before the current one, which needn't be the
        // newest. After a way back to the oldest, the newest. An undo makes the
        // system before current again as a new generation: neither its older
        // one nor the one that was undone is a way back.
        None => {
            let current = gens.iter().find(|g| g.current);
            let (current, live) = (current.map(|g| g.number), current.map(|g| &g.system));
            let lost = systems_without_hub(&updates_dir(state_dir));
            let is_way_back =
                |g: &generations::Generation| Some(&g.system) != live && !lost.contains(&g.system);
            let before = gens
                .iter()
                .position(|g| Some(g.number) < current && is_way_back(g));
            let other = || gens.iter().position(|g| !g.current && is_way_back(g));
            before.or_else(other).and_then(|i| gens.into_iter().nth(i))
        }
    };
    let Some(selected) = chosen else {
        let msg = match requested {
            Some(num) => format!("generation {num} not found"),
            None => "no previous generation found".to_owned(),
        };
        return Err(rpc_err("not_found", msg));
    };
    Ok((selected.number, selected.system))
}

pub(crate) fn schedule_reboot(systemctl: PathBuf) {
    schedule_power_action(systemctl, "reboot");
}

pub(crate) fn schedule_poweroff(systemctl: PathBuf) {
    schedule_power_action(systemctl, "poweroff");
}

fn schedule_power_action(systemctl: PathBuf, action: &'static str) {
    tokio::spawn(async move {
        tokio::time::sleep(REBOOT_DELAY).await;
        match Command::new(&systemctl)
            .arg(action)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .await
        {
            Ok(out) if out.status.success() => {
                tracing::info!("{action} requested via {}", systemctl.display());
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr);
                tracing::error!(
                    "{action} command exited with {}: {}",
                    out.status,
                    err.trim()
                );
            }
            Err(e) => {
                tracing::error!("failed to run {}: {e}", systemctl.display());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After an undo, the system before is current again as a new generation, and
    /// the one that lost the hub is right before it.
    #[test]
    fn a_rollback_skips_a_system_that_lost_the_hub() {
        let root = std::env::temp_dir().join(format!("haru-lost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let profiles = root.join("nix/var/nix/profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        for (n, system) in [(1, "older"), (2, "good"), (3, "lost"), (4, "good")] {
            let link = profiles.join(format!("system-{n}-link"));
            std::os::unix::fs::symlink(format!("/nix/store/{system}"), link).unwrap();
        }
        std::os::unix::fs::symlink("system-4-link", profiles.join("system")).unwrap();
        let dir = updates_dir(&root);
        ensure_updates_dir(&dir).unwrap();
        let ran = |id: &str, started_at, lost_hub| {
            let status = RunStatus {
                run_id: id.into(),
                kind: RunKind::Update,
                scope: None,
                state: if lost_hub {
                    RunState::Failed
                } else {
                    RunState::Succeeded
                },
                started_at,
                finished_at: None,
                previous_system: None,
                target_system: Some("/nix/store/lost".into()),
                exit_code: None,
                error: None,
                lost_hub,
                deleted: Vec::new(),
                freed: None,
                automatic: false,
            };
            write_status(&dir, &status).unwrap();
        };
        let chosen = |number| select_rollback_generation(&root, &root, number).map(|(n, _)| n);

        ran("undone", 10, true);
        assert_eq!(chosen(None).unwrap(), 1);
        assert_eq!(chosen(Some(3)).unwrap(), 3, "who names it gets it");
        // It was the hub that was down: the system works after all.
        ran("again", 20, false);
        assert_eq!(chosen(None).unwrap(), 3);

        std::fs::remove_file(dir.join("again.json")).unwrap();
        std::fs::remove_file(profiles.join("system-1-link")).unwrap();
        assert_eq!(chosen(None).unwrap_err().code, "not_found");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// They go into the installable that nix evaluates.
    #[test]
    fn a_rollback_goes_to_the_generation_before() {
        let root = std::env::temp_dir().join(format!("haru-generations-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let profiles = root.join("nix/var/nix/profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        for n in [1, 2, 3] {
            let link = profiles.join(format!("system-{n}-link"));
            std::os::unix::fs::symlink(format!("/nix/store/{n}"), link).unwrap();
        }
        let current = profiles.join("system");
        for (now, before) in [(3, 2), (2, 1), (1, 3)] {
            let _ = std::fs::remove_file(&current);
            std::os::unix::fs::symlink(format!("system-{now}-link"), &current).unwrap();
            let (chosen, _) = select_rollback_generation(&root, &root, None).unwrap();
            assert_eq!(chosen, before, "from {now}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_nix_ident_has_nothing_that_nix_or_a_path_reads() {
        for good in ["homelab", "phone-1", "a.b_C", "x"] {
            assert!(is_valid_nix_ident(good), "{good}");
        }
        for bad in ["", "a b", "a\"b", "a/b", "a#b", "${x}", "a;b", "é"] {
            assert!(!is_valid_nix_ident(bad), "{bad}");
        }
        assert!(is_valid_nix_ident(&"a".repeat(128)));
        assert!(!is_valid_nix_ident(&"a".repeat(129)));
    }

    /// Read in pieces of any size, a log is whole, and no character is broken.
    #[test]
    fn a_log_in_pieces_is_the_log() {
        let state = std::env::temp_dir().join(format!("incus-ui-tail-{}", std::process::id()));
        let dir = updates_dir(&state);
        std::fs::create_dir_all(&dir).unwrap();
        let log = "==> Building\n‘incus-ui’ → done ✓\n";
        std::fs::write(log_path(&dir, "r"), log).unwrap();
        for max in [4, 5, 7, 100] {
            let (mut read, mut offset) = (String::new(), 0);
            loop {
                let (chunk, next, more) = tail_log(&state, "r", offset, max);
                assert!(chunk.len() as u64 <= max, "{max}: {chunk:?}");
                assert!(next > offset, "{max}: stuck at {offset}");
                read.push_str(&chunk);
                offset = next;
                if !more {
                    break;
                }
            }
            assert_eq!((read.as_str(), offset), (log, log.len() as u64), "{max}");
        }
        let end = log.len() as u64;
        assert_eq!(tail_log(&state, "r", end, 9), (String::new(), end, false));
        // A log that isn't there is read from its start once it is.
        assert_eq!(tail_log(&state, "no", 5, 9), (String::new(), 0, false));
        std::fs::remove_dir_all(&state).unwrap();
    }
}
