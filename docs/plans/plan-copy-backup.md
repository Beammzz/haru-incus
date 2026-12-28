---
id: plan-copy-backup
type: plan
status: draft
tags: [plan, backend, agent, frontend, incus-api, storage, oci]
updated: 2026-12-28
summary: Build plan for rename, copy, pool move, and export and import through two agent streams.
---

# Copy and backup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Instances can be renamed, copied, moved to another pool, exported to a file and imported again.

**Architecture:** A `transfers/` module in the hub. The first three are jobs of Incus requests. Export and import are agent streams that keep nothing on the host's disk themselves.

**Tech Stack:** Rust (`axum`, `hyper`, `utoipa`; `flate2` new in the agent), Flutter. No new pub package.

**Spec:** [spec-copy-backup](../specs/spec-copy-backup.md). Read it, [decision-oci-update-swap](../decisions/decision-oci-update-swap.md), and `DESIGN.md` for the app, before each task.

**Needs:** [plan-instance-editing](plan-instance-editing.md) built, for `getEditableInstance` (what a copy would share) and `Draft`.

## Global Constraints
- The gates, the client generation, the public-repo and secret rules of [plan-instance-editing](plan-instance-editing.md#global-constraints) apply unchanged.
- Every new endpoint takes `AuthUser`, export and import `FreshAuthUser`, and all are `Rule::Never` in `server/tests/keys_table.rs`.
- Jobs `instance.rename|copy|pool|import`. New names: `target::valid_new_name`.
- **Incus can end a failed export cleanly** (read in 7.0.2 `backup.go`: it closes the pipe and writes the compressor's end). So the end of the reply proves nothing: the agent checks the archive.
- No new `PROTOCOL_VERSION`; an older agent gives `ApiError::AGENT_TOO_OLD`.

## Review Focus
- **The export fails halfway** on the host: the download ends in an error, never a whole-looking file. Task 4.
- **The host fills up during an import:** Incus's error is shown, no half instance. Task 5.
- **A rename onto a name whose `-old` is taken** by another container's kept version: refused before anything moves. Task 1.
- **Two instances named `web` in two projects:** each action takes the one asked for. Tasks 1 to 4.
- **A copy of the kept version `web-old`:** allowed, and the copy has no marks. Task 2.

## Files
| File | Holds |
|---|---|
| `backend/crates/server/src/transfers/{mod.rs,rename.rs,copy.rs,pool.rs,backup.rs}` | routes and jobs |
| `backend/crates/agent/src/backup.rs` | streams `backup.export`, `backup.import` |
| `backend/crates/agent/src/tar_end.rs` | walks a tar to see that it has its end |
| `server/tests/transfers.rs`, `agent/tests/backup.rs` | tests |

---

### Task 1: Rename

**Files:** Create `transfers/{mod.rs,rename.rs}`, `tests/transfers.rs`. Modify `lib.rs`, `app.rs`, `openapi.rs`, `tests/{keys_table,keys_sockets}.rs`.

**Interfaces (produces):** `POST /api/v1/hosts/{host}/instances/{name}/rename?project= {to}` (renameInstance). Incus: `POST /1.0/instances/{name} {"name": to}`.

- [ ] **Step 1: Write the failing tests** (with `FakeIncus::add_oci`)
  - `rename_a_container`.
  - `the_kept_version_follows`: `web-old` → `app-old`, its `user.incusui.previous_of` = `app`; a rollback of `app` then works.
  - `refused`: running; `<name>` is a kept or unfinished version; it has an unfinished new version; `to` or `to-old` exists; a bad `to`.
  - `a_failed_second_step_is_put_back`.
  - `the_project_asked_for`; `409` while updating.
- [ ] **Step 2: Run** `cargo test -p server --test transfers` → FAIL.
- [ ] **Step 3: Implement.** Lock with `locks.claim_rollback` on `name` (takes all three names) and a write lock on `to`. Order: kept version, its mark, then the instance.
- [ ] **Step 4: Run** the backend gate → PASS.
- [ ] **Step 5: Commit** `feat(hub): rename an instance`.

### Task 2: Copy

**Files:** Create `transfers/copy.rs`. Modify `openapi.rs`, `tests/{transfers,keys_table,keys_sockets}.rs`.

**Interfaces (produces):**
```rust
// POST /api/v1/hosts/{host}/instances/{name}/copy?project= {to, project?, pool?, snapshots, keep: Vec<String>}  (copyInstance)
/// Own devices that a copy would share or clash on: a disk with a `source` (volume or host path), and a proxy.
pub fn shared(devices: &Value) -> Vec<String>;
```

- [ ] **Step 1: Write the failing tests**
  - `the_request`: `POST /1.0/instances?project=<target>` with `source: {type: "copy", source, project, instance_only: !snapshots}` and `config: {"boot.autostart": "false"}`.
  - `then_it_is_cleaned`: a write removes every `user.incusui.*` key, every shared device not in `keep`, `hwaddr` and `ipv4.address` of own NICs, and gives `boot.autostart` the source's value.
  - `a_failed_clean_up_deletes_the_copy`.
  - `a_copy_with_a_host_path_kept_needs_a_fresh_code` (`host_openings` of the result).
  - `taken_name` `409`; a kept version can be copied.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement.** Incus adds every key and device of the source that the request lacks, so leaving out happens in the write afterwards. Never start the copy. The job holds the write locks of source and copy.
- [ ] **Step 4: Run** the backend gate → PASS.
- [ ] **Step 5: Commit** `feat(hub): copy an instance`.

### Task 3: Move to another pool

**Files:** Create `transfers/pool.rs`. Modify `openapi.rs`, `tests/{transfers,keys_table,keys_sockets}.rs`, `docs/specs/spec-backend.md`.

**Interfaces (produces):** `POST .../instances/{name}/pool?project= {pool}` (moveInstancePool). Incus: `POST /1.0/instances/{name} {"name": name, "migration": true, "pool": pool}`.

- [ ] **Step 1: Write the failing tests:** `moves_it_and_its_kept_version`; `back_on_failure`; running, the same pool, an unknown pool are refused; the locks of a rollback.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** as `projects` move does (kept first, back if the second fails).
- [ ] **Step 4: Run** the backend gate; regenerate the API file and client → PASS.
- [ ] **Step 5: Commit** `feat(hub): move an instance to another pool`.

### Task 4: Export

**Files:** Create `agent/src/{backup.rs,tar_end.rs}`, `transfers/backup.rs`, `agent/tests/backup.rs`. Modify `agent/src/{lib.rs,streams.rs}`, `agent/Cargo.toml`, `openapi.rs`, `tests/{transfers,keys_table,keys_sockets}.rs`, `docs/specs/spec-agent.md`.

**Interfaces (produces):**
```rust
// tar_end.rs
#[derive(Default)] pub struct TarEnd { /* … */ }
impl TarEnd { pub fn feed(&mut self, bytes: &[u8]); pub fn complete(&self) -> bool; }  // a zero header was reached between entries
// stream backup.export {project, name, snapshots}: gzip bytes
// GET /api/v1/hosts/{host}/instances/{name}/export?project=&snapshots=   (exportInstance)
```

- [ ] **Step 1: Write the failing tests**
  - `TarEnd`, fed in pieces of 1, 511 and 4096 bytes: a whole archive is complete; cut inside a header, inside data, inside a run of zeros inside data, and right after an entry is not. Sizes in base-256 and in a PAX `size=` record are followed.
  - Agent: asks `POST /1.0/instances/{name}/backups?project=` with `{"instance_only": !snapshots, "optimized_storage": false, "compression_algorithm": "none"}` and `Accept: application/octet-stream`; output is gzip of the reply; a reply that ends cleanly without the tar's end is an error and the gzip stream is not finished.
  - Hub: needs a fresh session; an error from Incus before the first byte is a JSON error; a later one cuts the response; `Content-Disposition` is `<name>-<yyyymmdd>.tar.gz`; no `Content-Length`.
- [ ] **Step 2: Run** `cargo test -p agent backup tar_end` → FAIL.
- [ ] **Step 3: Implement.** Gzip in the agent with `flate2`, only finishing it when `TarEnd::complete`. The hub holds the instance's write lock and one of the 16 streams.
- [ ] **Step 4: Run** the backend gate → PASS.
- [ ] **Step 5: Commit** `feat: export an instance`.

### Task 5: Import

**Files:** Modify `agent/src/backup.rs`, `transfers/backup.rs`, `openapi.rs`, `agent/tests/backup.rs`, `tests/{transfers,keys_table,keys_sockets}.rs`.

**Interfaces (produces):**
```rust
// stream backup.import {project, name, pool, size}: takes `size` bytes, then {"operation": …}
// PUT /api/v1/hosts/{host}/instance-imports/{name}?project=&pool=   (importInstance)
```

- [ ] **Step 1: Write the failing tests**
  - Agent: `POST /1.0/instances?project=` as `application/octet-stream` with `X-Incus-name` and `X-Incus-pool`; a short body cuts the connection.
  - Hub: needs a fresh session; refused before the stream: taken name, no `Content-Length`, less free space than the size.
  - After the operation: `user.incusui.*` keys are taken off; a `volatile.<nic>.hwaddr` that another instance of the host has is taken off; nothing is started.
  - Incus's refusal (no space, missing volume) is the job's or the request's error, with no secrets.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** on the shared `Import` of [plan-images](plan-images.md) Task 5 (make it here if images isn't built), and `SessionGuard` as `storage/isos.rs`.
- [ ] **Step 4: Run** the backend gate; regenerate the API file and client → PASS.
- [ ] **Step 5: Commit** `feat: import an instance`.

### Task 6: The app

**Files:** Create `features/transfers/{data/transfer_form.dart,providers/transfer_actions.dart,widgets/{instance_menu.dart,rename_dialog.dart,copy_dialog.dart,pool_dialog.dart,export_dialog.dart,import_dialog.dart}}`, `test/features/transfers/transfers_test.dart`. Modify `instance_detail_page.dart`, `instances_page.dart`, `core/reauth.dart`, `features/files/data/device_files{,_io,_web}.dart`, `pins_provider.dart`, `task_view.dart`, `screens_test.dart`, `spec-frontend.md`.

**Interfaces:** `core/reauth.dart`: `Future<bool> ensureFresh(BuildContext, WidgetRef, {String? reason})` (asks for a code unless `getMe` says fresh), since a browser's download can't answer `reauth_required`. `DeviceFiles.save(endpoint, name)` as in [plan-images](plan-images.md) Task 6.

- [ ] **Step 1: Write the failing tests**
  - Rename and Move to pool are off while it runs, with the reason; Move only with two or more pools.
  - Copy lists each volume, path and port, none ticked, sends the ticked ones as `keep`, and says that what a profile gives comes along.
  - Export asks for a code first, says that volumes aren't in it, and shows bytes so far.
  - Import: file, name, pool; the estimate; leaving asks.
  - A pin follows a rename.
- [ ] **Step 2: Run** `flutter test test/features/transfers` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the app gate → PASS.
- [ ] **Step 5: Commit** `feat(app): rename, copy, move, export and import`.

### Task 7: Real Incus and docs

**Files:** Modify `nix/tests/modules.nix`, `docs/specs/spec-copy-backup.md`, `docs/reference/reference-feature-gaps.md`, `docs/INDEX.md`.

- [ ] **Step 1:** VM test: rename, copy, export a container, delete it, import, start. Export a container that is running. Pull the pool away or kill the backup midway if it can be done, and see the download fail.
- [ ] **Step 2: Run** `nix build .#checks.x86_64-linux.modules -L` → passes. If an imported instance can't start because of its MAC, or a running export is broken, stop and tell Harumi.
- [ ] **Step 3:** Remove the closed gaps (freeze, pause, rebuild stay); set the spec `status: active`; run `docs/index.sh`.
- [ ] **Step 4: Commit** `test(nix): copy and backup on a real Incus`.

## Status (2026-12-28)

Tasks 1 to 6 are built and pushed. Still to do:

- Task 7: the VM test does not cover rename, copy, move, export or import, so none has run against a real Incus.
- The app pages (task 6) are not reviewed, and download and save are untried in a browser or on a phone.
- Open, from the branch review: import clears a taken MAC address only in `volatile.*.hwaddr`, not one set on the network
  card itself, so Incus refuses to start the copy while the original runs. An instance imported before the new-uuid fix
  keeps the original's uuid.
- Small and open: an import cut by a hub restart, a dropped upload or an ended session keeps the file's host marks and
  MAC addresses (it does not start at boot); a `keep-old` copy can pass for a kept version; the physical-network check
  ignores `managed`; Move to pool also offers the current pool.
