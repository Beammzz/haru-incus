---
id: guide-dev-setup
type: guide
status: active
tags: [backend, nix, build]
updated: 2026-12-20
summary: Enter the Nix dev shell, run the backend tests and cross-build the hub and agent for aarch64 and x86_64.
---

# Dev setup

## Context
Rust workspace in `backend/` (`protocol`, `server` = `incus-ui`, `agent` = `incus-ui-agent`). Everything runs through the Nix flake.
Flakes only see git-tracked files: `git add` new files before `nix build` or `nix develop`.

## Content
- Dev shell (cargo, clippy, rustfmt, rust-analyzer, flutter, sqlite): `nix develop`
- Tests: `cd backend && cargo test`
- Lint: `cd backend && cargo clippy --all-targets -- -D warnings`
- Native build: `nix build .#hub .#agent` (runs the tests)
- Cross builds, no emulation needed: `nix build .#hub-aarch64 .#agent-aarch64` and `.#hub-x86_64 .#agent-x86_64`
- Check the target: `nix shell nixpkgs#file -c file result*/bin/*` must say `ARM aarch64` or `x86-64`
- Flake outputs exist for `x86_64-linux` and `aarch64-linux` dev machines. The target arch of the machine itself builds natively.
- Config: the hub reads a TOML file, see `Config` in `backend/crates/server/src/config.rs`.

## Decisions
- 2026-12-20: `result*` symlinks and `/backend/target/` are gitignored.
- 2026-12-20: `Cargo.lock` and `flake.lock` are committed so builds are reproducible.
