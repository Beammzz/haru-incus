---
id: reference-hosts
type: reference
status: active
tags: [hosts, incus-api, network]
updated: 2027-01-01
summary: The Incus hosts HaruIncus is built for: names, hardware, architecture and Incus version.
---

# Hosts

## Content
| Host      | Hardware                      | Arch      | OS          | Incus   |
|-----------|-------------------------------|-----------|-------------|---------|
| `homelab` | x86 PC                        | `x86_64`  | NixOS 27.05 | `7.0.2` |
| `phone-1` | Android phone, battery-backed | `aarch64` | NixOS 27.05 | `7.0.2` |
| `phone-2` | Android phone                 | `aarch64` | NixOS       | `7.0.2` |

- `phone-1` is always on, so it runs the hub. Every host runs an agent.
- All hosts share one home LAN. `phone-1` is also a NetBird peer, and remote hosts join over NetBird.
- Each host is independent: no Incus clustering.
- Phones can't run VMs (no KVM): containers only there.
- Checked 2026-12-20: `incus.service` and `incus.socket` are active on all three.
- S3 of a host listens on port `8555`, HTTPS only, once it is turned on ([spec-storage-networks](../specs/spec-storage-networks.md#buckets)). NixOS closes it for every interface that isn't trusted, the bridge too.
  In the host's flake, for its instances: `networking.firewall.interfaces.<bridge>.allowedTCPPorts = [ 8555 ];`, and one more line per LAN or NetBird interface that may use it.
- Real addresses and how to log in to the hosts are kept outside git (`local/`, gitignored).
