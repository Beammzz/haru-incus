---
id: spec-releases
type: spec
status: active
tags: [nix, build, updates, rollout]
updated: 2027-01-01
summary: GitHub Actions builds each version once; hosts on the branch `stable` download it instead of compiling.
---

# Releases

## Context
A phone compiles the agent alone in about 14 minutes, and the hub's host needs the hub and the Flutter web app too.
GitHub Actions builds them once per version; a host downloads the files and checks them against hashes in the flake.

## What a release is
- GitHub release `v<version>` with the files a host uses: `incus-ui-<arch>-linux` and `incus-ui-agent-<arch>-linux` for `aarch64` and `x86_64`, and `incus-ui-web.tar.gz`.
- From 1.0.3 also the Android app, `incus-ui-android-arm64.apk`. Hosts don't use it, so it isn't in `nix/release.json`.
- The branch `stable`: the released commit plus `nix/release.json` (the version, and each file's SHA-256). Hosts follow it: `github:Beammzz/haru-incus/stable`.
- `nix/release.json` is never on `main`. Without it, or if its version isn't the one in `backend/Cargo.toml`, the flake builds from source.
- The packages `hub-release`, `agent-release` and `web-release` make that choice, and the NixOS modules default to them.
  To compile on a host anyway: `services.incus-ui-agent.package = incus-ui.packages.<system>.agent-nocheck;` (the hub: `hub-nocheck`, and `web` for `settings.web_dir`).

## How one is made (`.github/workflows/release.yml`)
- **Merging a new version into `main` releases it.** The version is the one in `backend/Cargo.toml`; if `stable` has it already, nothing is built for a release, signed or published. `ci.yml` still runs, unless the tree is already tested (below).
- Steps: `ci.yml`; the binaries, natively on each arch, and beside that their tests (`Static tests`); the web app; the Android app; the modules' VM tests (`modules` and `ota`) on both arches with those files; the app's signature; then `.github/scripts/publish.sh`.
- If the pull request already built and tested the same tree, `main` only signs and publishes that run's files ([spec-ci-speed](spec-ci-speed.md)).
- A pull request runs all of it but the signing with the release key and the publishing. It rehearses the signing with a throwaway key.
- Binaries are static (musl, built in the Rust Alpine image), so they don't depend on the host's nixpkgs. The backend tests run against musl too, and nothing is signed unless they pass. `RUST_IMAGE` in the workflow is the dev shell's Rust version, pinned by digest: change it when `flake.lock` brings another.
- Before `publish.sh`, the job `publish` checks that exactly the six release files are there. Add a new or renamed file to that check.
- `publish.sh` makes the release, downloads its files again to hash them, and moves `stable` last. If a run stops early, hosts see nothing: run the failed job again.
- A published release is never changed, and `stable` never goes back to an older version. To undo a bad version, release a newer one; a host can roll back meanwhile.

## Security
- What `stable` points at runs as root on every host. Whoever can push to `main` or `stable`, or change a workflow there, can change it: protect the account and both branches.
- The files are built on `main`, or by the pull request's run that tested the same tree ([spec-ci-speed](spec-ci-speed.md#security)). The release key's signature and the published hashes are made only on `main`.
- Only the job `publish` may write to the repo, and only on `main`. Only the job `sign` gets the Android key ([spec-apk-signing](spec-apk-signing.md)). Actions, the build images and every dependency are pinned ([guide-dependencies](../guides/guide-dependencies.md)).
- The hashes are in the flake, so replacing a file of a release makes hosts refuse it.

## Decisions
- 2026-12-24: release files with hashes in the flake, not a binary cache: no other service or signing key to trust.
- 2026-12-24: static musl binaries, not Nix builds: those need the exact glibc of the flake's nixpkgs in the host's store.
- 2026-12-24: a branch for hosts, not `main`: it moves only when the files are there, so an update never compiles by surprise.

## See also
- [spec-apk-signing](spec-apk-signing.md)
- [spec-updates](spec-updates.md)
- [guide-dev-setup](../guides/guide-dev-setup.md)
