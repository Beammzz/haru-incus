//! Host NixOS flake updates: check cache, persistent run watcher, rollouts,
//! dry-build preview, generations, and reboot orchestration.

pub mod api;
pub mod manager;
pub mod store;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use manager::{
    CHECK_INTERVAL, CHECK_RPC_TIMEOUT, GENERATIONS_RPC_TIMEOUT, MAX_LOG_BYTES, POLL_INTERVAL,
    PREVIEW_RPC_TIMEOUT, REBOOT_RPC_TIMEOUT, START_RPC_TIMEOUT, STATUS_RPC_TIMEOUT, UpdateTiming,
    Updates, VERIFY_TIMEOUT,
};
pub use store::truncate_tail_utf8;

/// Whether an update, preview, or rollout touches only `incus-ui` or all flake inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateScope {
    IncusUi,
    All,
}

impl UpdateScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IncusUi => "incus_ui",
            Self::All => "all",
        }
    }

    pub fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "incus_ui" => Ok(Self::IncusUi),
            "all" => Ok(Self::All),
            other => anyhow::bail!("unknown update scope {other:?}"),
        }
    }
}

/// Kind of host update run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateRunKind {
    Update,
    Rollback,
}

impl UpdateRunKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Update => "update",
            Self::Rollback => "rollback",
        }
    }

    pub fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "update" => Ok(Self::Update),
            "rollback" => Ok(Self::Rollback),
            other => anyhow::bail!("unknown update run kind {other:?}"),
        }
    }
}

/// Lifecycle state of a host update or rollback run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateRunState {
    Running,
    Verifying,
    Succeeded,
    Failed,
}

impl UpdateRunState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "running" => Ok(Self::Running),
            "verifying" => Ok(Self::Verifying),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            other => anyhow::bail!("unknown update run state {other:?}"),
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Verifying)
    }
}

/// Lifecycle state of a multi-host update rollout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RolloutState {
    Running,
    Succeeded,
    Failed,
}

impl RolloutState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "running" => Ok(Self::Running),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            other => anyhow::bail!("unknown rollout state {other:?}"),
        }
    }
}

/// Comparison of one root flake input between the lock on disk and a fresh lock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FlakeInputStatus {
    pub name: String,
    #[schema(required = true)]
    pub current_rev: Option<String>,
    #[schema(required = true)]
    pub current_date: Option<i64>,
    #[schema(required = true)]
    pub latest_rev: Option<String>,
    #[schema(required = true)]
    pub latest_date: Option<i64>,
    pub update_available: bool,
}

/// Result of an on-demand dry-build preview for a host and scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdatePreview {
    pub scope: UpdateScope,
    pub inputs: Vec<FlakeInputStatus>,
    pub to_build: Vec<String>,
    pub to_fetch: Vec<String>,
    #[schema(required = true)]
    pub download_size: Option<String>,
    #[schema(required = true)]
    pub unpacked_size: Option<String>,
    pub raw_output: String,
}

/// One NixOS system generation on a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HostGeneration {
    pub number: u32,
    pub system: String,
    pub created_at: i64,
    pub current: bool,
    pub booted: bool,
    #[schema(required = true)]
    pub kernel: Option<String>,
    #[schema(required = true)]
    pub nixos_version: Option<String>,
}

/// What a cleanup would delete on a host, and the last one. All of it comes from
/// the host, which also cleans itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HostCleanup {
    /// How many of the newest generations always stay.
    pub keep: u32,
    /// Whether the host cleans itself once a week.
    pub automatic: bool,
    /// The generations that a cleanup would delete now, newest first.
    pub removable: Vec<u32>,
    #[schema(required = true)]
    pub last: Option<CleanupRun>,
}

/// A cleanup that runs or has ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CleanupRun {
    pub state: CleanupState,
    pub automatic: bool,
    pub started_at: i64,
    #[schema(required = true)]
    pub finished_at: Option<i64>,
    /// The generations it deleted.
    pub deleted: Vec<u32>,
    /// What it freed, such as `4.2 GiB`, if nix said so.
    #[schema(required = true)]
    pub freed: Option<String>,
    #[schema(required = true)]
    pub error: Option<String>,
    pub log: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CleanupState {
    Running,
    Succeeded,
    Failed,
}

/// Metadata for a host update or rollback run (without the full log body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateRunSummary {
    pub id: String,
    pub host_id: String,
    #[schema(required = true)]
    pub rollout_id: Option<String>,
    pub kind: UpdateRunKind,
    #[schema(required = true)]
    pub scope: Option<UpdateScope>,
    pub state: UpdateRunState,
    #[schema(required = true)]
    pub previous_system: Option<String>,
    #[schema(required = true)]
    pub target_system: Option<String>,
    #[schema(required = true)]
    pub message: Option<String>,
    pub started_at: i64,
    #[schema(required = true)]
    pub finished_at: Option<i64>,
    /// `true` when an API key started it, and so no person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub by_key: bool,
}

/// Full record for a host update or rollback run, including the stored log tail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateRunDetail {
    pub id: String,
    pub host_id: String,
    #[schema(required = true)]
    pub rollout_id: Option<String>,
    pub kind: UpdateRunKind,
    #[schema(required = true)]
    pub scope: Option<UpdateScope>,
    pub state: UpdateRunState,
    #[schema(required = true)]
    pub previous_system: Option<String>,
    #[schema(required = true)]
    pub target_system: Option<String>,
    #[schema(required = true)]
    pub message: Option<String>,
    pub started_at: i64,
    #[schema(required = true)]
    pub finished_at: Option<i64>,
    /// `true` when an API key started it, and so no person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub by_key: bool,
    pub log: String,
}

/// Progress of a sequential multi-host update rollout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RolloutSummary {
    pub id: String,
    pub scope: UpdateScope,
    pub state: RolloutState,
    pub host_ids: Vec<String>,
    pub current_index: usize,
    #[schema(required = true)]
    pub message: Option<String>,
    pub started_at: i64,
    #[schema(required = true)]
    pub finished_at: Option<i64>,
    /// `true` when an API key started it, and so no person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub by_key: bool,
}

/// Update status and latest run metadata for one managed host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HostUpdateSummary {
    pub host_id: String,
    pub host_name: String,
    pub online: bool,
    pub is_hub_host: bool,
    pub agent_too_old: bool,
    pub configured: bool,
    pub checking: bool,
    #[schema(required = true)]
    pub check_error: Option<String>,
    #[schema(required = true)]
    pub checked_at: Option<i64>,
    #[schema(required = true)]
    pub flake: Option<String>,
    #[schema(required = true)]
    pub target: Option<String>,
    #[schema(required = true)]
    pub incus_ui_input: Option<String>,
    #[schema(required = true)]
    pub current_system: Option<String>,
    #[schema(required = true)]
    pub booted_kernel: Option<String>,
    #[schema(required = true)]
    pub current_kernel: Option<String>,
    pub reboot_needed: bool,
    pub allow_reboot: bool,
    #[schema(required = true)]
    pub reboot_note: Option<String>,
    pub inputs: Vec<FlakeInputStatus>,
    pub incus_ui_update: bool,
    pub any_update: bool,
    #[schema(required = true)]
    pub active_run: Option<UpdateRunSummary>,
    #[schema(required = true)]
    pub last_run: Option<UpdateRunSummary>,
}

/// Response payload for `GET /api/v1/updates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdatesOverview {
    pub hosts: Vec<HostUpdateSummary>,
    #[schema(required = true)]
    pub active_rollout: Option<RolloutSummary>,
    #[schema(required = true)]
    pub last_rollout: Option<RolloutSummary>,
}
