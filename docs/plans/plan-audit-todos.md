---
id: plan-audit-todos
type: plan
status: done
tags: [backend, frontend, agent, auth, nix, build, tests]
updated: 2027-01-02
summary: Prioritized TODO list of security, bug, CI/Nix, and test findings from the v1.5.0 codebase audit.
---

# Audit TODOs (v1.5.0)

## Context
Follow-up checklist from the full v1.5.0 audit of commit `19bde5a` across the Rust hub, per-host agent, Flutter frontend, NixOS modules, CI/CD pipelines, and test suites. No production code was changed in the docs-sync PR; ticked items have been fixed since.

## High priority
- [x] **Guest-to-host SSRF / RDP target hijacking** (`backend/crates/agent/src/tcp_forward.rs`): reject loopback, link-local, unspecified, multicast, and broadcast IPs in `pick_ipv4`, and cross-check against host-side Incus managed network leases instead of trusting arbitrary guest-reported `state.network` interfaces.
- [x] **Host-access / fresh-TOTP bypass on instance creation** (`backend/crates/server/src/images/create.rs`, `from_iso.rs`): include `req.network` in `devices_map` and run `takes_a_host_card` over the full merged `all_devices` (including profiles), not just `extra_devices`.
- [x] **API key secret rotation revocation** (`backend/crates/server/src/auth/guard.rs`, `keys/access.rs`, `keys/store.rs`): store `token_hash` on `KeyGrant` and compare it inside `KeyGuard::satisfied` so `POST /api/v1/keys/{id}/secret` closes active WebSockets and transfers.
- [x] **RD Gateway token lifecycle** (`backend/crates/server/src/transfers/rename.rs`, `projects/moving.rs`, `rdp/gateway.rs`, `rdp/store.rs`, `auth/session.rs`):
  - Revoke or re-key `rdp_tokens` and in-memory quick tokens on instance rename and project move.
  - Bind quick-connect tokens to an auth epoch/session row checked in `db_check` so CLI `sign-out-all` / `reset-login` terminates them.
  - Enforce `(expires_at IS NULL OR expires_at > ?)` in `token_still_valid` (or document connection-time-only expiry).
- [x] **Saved `.rdp` files without a fresh code** (`backend/crates/server/src/rdp/api.rs`; found 2026-12-31): `POST rdp/tokens` needs a fresh TOTP, and the app asks for it.
- [x] **Agent systemd restart loop when unenrolled** (`nix/modules/agent.nix`): add `RestartPreventExitStatus = [ 0 ];` or switch to `Restart = "on-failure";`.
- [x] **Agent systemd dependency on Incus** (`nix/modules/agent.nix`): change `requires = [ "incus.service" ];` to `wants = [ "incus.service" ];` so Incus restarts/failures do not drop host recovery.
- [x] **CI error masking** (`.github/workflows/release.yml`): set `defaults.run.shell: bash -euo pipefail {0}`.

## Medium priority
- [x] **Agent mTLS listener slot exhaustion** (`backend/crates/server/src/agents/listener.rs`): disable HTTP/1.1 keep-alive, add a connection-to-upgrade deadline, and separate pre-auth/enrollment slots from authenticated `/agent` links.
- [x] **RD Gateway sockets before a token** (`backend/crates/server/src/rdp/gateway.rs`; found 2026-12-31): the WebSocket is accepted before the token is checked, for up to 30 s each, with no cap on how many. No way in, but anyone can hold them open: cap them, per address too.
- [x] **`rdp_tokens` of an instance deleted outside the hub** (`backend/crates/server/src/rdp/store.rs`; found 2026-12-31): they stay, and work for a later instance of the same name. Delete them when the hub sees the instance gone.
- [x] **Unbounded `Apt::kept` cache** (`backend/crates/server/src/packages/apt.rs`): cap cache size with eviction (especially for negative `None` lookups).
- [x] **Profiles that change during a create** (`oci/create.rs`, `images/create.rs`, `images/from_iso.rs`): a lock would hold the host for a whole download, so each create compares the instance with what was checked before its first start.
- [x] **Snapshot restore brings back access to the host** (`instances/snapshots.rs`; found 2027-01-01): needs a fresh code.
- [x] **Update runs kept for good** (`updates/store.rs`; found 2027-01-01): the newest 50 of a host stay.
- [x] **OCI registry `WWW-Authenticate` realm SSRF** (`backend/crates/server/src/oci/registry.rs`): reject private/loopback/link-local resolved IPs for `realm` unless `realm.origin() == base.origin()`.
- [x] **Non-web secret clipboard** (`frontend/lib/features/rdp/data/rdp_download_io.dart`): avoid silently copying long-lived `.rdp` secrets to the system clipboard on non-web.
- [x] **PR workflow-file trust boundary & re-run race** (`.github/workflows/release.yml`, `.github/scripts/find-tested.sh`): disallow `tested-tree` reuse when `.github/workflows/` or `.github/scripts/` changed, and verify `run_attempt` / in-progress status. Done: the attempt is checked after the download. The first isn't needed: the same tree means the same workflow files as on `main`.
- [x] **`hub.nix` `admin init` before first start** (`nix/modules/hub.nix`): add `systemd.tmpfiles.rules` for `data_dir` (`0700 incus-ui incus-ui`).
- [x] **Build, CI & Cargo defects**:
  - `.github/scripts/build-static.sh`: avoid masking `readelf` failures in a pipeline under `/bin/sh`.
  - `.github/scripts/publish.sh`: do not mask `gh release view` errors, add an `EXIT` trap for temp paths, guard `"$dir"/*`.
  - `.github/workflows/release.yml`: add `overwrite: true` to `upload-artifact` steps.
  - `tools/apk/sign.sh` & `check.sh`: avoid hardcoding `build-tools/36.0.0`.
  - `flake.nix`: add `cmake` to `mkPackage` and `devShells.default`, and align `LIBSQLITE3_SYS_USE_PKG_CONFIG=0` / `AWS_LC_SYS_USE_SYSTEM=0`.
  - `backend/crates/server/Cargo.toml`: align `sha2` version with workspace (`0.10`).

