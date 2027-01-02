---
id: spec-instance-editing
type: spec
status: active
tags: [backend, frontend, agent, incus-api, network, storage, auth]
updated: 2027-01-02
summary: Change an instance after it is made: settings and devices through forms, anything else through YAML.
---

# Instance editing

## Context
- Before this, only memory and CPU limits, the project and attached volumes could be changed, and the Config tab was read-only.
  For the rest Harumi needed `incus-ui-canonical` or a shell on the host.
- First of the four biggest gaps in [reference-feature-gaps](../reference/reference-feature-gaps.md), then [spec-profiles](spec-profiles.md),
  [spec-images](spec-images.md) and [spec-copy-backup](spec-copy-backup.md). Profiles use this editor, so it comes first.
- Facts about Incus here were read in its 7.0.2 source. The VM test (`nix/tests/modules.nix`) tries on a real Incus that
  it refuses a write for another `If-Match`, that a change by form or YAML is written and survives an OCI update,
  and that a port forward added to a running OCI container serves at once. Nothing is tried on a host yet.

## Goals
- Change an instance's settings, devices, cloud-init, profiles and description, on the web and the phone.
- Common changes through forms. No dead end: everything else through "Edit as YAML".

## Non-goals
- Rename, copy, move to a pool ([spec-copy-backup](spec-copy-backup.md)). The pages of profiles ([spec-profiles](spec-profiles.md)).
- Bulk edits. API keys: every new endpoint refuses them (`403 key_forbidden`). (Extra devices while creating were added in 1.4.8 in the Create wizard.)

## Anti-goals (fail even if it works)
- A save drops a setting that the form doesn't show, or overwrites a change made in between.
- Something opens the host without a fresh code.
- A password from env or cloud-init in a log, job, event or list.
- An edit is lost by the next OCI update.

## Decisions
- 2026-12-27, Harumi: forms for the common things plus YAML for the rest.
- 2026-12-27, Harumi: this design and the three after it are approved. How it is built: [plan-instance-editing](../plans/plan-instance-editing.md).

## Approaches
- **A. Forms only:** nothing raw, good on the phone, but anything without a form still needs a shell.
- **B. YAML only:** covers everything with less code, painful on a phone.
- **C. Both (chosen by Harumi).** Most work. The YAML part is an exception to [decision-typed-backend-api](../decisions/decision-typed-backend-api.md):
  it carries Incus's own key names. The hub still parses, checks and writes it; the app never talks to Incus.

## What Harumi sees
Since 1.4.7, the Config tab uses a sectioned layout (left section rail on wide screens, dropdown picker on phones) with one active section at a time and an `Edit as YAML` button:
- `General` (description, profiles)
- `Devices` (with collapsible sub-filters: `Disk`, `Network`, `GPU`, `Proxy`, `Other`)
- `Resources` (CPU, memory, root disk size)
- `Security` (nesting, privileged, delete protection, Secure Boot)
- `Boot` (autostart, priority, delay)
- `Snapshots` (`snapshots.schedule`, `snapshots.schedule.stopped`, `snapshots.expiry`, `snapshots.pattern`; added in 1.5.0)
- `Environment` (`environment.*`, values masked until revealed)
- `Cloud-init` (`cloud-init.user-data`, `cloud-init.network-config`)
- `Other settings` (shown when other non-hidden config keys exist)

Each Edit opens a dialog, on a phone too.

