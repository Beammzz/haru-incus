---
id: plan-ci-speed
type: plan
status: active
tags: [build, updates, nix]
updated: 2026-12-25
summary: Build plan for faster CI: tested-tree markers, reuse in the release, a split static job, faster sign-in tests.
---

# Faster CI: build plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** about 19 min for a pull request's checks and about 3 min from a merge to its release, with every test kept.

**Architecture:** pull request runs mark the git tree they tested. On `main`, a script finds the merged pull request's run with the same tree, and the release signs and publishes that run's files. The musl tests move out of the job that the VM test waits for.

**Tech stack:** GitHub Actions, bash, `gh`, `jq`, Cargo profiles.

**Spec:** [spec-ci-speed](../specs/spec-ci-speed.md)

## Global constraints
- The names of the required checks stay: `Hub and agent`, `App`, `Version`, `Static binaries (aarch64|x86_64)`, `Web app`, `Android app`, `NixOS modules (aarch64|x86_64)`.
- Actions stay pinned by commit, with the ones already in use. No new action.
- Any doubt in the lookup means a full build, never a failed release.
- Only `publish` may write to the repo; only `sign` sees the Android key.
- `Version` gets `actions: read` and `pull-requests: read`, `sign` and `publish` `actions: read`. Nothing else is added.

## Review focus
1. The base moved after the checks: the trees differ, so a full build. Task 1.
2. Merged while a check still runs, or after one failed: full build. Task 1.
3. The GitHub API fails or knows no pull request yet: three tries, then a full build, exit code 0. Task 1.
4. On `main`, a job that is skipped, cancelled or timed out in a full build must stop the release. Task 3.
5. A merge without a new version: nothing is signed or published. Task 3.

### Task 1: find the tested run
**Files:** create `.github/scripts/find-tested.sh`, `.github/scripts/find-tested.test.sh`; modify `.github/workflows/ci.yml` (a step in `backend`: `.github/scripts/find-tested.test.sh`).

**Produces:** `find-tested.sh COMMIT TREE`: prints the id of the `release.yml` run to reuse, or nothing. Reasons go to stderr. Always exits 0. Reads `GITHUB_REPOSITORY`; `FIND_RETRY_SECONDS` (default 5) is the pause between tries.

- [x] **Step 1:** Write `find-tested.test.sh`. A fake `gh` first on `PATH` answers `gh api <path>` from JSON files of a case. Each case asserts stdout and exit code 0:
  - `reuses_the_run_with_the_same_tree` → `22`
  - `another_tree`, `expired_marker`, `marker_in_only_one_workflow` → empty
  - `ci_failed`, `release_still_running` → empty
  - `fork`, `other_base`, `no_pull_request`, `not_its_merge_commit` → empty
  - `api_fails` → empty, after three tries
  - `two_runs_the_newer_failed` → the older run that succeeded with this tree
- [x] **Step 2:** Run it. Expected: every case fails, as there is no script.
- [x] **Step 3:** Write `find-tested.sh` with these calls: `repos/$R/commits/$COMMIT/pulls`; for `ci.yml` and `release.yml` `repos/$R/actions/workflows/<file>/runs?head_sha=<head>&event=pull_request&status=success`; `repos/$R/actions/runs/<id>/artifacts?name=tested-tree-$TREE`.
- [x] **Step 4:** Run the test: all pass. Run `shellcheck` on both. Run the script for real on `e3dd6da`: it prints nothing (that run has no marker) and says why.
- [x] **Step 5:** Commit.

### Task 2: markers and the split static job
**Files:** modify `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `.github/scripts/build-static.sh`; create `.github/scripts/test-static.sh`.

**Consumes:** the marker's name from Task 1. **Produces:** job `static-tests`.

- [x] **Step 1:** In `ci.yml` (`backend`) and `release.yml` (`version`), only for `pull_request`: write `git rev-parse 'HEAD^{tree}'` to a file and upload it as `tested-tree-<tree>`.
- [x] **Step 2:** Move the musl tests and what only they need (`openssh-sftp-server`, `procps`, `util-linux`, `SFTP_SERVER`) from `build-static.sh` to `test-static.sh`.
- [x] **Step 3:** Add `static-tests`, named `Static tests (${{ matrix.arch }})`, with the matrix, image and conditions of `static`. `nixos` doesn't need it.
- [x] **Step 4:** `actionlint` and `shellcheck` are clean. If Docker works here, run both scripts in the image; else say that it wasn't run. (Not run: the Alpine package mirror is blocked where this was built.)
- [x] **Step 5:** Commit.

### Task 3: release from the tested run
**Files:** modify `.github/workflows/release.yml`.

**Consumes:** `find-tested.sh`. **Produces:** output `tested` of `version` (a run id, or empty).

- [x] **Step 1:** `version`, on a push only: `tested=$(.github/scripts/find-tested.sh "$GITHUB_SHA" "$(git rev-parse 'HEAD^{tree}')")`.
- [x] **Step 2:** `ci` needs `version` and runs on a push with an empty `tested`. `static`, `static-tests`, `web` and `android` also need an empty `tested`. `nixos` follows from them.
- [x] **Step 3:** `sign` needs all of them. Its condition: a push to `main`, not cancelled, `build == 'true'`, and either `tested` is set and `version` succeeded, or no needed job has `failure`, `cancelled` or `skipped`. `publish` needs `version` and `sign`, and `sign` must have succeeded.
- [x] **Step 4:** `sign` and `publish` download with `run-id: ${{ needs.version.outputs.tested || github.run_id }}` and the job's token. `publish` then takes `release-android` from its own run.
- [x] **Step 5:** Check the conditions with a table of cases (reuse, full build, failed, skipped, timed out job, same version), evaluated from the workflow file itself. `actionlint` is clean.
- [x] **Step 6:** Commit.

### Task 4: faster sign-in tests
**Files:** modify `backend/Cargo.toml`.

- [x] **Step 1:** Time `cargo test -p server --test auth` (about 28 s).
- [x] **Step 2:** Add `[profile.dev.package.argon2]` and `[profile.dev.package.blake2]`, each `opt-level = 3`.
- [x] **Step 3:** Time it again: under 5 s. Then the whole suite: no failure.
- [x] **Step 4:** Commit.

### Task 5: docs
**Files:** modify `docs/specs/spec-releases.md` (how one is made, security), `docs/specs/spec-ci-speed.md` (`status: active`), this plan (`status: active`, `done` after step 2); run `docs/index.sh`.

- [x] **Step 1:** Update and commit.
- [ ] **Step 2:** With a pull request, once Harumi asks for one: compare the real times with the estimates and write them into the spec. The reuse itself is first seen when that pull request is merged.