## Low priority
- [x] **Auto-firewall edge cases** (`backend/crates/agent/src/firewall.rs`): re-verify `ip6tables` jump rule, use `ip.to_canonical().is_loopback()`, and handle port ranges/lists.
- [x] **SPICE `COPY_BITS` peak allocation** (`backend/crates/agent/src/spice.rs`): avoid cloning the full surface buffer on large virtual displays.
- [x] **Frontend UX edge cases**: surface blocked pop-out windows in `openPopoutWindow` (`popout_web.dart`), and watch live host/instance providers in `_RdpDialog` (`rdp_dialog.dart`).
- [x] **Script & Nix hygiene**: widen/document `PATH` in `agent.nix`, add `--paginate` and quoting in `find-tested.sh`, quote paths and set `LC_ALL=C` in `docs/index.sh`, make `tools/apk/setup.sh` atomic and check `versionName` in `check.sh`.

## Test fixes & coverage gaps
- [x] **Fix invalid test stubs (false positives)**: `transfers_test.dart`, `snapshots_tab_test.dart`, `linux_page_test.dart`, `rdp/gateway.rs` (acks), `keys_table.rs`, `enroll.rs`, `migrate.rs`.
- [x] **Remaining stubs**: `an_upload_changes_no_file_but_its_own` no longer skips itself unseen, and CI runs it as root. The two fakes stay as they are: `fake_hub.dart` has to hold every request until the test lets go, and a stream that nobody listens to (`fake_shells.dart`) never finishes closing.
- [x] **Reduce flakiness & temp-dir leaks**:
  - [x] Add `addTearDown` for `SystemChannels.platform` mock handlers in `instance_detail_test.dart`, `log_config_tabs_test.dart`, `updates_page_test.dart`, and `metrics_settings_test.dart`.
  - [x] Remove hardcoded sleeps/tight timings in `shells.rs`, `registry.rs`, `updates_manager.rs`, `events.rs`, `android_files_test.dart`, `screen_test.dart`, and `nix/tests/shells.py`. The sleeps that are left are the time in which nothing may happen, or wait for the next TOTP code.
  - [x] Add `Drop` cleanup guards for temp dirs: `temp_dir` in `tests/common/temp.rs` of each crate removes them when the test's thread ends, also after a failure. The agent's own unit tests use it too.
  - [x] Fix `wait()` in `nix/tests/shells.py` (check `if done:` before `assert took < seconds`, and `start is not None`).
- [x] **Add missing test coverage (v1.4.2–v1.5.0)**:
  - [x] Cross-host `migrate.rs` error paths and sibling `-old`/`-new` checks.
  - [x] The agent's `on_a_real_bridge` in CI.
  - [x] Snapshot schedules, `host.shutdown` API auth/TOTP, dashboard battery telemetry, VM `AgentDriveButton`, `InstancePopoutPage` (which never got the hub's events: fixed).
  - [x] `modules.nix`: auto-firewall, unenrolled agent and `admin` CLI checks; watchdogs and the backup are in `ota.nix`.
- [x] **Updates from the app, end to end** (found 2027-01-01): every test had one side faked. See "What keeps updates working" in [spec-updates](../specs/spec-updates.md).
- [x] **A bad agent isn't rolled back by itself**: if a release's agent doesn't come back to the hub, nothing undoes the switch, and the host needs a shell. The updater now switches back unless the agent reaches the hub within 10 min ([spec-updates](../specs/spec-updates.md#a-host-that-loses-the-hub)).

## See also
- [spec-backend](../specs/spec-backend.md), [spec-frontend](../specs/spec-frontend.md), [spec-agent](../specs/spec-agent.md), [spec-rdp-gateway](../specs/spec-rdp-gateway.md)