## Settings
- General: description, which profiles and in which order.
- Resources: memory and CPUs (as the limits form of [spec-projects](spec-projects.md)), root disk size (a VM's only grows).
- Boot: autostart (on, off or Incus's `last-state`, which starts an instance that was running), its order and delay.
  Security: nesting, privileged, delete protection; Secure Boot for a VM.
- Snapshots (`1.5.0`): `snapshots.schedule` (cron expression or `@hourly`/`@daily`/`@weekly`/`@monthly`), `snapshots.schedule.stopped`, `snapshots.expiry` (duration such as `7d`, `1M`), and `snapshots.pattern` (naming template). Also reachable from the `Automatic snapshots` card on the Snapshots tab.
- A switch with a value that is neither on nor off, set outside the app, is shown as it is and can be turned on or off.
- Environment: `environment.*`, hidden until shown. Cloud-init: user data and network config, checked as on create (network config is YAML without the `#cloud-config` line); it says that cloud-init acts on the first start.

## Devices
| Device | The form has |
|---|---|
| Disk | root disk size; a volume (today's attach); a folder of the host at a path; a VM's agent config drive (`agent_disk` / `source: agent:config`, toggled from the Screen tab) |
| Network card | network of the instance's project or host bridge, fixed IPv4 on a managed bridge, MAC |
| Port forward | TCP or UDP, host address and port, port inside (the shape the OCI form makes) |
| GPU | all, or one by its PCI address; a built-in one (no PCI address, as in a phone) comes with all, to a container only |
- A device from a profile is marked with its name. "Override" copies it to the instance; removing the copy brings the profile's back.
  "Remove from this instance" adds a `none` device of the same name.
- Other types (USB, unix, TPM, PCI, …) are listed and can be removed; adding or changing one is in YAML. So are a disk of a
  file or block device of the host, which has no path (a VM's ISO), and a GPU with a `gputype` of `mdev`, `mig` or `sriov`.
- A new device's name is 1 to 63 letters, digits, `.`, `_` and `-`. One that is there may have what Incus takes besides
  (`web:80`) and is changed under it; a control character is refused.
- A new folder of the host gets `shift=true` in a container, as an OCI create does, not in a VM. An edit of a folder,
  or an override of a profile's, keeps what it has.

## Edit as YAML
- `description`, `ephemeral`, `profiles`, `config`, `devices`: the instance's own, not what profiles give. All five have to be there;
  one that is missing or left empty is refused, so a section deleted by accident removes nothing. `{}` or `[]` removes all.
- `volatile.*`, `image.*` and `user.incusui.*` aren't shown, can't be set, and are kept by the hub.
- Values are single values, stored as the text that was written: `true`, `2` and `007` stay that. A value left empty
  (`key:`, `~`, `null`) is refused; an empty text is `""`.
- Refused with the line: an unknown top-level key, a key given twice, a device without `type`, anchors, aliases, tags,
  nesting deeper than a device's settings, a second document, bad YAML. No error quotes a value.
- A save refuses a new or changed line end or other control character (tabs in a value are fine), as Incus writes most
  settings line by line into the container's LXC config. More lines are fine in `raw.*`, `cloud-init.*`, `user.*`,
  `security.syscalls.*`, `systemd.credential.*`, `systemd.credential-binary.*`, `smbios11.*`, a VM's `initial.secureboot.*`
  (PEM certificates) and `initial.nvram.*`, and the description. What the instance already has stays.
- Cloud-init isn't checked here, unlike in the form.
- The read is `no-store`, as it can hold passwords. The text sent back fits in a request of 2 MiB.
- Refused as changed meanwhile, the app keeps the typed text. "Keep my text" shows what it is now beside it (under it on a phone),
  and the next Save replaces that with the typed text. "Read again" drops the typed text, after asking.

## Access to the host
- A save that adds or changes something that reaches the host needs a fresh code, by the rule create uses for profiles
  (`gives_host_access`): privileged, `raw.*`, syscall interception, `security.idmap.base`, kernel modules, a disk from a host path,
  and every device that isn't a network card, a volume, or a TCP/UDP port forward. So a GPU asks too. Removing one doesn't.
- The builder's call, to add to that rule: a network card of `nictype` `physical` or `sriov` (it takes a card of the host), and a proxy with
  `bind=instance` (it reaches ports only the host sees; `guest` and `container` are Incus's old names for it). This also
  tightens what API keys may open a shell or files on.
- A network card can take a card of the host without saying so: `network=<name>` of a managed network of type `physical`
  or `sriov`. A save reads the network of every card that it adds or alters, by a profile too, and asks for the code for
  those types. If the network can't be read, nothing is saved. Only saves and moves do this; create, shells and files don't.
- A move to another project asks for the code too, if the instance or its kept version gets more of the host there: the names
  of its profiles and networks can stand for other ones in that project ([spec-projects](spec-projects.md)).
- Known gap: detaching a volume and restoring a snapshot can bring access to the host back without a fresh code, such as that
  of a profile's device which the volume took the place of, or of what the snapshot had.

## Rules
- Every save is a job `instance.config`, sent with the version that was read. The hub reads it again and compares that version itself:
  if it changed in between, the save is refused and read again. An agent without `etag` is `409`, "update HaruIncus on this host first".
- The version the app holds is a digest of what can be edited: description, ephemeral, profiles, own devices and own config without
  the keys that aren't shown. It isn't Incus's ETag (7.0.2, `ETag()` in `driver_common.go`): that also covers `volatile.*`, so a start,
  a stop or a VM agent coming up would refuse a save, and it leaves out the description, so another's would be overwritten.
  An OCI update that changes nothing of it lets a form read before still save.
- The write is made from a read of its own: hidden keys and the check for a fresh code go by it, and its ETag is the `If-Match`.
  What Incus keeps changing between that read and the write makes it refuse too, and saving again works. A description changed in that
  moment goes unnoticed.
- Refused on a kept or unfinished version of an OCI update, and while an update or rollback runs.
- Incus brings up the loopback and network cards of an OCI container when it starts (seen in a VM). Without a card the
  loopback stays down and a port forward reaches nothing; a card added while it runs was down until a restart.
- A running instance takes what Incus can apply live; where it refuses, its message is shown, secrets as `***`:
  env values, cloud-init text, `systemd.credential*` and `smbios11.*`, also as Incus quotes them.
  The forms are to say which changes wait for a restart, for those that were seen to; none does yet (see Open).
- An OCI update copies own config and devices, so edits stay.
- With delete protection on, by itself or a profile, an OCI update is refused at its start ("delete protection is on; turn it off
  to update"), and so is a rollback. An update deletes the kept version, which Incus refuses for a protected one, and it couldn't delete
  the protected new version it had made either: every later update failed until someone used a shell. A rollback only renames,
  which Incus allows with it on (7.0.2: only deleting checks it), and deletes a leftover new version; it is refused as it would
  make the protected one the kept version. An update is also refused while the kept version has it on: roll back, turn it off,
  roll back again. Tried against the fake Incus only.
- In a capped project Incus refuses to take a limit away; its message is shown.
- An offline host: everything is off.

## Order of work
1. Settings. 2. Devices. 3. YAML. One plan.

## Tests that matter
- A save keeps every key and device the form doesn't show. A change in between, of what can be edited, is refused.
- Each thing that reaches the host needs a fresh code, by form and by YAML.
- No secret in jobs, logs or events. Keys get `403`.
- On a real Incus (VM test): add a port forward, then update the OCI container; it is still there.

## Left to the builder
- Endpoints, names of widgets, wording.

## Open
- Which changes a running container and a VM take live: try on `homelab`, then say it here and in the form's hints.
  No form says yet that a change waits for a restart, not even for the network card of an OCI container (see Rules).

## See also
- [spec-backend](spec-backend.md), [spec-create-linux](spec-create-linux.md), [spec-frontend](spec-frontend.md), [spec-storage-networks](spec-storage-networks.md)
