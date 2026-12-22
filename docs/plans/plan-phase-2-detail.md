---
id: plan-phase-2-detail
type: plan
status: done
tags: [plan, phase-2, backend, agent, frontend, incus-api, events]
updated: 2026-12-22
summary: Build plan for phase 2: instance detail page, live state, snapshots, force stop, delete, console log and config tabs.
---

# Phase 2 (live + detail) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Open any instance on web or phone, watch its state live, read its log and config, manage its snapshots, force-stop it and delete it.

**Architecture:** The hub gets typed endpoints that call Incus live through the agent (no new cache); every write is a job, as in phase 1.
A new `instance.changed` event, made from Incus lifecycle events, tells an open page to read itself again. CPU, memory and disk have no
events, so the Overview tab polls the detail every 5 s while it is visible. The app follows every job through one controller.

**Tech Stack:** As in phase 1. No new Dart packages. Rust: turn on the `parsing` feature of `time`, nothing else new.

**Spec:** [spec-v1-overview](../specs/spec-v1-overview.md) (scope 3, 4, 7), [spec-backend](../specs/spec-backend.md),
[spec-agent](../specs/spec-agent.md), [spec-frontend](../specs/spec-frontend.md). Read the matching section before each task.

**Not in this phase:** Terminal tab and the `/hosts/:h` page (phase 4, with the shells), image digest and Update button (phase 3),
stateful snapshots, snapshot schedules, editing config.

## Global Constraints
- Public repo: no real IPs, domains, host logins or secrets in tracked files, fixtures and commit messages included. Use documentation IP ranges.
- API prefix `/api/v1`. Errors: `{"error":{"code","message"}}`. Writes: `AuthUser` + normal CSRF rules, `202 {job_id}`. None of these need a fresh TOTP.
- Checks run in this order, as in `instanceAction`: body, names (`400 bad_request`), unknown host (`404 not_found`), host not online (`409 host_offline`, at once).
- Incus project is always `default`. Times in the API are unix seconds.
- `PROTOCOL_VERSION` stays `1`: a new hub must work with a phase 1 agent.
- Never edit `docs/INDEX.md`, `docs/reference/openapi.json` or `frontend/lib/api/` by hand. After a route or type change, in `backend/`:
  `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then in `frontend/`: `dart run swagger_parser`. Commit both with the change.
- Flutter imports `package:material_ui/material_ui.dart`, not `flutter/material.dart`. Wide layout is ≥ 840 px (`isWide`).
- Run everything inside `nix develop`. Backend gate: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`.
  App gate: `flutter analyze && flutter test`.
- Every behaviour change updates its spec and the spec's `updated:` date in the same commit. Run `docs/index.sh` after doc changes.

## Review Focus
- The host goes offline while the page is open: keep showing the last data, say it's out of date, disable the buttons, and recover alone. Test in Task 6.
- An ephemeral instance disappears when it stops, so "force stop, then delete" must not end in a false error. Test in Task 5.
- Snapshots made outside incus-ui may have spaces or `:` in their names: they must list, restore and delete. Test in Task 3.
- A console log can start in the middle of a character, or be one line of valid JSON: both must still show as text. Test in Task 4.
- Someone deletes the instance elsewhere while its page is open: say it's gone and link back, no endless spinner or error loop. Test in Task 6.

---

## Backend

### Task 1: Instance detail endpoint

**Files:**
- Create: `backend/crates/server/src/instances/{target.rs,detail.rs}`, `backend/crates/server/tests/common/incus.rs`, `backend/crates/server/tests/instance_detail.rs`
- Modify: `backend/crates/server/src/{error.rs,incus.rs,openapi.rs}`, `backend/crates/server/src/instances/{mod.rs,api.rs,model.rs}`, `backend/crates/server/tests/instances.rs`

