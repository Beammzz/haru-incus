---
id: reference-feature-gaps
type: reference
status: active
tags: [frontend, backend, incus-api, overview]
updated: 2026-12-30
summary: What incus-ui-canonical and Incus have that incus-ui doesn't, sorted by priority; read before picking a feature and update whenever a feature lands.
---

# Feature gaps against incus-ui-canonical and Incus

## Context
- Compared against `zabbly/incus-ui-canonical` (`2ac4a0a`), `canonical/lxd-ui` (`0f0d9c3`), and the Incus CLI / REST API as of `haru-incus` 1.4.9 (2026-12-30).
- Sorted by priority (`Must have`, `Nice to have`, `Can wait`, `Left out on purpose`) so it is clear what to build next.
- **Maintenance rule**: whenever a new feature is added or a gap is closed, remove/update its line here and bump `updated:` in the same commit.

## Must have
- **Snapshots — lifecycle & automation**: schedules & retention (`snapshots.schedule`, `snapshots.expiry`, `snapshots.pattern`), per-snapshot expiry, rename/edit, bulk delete, and **create an instance from a snapshot**.
- **Instances — core actions**: **freeze / unfreeze** (pause), **rebuild** (re-install rootfs from an image while keeping config/devices), and **bulk actions** (multi-select start, stop, restart, freeze, delete).
- **Instances — cross-host migration**: copy or move an instance to another independent host via the hub.
- **Server — Warnings & Incus operations**: Warnings page (`/1.0/warnings` with acknowledge/delete) and native Incus operations (`/1.0/operations` with live status and cancel — Tasks currently shows only `haru-incus`'s own jobs).
- **Networks — bridge essentials**: DHCP leases & IPAM view, network forwards (port forwarding at network level), and bridge DNS/MTU settings.
- **Instances — terminal options**: custom `exec` command, user, group, working directory, or environment (currently always opens `bash` or `sh`).

## Nice to have
- **Instances — guided device & limit forms**: typed UI forms for USB, PCI, Unix char/block, TPM, Infiniband devices, I/O and network bandwidth limits, syscall interception, and `raw.*` / boot / migration keys (currently YAML-only; [spec-instance-editing](../specs/spec-instance-editing.md)).
- **Instances — create from external disk**: import a raw `.img` / `.qcow2` disk file into a new VM or container.
- **Instances — stateful stop / start & stateful snapshots**: save/restore running memory state (CRIU / VM RAM).
- **Instances — text serial console**: switch between serial/VGA text console (`incus console`) and `exec` shell, including boot-time console.
- **Instances — table column selector**: show/hide columns in instance and resource tables.
- **Profiles — storage forms**: typed UI for a profile's root disk and storage volumes (currently YAML-only; [spec-profiles](../specs/spec-profiles.md)).
- **Storage — pools management**: pools detail page, usage breakdown, create, edit driver config, and delete.
- **Storage — volume operations**: volume snapshots (and schedules/restore), copy/move volume between pools or projects, export/import volume, and custom block volume resizing.
- **Storage — bucket keys**: edit an existing S3 bucket key (currently create and delete only).
- **Images — remotes & auto-update**: manage custom Simplestreams/OCI remotes on a host, toggle per-image `auto_update`, and trigger manual image refresh.
- **Backups / exports — options**: optimized storage export, compression algorithm selection, instance-only (no snapshots) toggle, and scheduled backups.
- **Hosts — hardware & resources inspector**: full `/1.0/resources` view (CPU topology/NUMA, PCI/GPU/USB/NIC/storage device inventory per host).

## Can wait
- **Networks — advanced types & SDN**: non-bridge network types (OVN, macvlan, SR-IOV, physical), network ACLs, load balancers, peering, network zones (DNS/AXFR), and external network integrations.
- **Projects — restrictions & rename**: per-feature toggles, allowed devices/nesting/host paths, extra limits beyond CPU/memory/disk, and renaming a project.
- **Server — Incus daemon config**: UI for editing Incus server config keys (`incus config set`).
- **Diagnostics — live Incus event stream**: raw `incus monitor` (lifecycle/logging events) and Incus daemon log viewer.
- **Clustering**: cluster members, evacuation/restore, cluster groups, member roles, and cluster-wide placement (`haru-incus` focuses on independent hosts behind a hub).

## Where incus-ui is ahead of incus-ui-canonical
- Multi-host hub + outbound mTLS agents (one dashboard across independent hosts, no clustering needed).
- Android app and mobile-first responsive UI.
- OCI update checker, swap-update, and rollback.
- Two-way visual Cloud-init editor (Fields ↔ YAML with comment preservation, saved snippets, and live distro package check).
- Built-in SFTP file explorer for both instances and hosts.
- Native RDP Gateway (MS-TSGU over HTTPS with revocable `.rdp` tokens).
- Self-contained NixOS flake updates with dry-build and rollback.
- Scoped API keys (per-host, per-area read/write).

## Left out on purpose
- **Incus identities, groups, TLS certificates, and OIDC**: `haru-incus` uses its own login and scoped API keys instead ([spec-v1-overview](../specs/spec-v1-overview.md)).
- **IncusOS pages**: the hosts run NixOS, so IncusOS management does not apply.
- **LXD-only features**: image registries, placement groups, replicators, and load balancer pools (not Incus gaps).

## See also
- [spec-v1-overview](../specs/spec-v1-overview.md), [spec-frontend](../specs/spec-frontend.md), [spec-storage-networks](../specs/spec-storage-networks.md), [spec-projects](../specs/spec-projects.md)
