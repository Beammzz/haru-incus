---
id: spec-v1-overview
type: spec
status: active
tags: [overview, scope, roadmap, oci, auth, agent]
updated: 2027-01-01
summary: v1 design: what HaruIncus is for, goals and non-goals, chosen architecture, v1 scope and phases.
---

# HaruIncus v1: overview

## Context
- Harumi runs several standalone Incus hosts and uses `incus-ui-canonical`.
- Harumi likes its look, but it has two problems:
  - It can't create or update OCI containers.
  - Every device needs a trusted client certificate.
- HaruIncus replaces it: one login, all hosts in one view, OCI as a first-class feature.
- One user (Harumi). Reachable from the public internet. Clients: web and Android.

## Goals
- Every host and every instance (container, VM, OCI) in one view, with host online/offline status.
- Day-to-day actions: start, stop, restart, snapshots, inspect state.
- OCI: launch from `ghcr.io` or `docker.io`, and update to a newer image in one tap (pull, then swap containers, keeping the old one).
- Shell into instances and into the hosts themselves (like Proxmox's node shell), in the browser and on the phone.
- Sign in from any device with a password and a TOTP code. No client certificates on devices.
- One host offline never breaks the rest of the UI.

## Non-goals (v1)
- Incus clustering, failover or moving instances between hosts. (Cross-host copy/move streamed through the hub was added in 1.5.0: [spec-copy-backup](spec-copy-backup.md); Incus clustering and failover stay out.)
- Building images. Harumi pushes images to `ghcr.io`; HaruIncus only pulls.
- VGA/SPICE graphical consoles. Only the text console and exec shell. (Added after v1: [spec-screen](spec-screen.md).)
- Multiple users, roles, Incus projects other than `default`.
- iOS, desktop apps (Windows desktop maybe later).
- Managing storage pools or networks beyond picking them. (Volumes, ISOs, buckets and bridges were added after v1: [spec-storage-networks](spec-storage-networks.md); pools stay out. Profiles came later too: [spec-profiles](spec-profiles.md).)
- Host features beyond the shell and basic stats (Samba, file browser): v2, through the agent. (The file explorer is there: [spec-files](spec-files.md).)

## Anti-goals (fail even if it works)
- Needing a cert or any per-device setup on a phone or browser.
- A dead host making pages hang or error.
- Heavy on `phone-1` (Android phone, aarch64, 8 cores, 7.3 GB RAM).
- Losing an OCI container's env, ports or volumes on update.

## Architecture
```
browser / Android app ──HTTPS──▶ incus.example.com  (NetBird Reverse Proxy, beta, on a VPS)
                                     │ NetBird tunnel
                                     ▼
                  phone-1: hub (Rust backend)  :8484 app API + web   :8485 agents (mTLS)
                                     ▲  agents dial out over NetBird, one WebSocket each
                  ┌──────────────────┼──────────────────┐
        agent on homelab  agent on phone-1  agent on phone-2   (+ later hosts)
                  │ unix socket       │                  │
                Incus               Incus              Incus
```
- Hub + agent, like Beszel. Each host runs `incus-ui-agent`, which talks to the local Incus over its unix socket
  and opens host shells. No Incus trust tokens and no `:8443` needed.
- The hub exposes its own typed API to the app (approach B below) and serves the Flutter web build at `/`.
- Details: [spec-backend](spec-backend.md), [spec-agent](spec-agent.md), [spec-frontend](spec-frontend.md).

## Approaches considered
- **A. Pass-through proxy:** forward `/hosts/{h}/1.0/...` to Incus, plus a few combined endpoints.
  Small backend, and new Incus features work for free. Not chosen.
- **B. Typed backend API (chosen by Harumi):** every action is its own Rust endpoint.
  More code, but the backend controls exactly what's allowed and the app never sees raw Incus.
  See [decision-typed-backend-api](../decisions/decision-typed-backend-api.md).
- Direct app → Incus: ruled out. It needs certs on every device, the very thing Harumi wants gone.
- Server-rendered web with a separate mobile app: ruled out. It breaks web/Android parity.
- Host access: agent for everything, chosen by Harumi over SSH from the hub or an optional agent.
  See [decision-host-agent](../decisions/decision-host-agent.md).

## v1 scope
1. Login: password + TOTP, sessions, rate limits.
2. Hosts: add by enrolling an agent (token + one command on the host), remove, live status and basic stats.
3. Instances: list across hosts, detail, start/stop/restart/force-stop, delete.
4. Snapshots: list, create, restore, delete.
5. OCI: create (image, tag, env, ports, volumes), check for a newer digest, update by swapping containers.
6. Shell: instance exec and text console, and host shell (needs a fresh TOTP), in web and Android.
7. Live updates: merged event stream from all hosts.
8. Create LXC containers and VMs from the `images:` server, with limits, profile, network and cloud-init ([spec-create-linux](spec-create-linux.md)).
9. Updates: an Update button that has each host build and switch to its own NixOS flake, with rollback ([spec-updates](spec-updates.md)).

## Phases
| # | Phase | Done when |
|---|-------|-----------|
| 0 | Proxy spike | A WebSocket through `incus.example.com` stays open for 10 min idle and survives 100 KB/s of data. |
| 1 | Core | Agents enrolled on all 3 hosts. Log in on web, see all hosts and instances, start and stop them. |
| 2 | Live + detail | Instance detail page, snapshots, live state through events. |
| 3 | OCI | Launch a ghcr image with env, ports and a volume, then update it with data kept. |
| 4 | Shell | Instance and host shells usable on web and on the Android phone (extra keys row). |
| 5 | Ship | Images: create form, NixOS modules (hub + agent), signed Android APK, docs. |
| 6 | Updates | Check, preview, Update/Rollback buttons, live log, Update all. Updating all 3 hosts from the phone works. |

All phases are done since 2026-12-24.

After v1: [API keys](spec-api-keys.md) (1.1.0), the [file explorer](spec-files.md) and the [screen of a VM](spec-screen.md) (1.2.0), the [redesign](spec-redesign.md) with [metrics](spec-redesign-metrics.md), [storage and networks](spec-storage-networks.md), [projects](spec-projects.md), [instance editing](spec-instance-editing.md), [profiles](spec-profiles.md), [host images](spec-images.md), [copy and backup](spec-copy-backup.md), auto-firewall and host battery telemetry (1.4.2–1.4.3), host power controls and VM `agent:config` drive toggle (1.4.4), [RD Gateway](spec-rdp-gateway.md) (1.4.5–1.4.6), sectioned config and pop-out terminals (1.4.7), the step-by-step Create wizard and enriched image picker (1.4.8–1.4.9), and snapshot lifecycle automation and cross-host migration (1.5.0).

OCI comes before the shell because it's Harumi's main pain with the current UI.

## Decisions
- 2026-12-20: Stack is Rust backend + Flutter (web and Android). Chosen by Harumi.
- 2026-12-20: Public access goes through NetBird's Reverse Proxy at `incus.example.com`. Harumi has proxied a Proxmox dashboard through it before.
- 2026-12-20: OCI is pull-only. Images come from `ghcr.io` (assumed public).
- 2026-12-20: Typed backend API (B), chosen by Harumi over pass-through (A).
- 2026-12-20: Every host runs an agent that dials out to the hub; all access goes through it (Harumi, like Beszel).
- 2026-12-22: OCI updates swap containers instead of rebuilding ([decision-oci-update-swap](../decisions/decision-oci-update-swap.md)).
- 2026-12-20: Updates go through a button in the UI (Harumi). Hosts switch to prebuilt systems from a cache (replaced on 2026-12-23: each host builds its own flake, [spec-updates](spec-updates.md)).
- 2026-12-20: The repo is public and separate. Real addresses, domains and host logins stay in gitignored `local/`.
- 2026-12-20: The UI's layout follows `incus-ui-canonical` (Harumi likes it), with an all-hosts view and an OCI path added.

## Open
- Are any ghcr images private? If yes, the hosts need a pull credential (see spec-backend, OCI).

## See also
- [reference-hosts](../reference/reference-hosts.md)