**Interfaces:**
- Consumes: `incus::get`, `model::summaries`, `Registry::host`, `AppState { db, registry, jobs, clock, .. }`.
- Produces:
  - `ApiError.message` and `ErrorBody.message` become `Cow<'static, str>`, so Incus's own text can reach the app.
  - `IncusError` gains `pub http: Option<u16>` (Incus's HTTP status; `None` for link and agent errors).
  - `impl From<IncusError> for ApiError`: `http == 404` → `404 not_found` "no such instance or snapshot"; `host_offline` → `HOST_OFFLINE`;
    `timeout` → `504 timeout`; `busy` → `503 busy`; anything else → `502 incus_error` with the message as is.
  - `target.rs`: `valid_instance_name(&str) -> bool` (moved from `api.rs`), `async fn check(state: &AppState, host: &str, name: &str) -> Result<(), ApiError>`
    (name, known host, online), and
    `fn spawn_request(state: &AppState, kind: &str, host: &str, method: &'static str, path: String, body: Option<Value>) -> (StatusCode, Json<ActionResponse>)`
    (send, then `incus::wait` when the reply is async). `instanceAction` uses both; its behaviour doesn't change.
  - `GET /api/v1/hosts/{host}/instances/{name}` (`getInstance`) → `InstanceDetail` with `Cache-Control: no-store`, from `GET /1.0/instances/{name}?recursion=1`.
  - Types (all `ToSchema`):
    ```rust
    struct InstanceDetail {
        summary: InstanceSummary,       // same mapping as the list, stale: false
        description: String, architecture: String, ephemeral: bool, profiles: Vec<String>,
        created_at: Option<i64>, last_used_at: Option<i64>,   // null for Incus's year 0001
        addresses: Vec<Address>,        // { nic, family: "inet"|"inet6", address }: global scope, not `lo`
        disks: Vec<DiskUsage>,          // { name, used: u64, total: Option<u64> }; also when stopped
        running: Option<RunState>,      // null unless status is Running
        config: Vec<ConfigEntry>,       // { key, value }: expanded_config by key, without `volatile.*`
        devices: Vec<Device>,           // { name, props: Vec<ConfigEntry> }: expanded_devices
    }
    struct RunState {
        started_at: Option<i64>, processes: Option<u64>,      // null when Incus says -1
        cpu_ns: u64, cpu_allocated: Option<u64>,              // cpu.usage, cpu.allocated_time (ns of CPU per second)
        memory_used: u64, memory_total: Option<u64>,
        sampled_at_ms: i64,                                   // hub clock, taken when the reply arrives
    }
    ```
    A `0` in `total`, `memory_total` or `cpu_allocated` means unknown: `null`.
  - `tests/common/incus.rs`: `Call`, `Fake`, `Env`, `env`, `sync`, `fixture`, `incus`, `operation` moved out of `tests/instances.rs` and made `pub`.

- [ ] **Step 1: Check the Incus replies this phase relies on.** On a host (login in `local/README.md`), read-only, with any instance `X` that has a snapshot:
  `incus query '/1.0/instances/X?recursion=1'` has `state` and `expanded_config`; `incus query '/1.0/instances/X/snapshots?recursion=1'` is a list with
  `name`, `created_at`, `expires_at`, `stateful` and maybe `size`; `incus query --raw /1.0/instances/X/console` is plain text;
  `incus monitor --type=lifecycle` during that last call shows `instance-console-retrieved` with a `source` path.
  Write what differs into spec-backend, and adjust Tasks 1–4 before coding.
- [ ] **Step 2: Move the test helpers** to `tests/common/incus.rs`. `cargo test -p server --test instances` → PASS.
- [ ] **Step 3: Write failing tests** (records come from the existing fixture; `App-CT` is running, `Win-VM` is stopped):
  - `detail_maps_a_running_container`: `running.cpu_ns == 59109650000`, `memory_used == 259923968`, `memory_total == 384000000`,
    `disks == [{name: "root", used: 183377920, total: 3221225472}]`, `addresses` has `192.0.2.10` and no `fe80::` or `127.0.0.1`;
  - `detail_of_a_stopped_vm`: `running` is null, `disks[0].used == 26401972224`;
  - `detail_hides_volatile_config`: no key starts with `volatile.`, `limits.memory` is there;
  - `detail_is_no_store`;
  - `detail_unknown_instance_is_404` (fake: HTTP 404 `{"type":"error","error":"Instance not found"}`), `detail_unknown_host_is_404`;
  - `detail_on_offline_host_is_409_now`: the fake sees no new call;
  - `detail_incus_error_keeps_its_text`: HTTP 500 `"disk on fire"` → `502`, code `incus_error`, that message.
- [ ] **Step 4:** `cargo test -p server --test instance_detail` → FAIL (404 `no such endpoint`).
- [ ] **Step 5: Implement**, add the route to `openapi.rs`, regenerate `openapi.json` and the Dart client.
- [ ] **Step 6:** Backend gate PASS. Update spec-backend (endpoint, error codes). Commit `feat(server): instance detail`.

### Task 2: `instance.changed` event

**Files:**
- Modify: `backend/crates/server/src/events.rs`, `backend/crates/server/tests/events.rs`

**Interfaces:**
- Consumes: `HubEvent::IncusEvent { host_id, data }`.
- Produces: `AppEvent::InstanceChanged { host_id: String, name: String }`, sent as `{"type":"instance.changed",...}`, schema title `InstanceChanged`.
  Made in `from_hub` by `fn changed_instance(data: &Value) -> Option<String>`: `type` is `lifecycle`, `project` is absent or `default`,
  `metadata.source` without its query starts with `/1.0/instances/`; the name is the next path segment.
  Actions ending in `-retrieved` give `None`: reading a console log raises one, and it changes nothing.
  Phase 1 apps skip event types they don't know, so old clients are safe.

- [ ] **Step 1: Write failing tests:**
  - `snapshot_event_names_its_instance`: source `/1.0/instances/web/snapshots/snap0` → `web`;
  - `instance_event_ignores_query`: `/1.0/instances/web?project=default` → `web`;
  - `other_events_change_no_instance`: `None` for source `/1.0/networks/br0`, `project: "other"`, action `instance-console-retrieved`, type `operation`, and no source;
  - `instance_changed_is_pushed`: over the real socket, a lifecycle event from the agent arrives with the right `host_id` and `name`.
- [ ] **Step 2:** `cargo test -p server events` → FAIL. **Step 3:** Implement; regenerate `openapi.json` and the Dart client. **Step 4:** Backend gate PASS.
- [ ] **Step 5:** Add the event to spec-backend's table. Commit `feat(server): tell the app which instance changed`.

### Task 3: Snapshots and delete

**Files:**
- Create: `backend/crates/server/src/instances/snapshots.rs`, `backend/crates/server/tests/snapshots.rs`
- Modify: `backend/crates/server/src/{error.rs,openapi.rs}`, `backend/crates/server/src/instances/{mod.rs,api.rs}`

**Interfaces:**
- Consumes: `target::{check, spawn_request}`, `From<IncusError> for ApiError`, `tests/common/incus.rs` (Task 1).
- Produces (paths under `/api/v1/hosts/{host}/instances/{name}`):
  | Route | operation_id | Incus call | Job kind |
  |---|---|---|---|
  | `DELETE` (the instance) | `deleteInstance` | `DELETE /1.0/instances/{name}` | `instance.delete` |
  | `GET /snapshots` | `listSnapshots` | `GET .../snapshots?recursion=1` | none |
  | `POST /snapshots` `{name?}` | `createSnapshot` | `POST .../snapshots` `{name, stateful: false}` | `snapshot.create` |
  | `POST /snapshots/{snap}/restore` | `restoreSnapshot` | `PUT /1.0/instances/{name}` `{restore: snap}` | `snapshot.restore` |
  | `DELETE /snapshots/{snap}` | `deleteSnapshot` | `DELETE .../snapshots/{snap}` | `snapshot.delete` |
  - `Snapshot { name: String, created_at: Option<i64>, expires_at: Option<i64>, stateful: bool, size: Option<u64> }`, newest first.
    `name` is the part after the last `/`. A missing or negative `size` is null.
  - New names: 1–63 of letters, digits, `-`, `_`, `.`, not `.` or `..`. No name → send `""`, and Incus picks one (`snap0`, ...).
  - Existing names (restore, delete): 1–255 characters, no `/` or control characters, not `.` or `..`; percent-encoded in the path
    (`percent-encoding`, `NON_ALPHANUMERIC`), sent as is in the `restore` body.
  - Deleting a running instance isn't special here: Incus refuses it and the job fails with Incus's text.

- [ ] **Step 1: Write failing tests:**
  - `snapshots_are_listed_newest_first` (one `created_at` in `Z`, one in `+07:00`, so sorting the strings would be wrong), `no_snapshots_is_an_empty_list` (metadata `null`);
  - `create_sends_name_and_stateful_false`, `create_without_a_name_lets_incus_choose`;
  - `restore_puts_the_snapshot_name`, `delete_snapshot_and_delete_instance_send_delete`: each checks the exact method, path, body and job `kind`, and that the job succeeds after its wait;
  - `odd_existing_names_work`: `before upgrade 12:30` is sent as `before%20upgrade%2012%3A30` for delete and unencoded in the restore body;
  - `bad_snapshot_names_are_400`: `""`, `.`, `..`, `a/b`, 64 characters and `a b` on create; `..` and `a%2Fb` on restore and delete. Nothing reaches Incus;
  - `deleting_a_running_instance_fails_with_incus_text`;
  - `writes_on_an_offline_host_are_409_now` and `cookie_writes_need_the_csrf_header`, each looping over all four writes.
- [ ] **Step 2:** `cargo test -p server --test snapshots` → FAIL. **Step 3:** Implement; regenerate `openapi.json` and the Dart client. **Step 4:** Backend gate PASS.
- [ ] **Step 5:** Update spec-backend (names, job kinds). Commit `feat(server): snapshots and instance delete`.

### Task 4: Console log

**Files:**
- Create: `backend/crates/server/src/instances/log.rs`
- Modify: `backend/crates/agent/src/incus.rs`, `backend/crates/agent/tests/{incus_forward.rs,common/mod.rs}`, `backend/crates/server/src/{incus.rs,openapi.rs}`,
  `backend/crates/server/src/instances/mod.rs`, `backend/crates/server/tests/instance_detail.rs`

**Interfaces:**
- Produces:
  - Agent: `incus.request` takes an optional `text: bool` (default `false`). With `true` and an HTTP status under 400, `body` is always a string:
    never parsed as JSON, invalid UTF-8 replaced (`String::from_utf8_lossy`). Status 400 and up is decoded as before.
    A phase 1 agent ignores the unknown field, so the hub must also accept what it sends.
  - Hub: `incus::get_text(reg, host, path) -> Result<String, IncusError>`. String body → as is. Any other JSON body (an old agent parsed the log) → its compact JSON,
    `null` → `""`. Status 400 and up → the usual `incus_error`.
  - `GET /api/v1/hosts/{host}/instances/{name}/log` (`getInstanceLog`) → `InstanceLog { text: String, truncated: bool }`, `Cache-Control: no-store`,
    from `GET /1.0/instances/{name}/console`. Only the last 256 KiB, cut at a character boundary; `truncated` says so.

- [ ] **Step 1: Write failing agent tests:** `text_request_keeps_json_as_text` (body `{"a":1}` comes back as that string),
  `text_request_replaces_bad_utf8` (`/1.0/binary` → a string that starts with U+FFFD), `text_request_still_parses_errors`.
  `oversized_or_binary_bodies_are_refused` must still pass unchanged.
- [ ] **Step 2: Write failing hub tests:** `log_is_returned_as_text`, `log_keeps_the_last_256_kib` (300 KiB of `é`: `truncated`, valid text, at most 262144 bytes),
  `log_from_an_old_agent_that_parsed_it` (body `{"a":1}` → text `{"a":1}`), `log_unknown_instance_is_404`.
- [ ] **Step 3:** `cargo test` → the new tests FAIL. **Step 4:** Implement; regenerate `openapi.json` and the Dart client. **Step 5:** Backend gate PASS.
- [ ] **Step 6:** Update spec-agent (`text`) and spec-backend. Commit `feat(server): console log of an instance`.

## App

### Task 5: One controller for every instance job

**Files:**
- Create: `frontend/lib/core/jobs.dart`, `frontend/lib/features/instances/data/instance_op.dart`
- Modify: `frontend/lib/features/instances/providers/instance_actions.dart`, `frontend/lib/features/instances/widgets/instance_action_buttons.dart`
- Test: `frontend/test/features/instances/instance_actions_test.dart`, `frontend/test/features/instances/instance_ops_test.dart`

**Interfaces:**
- Consumes: the generated client from Tasks 1–4.
- Produces:
  - `core/jobs.dart`: `jobsProvider` (a `Notifier<void>`) with `Future<void> follow(String jobId)`. It takes over `_waiting`, `_ended`, `_recheck`
    and session-epoch handling from `InstanceActionsController`, plus the `ActionFailed` and `ActionOutcomeUnknown` classes.
  - `enum InstanceOp { start, stop, forceStop, restart, delete, createSnapshot, restoreSnapshot, deleteSnapshot }` with `String get label`
    (`Start`, `Stop`, `Force stop`, `Restart`, `Delete`, `Create snapshot`, `Restore snapshot`, `Delete snapshot`).
  - `typedef InstanceRef = ({String hostId, String name})`, and `InstanceView.ref` on `InstanceSummary`.
  - `instanceActionsProvider` state becomes `Map<String, InstanceOp>`, still by `InstanceView.key`. One operation at a time per instance.
    Methods return `Future<bool>`: `true` when done, `false` when the instance was already busy; they throw as before:
    `run(InstanceRef, InstanceOp)` for start, stop, forceStop (`stop` with `force: true`) and restart;
    `delete(InstanceRef, {required bool running, required bool ephemeral})`; `createSnapshot(InstanceRef, {String? name})`;
    `restoreSnapshot(InstanceRef, String snapshot)`; `deleteSnapshot(InstanceRef, String snapshot)`.
  - `delete` with `running` first force-stops and waits, then deletes, under one busy entry. With `running && ephemeral` it only force-stops: Incus then removes the instance itself.
  - `Future<bool> runOp(BuildContext, InstanceOp op, String name, Future<bool> Function() body)` in `instance_action_buttons.dart`: runs `body`, shows
    `<label> <name>: <why>` in a SnackBar on an error, and returns whether it was done.

- [ ] **Step 1: Write failing tests** in `instance_ops_test.dart` (a `ProviderContainer` with `FakeHub` and `FakeEvents`):
  - `force_stop_sends_force_true`;
  - `delete_running_force_stops_first`: no `DELETE` is sent before the stop job's `success`;
  - `delete_stops_there_if_the_force_stop_fails`: `ActionFailed`, no `DELETE`;
  - `delete_running_ephemeral_only_stops`: no `DELETE`, returns `true`;
  - `second_operation_on_a_busy_instance_is_refused`: returns `false`, one request sent.
- [ ] **Step 2:** `flutter test test/features/instances/instance_ops_test.dart` → FAIL.
- [ ] **Step 3: Implement.** The existing `instance_actions_test.dart` must pass without changes to its expectations. **Step 4:** App gate PASS.
- [ ] **Step 5:** Commit `refactor(app): follow every instance job in one place`.

### Task 6: Detail page, Overview tab and live state

**Files:**
- Create: `frontend/lib/features/instances/providers/instance_detail_provider.dart`, `frontend/lib/features/instances/data/usage.dart`,
  `frontend/lib/features/instances/widgets/detail/{instance_detail_page.dart,overview_tab.dart,delete_dialog.dart}`
- Modify: `frontend/lib/router.dart`, `frontend/lib/core/format.dart`, `frontend/lib/features/shell_layout/widgets/shell_layout.dart`,
  `frontend/lib/features/instances/widgets/{instance_table.dart,instance_card.dart}`, `frontend/test/support/harness.dart`
- Test: `frontend/test/features/instances/{instance_detail_test.dart,usage_test.dart}`

**Interfaces:**
- Consumes: Task 5's controller, `getInstance`, `AppEventInstanceChanged`, `availabilityOf`, `hostsByIdProvider`, `instancesProvider`.
- Produces:
  - Route `/hosts/:h/instances/:n?tab=overview|snapshots|log|config` (default and unknown → `overview`), and `String instancePath(InstanceRef, {String? tab})`
    in `router.dart` (host id percent-encoded). The sidebar highlights **Instances** there, not Hosts. The name in the table and the whole card open it (key `open:<key>`).
  - `instanceDetailProvider(InstanceRef)`: `AsyncNotifierProvider.autoDispose.family` of `DetailState { InstanceDetail? detail; double? cpuPercent; Object? error; bool gone; }`.
    `Future<void> refresh()` allows one request at a time; calls during one collapse into a single further run.
    It refreshes on `instance.changed` and `instance.updated` for its instance, on its host's `host.status` going online, and on `resync`.
    A failed refresh keeps the last `detail` and sets `error`. `not_found` or `instance.removed` for it sets `gone`.
  - `double? cpuPercent(RunState before, RunState after)`: `100 * Δcpu_ns / (Δseconds * (cpu_allocated ?? 1e9))`, clamped to 0–100;
    `null` when time or CPU went backwards (restart, clock step) or no time passed.
  - `String formatBytes(int)` in `format.dart`: binary units, one decimal from KiB up (`512 B`, `1.5 GiB`).
  - `InstanceDetailPage` has a `TabBar` (scrollable below 840 px). Tasks 7 and 8 add their tabs; until then only Overview shows.
- Page rules:
  - Header: back to `/instances`, name, `InstanceStatus`, host, type. The buttons are start, or stop, restart and force stop when running, and delete. They come from `InstanceActionButtons`
    with a new `bool full` (default `false`, so the list keeps its buttons). Force stop asks first: "Force stop <name>? It's like pulling the plug: unsaved data can be lost."
  - The header reads `instancesProvider`, so an offline host's instance still shows its name, status and "last seen", with buttons disabled. The body then shows the last detail
    with "Out of date", or "Details need the host online." if there is none.
  - Overview: CPU, memory and each disk as a bar with its numbers (just the used amount when the total is unknown; no graphs), processes, uptime (CPU to uptime only when running), addresses, image, architecture, profiles, created, and "Ephemeral: deleted when it stops" when it is.
  - While Overview is on screen, the app is in the foreground and the instance is `Running`, call `refresh()` every 5 s. The timer lives in the tab's `State`, so leaving the tab stops it.
  - Delete dialog: "This deletes <name> and its snapshots. It can't be undone.", plus "It's running and will be force-stopped first." when it is. The Delete button works only
    once the instance's name is typed. After success go to `/instances`.
  - Gone: "This instance no longer exists." with a link to `/instances`, and no more requests.

- [ ] **Step 1: Write failing tests.** `usage_test.dart`: `cpu_percent_uses_allocated_time` (Δ 5 s, Δ 2.5e9 ns: allocated 1e9 → 50, 2e9 → 25),
  `cpu_percent_is_null_after_a_restart_or_clock_step`, `format_bytes`. `instance_detail_test.dart` (add `instanceDetail(...)` to the harness):
  - `tapping_a_row_opens_the_detail`, on wide and narrow; `detail_highlights_instances_in_the_sidebar`; `deep_link_opens_the_page`;
  - `changed_event_reads_the_detail_again` (and one for another instance doesn't); `event_burst_makes_one_more_request`;
  - `overview_polls_while_running`: one more request after 5 s, none when stopped, none after leaving the page;
  - `host_going_offline_keeps_the_data_and_disables_buttons`, then `host.status` online reads it again;
  - `removed_elsewhere_shows_gone`: no request in the next 10 s;
  - `delete_needs_the_name_typed`, then success goes to `/instances`; `force_stop_asks_first`.
- [ ] **Step 2:** `flutter test test/features/instances` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS, `flutter build web --no-web-resources-cdn` succeeds.
- [ ] **Step 5:** Update spec-frontend (route, polling, page rules). Commit `feat(app): instance detail page with live state`.

### Task 7: Snapshots tab

**Files:**
- Create: `frontend/lib/features/instances/providers/snapshots_provider.dart`, `frontend/lib/features/instances/widgets/detail/snapshots_tab.dart`
- Modify: `frontend/lib/features/instances/widgets/detail/instance_detail_page.dart`
- Test: `frontend/test/features/instances/snapshots_tab_test.dart`

**Interfaces:**
- Consumes: Task 5's snapshot methods and `runOp`, `listSnapshots`, `formatBytes`, `ago`.
- Produces: `snapshotsProvider(InstanceRef)`: `AsyncNotifierProvider.autoDispose.family<..., List<Snapshot>>`. It reads the list again on `instance.changed` for its instance, on `resync`,
  and after a snapshot operation here ends (an event can get lost).
- Tab rules:
  - Each row: name, "5 min ago", size if known, "expires <date>" if set, Restore, Delete. Empty: "No snapshots yet."
  - "Create snapshot" asks for an optional name (hint "Leave empty for an automatic name"), checked against `^[A-Za-z0-9._-]{1,63}$` and not `.` or `..`.
  - Restore asks: "Restore <name> to <snapshot>? Everything changed on its root disk since then is lost, and its config goes back too. Attached volumes stay as they are.",
    plus "It's running and will be restarted." when it is. Delete asks: "Delete snapshot <snapshot>? It can't be undone."
  - While an operation runs on this instance, or its host is offline, every button here is disabled.

- [ ] **Step 1: Write failing tests:** `lists_snapshots`, `create_with_and_without_a_name` (bodies `{"name":"pre-upgrade"}` and `{}`), `bad_name_is_refused_in_the_dialog`,
  `restore_asks_then_sends` (cancel sends nothing), `restore_of_an_odd_name_encodes_the_path` (`before upgrade 12:30`), `delete_asks_then_sends`,
  `changed_event_reads_the_list_again`, `buttons_are_disabled_while_busy`, `failed_restore_shows_the_message`.
- [ ] **Step 2:** `flutter test test/features/instances/snapshots_tab_test.dart` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS.
- [ ] **Step 5:** Update spec-frontend. Commit `feat(app): snapshots tab`.

### Task 8: Log and Config tabs

**Files:**
- Create: `frontend/lib/features/instances/widgets/detail/{log_tab.dart,config_tab.dart}`, `frontend/lib/core/ansi.dart`
- Modify: `frontend/lib/features/instances/widgets/detail/instance_detail_page.dart`
- Test: `frontend/test/features/instances/log_config_tabs_test.dart`, `frontend/test/core/ansi_test.dart`

**Interfaces:**
- Consumes: `getInstanceLog`, `DetailState.detail.config` and `.devices`.
- Produces: `String stripAnsi(String)`: removes CSI and OSC escape sequences, turns `\r\n` into `\n`, and drops other control characters except `\n` and `\t`.
- Tab rules:
  - Log: selectable monospace text, scrolled to the end, with Refresh and Copy. "Only the last 256 KiB." when truncated, "The log is empty." when empty, the hub's message on an error.
    It loads when opened and on Refresh only, **never on events**: reading a log raises a lifecycle event itself, so that would loop.
  - Config: read-only key/value list, then the devices. Values of `environment.*`, `cloud-init.*`, `user.user-data` and `user.vendor-data` show as `••••••` until tapped, since they often hold passwords.

- [ ] **Step 1: Write failing tests:** `strip_ansi` (colours, an OSC title, `\r\n`, text with `é` kept), `log_shows_text_without_escapes`,
  `log_does_not_reload_on_events` (one request after an `instance.changed`), `log_refresh_reads_again`, `log_error_shows_the_message`,
  `config_hides_secrets_until_tapped`, `tab_is_in_the_url` (`?tab=log` opens Log).
- [ ] **Step 2:** `flutter test` → the new tests FAIL. **Step 3:** Implement. **Step 4:** App gate PASS.
- [ ] **Step 5:** Update spec-frontend. Commit `feat(app): log and config tabs`.

## Ship

### Task 9: Roll out and check (with Harumi)

**Files:**
- Modify: `docs/plans/plan-phase-0-1-core.md` and this plan (`status: done`), `docs/INDEX.md` (by `docs/index.sh`)

- [x] **Step 1:** Builds pass: `nix build .#hub .#agent .#web`, `nix build .#hub-aarch64 .#agent-aarch64`, and the modules VM test for this machine
  (`nix build .#checks.<system>.modules -L`, needs KVM).
- [x] **Step 2:** Ask Harumi before deploying. Hub first (`phone-1`), and check that all 3 hosts are `online` and an instance detail opens while the agents are still the old version. Then the agents, one host at a time.
- [x] **Step 3:** Harumi makes or picks a **throwaway** container. Never test restore, force stop or delete on a real instance.
- [x] **Step 4: Phase 2 done check**, on the laptop and in the phone's browser, with the throwaway:
  - CPU and memory move on Overview; running `incus stop` on the host changes the open page within about 2 s;
  - make a file, snapshot, delete the file, restore: the file is back;
  - a snapshot made with `incus snapshot create` on the host shows up without a reload;
  - the Log tab shows text, and the hub's access log shows no repeated `/log` requests;
  - stop that host's agent: the page keeps its data and says out of date; start it again: it recovers;
  - force stop asks first, then works; delete goes back to the list and the instance is gone on the host.
- [x] **Step 5:** Set both plans to `done`, run `docs/index.sh`, commit `docs: phase 2 done`.

**Result (2026-12-22):** done, all 3 hosts on 0.2.1. Built natively on aarch64 instead of with the cross builds; the VM test passes without KVM (slower).
The check found one bug, fixed in 0.2.1: Incus empties a running container's console buffer when it is read, so the agent reads the log file ([spec-agent](../specs/spec-agent.md)).

## See also
- [plan-phase-0-1-core](plan-phase-0-1-core.md), [spec-v1-overview](../specs/spec-v1-overview.md)
