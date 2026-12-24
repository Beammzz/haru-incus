---
id: plan-phase-6-updates
type: plan
status: done
tags: [plan, phase-6, updates, nix, agent, backend, frontend, rollout]
updated: 2026-12-24
summary: Build plan for phase 6: self-contained NixOS flake updates, dry-build preview, live logs, rollback, reboot, and v1 ship.
---

# Phase 6 (Updates) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let every managed NixOS host check, dry-build preview, build, switch, roll back, and reboot its own local NixOS flake from the web and Android UI, completing v1.

**Architecture:** Each agent opts in via `services.incus-ui-agent.update` and runs builds/switches in a detached `systemd-run` transient unit (`incus-ui-agent apply-update`) writing a bounded log and atomic JSON status file, never touching `flake.lock` until `nix build` succeeds. The hub persists active runs and multi-host rollouts in SQLite (`0004_updates.sql`), polls/tails the agent across agent and hub restarts, and exposes typed `/api/v1` endpoints + `/api/v1/events` messages to a new `/updates` page and Host `Updates` tab.

**Tech Stack:** Rust (`protocol`, `agent`, `server`, `sqlx`, `utoipa`), NixOS modules (`nix/modules/agent.nix`), Flutter (`flutter_riverpod`, `go_router`, `material_ui`, generated `swagger_parser` client). No new crates or pub packages required.

**Spec:** [spec-updates](../specs/spec-updates.md). Read it alongside [spec-agent](../specs/spec-agent.md), [spec-backend](../specs/spec-backend.md), and [spec-frontend](../specs/spec-frontend.md) before each task.

## Global Constraints
- Public repo: neutral host names (`homelab`, `phone-1`, `phone-2`) only; never commit secrets, real IPs, real domains, or private host paths.
- API prefix `/api/v1`, errors `{"error":{"code","message"}}`. All write endpoints enforce CSRF; state-changing update routes (`update`, `rollback`, `rollout`, `reboot`) require `FreshAuthUser` (fresh TOTP within 10 min).
- `PROTOCOL_VERSION` bumps `2 → 3`; `is_compatible(3, 2)` remains `true`, and `Hello` additions use `#[serde(default)]`.
- `update.enable = false` (default) forces `allow_reboot = false`, adds no extra tools to the agent's `PATH`, and refuses `host.update.start`, `host.rollback`, and `host.reboot` with `not_configured`.
- `flake.lock` on disk is never modified by `check`, `preview`, or a failed `update`.
- Never edit `docs/INDEX.md`, `docs/reference/openapi.json`, or `frontend/lib/api/` by hand. After backend route/schema changes: in `backend/` run `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then in `frontend/` run `dart run swagger_parser`.
- Flutter imports `package:material_ui/material_ui.dart`, not `flutter/material.dart`. Wide layout is ≥ 840 px (`isWide`).
- Run commands inside `nix develop`. Backend gate: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`. App gate: `flutter analyze && flutter test && dart format --output=none --set-exit-if-changed lib test`.
- Tests never reach the internet or real systemd/nix: use temp directories and fake executable scripts in `PATH`.
- Update matching docs and their `updated:` date, and run `docs/index.sh`, whenever behaviour changes.

## Review Focus
- **Failed build leaves `flake.lock` untouched:** A failing `nix build` must leave `<flake>/flake.lock` byte-for-byte unchanged and clean up temporary lock files. Pinned in Task 3.
- **Hub self-restart mid-rollout (`phone-1`):** Restarting the hub while a run is `running`/`verifying` and a rollout has remaining hosts resumes watching from SQLite, verifies `current_system == target_system`, and proceeds to the next host. Pinned in Task 4.
- **Agent disconnect OR non-restart during switch:** Temporary agent disconnect during `switch-to-configuration` waits up to 3 min without failing; a switch that doesn't restart `incus-ui-agent` still verifies via live `current_system` from `host.update.status` and refreshes `GET /hosts/{id}`. Pinned in Tasks 3 and 4.
- **Slow or failing dry-build preview in the manual Update dialog:** Closing the dialog mid-preview ignores late replies without error; a failed preview shows `Retry` and `Proceed anyway`; a recent preview for the same host+scope is reused without re-evaluating. Pinned in Task 7.
- **Unconfigured hosts and v2 agents:** Hosts with `update.enable = false` and older protocol-v2 agents never break `/updates` or rollouts, refuse mutating ops cleanly, and show clear labels in the UI. Pinned in Tasks 1, 3, 5, and 7.

---

## Protocol & Agent

### Task 1: Protocol v3, `Hello` capabilities, kernel fallback, and agent CLI flags

