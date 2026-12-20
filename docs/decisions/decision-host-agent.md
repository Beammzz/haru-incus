---
id: decision-host-agent
type: decision
status: active
tags: [agent, architecture, shell, incus-api]
updated: 2026-12-20
summary: Every host runs an agent that dials out to the hub; all Incus and host access goes through it.
---

# Host agent for everything

## Context
Harumi wanted a shell on the hosts themselves (like Proxmox's node shell), and room for v2 host features (for example, web Samba).

## Options
- **SSH from the hub (`russh`):** nothing to install, but limited to shells. Not chosen.
- **Agent for host features only, Incus direct on `:8443`:** hosts without an agent still work. Not chosen.
- **Agent for everything (chosen):** the agent talks to Incus over the unix socket and dials out to the hub, like Beszel.
  One enrollment per host, no Incus trust tokens, no open ports on hosts.
  Cost: a host with its agent down shows as offline.

## Decisions
- 2026-12-20: Agent for everything, dialing out, chosen by Harumi.

## See also
- [spec-agent](../specs/spec-agent.md)
