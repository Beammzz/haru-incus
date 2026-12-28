---
id: guide-manual-tests
type: guide
status: active
tags: [frontend, backend, agent, android, web, incus-api, storage, oci, network]
updated: 2026-12-28
summary: Checklist of manual tests to run on real Incus hosts, in a browser, and on Android.
---

# Manual test checklist

Checks that cannot be verified by unit tests alone and should be run by hand on real Incus hosts, a browser, and an Android phone.

## Copy, backup, rename & pool move
- [ ] **Export → delete → import → start** an instance, on **both web and Android** (check progress on Android and that saved files are complete).
- [ ] **Kept version isolation on import:** export a container that has a kept rollback version, import it under another name, rename the import, and confirm the **original** can still roll back.
- [ ] **Backup import (`X-Incus-copy: true`):** import an exported `.tar.gz` and confirm Incus accepts it without the `volatile.uuid` error.
- [ ] **Rename and copy an updated OCI container:** rename it and confirm rollback still works under the new name; copy it and confirm the copy has no `user.incusui.*` marks.
- [ ] **Copy with an attached volume left unticked:** confirm the copy does not have the volume.
- [ ] **Move an instance to another pool** on a host with two or more pools.
- [ ] **Move to pool aggregate-limit note:** when a project's limit (`limits.cpu`, `limits.memory`, `limits.disk`) is full, confirm the dialog shows the temporary-copy hint.
- [ ] **Running container export/copy on real Incus (btrfs):** confirm both produce a usable backup/copy.
- [ ] **Imported instance startup:** confirm it starts cleanly without a MAC conflict (note that fixed `ipv4.address` / `ipv6.address` values stay as imported).

## Instance editing & host images
- [ ] **Edit an instance:** add a port forward, then make an edit that requires a fresh TOTP code (for example, a host path or privileged setting).
- [ ] **Upload & download host images:** test both a single-file image and a two-file image (`metadata` + `rootfs`), then download them again on web and Android.
- [ ] **Publish & create:** publish a stopped instance as an image, then create a new instance from that image.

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
- [plan-copy-backup](../plans/plan-copy-backup.md), [spec-copy-backup](../specs/spec-copy-backup.md), [spec-agent](../specs/spec-agent.md)