**Files:**
- Modify: `backend/crates/protocol/src/{lib.rs,msg.rs}`
- Modify: `backend/crates/agent/src/{info.rs,link.rs,main.rs}`
- Modify: `backend/crates/server/src/{agents/registry.rs,hosts/api.rs}`
- Test: `backend/crates/protocol/src/{lib.rs,msg.rs}`, `backend/crates/agent/src/info.rs`, `backend/crates/server/src/agents/registry.rs`

**Interfaces:**
- Produces:
  - `protocol::PROTOCOL_VERSION = 3` (`is_compatible(3, 2) == true`, `is_compatible(3, 1) == false`).
  - `Hello` new `#[serde(default)]` fields: `update_enabled: bool`, `allow_reboot: bool`, `reboot_note: Option<String>`, `is_hub_host: bool`, `current_kernel: Option<String>`.
  - `agent::info::kernel_target(root: &Path, sys_rel: &str) -> Option<String>`: reads `<root>/<sys_rel>/kernel`, falling back to `<root>/<sys_rel>/kernel-modules`.
  - `agent::link::UpdateConfig { flake: PathBuf, target: String, incus_ui_input: String, allow_reboot: bool, reboot_note: Option<String> }` (stored as `Option<UpdateConfig>` on `Ctx`, plus `is_hub_host: bool`, `state_dir: PathBuf`).
  - `agent::main`: CLI flags `--update-flake`, `--update-target`, `--update-incus-ui-input` (default `"incus-ui"`), `--allow-reboot`, `--reboot-note`, `--is-hub-host`. Validates `target` and `incus_ui_input` match `^[A-Za-z0-9._-]{1,128}$`; forces `allow_reboot = false` when `--update-flake` is unset.
  - `server::agents::registry::Registry::update_host_system(&self, host_id: &str, system: Option<String>, booted_kernel: Option<String>, current_kernel: Option<String>)`.
  - `server::hosts::api::HostDetail` gains `current_kernel: Option<String>`, `update_enabled: bool`, `allow_reboot: bool`, `reboot_note: Option<String>`, `is_hub_host: bool` (and `HostSummary` gains `is_hub_host: bool`, `update_enabled: bool`, `protocol_version: Option<u32>`).

- [ ] **Step 1: Write failing tests**
  - `protocol/src/lib.rs`: update `a_version_1_agent_is_still_accepted` → `a_version_2_agent_is_still_accepted` (`PROTOCOL_VERSION == 3`, `is_compatible(3, 2)`, `!is_compatible(3, 1)`).
  - `protocol/src/msg.rs`: `v2_hello_without_update_fields_deserializes_with_defaults` (JSON omitting the 5 new fields parses with `false`/`None`).
  - `agent/src/info.rs`: `kernel_target_prefers_kernel_and_falls_back_to_kernel_modules` (tempdir with both, modules-only, and neither).
  - `agent/src/main.rs` (unit test): `validate_update_flags_rejects_bad_target_and_disables_reboot_without_flake`.
  - `server/src/agents/registry.rs`: `update_host_system_refreshes_cached_hello_without_reconnect`.
- [ ] **Step 2:** Run `cargo test -p protocol -p agent -p server` → FAIL on missing fields/methods.
- [ ] **Step 3:** Implement the protocol, agent info/CLI, and registry/host detail updates. Fix any test `Hello { .. }` struct literals across `agent` and `server`. Regenerate `docs/reference/openapi.json` and Dart client (`dart run swagger_parser`) since `HostSummary`/`HostDetail` changed.
- [ ] **Step 4:** Run backend gate and `flutter test` → PASS.
- [ ] **Step 5:** Commit `feat(protocol,agent): protocol v3 update capabilities and kernel fallback`.

---

### Task 2: Agent flake update check, dry-build preview, and generations

**Files:**
- Create: `backend/crates/agent/src/updates/{mod.rs,flake.rs,generations.rs}`
- Modify: `backend/crates/agent/src/{lib.rs,link.rs}`
- Test: unit tests in `flake.rs` and `generations.rs`, plus integration test `backend/crates/agent/tests/updates_read.rs`

