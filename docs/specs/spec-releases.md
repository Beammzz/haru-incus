---
id: spec-releases
type: spec
status: active
tags: [nix, build, updates, rollout]
updated: 2026-12-24
summary: GitHub Actions builds each version once; hosts on the branch `stable` download it instead of compiling.
---

# Releases

## Context
A phone compiles the agent alone in about 14 minutes, and the hub's host needs the hub and the Flutter web app too.
GitHub Actions builds them once per version; a host downloads the files and checks them against hashes in the flake.

## What a release is
- GitHub release `v<version>` with five files: `incus-ui-<arch>-linux` and `incus-ui-agent-<arch>-linux` for `aarch64` and `x86_64`, and `incus-ui-web.tar.gz`.
- The branch `stable`: the released commit plus `nix/release.json` (the version, and each file's SHA-256). Hosts follow it: `github:Beammzz/haru-incus/stable`.
- `nix/release.json` is never on `main`. Without it, or if its version isn't the one in `backend/Cargo.toml`, the flake builds from source.
- The packages `hub-release`, `agent-release` and `web-release` make that choice, and the NixOS modules default to them.
  To compile on a host anyway: `services.incus-ui-agent.package = incus-ui.packages.<system>.agent-nocheck;` (the hub: `hub-nocheck`, and `web` for `settings.web_dir`).

## How one is made (`.github/workflows/release.yml`)
- **Merging a new version into `main` releases it.** The version is the one in `backend/Cargo.toml`; if `stable` has it already, nothing is built.
- Steps: `ci.yml`; the binaries, natively on each arch; the web app; the modules' VM test on both arches with those files; then `.github/scripts/publish.sh`.
- A pull request runs all of it but the publishing.
- Binaries are static (musl, built in the Rust Alpine image), so they don't depend on the host's nixpkgs. The backend tests run against musl first. `RUST_IMAGE` in the workflow is the dev shell's Rust version, pinned by digest: change it when `flake.lock` brings another.
- `publish.sh` makes the release, downloads its files again to hash them, and moves `stable` last. If a run stops early, hosts see nothing: run the failed job again.
- A published release is never changed, and `stable` never goes back to an older version. To undo a bad version, release a newer one; a host can roll back meanwhile.

## Security
- What `stable` points at runs as root on every host. Whoever can push to `main` or `stable`, or change a workflow there, can change it: protect the account and both branches.
- Only the job `publish` may write to the repo, and only on `main`. Actions and the build image are pinned.
- The hashes are in the flake, so replacing a file of a release makes hosts refuse it.

## Decisions
- 2026-12-24: release files with hashes in the flake, not a binary cache: no other service or signing key to trust.
- 2026-12-24: static musl binaries, not Nix builds: those need the exact glibc of the flake's nixpkgs in the host's store.
- 2026-12-24: a branch for hosts, not `main`: it moves only when the files are there, so an update never compiles by surprise.

## See also
- [spec-updates](spec-updates.md)
- [guide-dev-setup](../guides/guide-dev-setup.md)
