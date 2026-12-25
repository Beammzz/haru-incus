---
id: plan-phase-8-redesign
type: plan
status: active
tags: [plan, frontend, flutter, backend, web, android]
updated: 2026-12-25
summary: Build plan for the redesign's part 1: task history in the hub, sidebar, Tasks bar and every screen in the new look.
---

# Redesign, part 1: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every existing screen follows `DESIGN.md`, with a real sidebar and a Tasks bar whose history the hub keeps.

**Architecture:** The hub writes each job a person starts to a new table and serves it, merged with the host update runs, as `GET /tasks`. The app gets a few shared pieces (status shapes, usage bar, tag, section), a new frame around the pages, then each page is moved to them. Every commit works.

**Tech Stack:** Rust (`axum`, `sqlx`, `utoipa`), Flutter (`flutter_riverpod`, `go_router`, `material_ui`, generated client). No new crates or pub packages.

**Spec:** [spec-redesign](../specs/spec-redesign.md), with [DESIGN.md](../../DESIGN.md). Read both before each task.

## Global Constraints
- Public repo: no secrets, real IPs, domains or host names. Examples use RFC 5737 addresses.
- Backend gate, in `backend/`: `cargo fmt --all --check && cargo clippy --locked --workspace --all-targets -- -D warnings && cargo test --locked --workspace --no-fail-fast`.
- App gate, in `frontend/`: `dart format --output=none --set-exit-if-changed lib/core lib/features test && flutter analyze && flutter test`.
- After a route or schema change: `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then `dart run swagger_parser` in `frontend/`. Neither those files nor `docs/INDEX.md` are edited by hand.
- New API fields are optional: an app and a hub of different versions keep working together.
- The app imports `package:material_ui/material_ui.dart`. Colours, gaps, corners and text sizes come from `tokens.dart` and the theme. The numbers in `raw_values_test.dart` only go down.
- Existing tests change only where the spec's "Different from today" or a new layout says so. None is dropped.
- Values: 10,000 jobs kept; pages of 50, at most 200; sidebar 204 px from 840 px; one line per host with more than 4; `offline` colour from 85%; Image, Agent and Arch columns hidden below 950 px.
- Behaviour and its doc change in the same commit. All goes to one branch; no pull request before part 3 is done.

## Review Focus
- **Usage from before a link was lost** shows as current when the host is back: the hub drops the old stats at each connect. Pinned in Task 2.
- **The end of a task was missed** (socket lost at that moment): it doesn't say "Running" for good. `GET /tasks` takes the state from the live job, and an ended task never goes back to running. Pinned in Tasks 1 and 5.
- **Two servers used from one phone**: the pins of one don't show, and aren't dropped, on the other. Pinned in Task 4.
- **Long names** (63 characters) in the sidebar, the Tasks bar and page headers cut off instead of overflowing. Pinned in Tasks 4 and 5.
- **A phone on its side** (at least 840 px wide): the sidebar still scrolls with 360 px of height. Pinned in Task 4.

## Files
| File | Holds |
|---|---|
| `backend/crates/server/migrations/0006_jobs.sql` | `jobs`; `by_key` on runs and rollouts |
| `server/src/jobs.rs` | jobs, `NewJob`; calls the history |
| `server/src/tasks.rs` | the history: writes, limit, interrupted, `GET /tasks` |
| `server/tests/tasks.rs` | their tests |
| `frontend/lib/core/status_label.dart` | `StatusTone`, `StatusMark`, `StatusLabel` |
| `frontend/lib/core/usage_bar.dart` | `UsageBar`, `UsageRow`, `isHigh` |
| `frontend/lib/core/section.dart`, `tag.dart` | `Section`, `Fact`; `Tag` |
| `frontend/lib/core/device_store.dart` (`_io`, `_web`) | small values kept on the device |
| `frontend/lib/features/hosts/data/host_usage.dart` | memory and disk from `host_info` |
| `frontend/lib/features/instances/providers/pins_provider.dart` | pinned instances |
| `frontend/lib/features/tasks/{data,providers,widgets}/` | tasks |
| `frontend/lib/features/shell_layout/widgets/sidebar.dart`, `shell_layout.dart` | the frame |

---

### Task 1: The hub keeps its jobs

**Files:** Create `0006_jobs.sql`, `src/tasks.rs`, `tests/tasks.rs`. Modify `jobs.rs`, `app.rs`, `main.rs`, `lib.rs`, `openapi.rs`, `events.rs`, `instances/target.rs`, `instances/api.rs`, `oci/{update,rollback}.rs`, `updates/{mod,store,manager,api}.rs`, `tests/keys_table.rs`.

**Interfaces (produces):**
```rust
pub struct NewJob { pub kind: String, pub action: Option<String>, pub host_id: String,
    pub target: Option<String>, pub key: Option<i64> }
