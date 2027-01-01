---
id: spec-ci-speed
type: spec
status: active
tags: [build, updates, nix]
updated: 2027-01-01
summary: Faster GitHub Actions: a release reuses what its pull request built and tested, and musl tests run beside the build.
---

# Faster CI

## Context
- Harumi waits about an hour per version: 31 min for the pull request's checks, then 26 min for the merge and release.
- Good: about 19 min for a pull request and about 3 min from the merge to the release (estimated from the timings below). Measured once, with 1.2.1: 13.5 min and 74 s.
- It has failed if a file is released that wasn't built and tested from exactly `main`'s content, or if a test is dropped.
- Not goals: fewer tests, paid runners, caching the release build.

## Where the time goes (1.2.0's pull request)
| Step | Minutes |
|---|---|
| Static x86_64: test build 7.3, tests 5.5, release build 7.4 | 20.6 |
| then NixOS modules on ARM, which has no KVM | 10.5 |
| Hub and agent, beside it | 9.5 |

The release built all of it again, although `main` was identical to the pull request in all 5 merges looked at.

## Measured with 1.2.1
| Step | Minutes |
|---|---|
| Pull request: both workflows, side by side | 13.5 |
| of it, static build x86_64 / ARM | 7.4 / 5.4 |
| of it, static tests x86_64 / ARM | 6.7 / 7.3 |
| of it, then NixOS modules on ARM | 5.7 |
| Merge: signing and publishing the pull request's files | 1.2 |

One run each; the runners' speed varies. The published binaries and web app had the hashes that the pull request's VM tests installed.

## Approaches
- **Reuse, and split the static job (picked).** Changes the order of the work, not what is tested.
- Also run the ARM VM test only when Nix files change: about 11 min for a pull request. Harumi, 2026-12-25: rather wait 9 min more and have the test each time.
- Cache the dependencies of the static build: perhaps 4 min less, but released binaries would then come partly from a cache. Not done. Without it the static job stays a clean build.

## Design
- **Marker.** On a pull request, `ci.yml` and `release.yml` each upload an artifact named `tested-tree-<git tree>`: the tree that was checked out, which is the pull request merged into `main`.
- **Lookup.** On a push to `main`, the job `Version` looks for a build to reuse (`.github/scripts/find-tested.sh`). It gives up after 2 minutes. All of these must hold:
  - a merged pull request into `main` has this commit as its merge commit, and its branch is in this repo, not in a fork;
  - for that pull request's last commit, both workflows have a run that succeeded as a whole;
  - both of those runs have the marker of this commit's tree, not expired.
- **Found:** `ci`, `static`, `static-tests`, `web`, `nixos` and `android` are skipped. With a new version, `sign` and `publish` take the files of that run; the signed Android app is made on `main`, as always.
- **Not found, or the lookup fails or hangs:** everything is built and tested on `main`, as before. So a direct push, a fork, a base that has moved or a merge before the checks are done is only slower.
- **Split.** The musl tests move to a job of their own, `Static tests (<arch>)`, beside the build. The VM test waits for the build only; signing waits for both.
- **Jobs side by side** (2027-01-01; Harumi: about 10 of the account's 40 at once). Before: `Hub and agent` 9 to 13 min, `App` 7 to 8, and one job per arch for the VM tests, 8 to 25.
  - `ci.yml`: the hub's tests; the agent's with the Rust lints; the app's in two shards; the app's lints with the web build and its test in Chrome. `release.yml` starts six more, of which the web app is done in about 2 min: at most 11 at once.
  - `Hub and agent` and `App` only check those jobs' results. They keep the names that `main` may require.
  - The two VM tests (`modules`, `ota`) are jobs of their own on each arch, once the binaries are built. `sign` waits for all four.
- **Check before a release.** `publish` stops unless exactly the six release files are there ([spec-releases](spec-releases.md)).
- **Password hashing is optimised in dev builds** (`argon2`, `blake2`): the sign-in tests took 1.6 s instead of 22 s where measured.

## Security
- Released files come from a pull request's run instead of one on `main`. That run has no secrets: it signs the Android app with throwaway keys and hashes the files, both only for its own tests. The release key's signature and the published hashes are made only on `main`.
- Whoever can push a branch here could already merge it, as `main` asks for no approval. If that changes, look at this again: a run's workflow file is the pull request's own.

## Open
- `Static tests (aarch64)` and `Static tests (x86_64)` have to be added to the required checks of `main` by hand. Until then a pull request can be merged while they fail, but nothing is released then.
- Known, accepted limit: running the tested run again by hand, between the merge and the release, could swap in files of an attempt that isn't finished (same tree).

## See also
- [spec-releases](spec-releases.md), [plan-ci-speed](../plans/plan-ci-speed.md)
