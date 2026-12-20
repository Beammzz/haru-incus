---
id: reference-hosts
type: reference
status: active
tags: [hosts, incus-api, network]
updated: 2026-12-20
summary: The Incus hosts incus-ui is built for: names, hardware, architecture and Incus version.
---

# Hosts

## Content
| Host             | Hardware                         | Arch      | OS          | Incus   |
|------------------|----------------------------------|-----------|-------------|---------|
| `homelab` | x86 PC                           | `x86_64`  | NixOS 27.05 | `7.0.2` |
| `phone-1`       | Android phone, battery-backed | `aarch64` | NixOS 27.05 | `7.0.2` |
| `phone-2`    | Android phone               | `aarch64` | NixOS       | `7.0.2` |

- `phone-1` is always on, so it runs the hub. Every host runs an agent.
- All hosts share one home LAN. `phone-1` is also a NetBird peer, and remote hosts join over NetBird.
- Each host is independent: no Incus clustering.
- Phones can't run VMs (no KVM): containers only there.
- Checked 2026-12-20: `incus.service` and `incus.socket` are active on all three.
- Real addresses and how to log in to the hosts are kept outside git (`local/`, gitignored).