impl NewJob { pub fn new(kind: &str, host_id: &str) -> Self; pub fn target(self, name: &str) -> Self;
    pub fn action(self, action: &str) -> Self; pub fn by(self, caller: &Caller) -> Self }
impl Jobs { pub fn new(clock, changes, db: SqlitePool) -> Self; pub fn spawn(self: &Arc<Self>, job: NewJob, fut) -> JobId }
// tasks.rs
pub const KEEP: i64 = 10_000;
pub async fn started(db, job: &Job) -> sqlx::Result<()>;      // and drops what is over KEEP
pub async fn ended(db, job: &Job) -> sqlx::Result<()>;
pub async fn interrupt_running(db) -> sqlx::Result<u64>;      // once, before the hub listens
```
- `Job` in JSON gains, each only when set: `action`, `target`, `started_at`, `finished_at`, `by_key: true`. `Jobs::started_by` goes: the key is known from the start.
- `GET /api/v1/tasks?before=&limit=` (`listTasks`, tag `jobs`) → `{tasks: [Task], next?}`. `Task {id, kind, action?, host_id, host_name, target?, state, message?, started_at, finished_at?}`, `state` one of `running|success|failure|interrupted`. A run has the kind `host.update` or `host.rollback`, and its scope as `action`. Order `started_at DESC, id DESC`; the cursor is `<started_at>-<id>`.
- `UpdateRunSummary`, `UpdateRunDetail` and `RolloutSummary` gain `by_key: bool`, in JSON only when true. A rollout's runs take it from the rollout, also after a hub restart.

- [x] **Step 0:** Baseline: backend gate passes before any change.
- [x] **Step 1: Failing tests in `tests/tasks.rs`**
  - `a_job_is_kept_with_its_end`: running at once, then `success` with `finished_at`; one that fails has its `message`.
  - `jobs_and_runs_are_one_list_newest_first`: pages of 2 over 3 jobs and 2 runs, with equal times among them, give each once and in order; the last has no `next`.
  - `limits`: no `limit` gives 50, `limit=201`, `0` and a bad `before` are `400 bad_request`.
  - `only_the_newest_are_kept`: with 10,001 rows, one more start leaves 10,000 and the oldest gone.
  - `a_restart_interrupts_running_jobs`: `interrupted`, a message, no `finished_at`; an ended job is left alone.
  - `what_a_key_starts_is_no_task`: neither its job nor its run is listed; `job.updated` and `update.run` say `by_key: true`; a person's say nothing.
  - `keys_cant_read_tasks`: `403 key_forbidden`.
  - `history_outlives_its_host`: the job of a deleted host is still there with the host's name.
  - `a_broken_database_doesnt_stop_a_job`: with `jobs` dropped, a job runs to `success` and both ends reach the event stream.
  - `a_stale_row_shows_the_live_state`: a row still `running` whose job ended is listed as ended.
- [x] **Step 2:** They fail to compile.
- [x] **Step 3:** Migration, `NewJob`, `tasks.rs`. A job's own task writes its start next to running it, waits for that write, then writes its end: starting never waits, and the two stay in order. The end's event goes out before the write. `list` overlays the live jobs on the first page.
- [x] **Step 4:** `by_key` through `start_update`, `start_rollback`, `start_rollout`.
- [x] **Step 5:** Regenerate the spec and client. Update `spec-backend.md`, `spec-api-keys.md`, `spec-updates.md`, `guide-agent-api.md` where they list jobs, events or fields.
- [x] **Step 6:** Both gates pass. Commit `feat(hub): keep the history of tasks`.

### Task 2: Host usage in the list

**Files:** Modify `hosts/api.rs`, `agents/registry.rs`. Test: `tests/registry.rs`.
**Produces:** `HostSummary.host_info` (optional in the schema, `null` without stats); `HostDetail` keeps it, now from there.

- [x] **Step 1: Failing tests:** `the_list_has_the_latest_stats`; `stats_of_an_old_link_are_dropped`: after a reconnect `host_info` is null until the first push.
- [x] **Step 2:** Implement, regenerate, both gates pass. Commit `feat(hub): host usage in the host list`.

### Task 3: Shared pieces

**Files:** Create the `core/` files above. Modify `core/theme.dart`, `app.dart`, `core/confirm*.dart`, `overview_tab.dart` (its `Fact` and `_Section` move). Test: `test/core/pieces_test.dart`.

**Interfaces (produces):**
```dart
enum StatusTone { running, stopped, frozen, offline, error }
class StatusMark extends StatelessWidget { const StatusMark(StatusTone tone, {String? label}); }
class StatusLabel extends StatelessWidget { const StatusLabel({required tone, required String text, String? detail, bool busy = false}); }
bool isHigh(double part);                    // from 0.85
class UsageBar extends StatelessWidget { const UsageBar(double part, {required String label, double height = Sizes.bar}); }
class UsageRow extends StatelessWidget { const UsageRow({required String label, required String value, double? part}); }
class Tag extends StatelessWidget { const Tag(String text, {TagTone tone = TagTone.plain}); } // plain, accent, error
class Section extends StatelessWidget { const Section({String? title, Widget? action, required List<Widget> children, bool rows = false}); }
ThemeData buildTheme(Brightness brightness, {bool dense = false, bool sheets = false});
```
- [x] **Step 1: Failing tests:** each tone paints a shape of its own; `isHigh(.849)` is false, `isHigh(.85)` true and the bar then has the `offline` colour; at 400 px a dialog is at the bottom with the full width, at 840 px centred.
- [x] **Step 2:** Implement. Sheets are the dialog theme's `alignment`, `insetPadding`, `constraints` and `shape` below 840 px, so that each dialog, its focus and its closing rules stay as they are.
- [x] **Step 3:** App gate. Commit `feat(app): shared pieces of the redesign`.

### Task 4: Sidebar and pins

**Files:** Create `sidebar.dart`, `pins_provider.dart`, `host_usage.dart`, `device_store*.dart`. Modify `shell_layout.dart`, `host_view.dart` (`withStatus` keeps `hostInfo`), `hosts_provider.dart` (`host.stats`). Test: `test/features/shell_layout/{layout,sidebar}_test.dart`, `test/support/harness.dart` (`MemoryDeviceStore`).

**Interfaces (produces):**
```dart
typedef HostUsage = ({double memory, double disk, int memUsed, int memTotal, int diskUsed, int diskTotal});
extension HostUsageOf on HostSummary { HostUsage? get usage; }   // null unless online and known
abstract interface class DeviceStore { Future<String?> read(String key); Future<void> write(String key, String value); }
final deviceStoreProvider; final deviceFlagProvider;              // family by key: folded or open
final pinsProvider = NotifierProvider<PinsController, List<InstanceRef>>; // has(ref), toggle(ref)
```
- [x] **Step 1: Failing tests:** counts `1/2`; 1, 4 and 5 hosts (5: one line each, with the highest value); offline host with its last contact and no bar; 88% in the `offline` colour; `host.stats` moves the bar; pin, reload, unpin; a pin stays while its host is offline or its update runs, and goes when a fresh list of an online host lacks it; pins of another server; terminal button off when stopped; "Reconnecting…"; no overflow at 840×360 with 63 character names.
- [x] **Step 2:** Implement. Replaces the rail at every wide width. App gate. Commit `feat(app): sidebar with hosts and pinned instances`.

### Task 5: Tasks bar

**Files:** Create `tasks/data/task_view.dart`, `tasks/providers/tasks_provider.dart`, `tasks/widgets/tasks_bar.dart`. Modify `shell_layout.dart`. Test: `test/features/tasks/tasks_test.dart`.

**Interfaces (produces):** `tasksProvider` with `{List<Task> tasks, bool more, bool loadingMore}` and `older()`; `TasksBar(wide: bool)`; `taskTitle(Task)`, `taskPath(Task, instances)`.
- [x] **Step 1: Failing tests:** list from the hub; a job's start and end live, without a second row; a run live; `by_key` left out; after `resync` the first page is read again and the older ones stay; an ended task isn't set back to running by a late read; "Show older" appends without doubles; a hub without `/tasks` (404) hides the bar; tap on an update opens `?tab=updates`, on a start the instance, on a deleted one nothing; folded is remembered; phone shows one line; full-screen terminal shows none.
- [x] **Step 2:** Implement. App gate. Commit `feat(app): Tasks bar with history`.

### Task 6: Instances and Instance

**Files:** Modify `features/instances/widgets/**`, `page_header.dart`, `route_tabs.dart`. Tests: those of `features/instances`.
**Consumes:** Tasks 3 and 4.
- [x] **Step 1: Failing tests:** a header sorts, twice turns it round; three IPv4 give two and `+1` with the rest as a tooltip; no Image column at 949 px, there at 950; phone rows have no start or stop; snapshot name typed on the page, a bad one refused there, the field empty after success and kept after a failure; Network lists each address with its interface and copies it; `docker0`, `br-*`, `veth*` folded; Pin in the menu when wide only.
- [x] **Step 2:** Implement: header with name, status and main actions, the rest in a menu; Overview in two columns. App gate. Commit `feat(app): instance screens in the new look`.

### Task 7: Hosts and Host

**Files:** Modify `features/hosts/widgets/**`. Tests: `features/hosts`.
- [x] **Step 1: Failing tests:** Memory and Disk bars, "—" when offline; number of instances; "last seen" under Offline; no Agent or Arch at 949 px; phone card with bars; Overview with Usage only when online.
- [x] **Step 2:** Implement. App gate. Commit `feat(app): host screens in the new look`.

### Task 8: Create, Updates, Settings, Snippets, sign-in

**Files:** Modify `features/{create,cloud_init,updates,auth}/widgets/**`, `_Splash` in `router.dart`.
- [x] **Step 1: Failing tests:** Create's bar stays at the bottom while the page scrolls; 720 px, 1080 px with cloud-init; an update's inputs fold out; Settings 720 px wide.
- [x] **Step 2:** Implement. App gate. Commit per feature.

### Task 9: Files, VM screen, API keys

**Files:** Modify `features/{files,screen,keys,terminal}/widgets/**`.
- [x] **Step 1: Failing tests:** "Expired" is a red `Tag`; the token is in `monoFont`.
- [x] **Step 2:** Tokens only, no layout change. App gate. Commit per feature.

### Task 10: Close

- [x] **Step 1:** `raw_values_test.dart` at 0, but for lines that say why.
- [x] **Step 2:** `test/screens_test.dart`: each page at 400, 840, 950 and 1600 px, light and dark, with a mouse and with a finger, without overflow.
- [x] **Step 3:** Web build in the pre-installed browser against a hub with sample data; screenshots of each screen, wide and phone, for Harumi.
- [x] **Step 4:** `spec-frontend.md`, `spec-redesign.md` (`active`), `README.md`. Both gates. Commit and push.

## Part 2: host CPU and main IPv4
Spec: [spec-redesign-data](../specs/spec-redesign-data.md), approved by Harumi on 2026-12-25. Same constraints as above.

### Task 11: Agent and hub

**Files:** Modify `agent/src/{info,link}.rs`, `server/src/instances/{model,detail}.rs`, `server/src/openapi.rs`. Create `server/src/instances/network.rs`.
- Produces: `info::cpu_times(&Path) -> Option<CpuTimes>`, `CpuTimes::used_since(&self, &CpuTimes) -> Option<f64>`; `cpu_used` in `stats` only; `Role {main, nic, vpn, internal, other}`; `InstanceSummary.networks: [{nic, address, role}]`; `Address.role`.
- `networks` and `role` are optional in the schema: a new APK can meet an old hub.
- [x] **Step 1: Tests:** those of the spec for agent and hub.
- [x] **Step 2:** Implement, `openapi.json`, `spec-agent.md`, `spec-backend.md`. Backend gate. Commit.

### Task 12: App

**Files:** The Dart client; `hosts/data/host_usage.dart`, `sidebar.dart`, `hosts_page.dart`, `host_page.dart`; `instances/data/instance_view.dart`, `instance_{table,row}.dart`, `network_card.dart`; `sample_hub.dart`.
- Produces: `HostSummary.usage` (CPU, Memory, Disk; those that are known), `InstanceSummary.reachable` (main one first, without internal ones), `InstanceSummary.addressFor(query)`.
- [x] **Step 1: Tests:** those of the spec for the app.
- [x] **Step 2:** Implement, `spec-frontend.md`, this spec `active`. App gate, screenshots. Commit.

## Part 3: metrics and Dashboard
Spec: [spec-redesign-metrics](../specs/spec-redesign-metrics.md), approved by Harumi on 2026-12-25. Same constraints as above.

### Task 13: Network counters, history in the hub

**Files:** Modify `agent/src/{info,link}.rs`, `server/src/{app,main,lib,openapi}.rs`, `server/tests/keys_table.rs`. Create `server/migrations/0007_metrics.sql`, `server/src/metrics/{mod,history,api}.rs`, `server/tests/metrics.rs`.
- Produces: `net_rx`, `net_tx` in `stats` only; `AppState.metrics: Arc<Metrics>`; `metrics::spawn(state)`; `Metrics::flush(&db)`; `GET /metrics/hosts` (`hostMetrics`).
- The 5-minute rows are made again from the 15-second ones at each write, so no part is counted twice or lost.
- [x] **Step 1: Tests:** hardware interfaces only; each range, averages, highest values, gaps; a counter that starts again; two pushes at once; written on stop; what is old is deleted; a removed host doesn't block the others.
- [x] **Step 2:** Implement. Backend gate. Commit.

### Task 14: Instances

**Files:** Create `server/src/metrics/instances.rs`. Modify `instances/{cache,network}.rs`.
- Produces: `GET /metrics/instances` (`instanceMetrics`), fed by the refresh of the instance list.
- [x] **Step 1: Tests:** share of what it may use; quick reads; a restart; stopped, offline.
- [x] **Step 2:** Implement. Commit with Task 13.

### Task 15: Settings and export

**Files:** Create `server/src/metrics/{settings,export}.rs`. Modify `auth/{mod,session}.rs`.
- Produces: `GET`, `PATCH /settings/metrics` (`metricsSettings`, `updateMetricsSettings`), `POST /settings/metrics/token` (`newMetricsToken`), `GET /metrics` (not in `openapi.json`: the app doesn't call it).
- [x] **Step 1: Tests:** off, wrong token, new token, offline host, escaped names; the token opens nothing else and nothing else opens `/metrics`; fresh code; a shorter time deletes.
- [x] **Step 2:** Implement, `spec-agent.md`, `spec-backend.md`, `openapi.json`. Backend gate. Commit.

### Task 16: Dashboard

**Files:** The Dart client; create `features/dashboard/**`; modify the sidebar, bottom bar, router, `sample_hub.dart`, `screens_test.dart`.
- [x] **Step 1: Tests:** those of the spec for the app.
- [x] **Step 2:** Implement. App gate. Commit.

### Task 17: Settings → Metrics, close

- [x] **Step 1: Tests:** time to keep asks before it deletes; export with and without a token; scrape config.
- [x] **Step 2:** Implement, `guide-prometheus.md`, `spec-frontend.md`, `README.md`. Both gates, screenshots. Commit.
