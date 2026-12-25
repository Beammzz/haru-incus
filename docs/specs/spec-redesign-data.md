---
id: spec-redesign-data
type: spec
status: active
tags: [frontend, backend, agent, ui, api]
updated: 2026-12-25
summary: Redesign, part 2: CPU % of a host, and which IPv4 of an instance is the main one.
---

# Redesign, part 2: host CPU and main IPv4

## Context
- Second part of [spec-redesign](spec-redesign.md). Built as [plan-phase-8-redesign](../plans/plan-phase-8-redesign.md), tasks 11 and 12.
- Hosts show memory and disk, but not how busy they are: `load1` says nothing without the number of cores.
- The instance list shows the first two IPv4 addresses Incus reports, which can be a VPN or a Docker bridge instead of the one to connect to.
- It has failed if it shows an old or guessed number as current, or marks an address as main that isn't on an Incus NIC.

## Decisions
- 2026-12-25, Harumi: the main IPv4 is the one on the instance's Incus NIC.
- 2026-12-25, Harumi: this design is approved.

## Approaches
CPU:
- **A. The agent reads `/proc/stat` and sends the share used since its last push (chosen).** One number more in a message it already sends. Needs the new agent on each host.
- B. `load1` divided by cores. No new measurement, but load isn't CPU: a slow disk alone can make it read 100%.
- C. Incus's own metrics. They are per instance, so work of the host itself is missing. Something for part 3.

Main IPv4:
- **A. The hub compares MAC addresses and tells the app (chosen).** One rule in one place, for the list and the instance's page. Incus sends all it needs already.
- B. The app picks by interface name (`eth0`, `enp5s0`). No change in the hub, but wrong as soon as a guest names its interfaces otherwise.

## Host CPU
- `host.stats` gets `cpu_used`, 0 to 1, over all cores: busy time as a part of all time since the last push, so an average of 15 s. Waiting for the disk counts as idle.
- The agent takes its first reading when it connects, so the first push has a value. It is left out if the counters can't be read or went backwards.
- `host.info`, asked for once, has no `cpu_used`: one reading makes no average.
- The hub passes it on as it is, in `GET /hosts` and `host.stats`. Nothing is stored; history is part 3.
- An agent from before this has no CPU: no bar, and "—" in the table. Memory and disk still show.

## Main IPv4
Each IPv4 of an instance gets a role. The first rule that fits decides:

1. **Incus NIC:** the interface's MAC is that of a `nic` device in the instance's expanded config (its `hwaddr`, else `volatile.<device>.hwaddr`). If Incus knows no MAC for the device (physical, ipvlan), its name in the guest must match instead.
2. **Internal:** `docker0`, `br-*`, `veth*`.
3. **VPN:** a point-to-point interface, such as WireGuard, NetBird or Tailscale.
4. **Other.**

- The main one is the first address on the first Incus NIC that has an IPv4, by device name. The others on Incus NICs are "NIC".
- The MAC goes first, so a bridge in a VM that took over its NIC's MAC is found, even if it is named `br-lan`.
- With no address on an Incus NIC there is no main one. The app then shows the first that isn't internal, unmarked.
- `InstanceSummary` gets `networks: [{nic, address, role}]`, `role` being `main`, `nic`, `vpn`, `internal` or `other`. `ipv4` stays as it is, for older apps and API keys.
- `Address` in the instance's detail gets the same `role`. IPv6 has one too, but is never `main`.
- The MAC addresses it compares are not in `networks` or `addresses`.

## Screens
    Sidebar                       Instances
      o homelab    6 running      Name          IPv4
        CPU 23%  Mem 66%  Disk 33%  web           192.0.2.21  +1
                                  build-runner  192.0.2.22  +1

| Place | Change |
|---|---|
| Sidebar | CPU before Mem and Disk. With more than 4 hosts, CPU counts for "highest value" too. |
| Hosts, table | CPU column before Memory. Below 950 px also without Incus, to make room. |
| Hosts, phone | CPU bar first in each card |
| Host, Overview | CPU bar first in Usage; "CPU load" stays |
| Instances, table | One address instead of two, then "+n". The tooltip lists the others with their interface. |
| Instances, phone | The same, "+n" after the address |
| Instance, Network | Tag "Main", "NIC" or "VPN" at each address, the main one on top. Internal ones stay folded. |

- "+n" leaves out internal addresses. An instance with only those shows "—" in the list.
- Search still looks through every address. If the one found isn't shown, it takes the main one's place while searching, with its interface.
- Sorting by IPv4 goes by the address shown when not searching.
- From 85% CPU is in the "offline" colour, like memory and disk. A short peak can colour it for 15 s.

## Tests
- Agent: `cpu_used` from two readings of a fixture; disk wait; counters that stand still or go back; no `/proc/stat`; the first push has a value.
- Hub: a container, a VM with `enp5s0`, a second NIC, a set `hwaddr`, a NIC without a MAC, a bridge with the NIC's MAC, Docker and WireGuard beside the NIC, IPv6 only, a stopped instance. No MAC in any reply.
- App: a host with and without `cpu_used`, offline and from 85%; "+n", tooltip, search, sorting; tags; every page at each width as in part 1.

## Build order
1. Agent: `cpu_used`.
2. Hub: roles, `networks`, `role`; then the Dart client.
3. App: CPU bars, then addresses.
4. `spec-agent.md`, `spec-backend.md`, `spec-frontend.md`; this doc `active`.

## Left to the builder
- Names of types and widgets. The role is `NetworkRole` in the API.

## Open
- Incus reports NetBird's interface in a container as `point-to-point` (seen in the test fixture). VMs aren't checked yet: there it would be "other", without a tag.

## See also
- [spec-redesign](spec-redesign.md), [spec-agent](spec-agent.md), [spec-backend](spec-backend.md), [spec-frontend](spec-frontend.md)
