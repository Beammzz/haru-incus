# incus-ui

One web dashboard for several independent [Incus](https://linuxcontainers.org/incus/) hosts.
They are shown together like a cluster, but each host keeps its own Incus daemon; Incus clustering isn't used.

A hub (Rust) runs on one host that is always on. A small agent (Rust) runs on every Incus host and dials out to the hub,
so the hosts need no open port for it. The app (Flutter) runs in the browser, on a computer or a phone.

## What it does

- Shows all hosts and their instances in one list, live; start, stop and restart them.
- Instance pages with usage, snapshots, log and config.
- Creates containers from OCI images on `docker.io` and `ghcr.io`, with environment variables, ports, volumes and an entrypoint.
- Updates such a container when its tag has a newer image: the new version is made beside the old one and swapped in, down for some seconds.
  Volumes, address and settings stay. If the new version doesn't stay up, the old one comes back; a good one can be rolled back later.
- Sign-in with a password and a TOTP code, for one user.

Not there yet: shells on instances and hosts, creating from normal Incus images, an Android app, updating the hosts themselves.
The plan is in [docs/specs/spec-v1-overview.md](docs/specs/spec-v1-overview.md).

**Status:** version 0.3, made for the author's own hosts (NixOS, Incus 7.0). It's young: expect changes
between versions. The agent runs as root on each host, so read [docs/specs/spec-agent.md](docs/specs/spec-agent.md) before you install it.

## Install

There are NixOS modules for the hub and the agent. See "Deploy with the NixOS modules" in
[docs/guides/guide-dev-setup.md](docs/guides/guide-dev-setup.md). Put the hub behind a reverse proxy that does HTTPS.

## Develop

`nix develop` has everything. Tests: `cargo test` in `backend/`, `flutter test` in `frontend/`. The same guide has the rest.

- `backend/`: Rust workspace: hub, agent and their shared protocol
- `frontend/`: Flutter app
- `nix/`: NixOS modules and their VM test
- `docs/`: specs, decisions and plans; start at [docs/INDEX.md](docs/INDEX.md)

## Licence

[MIT](LICENSE)
