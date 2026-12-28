---
id: spec-copy-backup
type: spec
status: active
tags: [backend, frontend, agent, incus-api, storage, oci]
updated: 2026-12-28
summary: Rename, copy and move instances between pools, export one to your device, and import it again.
---

# Copy and backup

## Context
- None of this can be done in incus-ui. Without it an instance can't be saved off its host.
- Facts about Incus here were read in its 7.0.2 source, not tried on a host.

## Goals
- Rename, copy, and move to another pool, on one host.
- Export an instance to a file on your device, and import such a file on any host.

## Non-goals
- Straight copies or moves to another host (export, then import). Backups kept on a host, and schedules.
- Freeze, pause, rebuild, bulk actions. API keys: every new endpoint refuses them.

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
- On an instance's page, a menu: Rename, Copy, Move to pool, Export. On Instances: "Import".

## Rules
- **Rename:** stopped only. A kept version (`<name>-old`) is renamed with it and its marks follow. A kept or unfinished version
  can't be renamed itself; an unfinished update has to be rolled back first. Pins follow; usage history starts again.
  A rename that was cut short is finished by asking for it again ([spec-backend](spec-backend.md#rename)).
- **Copy:** name, project, pool, with or without snapshots. It isn't started, gets new MAC addresses and none of incus-ui's marks,
  and no fixed IP address on its own network cards. So a copy of an app container can't be updated.
  Its own volumes, host paths, host ports and host hardware would be shared or clash: the form lists each, left out unless ticked.
  What a profile gives comes along, and the form says so. A copy that reaches the host needs a fresh code.
  Snapshots keep their devices, so they can't go along while one holds a device that is left out: tick it, or copy without snapshots.
  A volume can't go into a project that has volumes of its own, and an instance with dependent volumes can't be copied.
- **Move to pool:** only on a host with two or more pools, and stopped. Snapshots and a kept version go along;
  if the second move fails, the first goes back.
- **Export:** with or without snapshots, in the form any pool can import. Attached volumes aren't in it, and the form says so.
  The file holds all files and settings, passwords too, so it needs a fresh code. The size isn't known before;
  the app shows what has come.
- **Import:** a file, a name, a pool. It always needs a fresh code: the file can carry any setting, one that opens the host too,
  and the hub can't check before Incus has made it. The instance is left stopped, with its autostart off so that it doesn't start at the host's next boot. Incus needs the space twice for a moment.
- The imported instance gets a new `volatile.uuid`, not the file's, so it can't be taken for the instance it came from.
  The hub takes incus-ui's marks off, and a MAC that another instance of the host has.
  Its snapshots keep their marks, MACs and `boot.autostart` (restoring one brings them back), and fixed `ipv4.address` / `ipv6.address`
  values on its network cards stay (so the original and the import may not run together).
  A name that is taken, or a volume that the host lacks, is refused with Incus's text.
- Through the proxy about 2.9 MB/s: 10 GB is about an hour. An import needs the app open.
- Rename, copy, move and import are jobs, and take the instance's locks. An export is a download that holds its write lock.

## Order of work
1. Rename, copy, move. 2. Export and import. One plan.

## Tests that matter
- A rename and a copy of an updated OCI container: rollback still works after the rename, and the copy has no marks.
- A cut export fails in the app; a cut import leaves nothing.
- On a real Incus (VM test): export, delete, import, start.

## Left to the builder
- Endpoints, stream names, widgets, wording.

## Open
- Whether a running container exports and copies well enough on btrfs, or both should ask to stop it. Try on `homelab`.
- Whether an imported instance keeps a MAC that stops it starting (the hub clears it either way).

## See also
- [plan-copy-backup](../plans/plan-copy-backup.md), [decision-oci-update-swap](../decisions/decision-oci-update-swap.md), [spec-projects](spec-projects.md), [spec-agent](spec-agent.md)
