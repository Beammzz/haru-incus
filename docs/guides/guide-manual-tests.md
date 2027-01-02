---
id: guide-manual-tests
type: guide
status: active
tags: [frontend, backend, agent, android, web, incus-api, storage, oci, network]
updated: 2027-01-02
summary: Checklist of manual tests to run on real Incus hosts, in a browser, and on Android.
---

# Manual test checklist

Checks that cannot be verified by unit tests alone and should be run by hand on real Incus hosts, a browser, and an Android phone.

## Copy, backup, rename, pool move & cross-host migration
- [ ] **Export → delete → import → start** an instance, on **both web and Android** (check progress on Android and that saved files are complete).
- [ ] **Kept version isolation on import:** export a container that has a kept rollback version, import it under another name, rename the import, and confirm the **original** can still roll back.
- [ ] **Backup import (`X-Incus-copy: true`):** import an exported `.tar.gz` and confirm Incus accepts it without the `volatile.uuid` error.
- [ ] **Rename and copy an updated OCI container:** rename it and confirm rollback still works under the new name; copy it and confirm the copy has no `user.incusui.*` marks.
- [ ] **Copy with an attached volume left unticked:** confirm the copy does not have the volume.
- [ ] **Move an instance to another pool** on a host with two or more pools.
- [ ] **Move to pool aggregate-limit note:** when a project's limit (`limits.cpu`, `limits.memory`, `limits.disk`) is full, confirm the dialog shows the temporary-copy hint.
- [ ] **Cross-host migration (copy & move):** migrate an instance to another online host (with and without `snapshots`, and with `delete_source: true` on a stopped instance), confirm autostart is off and MACs do not clash, and confirm the source is deleted only after destination creation succeeds.
- [ ] **Running container export/copy on real Incus (btrfs):** confirm both produce a usable backup/copy.
- [ ] **Imported instance startup:** confirm it starts cleanly without a MAC conflict (note that fixed `ipv4.address` / `ipv6.address` values stay as imported).

## Pause, rebuild & bulk actions
- [ ] **Pause and resume** a container and a VM: the app says Paused, and both go on where they were.
- [ ] **Rebuild a container and a VM with a fixed IP address:** settings, volumes and the address stay, the files of the old system are in `<name>-old`. Then roll back, and forward again; see whether cloud-init ran again on the old one.
- [ ] **Rebuild a VM that has a block volume:** the volume is on the new system, and back on the old one after a rollback.
- [ ] **Rebuild a VM that ignores the shutdown:** after 60 s it says to force stop it first. The VM still runs and has no `user.incusui.*` keys; after a force stop it can be edited and rebuilt.
- [ ] **Update an OCI container with a fixed IP address:** it keeps the address (before this, Incus refused the update).
- [ ] **Bulk actions:** select several instances in a browser and on a phone (long press), stop, start and delete them; one that fails doesn't stop the others.

## Snapshot lifecycle
- [ ] **Expiry, rename, bulk delete & copy from snapshot:** create a snapshot with an expiry, edit/clear its expiry, rename it, copy an instance from it, and bulk-delete multiple selected snapshots.
- [ ] **Automatic snapshots schedule:** edit `snapshots.schedule`, `snapshots.schedule.stopped`, `snapshots.expiry`, and `snapshots.pattern` from both the Snapshots tab card and Config → Snapshots.

## Instance editing, Create wizard & host images
- [ ] **Create wizard:** create OCI, Linux container, Linux VM, and ISO VM instances through the step-by-step wizard (multi-profile, extra devices, raw config, enriched image picker).
- [ ] **Edit an instance (sectioned Config):** add a port forward, then make an edit that requires a fresh TOTP code (for example, a host path or privileged setting).
- [ ] **Upload & download host images:** test both a single-file image and a two-file image (`metadata` + `rootfs`), then download them again on web and Android.
- [ ] **Publish & create:** publish a stopped instance as an image, then create a new instance from that image.

## Host power, VM agent drive, pop-out terminals & RD Gateway
- [ ] **Host power controls:** trigger Reboot and Shut down from a host's Overview Power card (with fresh TOTP).
- [ ] **VM agent drive button:** on a VM's Screen view, toggle `Add agent drive` / `Remove agent drive` (`agent:config`).
- [ ] **Pop-out terminals & web clipboard:** pop out an instance Shell/Console/Screen and a host shell on web, confirm `Ctrl+V` paste works without a browser prompt, and confirm session entries appear in the Tasks bar.
- [ ] **RD Gateway:** download a 5-minute quick-connect `.rdp` and a saved revocable `.rdp`, connect via `mstsc` / Windows App / FreeRDP over HTTPS, then revoke the saved token while connected and confirm the tunnel closes immediately. The saved one asks for a new code. Log out while on a quick-connect: it closes within about 5 s.

## Auto-firewall & Dashboard battery
- [ ] **Auto-firewall (host-bound proxy):** add a non-loopback `proxy` device on a running instance and confirm it is reachable from the LAN without editing the host's NixOS firewall config.
- [ ] **Auto-firewall cleanup:** stop the instance or remove the port forward and confirm the rule is removed from `incus-ui-proxy` / `INCUS_UI_PROXY`.
- [ ] **Dashboard battery graph:** confirm the **Battery** graph box appears alongside CPU/Memory/Network only for hosts with a system battery, updates over time across ranges (`Live`, `1 h`, `24 h`, ...), shows the status (`Charging` / `Discharging`) on the host row, and hides hosts without a battery.

## App & Android regression checks
- [ ] **Android refused download (`DocumentsChannel.kt`):** trigger a refused image download or export and confirm it does not crash or leave an empty file.
- [ ] **Rename redirect:** with two instances sharing a name in different projects, rename one and confirm only that project's page redirects.
- [ ] **Environment edit lock:** while saving in the Environment section, confirm focused fields cannot accept typing.
- [ ] **Edit image merge:** open Edit on an image, add an alias elsewhere, edit only the description and save — confirm the new alias is kept.
- [ ] **Copy dialog network error:** when networks fail to load, confirm the error message is shown.
- [ ] **Limits dialog failure:** when saving limits from the Config tab fails, confirm the Config tab refreshes.

## See also
- [plan-copy-backup](../plans/plan-copy-backup.md), [spec-copy-backup](../specs/spec-copy-backup.md), [spec-rdp-gateway](../specs/spec-rdp-gateway.md), [spec-agent](../specs/spec-agent.md)
