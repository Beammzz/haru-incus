---
id: spec-agent
type: spec
status: active
tags: [agent, rust, incus-api, shell, protocol, enrollment]
updated: 2026-12-20
summary: Per-host agent: enrollment, outbound mTLS link to the hub, Incus over the unix socket, host shell, wire protocol.
---

# Agent (`incus-ui-agent`)

## Context
- Hub + agent, like Beszel. The hub is the backend on `phone-1`. Every managed host runs one agent, `phone-1` included.
- The agent is the only way the hub reaches a host: Incus calls, events, instance shells, the host shell,
  and v2 host features (Samba, files, stats).
- No Incus trust tokens and no `:8443` needed. The agent uses the local Incus unix socket.
- Without its agent a host shows as `offline`. That's accepted (Harumi, 2026-12-20).

## Runtime
- Rust, same Cargo workspace as the backend (`backend/crates/agent`), sharing `backend/crates/protocol`.
- systemd service as root: it needs `/var/lib/incus/unix.socket` and must open root shells.
  On NixOS it's a module (`services.incus-ui-agent`). It must build for `x86_64` and `aarch64`.
- State in `/var/lib/incus-ui-agent/`: `agent.crt`, `agent.key` (0600), `hub.toml` (hub URLs + pinned hub cert fingerprint).
- Small: target < 20 MB RAM when idle.

## Enrollment
1. In the UI: Hosts → Add host → name. The hub makes a one-time token (valid 1 h), shown with an install command.
   The token is base64 JSON: `{hub_urls, hub_fingerprint, host_id, secret}`.
2. On the host: `incus-ui-agent enroll <token>`. The agent makes its key pair and connects to the first reachable `hub_urls` entry,
   checking the hub cert against `hub_fingerprint`.
3. It sends `{host_id, secret, agent_cert}`. The hub checks the secret (single use), pins the agent cert's
   SHA-256 fingerprint on that host, and replies OK.
4. After that, every connection is mTLS with both sides pinned. A lost or changed key means enrolling again.
- Removing a host in the UI deletes its pinned cert, so the agent can't reconnect.

## Link (agent → hub)
- The agent dials out, so hosts need no inbound port and can sit behind NAT.
- `wss://<hub address>:8485/agent`: a separate hub listener, mTLS only, never exposed through the public proxy.
- The agent tries `hub_urls` in order (for example, the hub's LAN IP first, then its NetBird IP).
  Home hosts reach it over the LAN. Remote hosts need to be NetBird peers.
  Note: on homelab the NetBird peer is a container, not the host, so it uses the LAN URL.
- One WebSocket per agent. On drop: retry with backoff 1 s, doubling to 30 s.
- Ping every 15 s. The hub marks the host `offline` 30 s after the last message.
- On connect the agent sends `hello {agent_version, protocol_version, hostname, arch, os, kernel, incus_version, system, booted_kernel}`.
  The hub accepts its own `protocol_version` or one older. Anything else is refused with a clear error, shown on the host's row.

## Wire protocol (`protocol` crate)
- Text frames: JSON `serde` enums with a `type` tag. Binary frames: `[u32 stream_id, big-endian][bytes]`.
- Request/response: `{type: "req", id, op, args}` → `{type: "res", id, ok, data | error}`. Timeout 30 s by default.
- Streams: `{type: "stream_open", stream_id, kind, args}`, `stream_resize`, `stream_close {code}`. Data goes in binary frames.
- Push from the agent: `{type: "event", data}` (Incus events), `{type: "stats", data}`.
- Ops in v1:
  - `incus.request {method, path, body}` → status + JSON. A plain forward to the unix socket.
    The typed logic stays in the backend, so the agent rarely needs updating.
  - `host.info` → hostname, uptime, load, memory, disk of `/`.
  - `host.update`, `host.rollback`, `host.reboot`, `host.generations`: see [spec-updates](spec-updates.md).
- Stream kinds in v1:
  - `incus.exec {instance, command, cols, rows}` and `incus.console {instance, cols, rows}`:
    the agent starts the Incus operation and relays its `0` and `control` websockets.
  - `host.shell {cols, rows}`: a PTY running the login shell of `shell_user` (default `root`, set in agent config).
- Events: the agent subscribes to the local `/1.0/events?type=lifecycle,operation` and forwards them.

## Security
- The agent is root, so the hub is effectively root on every host. Hub-side safeguards:
  a fresh TOTP (within 10 min) before opening a host shell, and login rate limits ([spec-backend](spec-backend.md)).
- The agent accepts no inbound connections and only talks to the pinned hub.
- The agent logs each `host.shell` open and close to the journal.

## Later (v2 ideas, not designed)
- Samba shares, a web file browser, package/OS update status, richer stats. Each adds ops or stream kinds.

## See also
- [spec-backend](spec-backend.md), [spec-updates](spec-updates.md), [decision-host-agent](../decisions/decision-host-agent.md)
