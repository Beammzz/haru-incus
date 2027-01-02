---
id: spec-instance-actions
type: spec
status: active
tags: [backend, frontend, incus-api, storage, oci]
updated: 2027-01-02
summary: Pause and resume an instance, rebuild it from an image with the old one kept, and act on several at once.
---

# Pause, rebuild and bulk actions

## Context
- The first "Must have" of [reference-feature-gaps](../reference/reference-feature-gaps.md). Today these need the `incus` command on the host.
- A paused (`Frozen`) instance can't be resumed in the app: it offers Start, which Incus refuses as it is already running.
- Facts about Incus here were read in its 7.0.2 source, not tried on a host.

## Goals
- Pause and resume an instance.
- Give a Linux container or VM a fresh system and keep its settings. The old one stays as `<name>-old`, to go back to (chosen by Harumi, 2027-01-02).
- Start, stop, restart, pause, resume or delete several instances at once, on any hosts.

## Non-goals
- Rebuild of an OCI container (Update does that), of a VM made from an ISO without an image, or to an empty disk. A bulk rebuild, and a bulk force stop.
- A pause that survives a reboot of the host.

## Anti-goals (fail even if it works)
- The old system is gone or damaged when a rebuild fails.
- Old and new write to the same volume at the same time.
- A bulk action reaches an instance that isn't in sight.

## Approaches to the rebuild
- **A. Swap, as an OCI update does (chosen).** The new instance is made beside the old one, then takes its name, MACs and place. Down only for the stop and the start; every step can be undone; the code is there (`oci/swap.rs`).
  Costs the space of a second root disk until `<name>-old` is deleted.
- B. Incus's own rebuild. Least to build, but it deletes the disk first and refuses while there are snapshots. Nothing to go back to.
- C. Copy, then B on the original. Keeps the old one, but the original loses its snapshots, and it is down while all of it is copied.

## Pause and resume
- `POST .../actions` takes `freeze` and `unfreeze` too; API keys with `instances: write` may. Tasks say "Pause" and "Resume".
- "Pause" is in the "…" menu of a running instance. A paused one has Resume as its main button instead of Start, then Stop (Incus resumes it first); Restart isn't offered.

## Rebuild: what Harumi sees
- "Rebuild" in the "…" menu of a Linux container or VM: pick an image, from the image server or the host's own. The one it was made from is picked already, if it is still there.
- The dialog says, and asks to type the name:
  - Stays: settings, devices, volumes, IP and MAC addresses. Cloud-init runs again, so what it sets up comes back; what was set by hand doesn't.
  - Files outside a volume and the snapshots stay in `<name>-old`. An older `<name>-old` is deleted, named in the text.
- Afterwards, Overview has a card "Previous system" with "Roll back"; the page of `<name>-old` has "Restore as `<name>`". A rollback swaps the two, so it can be undone too.
- `<name>-old` is deleted like any instance when the space is needed.

## Rebuild: rules
- `POST /hosts/{host}/instances/{name}/rebuild?project= {alias, local}` → `202 {job_id}`, job `instance.rebuild`. People only. The image is checked as for a create: there, right type and architecture.
- Refused with nothing changed, as an update is: paused, ephemeral, a name over 59 characters, a kept or unfinished version, delete protection on, something else in the way at `<name>-old` or `<name>-new`. Also an OCI container.
- The download happens while the old one runs. It starts again only if it ran, and must still run 5 s later, else the old one comes back.
- A clean stop gets 60 s. One that doesn't stop is not forced: the rebuild ends with nothing changed and says to force stop it first. A disk cut off like that is a poor one to go back to.
- **What only one instance may have** moves with the swap, and back in an undo or rollback: a fixed `ipv4.address`, `ipv6.address` or `hwaddr` of its own network card, and a block volume without `security.shared`.
  Incus refuses these on two instances even if one is stopped. It is in the swap itself, so an OCI update of a container with a fixed address gets it too.
- A dependent volume can't move: refused, as for a copy.
- What the new image needs is added as for a create: `security.secureboot=false` and the `agent:config` drive for a VM.
- A kept version is tied to its successor by `user.incusui.successor` (the `volatile.uuid`), as there is no image mark to compare. Rollback, and the rule that a kept version may not start beside its container, go by it too.
- Saved `.rdp` files go on working, as after an update.

## Bulk actions
```
[x] 3 selected   Start 1   Stop 2   Restart 1   Pause 1   Resume 1   Delete 3   Clear
[x] web     homelab   Running
[x] db      phone-1   Paused
[x] test    phone-2   Stopped
```
- Checkboxes in the table, with one for all rows shown. On a phone a long press starts selecting, then a tap selects; Back ends it.
- Each button has the number it applies to and is off at 0. The rest of the selection is skipped. Start skips kept and unfinished versions.
- An instance of an offline host, or a busy one, can't be selected. One that a filter hides is no longer selected.
- Stop and Restart ask once and list the names. Delete lists them too, says which run and are force-stopped, and asks to type how many. Start, Pause and Resume don't ask.
- Each instance is its own job through the endpoints there are, so one failure stops none of the others. All are sent at once. At the end one message: "Stopped 2 of 3", with the reason for each that failed.
- The app does it, not a new endpoint: a list of jobs in the hub would need its own history, progress and rights, for what is a loop.

## Order of work
1. Pause and resume. 2. Bulk actions. 3. Rebuild: what moves with the swap, then the endpoint, then the app. Each can be released by itself.

## To try on a real host
- Pause and resume a container and a VM. Rebuild each with a fixed address, one VM with a block volume; then roll back and forward.

## See also
- [decision-oci-update-swap](../decisions/decision-oci-update-swap.md), [spec-copy-backup](spec-copy-backup.md), [spec-backend](spec-backend.md), [spec-frontend](spec-frontend.md)