**Interfaces:**
- Consumes: `Ctx.update`, `Ctx.root`, `info::kernel_target`, `info::link_target` (Task 1).
- Produces:
  - `FlakeInputStatus { name: String, current_rev: Option<String>, current_date: Option<i64>, latest_rev: Option<String>, latest_date: Option<i64>, update_available: bool }`.
  - `UpdateCheckResult { configured: bool, flake: Option<String>, target: Option<String>, incus_ui_input: Option<String>, current_system: Option<String>, booted_kernel: Option<String>, current_kernel: Option<String>, reboot_needed: bool, allow_reboot: bool, reboot_note: Option<String>, inputs: Vec<FlakeInputStatus>, incus_ui_update: bool, any_update: bool, checked_at: i64 }`.
  - `UpdatePreviewResult { scope: UpdateScope, inputs: Vec<FlakeInputStatus>, to_build: Vec<String>, to_fetch: Vec<String>, download_size: Option<String>, unpacked_size: Option<String>, raw_output: String }`.
  - `UpdateScope { IncusUi, All }` (`serde(rename_all = "snake_case")` → `"incus_ui"`, `"all"`).
  - `Generation { number: u32, system: String, created_at: i64, current: bool, booted: bool, kernel: Option<String>, nixos_version: Option<String> }`.
  - `Updates` struct on `Ctx` (holds single-flight mutexes for `check` and `preview`, plus runner state in Task 3).
  - Wired RPC ops in `link.rs`: `host.update.check`, `host.update.preview`, `host.generations`.
- Rules:
  - `flake.lock` v7 parser extracts root node's `inputs` mapping (skipping `follows` arrays or resolving string node IDs to `locked.rev` / `locked.narHash` and `locked.lastModified`).
  - `parse_dry_run(stderr: &str)` parses both singular (`this derivation will be built:`, `this path will be fetched (X MiB download, Y MiB unpacked):`) and plural (`these N derivations will be built:`, `these M paths will be fetched (...):`), stripping `/nix/store/<32-char-hash>-` and trailing `.drv` for display names. Truncates `raw_output` to last 64 KiB on UTF-8 boundary.
  - `host.update.check`: when `update` is `None`, returns `configured: false` with live system/kernel facts (no nix call). When configured, runs `nix flake update --flake <flake> --output-lock-file <tmp>` (60 s timeout) under a single-flight lock, diffs `<flake>/flake.lock` vs `<tmp>`, removes `<tmp>`. `reboot_needed` is `booted_kernel.is_some() && current_kernel.is_some() && booted_kernel != current_kernel`.
  - `host.update.preview`: refuses `not_configured` if `update` is `None`, `busy` if another preview or update is active. Runs `nix flake update [input] --flake <flake> --output-lock-file <tmp>` then `nix build <flake>#nixosConfigurations.<target>.config.system.build.toplevel --reference-lock-file <tmp> --no-write-lock-file --dry-run` (180 s combined timeout), deletes `<tmp>`.
  - `host.generations`: scans `<root>/nix/var/nix/profiles/system-*-link`, parses generation number, resolves target, reads mtime, matches `system` symlink (`current`) and `/run/booted-system` (`booted`), reads `<system>/nixos-version` if present, sorts newest first. Missing profile dir returns `[]`.

- [ ] **Step 1: Write failing tests**
  - `flake.rs` unit tests: `diff_locks_detects_updated_and_unchanged_inputs`, `parse_dry_run_handles_singular_and_plural_and_sizes`, `parse_dry_run_empty_when_nothing_to_do`.
  - `generations.rs` unit tests: `lists_generations_newest_first_with_current_and_booted`, `missing_profiles_dir_returns_empty`.
  - `tests/updates_read.rs` (using tempdir + fake `nix` script in `PATH`): `check_diffs_without_modifying_flake_lock`, `check_unconfigured_returns_configured_false`, `preview_runs_dry_run_with_reference_lock_and_cleans_temp_file`, `preview_unconfigured_returns_not_configured`.
- [ ] **Step 2:** Run `cargo test -p agent --test updates_read` and `cargo test -p agent updates::` → FAIL.
- [ ] **Step 3:** Implement `flake.rs`, `generations.rs`, `updates/mod.rs`, and wire the 3 ops in `link.rs`.
- [ ] **Step 4:** Run `cargo test -p agent && cargo clippy -p agent --all-targets -- -D warnings` → PASS.
- [ ] **Step 5:** Commit `feat(agent): flake update check, dry-build preview, and generations`.

---

### Task 3: Agent detached runner (`apply-update`), status/log tailing, rollback, and reboot

**Files:**
- Create: `backend/crates/agent/src/updates/runner.rs`, `backend/crates/agent/tests/updates_apply.rs`
- Modify: `backend/crates/agent/src/updates/mod.rs`, `backend/crates/agent/src/{link.rs,main.rs}`

