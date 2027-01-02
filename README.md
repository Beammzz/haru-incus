# HaruIncus

One web dashboard for several independent [Incus](https://linuxcontainers.org/incus/) hosts.
They are shown together like a cluster, but each host keeps its own Incus daemon; Incus clustering isn't used.

A hub (Rust) runs on one host that is always on. A small agent (Rust) runs on every Incus host and dials out to the hub,
so the hosts need no open port for it. The app (Flutter) runs in the browser, on a computer or a phone, and as an Android app.

## What it does

- Shows all hosts and their instances in one list, live; start, stop and restart them.
- A dashboard with what needs attention, and graphs of CPU, memory, network and host battery for up to 90 days. Prometheus can read the numbers too
  ([docs/guides/guide-prometheus.md](docs/guides/guide-prometheus.md)).
- Start, stop, pause or delete several instances at once. Rebuild one from a fresh image; the old system is kept to roll back to.
- Instance pages with usage, snapshots (expiry, rename, bulk delete, automatic snapshot schedules, copy from snapshot), log, sectioned config editing (settings, devices and YAML), and rename, copy, move to another pool, migrate to another host, export and import.
- Opens a shell or the text console of an instance, and a shell on a host, with pop-out windows on the web. A host shell asks for a new TOTP code first, unless you just gave one.
- Shows the screen of a VM, with mouse, touch, keyboard, and a toggle for the VM's `agent:config` drive.
- Connects native RDP clients (`mstsc`, Windows App, FreeRDP) to running instances over HTTPS via a built-in Microsoft RD Gateway, with 5-minute quick-connect and saved revocable `.rdp` files ([docs/specs/spec-rdp-gateway.md](docs/specs/spec-rdp-gateway.md)).
- Browses the files of instances and hosts: upload, download, rename, delete, edit small text files. A host's files ask for a code like its shell.
- Step-by-step Create wizard for Linux containers, VMs (from [images.linuxcontainers.org](https://images.linuxcontainers.org), host images, or ISOs) and OCI containers (`docker.io`, `ghcr.io`), with ordered profiles, limits, extra devices, ports, volumes, raw config, and cloud-init (two-way Fields ↔ YAML, saved snippets, and live Debian/Ubuntu/Alpine package checks).
- Automatically opens host firewall ports (`nftables` / `iptables`) for running instances' non-loopback `proxy` devices.
- Manages the volumes, ISOs, S3 buckets and networks of every host. S3 and preseeded networks need a look at the host's flake
  ([docs/guides/guide-dev-setup.md](docs/guides/guide-dev-setup.md#storage-and-networks)).
- Manages profiles (list, create, edit, copy, rename, delete), host images (list, edit, delete, publish, upload, download), and Incus projects with memory, CPU and disk limits and moving instances between them.
- Updates OCI containers when their tag has a newer image: the new version is made beside the old one and swapped in, down for some seconds.
  Volumes, address and settings stay. If the new version doesn't stay up, the old one comes back; a good one can be rolled back later.
- Updates the hosts themselves, if you turn it on: each NixOS host builds and switches to its own flake, only HaruIncus or every input, with a preview
  first and a live log. One host or all in turn, stopping at the first failure. A host that can't reach the hub after an update goes back by itself; or go back to an earlier generation, reboot or shut down a host.
- Sign-in with a password and a TOTP code, for one user.
- API keys for scripts and AI agents, with per-area and per-host permissions changeable while in use, activity log, and hub/agent journal logs ([docs/guides/guide-agent-api.md](docs/guides/guide-agent-api.md)).

What it is for, and what it leaves out: [docs/specs/spec-v1-overview.md](docs/specs/spec-v1-overview.md).

**Status:** version 1.7, made for the author's own hosts (NixOS, Incus 7.0). It's young: expect changes
between versions. The agent runs as root on each host, so read [docs/specs/spec-agent.md](docs/specs/spec-agent.md) before you install it.

## Install

There are NixOS modules for the hub and the agent. Step by step, for hosts that run unattended:
[docs/guides/guide-redeploy.md](docs/guides/guide-redeploy.md). If something breaks later: [docs/guides/guide-recovery.md](docs/guides/guide-recovery.md).
Every option, and building it yourself: [docs/guides/guide-dev-setup.md](docs/guides/guide-dev-setup.md).

The Android app (arm64) is in each [release](https://github.com/Beammzz/haru-incus/releases) from 1.0.3 on. To build it yourself and sign it with your
own key, see "Build the Android app" in the same guide.

## Develop

`nix develop` has everything. Tests: `cargo test` in `backend/`, `flutter test` in `frontend/`. The same guide has the rest.

- `backend/`: Rust workspace: hub, agent and their shared protocol
- `frontend/`: Flutter app
- `nix/`: NixOS modules and their VM test
- `tools/apk/`: scripts that build and sign the Android app
- `docs/`: specs, decisions and plans; start at [docs/INDEX.md](docs/INDEX.md)
- `DESIGN.md`: how the app looks, and its design tokens

## Licence

[MIT](LICENSE)
