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
1. In the UI: Hosts → Add host → name. The hub makes a one-time token (valid 1 h on the hub's clock), shown with an install command
   `incus-ui-agent enroll <token>` ([spec-backend](spec-backend.md) has the API).
   The token is base64url (no padding) JSON: `{hub_urls, hub_fingerprint, host_id, secret}`; no other fields.
   `enroll` drops all whitespace first, so a token wrapped by a terminal still works. `hub_fingerprint` is the lowercase hex SHA-256 of the hub's DER cert.
   - `hub_urls`: the hub config's `agent_urls` as written (base URLs such as `https://192.0.2.10:8485/`); the agent adds `/enroll` and `/agent`.
   - `host_id`: 16 random bytes, `secret`: 32 random bytes, both base64url without padding. The hub stores only the secret's SHA-256 (hex).
2. On the host: `incus-ui-agent enroll <token>`. The agent makes its key pair and self-signed cert and connects to the first reachable `hub_urls` entry,
   checking the hub cert against `hub_fingerprint`.
3. Over that mTLS connection, with its own cert as the TLS client cert, it sends `POST /enroll {host_id, secret}` (no other fields).
   The hub compares the secret's hash in constant time, and in one transaction (conditional updates, so two racing enrolls can't both win)
   marks the token used and pins the client cert's SHA-256 fingerprint on that host. Reply: `200 {host_id}`.
   - Refused, always the same `403 {"error":{"code":"enroll_refused",...}}` whatever failed: malformed body, unknown host,
     wrong, used or expired secret, host already has a pinned cert, or that cert is already pinned on another host. A refusal doesn't use up the token.
   - Rate limit: 10 failed enrolls per peer IP (IPv6: per /64) per 15 min, then `429 rate_limited` before any check. In memory, apart from the login limits.
   - An old token can never re-pin an enrolled host. Enrolling a host again needs a new token from the hub (not built yet).
4. After that, every connection is mTLS with both sides pinned. A lost or changed key means enrolling again.
- Removing a host in the UI deletes its pinned cert, so the agent can't reconnect.

## Link (agent → hub)
- The agent dials out, so hosts need no inbound port and can sit behind NAT.
- `wss://<hub address>:8485/agent`: a separate hub listener, mTLS only, never exposed through the public proxy.
- Agent listener TLS: TLS 1.3 only, `rustls` with the `aws-lc-rs` provider. The hub cert is self-signed EC P-384, valid 10 years,
  with SANs for the hosts in `agent_urls` plus `localhost`; it is made once and then only loaded (changing `agent_urls` later doesn't renew it).
- The listener requires a client cert but trusts no chain: it checks only that the peer signed the handshake with the cert's key.
  The routes decide by the cert's fingerprint. `GET /agent` is `403` before the upgrade unless the fingerprint is pinned on a host.
  Fingerprints are stored and compared as 64 lowercase hex chars.
- The agent tries `hub_urls` in order (for example, the hub's LAN IP first, then its NetBird IP).
  Home hosts reach it over the LAN. Remote hosts need to be NetBird peers.
  Note: on homelab the NetBird peer is a container, not the host, so it uses the LAN URL.
- One WebSocket per agent. On drop: retry with backoff 1 s, doubling to 30 s.
- Ping every 15 s. The hub marks the host `offline` 30 s after the last message.
- On connect the agent sends `hello {agent_version, protocol_version, hostname, arch, os, kernel, incus_version, system, booted_kernel}`
  (`protocol_version` is a number, `system` and `booted_kernel` may be null, the rest are strings).
  The hub accepts its own `protocol_version` or one older. Anything else is refused with a clear error, shown on the host's row.

## Wire protocol (`protocol` crate)
- Text frames: JSON `serde` enums with a `type` tag (`AgentMsg` agent → hub, `HubMsg` hub → agent). Binary frames: `[u32 stream_id, big-endian][bytes]`;
  a frame shorter than 4 bytes is an error, exactly 4 bytes is an empty payload.
- Request/response: `{type: "req", id, op, args}` → `{type: "res", id, ok, data | error}` (`error` is `{code, message}`; absent fields are omitted). Timeout 30 s by default.
- Streams: `{type: "stream_open", stream_id, kind, args}`, `stream_resize {stream_id, cols, rows}`, `stream_close {stream_id}` from the hub, `stream_close {stream_id, code}` from the agent. Data goes in binary frames.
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