**Interfaces:**
- Consumes: `UpdateConfig`, `UpdateScope`, `generations::list`, `info::{link_target, kernel_target}` (Tasks 1–2).
- Produces:
  - `RunKind { Update, Rollback }`, `RunState { Running, Succeeded, Failed }`.
  - `RunStatus { run_id: String, kind: RunKind, scope: Option<UpdateScope>, state: RunState, started_at: i64, finished_at: Option<i64>, previous_system: Option<String>, target_system: Option<String>, exit_code: Option<i32>, error: Option<String> }`.
  - `StatusReply { run: Option<RunStatus>, log_chunk: String, next_offset: u64, truncated: bool, current_system: Option<String>, booted_kernel: Option<String>, current_kernel: Option<String> }`.
  - Internal CLI subcommand `incus-ui-agent apply-update --state-dir DIR --run-id ID --kind update|rollback [--scope incus_ui|all] [--flake DIR] [--target NAME] [--incus-ui-input NAME] [--generation N] [--root DIR]` (hidden in `--help`).
  - Wired RPC ops in `link.rs`:
    - `host.update.start {run_id, scope}` → `{run_id}` (validates `run_id` `[A-Za-z0-9_-]{1,64}`; refuses `not_configured`, `busy`).
    - `host.rollback {run_id, generation?}` → `{run_id, target_generation, target_system}` (refuses `not_configured`, `not_found`, `busy`).
    - `host.update.status {run_id?, log_offset?, max_bytes?}` → `StatusReply` (defaults `max_bytes` 65536, capped at 262144; reconciles stale `active` marker if `systemctl is-active incus-ui-update-<id>` is not active/activating).
    - `host.reboot {}` → `{}` (refuses `not_configured`, `reboot_disabled`, `busy`; spawns 1 s delayed `systemctl reboot` and returns `ok: true` immediately).
- Rules:
  - Launcher invokes `systemd-run --unit=incus-ui-update-<run_id> --collect --no-block -- <self_exe> apply-update ...` (overridable via `Updates` test hook / env var `INCUS_UI_SYSTEMD_RUN` for tests).
  - `apply-update` writes all step headers and combined command stdout/stderr into `<state_dir>/updates/<run_id>.log` and atomically writes `<run_id>.json` (temp file + rename).
  - Update steps: record `previous_system` → `nix flake update [input] --flake <flake> --output-lock-file <tmp>` → `nix build <flake>#nixosConfigurations.<target>.config.system.build.toplevel --reference-lock-file <tmp> --no-write-lock-file --no-link --print-out-paths` → best-effort `nix store diff-closures <previous_system> <store_path>` logged → atomic replace `<flake>/flake.lock` → `nix-env -p <root>/nix/var/nix/profiles/system --set <store_path>` → `<store_path>/bin/switch-to-configuration switch` → mark `succeeded` with `target_system`. Any error marks `failed` and removes `<tmp>` without touching `<flake>/flake.lock`.
  - Prune `<state_dir>/updates/` to the 10 newest runs on each new run start.

