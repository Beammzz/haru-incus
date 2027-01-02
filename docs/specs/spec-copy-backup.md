---
id: spec-copy-backup
type: spec
status: active
tags: [backend, frontend, agent, incus-api, storage, oci]
updated: 2027-01-02
summary: Rename, copy, move instances between pools or hosts, export to your device, and import again.
---

# Copy and backup

## Context
- None of this can be done in HaruIncus. Without it an instance can't be saved off its host.
- Facts about Incus here were read in its 7.0.2 source, not tried on a host.

## Goals
- Rename, copy (including from a snapshot), and move to another pool, on one host.
- Export an instance to a file on your device, and import such a file on any host.
- Migrate (copy or move) an instance to another independent host by streaming `backup.export` into `backup.import` through the hub (`1.5.0`).

## Non-goals
- Backups kept on a host, and backup schedules.
- Pause, rebuild, bulk actions: see [spec-instance-actions](spec-instance-actions.md). API keys: every new endpoint refuses them.

## Anti-goals (fail even if it works)
- Two instances write to the same volume without Harumi having chosen it.
- A cut export looks like a whole one. A broken import leaves half an instance.
- A kept version of an OCI container loses its tie to its container.

## Approaches to export
- **A. Stream from Incus to the device (builder's call).** Incus 7.0.2 can send a backup without keeping it
  (`POST .../backups` with `Accept: application/octet-stream`). Nothing to clean up, no second copy on the host.
- B. Make a backup on the host, then download it: can be resumed, but needs the space twice and something to delete it.
- With A, Incus can end a failed export cleanly, so the agent asks for it uncompressed, checks that the archive has its end,
  and compresses it itself. Without that check a half file would look whole.

## What Harumi sees
- On an instance's page, a menu: Rename, Copy, Move to pool, Migrate to host, Export. On Snapshots: Copy from snapshot. On Instances: "Import".

## Rules
- **Rename:** stopped only. A kept version (`<name>-old`) is renamed with it and its marks follow. A kept or unfinished version
  can't be renamed itself; an unfinished update has to be rolled back first. Pins follow; usage history starts again; saved `.rdp` files stop working ([spec-rdp-gateway](spec-rdp-gateway.md)).
  A rename that was cut short is finished by asking for it again ([spec-backend](spec-backend.md#rename)).
- **Copy:** name, project, pool, with or without snapshots, or from a specific `snapshot` (in which case `snapshots` must be false). It isn't started, gets new MAC addresses and none of incus-ui's marks,
  and no fixed IP address on its own network cards. So a copy of an app container can't be updated.
  Its own volumes, host paths, host ports and host hardware would be shared or clash: the form lists each, left out unless ticked.
  What a profile gives comes along, and the form says so. A copy that reaches the host needs a fresh code.
  Snapshots keep their devices, so they can't go along while one holds a device that is left out: tick it, or copy without snapshots.
  A volume can't go into a project that has volumes of its own, and an instance with dependent volumes can't be copied.
- **Move to pool:** only on a host with two or more pools, and stopped. Snapshots and a kept version go along;
  if the second move fails, the first goes back.
- **Migrate to host (`1.5.0`):** `POST /api/v1/hosts/{host}/instances/{name}/migrate` streams `backup.export` on the source agent directly into `backup.import` (without upfront `size`, terminated by an empty frame) on the destination agent through the hub with backpressure (`512 KiB` unwritten window).
  Needs a fresh TOTP code (person only, no API keys). Destination instance gets a fresh `volatile.uuid` (`X-Incus-copy: true`), is left stopped with `boot.autostart=false`, `user.incusui.*` stripped, and clashing MAC addresses cleared. Attached volumes aren't included.
  With `delete_source: true` (move): requires the source to be stopped, not a kept/unfinished version, and to have no sibling `-old`/`-new` version; takes an exclusive source claim + destination import claim; deletes the source (and revokes its RD Gateway tokens) only after the destination import and cleanup succeed.
- **Export:** with or without snapshots, in the form any pool can import. Attached volumes aren't in it, and the form says so.
  The file holds all files and settings, passwords too, so it needs a fresh code. The size isn't known before;
  the app shows what has come.
- **Import:** a file, a name, a pool. It always needs a fresh code: the file can carry any setting, one that opens the host too,
  and the hub can't check before Incus has made it. The instance is left stopped, with its autostart off so that it doesn't start at the host's next boot. Incus needs the space twice for a moment.
- The imported instance gets a new `volatile.uuid`, not the file's, so it can't be taken for the instance it came from.
  The hub takes HaruIncus's marks off, and a MAC that another instance of the host has.
  Its snapshots keep their marks, MACs and `boot.autostart` (restoring one brings them back), and fixed `ipv4.address` / `ipv6.address`
  values on its network cards stay (so the original and the import may not run together).
  A name that is taken, or a volume that the host lacks, is refused with Incus's text.
- Through the proxy about 2.9 MB/s: 10 GB is about an hour. An import needs the app open.
- Rename, copy, move, migrate and import are jobs, and take the instance's locks. An export is a download that holds its write lock.

## Order of work
1. Rename, copy, move. 2. Export and import. 3. Cross-host migrate (added in 1.5.0).

## Tests that matter
- A rename and a copy of an updated OCI container: rollback still works after the rename, and the copy has no marks.
- A cut export fails in the app; a cut import leaves nothing.
- Cross-host migrate copy & move: destination cleanup runs before deleting source; source stays intact on failure.
- On a real Incus (VM test): export, delete, import, start.

## Left to the builder
- Endpoints, stream names, widgets, wording.

## Open
- Real-host verification checklist for running btrfs exports/copies, imported MAC cleanup, and cross-host migration lives in [guide-manual-tests](../guides/guide-manual-tests.md).

## See also
- [plan-copy-backup](../plans/plan-copy-backup.md), [decision-oci-update-swap](../decisions/decision-oci-update-swap.md), [spec-projects](spec-projects.md), [spec-agent](spec-agent.md)
