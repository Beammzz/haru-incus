---
id: spec-updates
type: spec
status: active
tags: [updates, nix, agent, deploy, rollout]
updated: 2026-12-23
summary: Update button in the UI: hosts switch to prebuilt NixOS systems from a binary cache, one at a time.
---

# Updates from the UI

## Context
- Harumi chose an "Update" button in the UI (2026-12-20) over nightly auto-upgrades or laptop-only deploys.
- Hosts are NixOS, and the agent and hub ship as NixOS modules from this repo's flake.
- Hosts can't evaluate or build their own configs: phones are slow, and some inputs only exist
  where the build happens (for example, a phone's kernel modules). So hosts only **download and switch** to a system built elsewhere.

## Flow
1. **Publish** (laptop now, CI later): build every host's NixOS system (`toplevel`) from the host-config repo,
   push the closures to the binary cache, then write the manifest (below) and commit it to the host-config repo.
   A `publish` script does all of it.
2. **Hub** checks the manifest every 10 min and on demand. A host whose running system differs from its manifest entry
   shows "Update available" with the new `rev`, the date and the incus-ui version.
3. **Button** (per host, or "Update all"): the hub sends `host.update {store_path}` to the agent. The agent:
   1. `nix-store --realise <store_path>` (downloads from the cache, signature checked),
   2. `nix-env -p /nix/var/nix/profiles/system --set <store_path>`,
   3. `<store_path>/bin/switch-to-configuration switch`,
   4. streams the log to the UI and reports the result.
4. **Health check**: the agent must reconnect (it restarts if its own package changed) and report the new
   `system` path within 3 min. Otherwise the update is marked failed.
5. **Rollback** button: switch to the previous system generation, the same way.

## Manifest
- `deploy/manifest.json` in the host-config repo (planned: Harumi's repo, to be public after a credentials cleanup):
  `{rev, built_at, incus_ui_version, hosts: {<host>: {system: "/nix/store/...", kernel: "/nix/store/..."}}}`.
- The hub reads it from a configured `manifest_url` (for example, a raw GitHub URL) or a local file.
  A token is optional, only needed if the repo is private. No secrets may go in the manifest or host configs, because the repo will be public.
- Integrity comes from Nix: agents accept only paths signed by the cache key in `trusted-public-keys`.

## "Update all" order
- One host at a time, stopping at the first failure.
- The hub accepts agents running its own protocol version or one older, never a newer one. Hub version N+1 must still speak N.
- So if the release raises `PROTOCOL_VERSION`, the hub's own host goes first, and is rolled back last: an agent that is newer than its hub is refused,
  and its host shows `error`. Otherwise the hub's own host goes last.

## Kernel changes
- If the new `kernel` differs from the running one, the UI shows "reboot needed" after the switch.
- Phones boot from a flashed boot image, so a kernel change on them needs the manual reflash steps
  (in each phone's own docs). The UI says so and offers no reboot for that host.
- x86 hosts with a normal boot loader: a Reboot button (agent op `host.reboot`, needs a fresh TOTP).

## Pieces
- Binary cache: Attic on `homelab`, reached over the LAN or NetBird, private. Each host gets its pull token
  and the cache's public key through its NixOS config (token in a root-only file, never in the store).
- Agent ops: `host.update`, `host.rollback`, `host.reboot`, `host.generations`. `hello` also reports
  `system` (the running `/run/current-system`) and `booted_kernel`.
- Hub API: `GET /updates` (manifest + status per host), `POST /hosts/{host}/update`, `POST /hosts/{host}/rollback`,
  `POST /updates/rollout` (update all), `POST /hosts/{host}/reboot`. All return jobs. Updating needs a fresh TOTP.

## Open
- The host-config repo is being cleaned up to go public. Until then, `publish` runs from the local folders
  and writes the manifest to the hub's `manifest_url` file.
- CI builds need the phones' kernel modules to be fetchable (for example, from the cache) instead of a laptop path.
  Until then, publishing runs on the laptop.

## See also
- [spec-agent](spec-agent.md), [spec-backend](spec-backend.md)