- [ ] **Step 1: Write failing tests in `backend/crates/agent/tests/updates_apply.rs`**
  - `failed_build_leaves_flake_lock_untouched_and_marks_failed` (Review Focus #1).
  - `successful_update_logs_diff_closures_replaces_lock_and_switches`.
  - `rollback_switches_to_chosen_or_previous_generation`.
  - `status_tails_log_by_offset_and_reports_live_system_without_restart` (Review Focus #3).
  - `concurrent_start_returns_busy_and_stale_active_reconciles_to_failed`.
  - `reboot_refuses_not_configured_reboot_disabled_and_busy_and_schedules_when_allowed` (Review Focus #5).
- [ ] **Step 2:** Run `cargo test -p agent --test updates_apply` → FAIL.
- [ ] **Step 3:** Implement `runner.rs`, wire `apply-update` in `main.rs` and the 4 ops in `link.rs`.
- [ ] **Step 4:** Run `cargo test -p agent && cargo clippy -p agent --all-targets -- -D warnings` → PASS.
- [ ] **Step 5:** Commit `feat(agent): detached update runner, rollback, log tailing, and reboot`.

---

## Hub (Backend)

### Task 4: SQLite persistence, check cache, run watcher, and rollout manager

**Files:**
- Create: `backend/crates/server/migrations/0004_updates.sql`, `backend/crates/server/src/updates/{mod.rs,store.rs,manager.rs}`, `backend/crates/server/tests/updates_manager.rs`
- Modify: `backend/crates/server/src/{lib.rs,app.rs,events.rs,main.rs,agents/registry.rs}`

**Interfaces:**
- Consumes: `Registry::{call, call_timeout, subscribe, snapshot, update_host_system}`, `Clock`, `SqlitePool`, `AppEvent` (Tasks 1–3).
- Produces:
  - Migration `0004_updates.sql`: tables `host_update_runs` (`id`, `host_id`, `rollout_id`, `kind`, `scope`, `state`, `previous_system`, `target_system`, `message`, `started_at`, `finished_at`, `log`) and `update_rollouts` (`id`, `scope`, `state`, `host_ids`, `current_index`, `message`, `started_at`, `finished_at`).
  - `AppEvent` new variants (with `#[schema(title = ...)]`):
    - `UpdateStatus { host_id: String }` (`"update.status"`)
    - `UpdateRun { run: UpdateRunSummary }` (`"update.run"`)
    - `UpdateLog { run_id: String, host_id: String, chunk: String }` (`"update.log"`)
    - `UpdateRollout { rollout: RolloutSummary }` (`"update.rollout"`)
  - `updates::Updates` manager on `AppState` (configurable timings for tests: `poll_interval` 1 s, `verify_timeout` 3 min, `check_interval` 30 min):
    - `spawn(&self)` (resumes unfinished DB runs/rollouts, starts 30 min periodic checker + on-connect initial check).
    - `summary(&self) -> Result<UpdatesOverview, ApiError>`.
    - `trigger_check(&self, host_id: Option<String>) -> Result<(), ApiError>`.
    - `preview(&self, host_id: &str, scope: UpdateScope) -> Result<UpdatePreview, ApiError>` (180 s RPC timeout).
    - `start_update(&self, host_id: &str, scope: UpdateScope, rollout_id: Option<String>) -> Result<String, ApiError>`.
    - `start_rollback(&self, host_id: &str, generation: Option<u32>) -> Result<String, ApiError>`.
    - `start_rollout(&self, scope: UpdateScope) -> Result<String, ApiError>`.
    - `get_run(&self, id: &str) -> Result<Option<UpdateRunDetail>, ApiError>`.
    - `list_generations(&self, host_id: &str) -> Result<Vec<HostGeneration>, ApiError>`.
    - `reboot(&self, host_id: &str) -> Result<String, ApiError>` (spawns a `Jobs` job calling `host.reboot`).
- Rules:
  - `Registry::call_timeout(host_id, op, args, timeout)` added beside `call` so `preview` uses 180 s and `check` uses 70 s.
  - Stored `log` in SQLite capped at 512 KiB (keep tail on overflow, cut on UTF-8 char boundary).
  - Run watcher tolerates `host_offline` / transient RPC failures up to `verify_timeout` (3 min) during switch; on runner `succeeded`, enters `verifying`, checks live `current_system == target_system` from `host.update.status` (calling `registry.update_host_system(...)`), marks `succeeded` and triggers a post-update check.
  - Rollout ordering: hub host (`is_hub_host`) first when `scope == IncusUi` or (`scope == All` and hub has `incus_ui_update`), else hub host last; remaining eligible hosts sorted by `host.name`. Stops on first failure.

- [ ] **Step 1: Write failing tests in `backend/crates/server/tests/updates_manager.rs`**
  - `watcher_streams_logs_survives_agent_disconnect_and_verifies_system` (Review Focus #3).
  - `watcher_verifies_when_agent_does_not_restart_and_updates_host_system` (Review Focus #3).
  - `watcher_fails_if_host_never_reports_target_system_within_timeout`.
  - `hub_restart_resumes_active_run_and_continues_rollout_to_next_host` (Review Focus #2).
  - `rollout_order_puts_hub_first_for_incus_ui_and_last_for_non_incus_ui_all`.
  - `rollout_stops_on_first_failure_and_rejects_concurrent_rollout`.
- [ ] **Step 2:** Run `cargo test -p server --test updates_manager` → FAIL.
- [ ] **Step 3:** Implement `0004_updates.sql`, `store.rs`, `manager.rs`, `events.rs`, `app.rs`, and `main.rs` startup spawn.
- [ ] **Step 4:** Run `cargo test -p server --test updates_manager` and backend gate → PASS.
- [ ] **Step 5:** Commit `feat(server): persistent update manager, log watcher, and rollout orchestration`.

---

### Task 5: Hub REST API endpoints, OpenAPI spec, and Dart API client

**Files:**
- Create: `backend/crates/server/src/updates/api.rs`, `backend/crates/server/tests/updates_api.rs`
- Modify: `backend/crates/server/src/{app.rs,openapi.rs,error.rs}`
- Regenerate: `docs/reference/openapi.json`, `frontend/lib/api/**`

**Interfaces:**
- Consumes: `Updates` manager (Task 4), `AuthUser`, `FreshAuthUser`.
- Produces (operation ids in parens):
  - `GET /api/v1/updates` (`listUpdates`) → `UpdatesOverview`
  - `POST /api/v1/updates/check` (`checkUpdates`) `{host_id?}` → `202`
  - `POST /api/v1/updates/rollout` (`startRollout`, `FreshAuthUser`) `{scope}` → `202 {rollout_id}`
  - `GET /api/v1/updates/runs/{id}` (`getUpdateRun`) → `UpdateRunDetail`
  - `POST /api/v1/hosts/{host}/update/preview` (`previewHostUpdate`) `{scope}` → `200 UpdatePreview`
  - `POST /api/v1/hosts/{host}/update` (`startHostUpdate`, `FreshAuthUser`) `{scope}` → `202 {run_id}`
  - `POST /api/v1/hosts/{host}/rollback` (`startHostRollback`, `FreshAuthUser`) `{generation?}` → `202 {run_id}`
  - `GET /api/v1/hosts/{host}/generations` (`listHostGenerations`) → `[HostGeneration]`
  - `POST /api/v1/hosts/{host}/reboot` (`rebootHost`, `FreshAuthUser`) → `202 {job_id}`
- Rules:
  - Maps agent errors `not_configured` → `409 not_configured`, `reboot_disabled` → `409 reboot_disabled`, `busy` → `409 conflict`, `not_found` → `404 not_found`; protocol `< 3` agent → `409 agent_too_old`.
  - Keep OpenAPI schemas flat/generator-friendly (no flattened tagged enums; tagged enum variants carry `title`).

- [ ] **Step 1: Write failing tests in `backend/crates/server/tests/updates_api.rs`**
  - `list_updates_includes_configured_unconfigured_offline_and_v2_agents` (Review Focus #5).
  - `preview_requires_session_and_returns_dry_run_data`.
  - `update_rollback_rollout_and_reboot_require_fresh_totp_and_csrf`.
  - `get_run_returns_log_and_404_for_unknown`.
  - `generations_and_rollback_errors_map_cleanly`.
- [ ] **Step 2:** Run `cargo test -p server --test updates_api` → FAIL.
- [ ] **Step 3:** Implement `updates/api.rs`, add error constructors in `error.rs`, wire routes in `app.rs` and `openapi.rs`, then regenerate `docs/reference/openapi.json` and `frontend/lib/api/`.
- [ ] **Step 4:** Run backend gate (`openapi_file_is_current` passes) and `flutter analyze && flutter test` → PASS.
- [ ] **Step 5:** Commit `feat(server): updates REST API and regenerated Dart client`.

---

## NixOS Module

### Task 6: `services.incus-ui-agent.update` NixOS module options & check

**Files:**
- Modify: `nix/modules/agent.nix`, `nix/tests/modules.nix`

**Interfaces:**
- Consumes: `incus-ui-agent run` CLI flags (Task 1).
- Produces: `services.incus-ui-agent.update = { enable, flake, target, incusUiInput, allowReboot, rebootNote, isHubHost }`.
- Rules:
  - `enable` defaults to `false`; when `false`, `path` on `systemd.services.incus-ui-agent` is unchanged and none of the `--update-*` / `--allow-reboot` flags are passed (only `--is-hub-host` when `isHubHost` is true).
  - When `enable` is `true`, passes `--update-flake`, `--update-target`, `--update-incus-ui-input`, optional `--allow-reboot`, optional `--reboot-note`, and sets `systemd.services.incus-ui-agent.path = [ config.nix.package pkgs.git pkgs.coreutils config.systemd.package ]`.
  - `allowReboot` defaults to `config.boot.kernel.enable`; `target` defaults to `config.networking.hostName`; `isHubHost` defaults to `config.services.incus-ui-hub.enable`.

- [ ] **Step 1:** Update `nix/modules/agent.nix` with the `update` submodule and conditional `ExecStart`/`path`.
- [ ] **Step 2:** Evaluate both `update.enable = false` and `update.enable = true` configurations via `nix eval` to verify generated `ExecStart` and `PATH` match the rules (no extra tools when `enable = false`; all flags present when `enable = true`).
- [ ] **Step 3:** Extend `nix/tests/modules.nix` (assert `GET /api/v1/updates` returns the enrolled node with `is_hub_host: true` and `configured: false`, and `GET /api/v1/hosts/{id}/generations` returns a valid JSON array).
- [ ] **Step 4:** Commit `feat(nix): add services.incus-ui-agent.update module options`.

---

## App (Flutter)

### Task 7: Updates state, navigation badge, `/updates` page, and preview-before-rebuild dialog

**Files:**
- Create:
  - `frontend/lib/features/updates/providers/updates_provider.dart`
  - `frontend/lib/features/updates/widgets/{updates_page.dart,update_preview_dialog.dart,update_log_viewer.dart,host_update_card.dart}`
  - `frontend/test/features/updates/updates_page_test.dart`
- Modify:
  - `frontend/lib/router.dart`
  - `frontend/lib/features/shell_layout/widgets/shell_layout.dart`
  - `frontend/test/support/harness.dart` (default fake `/api/v1/updates` reply so existing nav tests stay green)
  - `frontend/test/features/shell_layout/shell_layout_test.dart` (if nav destinations count is asserted)

**Interfaces:**
- Consumes: generated Dart API client (Task 5), `appEventsProvider`, `withFreshCode`, `isWide`, `hostsProvider`.
- Produces:
  - `updatesProvider`: `AsyncNotifierProvider` holding `UpdatesOverview`, refreshing on `update.status`, `update.run`, `update.rollout`, `host.status`, `host.removed`, and `resync`.
  - `updatesAvailableCountProvider`: `int` count of configured hosts with `anyUpdate` (drives nav badge).
  - `updatePreviewCacheProvider`: in-memory cache keyed by `(hostId, scope)` (invalidated on `update.status` / `update.run` for that host) so clicking `Preview` then `Update` reuses the recent preview without re-evaluating.
  - `UpdateLogViewer({required String runId, required String hostId, required bool live})`: loads `GET /api/v1/updates/runs/{id}` and appends `AppEventUpdateLog` chunks for `runId`; dark JetBrains Mono box, auto-scrolls when at bottom, Copy button.
  - `showUpdatePreviewDialog(context, ref, host, scope)`: opens dialog, immediately loads (or reuses cached) dry-build preview, shows input rev diffs, `toBuild` chips/list, `toFetch` count + sizes + expandable list, expandable raw output; on error shows message + `Retry` + `Proceed anyway`; confirming calls `withFreshCode` and `startHostUpdate`.
  - Route `/updates` → `UpdatesPage`; `ShellLayout` destination `Updates` (icon `Icons.system_update_alt_outlined` / `Icons.system_update_alt`) with `Badge` when count > 0.

- [ ] **Step 1: Write failing tests in `frontend/test/features/updates/updates_page_test.dart`**
  - `sidebar_and_bottom_bar_show_updates_badge_count` (wide and narrow).
  - `lists_hosts_with_up_to_date_available_unconfigured_and_old_agent_states` (Review Focus #5).
  - `manual_update_runs_preview_before_rebuild_and_asks_fresh_totp`.
  - `standalone_preview_is_reused_by_manual_update_without_second_call` (Review Focus #4).
  - `preview_failure_offers_retry_and_proceed_anyway_and_closing_ignores_late_reply` (Review Focus #4).
  - `live_log_loads_history_and_appends_update_log_events`.
  - `rollout_dialog_starts_update_all_and_banner_tracks_progress`.
  - `reboot_button_vs_manual_reboot_note_banner`.
  - `phone_layout_fits_without_overflow` (400 px).
- [ ] **Step 2:** Run `flutter test test/features/updates/updates_page_test.dart` → FAIL.
- [ ] **Step 3:** Implement providers, widgets, router, and `ShellLayout` badge.
- [ ] **Step 4:** Run app gate (`flutter analyze && flutter test && dart format --output=none --set-exit-if-changed lib test`) → PASS.
- [ ] **Step 5:** Commit `feat(app): updates page, dry-build preview dialog, and live logs`.

---

### Task 8: Host Detail `Updates` tab (generations, rollback, and host log)

**Files:**
- Create:
  - `frontend/lib/features/updates/providers/generations_provider.dart`
  - `frontend/lib/features/updates/widgets/host_updates_tab.dart`
  - `frontend/test/features/updates/host_updates_tab_test.dart`
- Modify:
  - `frontend/lib/features/hosts/widgets/host_page.dart` (`HostTab.updates`)
  - `frontend/test/features/hosts/host_page_test.dart` (if tab list is asserted)

**Interfaces:**
- Consumes: `updatesProvider`, `HostUpdateCard`, `UpdateLogViewer`, `showUpdatePreviewDialog` (Task 7), `listHostGenerations`, `startHostRollback`, `withFreshCode`.
- Produces:
  - `generationsProvider` (`FutureProvider.autoDispose.family<List<HostGeneration>, String>`), invalidated when a run for that host finishes.
  - `HostUpdatesTab({required HostSummary host})`: shows this host's `HostUpdateCard` (status, Preview, Update, Reboot/note, active/last log) + `Generations` card (number, formatted date, NixOS version, `Current` / `Booted` chips, `Roll back` button on non-current generations when host is online & configured, confirming target generation + fresh TOTP).

- [ ] **Step 1: Write failing tests in `frontend/test/features/updates/host_updates_tab_test.dart`**
  - `host_page_opens_updates_tab_from_url_and_shows_generations`.
  - `rollback_confirms_asks_fresh_totp_and_posts_generation`.
  - `unconfigured_host_hides_rollback_button_but_still_lists_generations`.
  - `offline_host_shows_offline_notice_instead_of_generations`.
  - `phone_layout_fits_without_overflow` (400 px).
- [ ] **Step 2:** Run `flutter test test/features/updates/host_updates_tab_test.dart` → FAIL.
- [ ] **Step 3:** Implement `generations_provider.dart`, `host_updates_tab.dart`, and wire `HostTab.updates` into `host_page.dart`.
- [ ] **Step 4:** Run app gate → PASS.
- [ ] **Step 5:** Commit `feat(app): host detail Updates tab with generations and rollback`.

---

## Ship v1

### Task 9: Docs, v1.0.0 release, live deployment, and end-to-end verification on all 3 hosts + Android

**Files:**
- Modify: `README.md`, `docs/specs/{spec-v1-overview.md,spec-agent.md,spec-backend.md,spec-frontend.md,spec-updates.md}`, `docs/guides/guide-dev-setup.md`, `docs/plans/plan-phase-6-updates.md`, `flake.nix`, `backend/Cargo.toml`, `backend/Cargo.lock`, `frontend/pubspec.yaml`, `frontend/lib/core/version.dart`

- [x] **Step 1:** Update `README.md`, `spec-v1-overview.md`, `spec-agent.md`, `spec-backend.md`, `spec-frontend.md`, and `guide-dev-setup.md` (document `services.incus-ui-agent.update`, `/updates`, `/hosts/:h?tab=updates`, remove "phase 6, not built" everywhere). Run `docs/index.sh`.
- [x] **Step 2:** Bump version to `1.0.0` (app `1.0.0+9`), verify backend gate, app gate, `nix build .#hub-aarch64 .#agent-aarch64 .#agent-x86_64 .#web`, and `nix flake check` (VM module test). Commit `chore: release 1.0.0`.
- [x] **Step 3 (ask Harumi first — touches live hosts):** Deploy v1.0.0 hub + agents to `phone-1` first (protocol v3 hub accepts v2 agents), then `homelab` and `phone-2`, enabling `services.incus-ui-agent.update` on each host's local flake directory. (Done 2026-12-24.)
- [x] **Step 4 (ask Harumi first):** Build release-signed Android APK `1.0.0+9` in the build container on `homelab`, verify signer `CN=incus-ui`, install on phone. (Done 2026-12-24 with 1.0.3+12, which GitHub built and signed instead: [spec-releases](../specs/spec-releases.md).)
- [x] **Step 5 (ask Harumi first — live verification):** Verify on web and Android phone and record results here:
  - Check for updates across all 3 hosts.
  - Dry-build preview in manual Update dialog shows input changes + local builds + downloads.
  - Single-host update + live log streaming + reconnectable log + health check verification.
  - Host Detail Updates tab: generations list + rollback to previous generation + switch back.
  - Reboot button vs `reboot_note` on manual-flash host (`phone-1`).
  - "Update all" rollout across hosts (stopping cleanly or completing all 3 from the phone).
- [x] **Step 6:** Mark `plan-phase-6-updates` status `done`, mark Phase 6 done in `spec-v1-overview.md`, run `docs/index.sh`, commit `docs: phase 6 and v1.0.0 complete`.

Results of step 5 (2026-12-24):
- One host: `phone-2` compiled 1.0.1 itself in 13 min 47 s (2.9 GB of RAM at most) and switched. A full preview took it 176 s with a limit of 180 s, so 1.0.1 allows 10 min.
- From 1.0.2 on, hosts download the release's files ([spec-releases](../specs/spec-releases.md)): 6 s on `homelab`, 36 s on `phone-1`, 37 s on `phone-2`.
- "Update all" (1.0.3): all three hosts in 2 min 26 s. The hub updated its own host first, was away for 5 s and went on by itself.
- Rollback on `phone-2` one generation back and forward again: 7 s and 6 s, without a reboot.
- The app of 1.0.3 is installed on the Android phone. "Update all" and both rollbacks were started from it.
- Not tried: a reboot from the app, which it offers only when a new kernel waits for one; "Update all inputs"; a preview of up to 10 min through the reverse proxy.

Left for later:
- After a rollback the host counts as "Up to date": the check compares `flake.lock`, which a rollback leaves alone.
- An input locked without a `rev` shows as changed in the preview of "Update all inputs", though it stays the same.
- The banner of a failed "Update all" can't be dismissed. A new host shows on `/updates` only after a refresh. Old update runs are never deleted.

## Order
- Tasks 1 → 2 → 3 → 4 → 5 in order (each builds on the previous layer's types).
- Task 6 can run any time after Task 1 (recommended right after Task 5).
- Tasks 7 → 8 in order after Task 5 (need the regenerated Dart client).
- Task 9 is last.
