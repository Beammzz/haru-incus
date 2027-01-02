---
id: decision-oci-update-swap
type: decision
status: active
tags: [oci, incus-api, architecture, updates]
updated: 2027-01-02
summary: An OCI update makes a new container beside the old one and swaps their names; the old one is kept as rollback.
---

# OCI update: swap, not rebuild

## Context
The first design was snapshot → stop → rebuild in place → start. Incus 7.0.2 can't do that. From its source, and tried on a host with throwaway containers:
- Rebuild deletes the root volume and refuses while the instance has any snapshot, so never right after a snapshot.
- Creating from a tag may use a cached image, up to `images.auto_update_interval` (6 h) old. A pinned alias (`repo:tag@sha256:...`) avoids that.
- An image's fingerprint is a hash of its layer list, not the registry digest. A new image with the same layers but another entrypoint or env
  is taken for the cached one, unless that one is deleted first.
- `oci.entrypoint`, `oci.cwd`, `oci.uid` and `oci.gid` are copied from the image into the instance config at create, and a rebuild fills in only missing ones.
  So a rebuild would run the new image with the old entrypoint. The image's env isn't copied; it's read at every start.
- An instance can't start while another one, even stopped, has the same MAC. A running instance can't be renamed.

## Options
- **Swap (chosen):** create the new container beside the running one, stop the old one, move the MAC, swap names, start.
  Snapshots stay with the old one. The download happens while the old one runs: about 8 s down on the slowest host. Any failure can be undone.
  Cost: the last version stays as a stopped `<name>-old` instance.
- **Copy, then rebuild:** the copy is the backup and the original loses its snapshots. Down during the download. Not chosen.
- **Rebuild, no rollback:** nothing to go back to when the new image is broken. Not chosen.

## Decisions
- 2027-01-02: The swap also moves what Incus refuses on a second instance, even a stopped one: a fixed address or MAC of a card, and an unshared block volume. Until now an update of a container with a fixed address failed at the create.
  Each version keeps its own in a mark, and doesn't get the other's: a rollback is to bring back what worked. Found in the source of 7.0.2, not tried on a host yet.
- 2026-12-26: In a project with a cap on memory or CPUs, a version that isn't in use is parked: Incus adds up the limits of stopped instances too, so two versions don't fit in a cap that is given out. It gets the least that Incus takes,
  1 byte and 1 CPU, and its own limits go into a mark. A raised cap during the swap was the other way: a hub that dies then leaves the project without its limit. Not tried on a host yet.
- 2026-12-22: A crashed container is renamed, deleted or started only once Incus has cleaned up after it. LXC's stop hooks carry the name the container had when it started, and incusd looks it up by that name
  when they arrive, after it already reads `Stopped`. An undo that renamed at once had the hook of the new version lock the old one, and would have had it take the devices of a running one.
  While a hook works, Incus reads the instance as `Running` and refuses a rename, delete or start as such; only a `PATCH` says that it is busy. Hence the empty `PATCH` before a container counts as running.
  The exception is a hook that comes before a failing start has ended: it takes over the lock of the start, which then ends it, and cleans up without one while the container reads `Stopped`.
  No field shows that, so every failed start is given 5 s.
- 2026-12-22: While a swap runs, the hub refuses other writes on the three names, so that none hits an instance under a name it has just got. In memory is enough: a dead hub starts none.
  In an update the container itself is locked only after the download, so that it can be stopped meanwhile.
- 2026-12-22: A kept or unfinished version isn't started beside its container (same volumes), and its snapshots aren't restored (the old config brings back its MAC and drops the marks). Rolling back is the way.
- 2026-12-22: The marks are written before anything else changes and removed last: the hub may die at any point, and what a repair needs (name, MACs, autostart, whether it ran) must then be on the host.
- 2026-12-22: Swap, keeping only the latest old version, chosen by Harumi.

## See also
- [spec-backend](../specs/spec-backend.md), [plan-phase-3-oci](../plans/plan-phase-3-oci.md)
