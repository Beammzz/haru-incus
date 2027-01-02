---
id: plan-instance-actions
type: plan
status: active
tags: [plan, backend, frontend, incus-api, storage, oci]
updated: 2027-01-02
summary: Build plan for pause and resume, bulk actions, and a rebuild that keeps the old system.
---

# Instance actions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Instances can be paused, rebuilt with the old system kept, and started, stopped, paused or deleted several at once.

**Architecture:** Pause is two more values of the action endpoint. Bulk actions are a loop in the app over the endpoints there are. A rebuild is a job beside `oci/update.rs` on the same swap, which learns to move what only one instance may have.

**Tech Stack:** Rust (`axum`, `utoipa`), Flutter (`riverpod`). No new dependency.

**Spec:** [spec-instance-actions](../specs/spec-instance-actions.md). Read it, [decision-oci-update-swap](../decisions/decision-oci-update-swap.md), and `DESIGN.md` for the app, before each task.

## Global Constraints
- The gates, the client generation, the public-repo and secret rules of [plan-instance-editing](plan-instance-editing.md#global-constraints) apply unchanged.
- The rebuild endpoint takes `AuthUser` and is `Rule::Never` in `server/tests/keys_table.rs`. `freeze` and `unfreeze` go with `WriteInstances`, as `start` does.
- Words in the app: "Pause", "Resume", "Rebuild", "Previous system". In the API: `freeze`, `unfreeze`, `instance.rebuild`.
- A failed rebuild leaves the old system under its name, running if it ran. Its disk is never cut off by a forced stop.
- No new `PROTOCOL_VERSION`, no agent change.
- Existing tests of update, rollback and rename pass unchanged, unless a step here names them.

## Review Focus
- **The filter changes, or an event removes a row, between selecting and pressing Delete:** what isn't shown any more isn't deleted. Task 3.
- **The hub dies in the middle of a swap** that moved a fixed address: a rollback gives the address back. Task 4.
- **The address of `web` was changed after a rebuild, then it is rolled back:** the old system comes back with its own address, and the new one's stays saved for going forward. Task 4.
- **A VM ignores the shutdown:** after 60 s the job fails, the VM was never forced, and it has its marks off. Task 5.
- **`web-old` from a rebuild is started by hand** while `web` exists: refused, as both would write to the same volumes. Task 5.

## Files
| File | Holds |
|---|---|
| `backend/crates/server/src/oci/exclusive.rs` (new) | what only one instance may have: take off, save, give back; pure |
| `backend/crates/server/src/oci/{swap,steps,rollback}.rs` | moves it; `StopBy`; rollback without an image mark |
| `backend/crates/server/src/oci/rebuild.rs` (new) | endpoint and job `instance.rebuild` |
| `backend/crates/server/src/images/create.rs` | picking an image, shared with the create |
| `frontend/lib/features/instances/data/bulk.dart` (new) | which op fits which instance; pure |
| `…/instances/providers/selection_provider.dart` (new) | what is selected |
| `…/instances/widgets/bulk_bar.dart` (new) | the bar, its questions, the summary |
| `…/instances/widgets/rebuild_dialog.dart`, `…/detail/previous_card.dart` (new) | rebuild, and the way back |

---

### Task 1: Pause and resume in the hub

**Files:** Modify `src/instances/api.rs`, `src/tasks.rs` (doc comment), `tests/common/incus.rs` (`freeze`, `unfreeze` in the fake's `PUT /state`, with Incus's refusals "The instance isn't running", "The container is already frozen", "The container is already running"), `docs/specs/{spec-backend,spec-api-keys}.md`, `docs/reference/openapi.json`. Test: `tests/instances.rs`, `tests/keys.rs`.

**Produces:** `Action::{Freeze, Unfreeze}`, in JSON `"freeze"`, `"unfreeze"`.

- [ ] **Step 1: Failing tests**
  - `freeze_and_unfreeze_reach_incus`: the `PUT` body is `{"action": "freeze", "force": false, "timeout": 60}`, also when `force: true` was sent; job `action` is `freeze`.
  - `pausing_a_stopped_one_fails_with_the_text_of_incus`.
  - A key with `instances: write` gets `202`; with `read`, `403 key_forbidden`.
- [ ] **Step 2:** `cargo test -p server --test instances freeze` → FAIL (`400 bad_request`).
- [ ] **Step 3: Implement.** `force` is sent only for stop and restart. `beside_its_container` is asked only for start and restart.
- [ ] **Step 4:** Write `openapi.json`, generate the Dart client, backend gate → PASS.
- [ ] **Step 5: Commit** `feat(hub): pause and resume an instance`.

### Task 2: Pause and resume in the app

**Files:** Modify `data/{instance_op,instance_view}.dart`, `providers/instance_actions.dart`, `widgets/instance_action_buttons.dart`, `tasks/data/task_view.dart`, `docs/specs/spec-frontend.md`. Test: `instances_page_test.dart`, `instance_actions_test.dart`.

**Produces:** `InstanceOp.pause('Pause')`, `InstanceOp.resume('Resume')`; `bool get isPaused` on `InstanceView`.

- [ ] **Step 1: Failing tests**
  - A `Frozen` row has `resume:` and `stop:` buttons, and no `start:` or `restart:`. Resume sends `{"action": "unfreeze", "force": false}`.
  - A running instance's menu has `pause:`; a stopped one's hasn't.
  - Tasks: `('instance.action', 'freeze')` is "Pause", `'unfreeze'` is "Resume".
- [ ] **Step 2:** `flutter test test/features/instances` → FAIL.
- [ ] **Step 3: Implement.** Icons `pause` and `play_arrow`.
- [ ] **Step 4:** App gate → PASS.
- [ ] **Step 5: Commit** `feat(app): pause and resume an instance`.

### Task 3: Bulk actions

**Files:** Create `data/bulk.dart`, `providers/selection_provider.dart`, `widgets/bulk_bar.dart`. Modify `widgets/{instances_page,instance_table,instance_row}.dart`, `docs/specs/spec-frontend.md`. Test: new `bulk_test.dart`.

**Interfaces (produces):**
```dart
const bulkOps = [InstanceOp.start, InstanceOp.stop, InstanceOp.restart,
    InstanceOp.pause, InstanceOp.resume, InstanceOp.delete];
bool fits(InstanceOp op, InstanceSummary i);           // bulk.dart
String bulkSummary(InstanceOp op, Map<String, String?> why); // name → null if it worked
final selectionProvider = NotifierProvider<SelectionController, Set<InstanceRef>>(…);
// toggle(ref), setAll(refs), clear(), keep(Iterable<InstanceRef> shown)
```

- [ ] **Step 1: Failing tests**
  - `fits`: start: `Stopped` and neither `previousOf` nor `newFor`; stop: `Running`, `Frozen`; restart, pause: `Running`; resume: `Frozen`; delete: all.
  - `bulkSummary`: "Stopped 3", "Stopped 2 of 3. db1: Instance is busy". Past words: Started, Stopped, Restarted, Paused, Resumed, Deleted.
  - Table: a box per row and one for all shown; rows of an offline host and busy ones have none that can be ticked; the buttons read "Start 1", "Stop 2", off at 0.
  - Phone: a long press selects, a tap then toggles instead of opening, Back clears and stays on the page.
  - **Review Focus:** select `web1` and `db1`, filter to `db1`: "1 selected". Remove `db1` by `instance.removed` while the delete question is open and confirm: no `DELETE` for it.
  - Stop asks once and lists the names; Start, Pause and Resume don't ask. Delete needs the number typed (`ConfirmNameDialog(name: '3')`) and lists which run.
  - Three stops: three `POST …/actions`, all sent before the first job ends; the second fails, the message says so, and the other two are done. Afterwards nothing is selected.
- [ ] **Step 2:** `flutter test test/features/instances/bulk_test.dart` → FAIL.
- [ ] **Step 3: Implement.** Each goes through `instanceActionsProvider`, `Future.wait` over results that don't throw. `keep` is called with what the page shows, and again right before sending.
- [ ] **Step 4:** App gate → PASS. Screenshots at 400 and 1280 px, light and dark, against `DESIGN.md`.
- [ ] **Step 5: Commit** `feat(app): act on several instances at once`.

### Task 4: The swap moves what only one may have

**Files:** Create `oci/exclusive.rs`. Modify `oci/{mod,steps,swap,rollback,update}.rs`, `tests/common/incus.rs` (refuse a fixed address, `hwaddr` or unshared block volume that another instance has, with the texts of Incus: `IP address "…" already defined on another NIC`, `MAC address "…" already defined on another NIC`, `Cannot add un-shared custom storage block volume to more than one instance`), `docs/specs/spec-backend.md`, `docs/decisions/decision-oci-update-swap.md`. Test: `tests/oci_update.rs`, `tests/oci_rollback.rs`.

**Interfaces (produces):**
```rust
pub const EXCLUSIVE: &str = "user.incusui.exclusive"; // JSON: the own devices as they were, by name
/// Own devices with a fixed address or MAC, and those named in `blocks`.
pub fn exclusive(record: &Value, blocks: &[String]) -> Map<String, Value>;
/// The same without it: a NIC loses `ipv4.address`, `ipv6.address`, `hwaddr`; a block volume becomes `{"type": "none"}`.
pub fn stripped(devices: &Map<String, Value>) -> Map<String, Value>;
pub fn saved(record: &Value) -> Map<String, Value>;   // from the mark; empty without one
// Change::Set gains `devices: Map<String, Value>`, sent in the same PATCH and compared in `pending`.
// Target::unshared_blocks(&self, record) -> Result<Vec<String>, String>
```

- [ ] **Step 1: Failing tests.** Unit: `exclusive`, `stripped`, `saved` round trip; `ipv4.address: none` isn't taken off; a profile's device isn't either. With the fake:
  - `an_update_keeps_a_fixed_address`: `ipv4.address` `192.0.2.50` and `hwaddr` end on `web`, `web-old` has neither but has the mark; `web` has no mark.
  - `a_rollback_gives_the_address_back`, and forward again.
  - `each_version_has_its_own_address`: changed to `192.0.2.51` after the update; the rollback brings `.50`, going forward `.51`.
  - Every cut (`fault_at`, as the existing sweep over all steps does) ends with the address on `web`, by the undo or by a rollback afterwards.
- [ ] **Step 2:** `cargo test -p server --test oci_update --test oci_rollback address` → FAIL.
- [ ] **Step 3: Implement,** in the place of `oci/parking.rs` in `plan` and `make_way`: the one that leaves saves and is stripped after its stop, the one that arrives gets its `saved` devices in the `PATCH` with the MACs, `unmarked` clears the mark. `<name>-new` is created stripped, with the mark. `is_unchanged` compares the record's devices before stripping.
- [ ] **Step 4:** Backend gate → PASS.
- [ ] **Step 5: Commit** `fix(hub): an update keeps a fixed address`.

### Task 5: Rebuild in the hub

**Files:** Create `oci/rebuild.rs`. Modify `images/create.rs`, `oci/{mod,steps,swap,rollback,update}.rs`, `instances/api.rs`, `openapi.rs`, `tests/common/incus.rs` (`add_linux(name)`, `add_vm(name)`; a create from `simplestreams` and from a fingerprint; `ignores_shutdown(name)`), `tests/{keys_table,keys_sockets}.rs`, `nix/tests/modules.nix`, docs as in Task 4. Test: new `tests/rebuild.rs`.

**Interfaces:**
- Consumes: `exclusive`, `stripped`, `Target::unshared_blocks`.
- Produces: `POST /api/v1/hosts/{host}/instances/{name}/rebuild?project= {alias: String, local: bool}` (rebuildInstance) → `202`.
```rust
// images/create.rs; from_server and from_host take it instead of the whole request
pub(crate) struct Pick<'a> { pub kind: ImageType, pub alias: &'a str, pub local: bool }
pub(crate) async fn pick_image(state: &AppState, host: &str, project: &Project, arch: &str, pick: Pick<'_>) -> Result<Image, ApiError>;
// oci/swap.rs; update and rollback pass OrForce
pub enum StopBy { OrForce, CleanWithin(u32) }
```

- [ ] **Step 1: Failing tests**
  - `a_rebuild_keeps_settings_and_the_old_system`: config, devices, profiles and description on `web`; `image.*` and `volatile.uuid` are new; `web-old` has its snapshots, `previous_of`, `successor`; it runs as before. Stopped stays stopped.
  - `back_and_forward`: rollback twice, by `user.incusui.successor` alone.
  - `refused`, nothing written: OCI ("use Update"), `Frozen`, ephemeral, delete protection, kept or unfinished version, someone else's `web-old`, a dependent volume, an image of the other type or architecture, an unknown alias (`400`), an API key (`403`).
  - `a_failed_download_changes_nothing`; `one_that_does_not_stay_up_goes_back`.
  - **Review Focus:** `a_vm_that_ignores_the_shutdown_is_not_forced`: no `"force": true` was sent, the job says "it didn't stop within 60 s; force stop it first", no marks are left, it runs.
  - **Review Focus:** `the_kept_system_does_not_start_beside_it`: `409`-like job failure "it is the kept version of web; restore it as web instead".
  - `a_vm_gets_what_its_image_needs`: `security.secureboot: "false"` and the `agent` device.
  - `.rdp` files of `web` still open `web`.
- [ ] **Step 2:** `cargo test -p server --test rebuild` → FAIL.
- [ ] **Step 3: Implement.** Move the checks of `<name>-old` and `<name>-new`, and the part after the create, out of `update::run` for both to use. `refusal` says "resume or stop it first" for `Frozen`. `swap_back` and `beside_its_container` take `is_kept_for` besides the same image.
- [ ] **Step 4:** In `nix/tests/modules.nix`, beside the OCI update on real Incus: pause and resume a container, rebuild it with a fixed address from the local image, roll back. This is the only run against real Incus here.
- [ ] **Step 5:** `openapi.json`, Dart client, backend gate → PASS.
- [ ] **Step 6: Commit** `feat(hub): rebuild an instance and keep the old one`.

### Task 6: Rebuild in the app

**Files:** Create `widgets/rebuild_dialog.dart`, `widgets/detail/previous_card.dart`. Modify `data/{instance_op,version_question}.dart`, `providers/instance_actions.dart`, `widgets/instance_action_buttons.dart`, `widgets/detail/{overview_tab,instance_detail_page}.dart`, `tasks/data/task_view.dart`, `docs/specs/spec-frontend.md`. Test: new `rebuild_test.dart`, `image_card_test.dart` unchanged.

**Interfaces:**
- Consumes: `rebuildInstance`, `ImagePicker`, `rollBackQuestion`, `restoreQuestion`.
- Produces: `InstanceOp.rebuild('Rebuild')` (`isSwap`), `Future<bool> rebuild(InstanceRef instance, {required String alias, required bool local})`.

- [ ] **Step 1: Failing tests**
  - "Rebuild" is in the menu of a container and a VM, not of an OCI one or a version; off with "Resume it first" while paused.
  - The image with the same `image.os`, `image.release` and `image.variant` is picked already; without one none is, and the button is off.
  - The text names what stays and `web1-old`; with a kept version also "This deletes the current web1-old and its snapshots." An image without cloud-init, on an instance that has cloud-init text, warns "This image has no cloud-init, so your cloud-init settings won't run."
  - Typing the name sends `{"alias": "debian/13/cloud", "local": false}`.
  - Overview: "Previous system" with "Roll back" when `web1-old` is its version; "Restore as web1" on `web1-old`. An OCI container has only its Image card.
- [ ] **Step 2:** `flutter test test/features/instances/rebuild_test.dart` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** App gate → PASS. Screenshots as in Task 3.
- [ ] **Step 5: Commit** `feat(app): rebuild an instance`.

### Task 7: Docs and the whole

- [ ] **Step 1:** `reference-feature-gaps.md` (take the line out, add to "ahead"), `spec-copy-backup.md` (non-goal), `README.md`, `guide-manual-tests.md` (the list "To try on a real host" of the spec), spec `status: active`, plan `done`, `docs/index.sh`.
- [ ] **Step 2:** Both gates once more, in full. Commit `docs: pause, rebuild and bulk actions`.
- [ ] **Step 3:** The release (version, tag) is Harumi's call.

## See also
- [spec-instance-actions](../specs/spec-instance-actions.md), [decision-oci-update-swap](../decisions/decision-oci-update-swap.md)
