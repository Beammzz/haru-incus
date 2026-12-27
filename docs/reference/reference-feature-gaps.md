---
id: reference-feature-gaps
type: reference
status: active
tags: [frontend, backend, incus-api, overview]
updated: 2026-12-27
summary: What incus-ui-canonical has and incus-ui doesn't, clustering aside; read it before picking the next feature.
---

# Feature gaps against incus-ui-canonical

## Context
- Compared on 2026-12-27 with `zabbly/incus-ui-canonical` at `2ac4a0a`; `canonical/lxd-ui` at `0f0d9c3` was checked too.
- From source and specs only; neither app was run. Clustering is left out.
- When a gap is closed, remove its line here in the same commit.

## Instances
- Editing: other devices (USB, unix, TPM, PCI, …) and config keys without a form (such as I/O and network limits,
  syscall interception, `raw.*`) can only be changed as YAML ([spec-instance-editing](../specs/spec-instance-editing.md)).
- Rename, copy, freeze and pause.
- Export and import a backup, rebuild, publish as an image.
- Move to another storage pool.
- Bulk actions (start, stop, delete several).
- Create: several profiles, extra devices, raw config or YAML, from a backup or an external disk file.
- Terminal: own command, user or environment (it always opens bash or sh).
- Tables: column selector.

## Snapshots
- Schedules, setting an expiry, stateful snapshots.
- Rename or edit, bulk delete.
- Create an instance or an image from a snapshot.

## Profiles
- The whole section: list, detail, create, edit, copy, delete. A profile can only be picked, at create time or for an
  instance under Config.

## Storage
- Pools: create, edit, delete, detail page.
- Volumes: snapshots and their schedules, copy, export, import, move between pools or projects.
- Buckets: editing a key (only create and delete).

## Networks
- Types other than bridge: OVN, macvlan, SR-IOV, physical.
- ACLs, forwards, load balancers, peering.
- DHCP leases and IPAM.
- Most bridge settings, such as DNS and MTU.

## Images
- A list of local images: upload, download, delete, create an instance from one.

## Projects
- Restrictions, the limits other than memory, CPU and disk, a toggle per feature.

## Server and admin
- Server settings (Incus config keys).
- Warnings page.
- Incus operations with cancel. Tasks has only incus-ui's own jobs.
- Incus identities, groups, certificates and OIDC. incus-ui has its own login and API keys instead.
- IncusOS pages. The hosts run NixOS, so they don't apply.

## Not counted
- Image registries, placement groups, replicators and load balancer pools: taken to be LXD features, not Incus gaps.

## Left out on purpose
- Pools, profiles and several users are non-goals in [spec-v1-overview](../specs/spec-v1-overview.md).
- Volume snapshots, ACLs, forwards, peers and OVN are non-goals in [spec-storage-networks](../specs/spec-storage-networks.md).
- Project restrictions and renaming are non-goals in [spec-projects](../specs/spec-projects.md).

## See also
- [spec-v1-overview](../specs/spec-v1-overview.md), [spec-frontend](../specs/spec-frontend.md)
