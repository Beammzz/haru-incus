---
id: spec-rdp-gateway
type: spec
status: active
tags: [agent, backend, frontend, auth, network, websocket, protocol]
updated: 2026-12-30
summary: Native RDP over HTTPS via Microsoft RD Gateway (MS-TSGU WebSocket), UUID targets, short-lived and revocable .rdp tokens.
---

# RD Gateway (RDP over HTTPS)

## Context
- Native RDP clients (`mstsc`, Windows App, FreeRDP, Remmina) cannot connect to a raw TCP 3389 port behind an HTTPS reverse proxy, nor send custom URL paths.
- Microsoft RD Gateway (`MS-TSGU` over WebSocket) tunnels raw RDP over HTTPS `:443` through `/remoteDesktopGateway/` using a `.rdp` file with a `gatewayaccesstoken` (PAA auth), requiring no NTLM, Kerberos or Active Directory.
- Measured on 2026-12-29 against the NetBird Reverse Proxy ([reference-proxy](../reference/reference-proxy.md)): `RDG_OUT_DATA /remoteDesktopGateway/` upgrades to `101 Switching Protocols` and works end-to-end with Windows `mstsc`.

## Agent
- Stream kind `tcp.forward {project?, instance, port}` (`port`: `1..=65535`).
- RPC op `tcp.probe_rdp {project?, instance, port}`: resolves the instance's IPv4, connects TCP (5 s timeout), sends an X.224 Connection Request (`RDP_NEG_REQ`), and verifies the guest replies with a TPKT v3 X.224 Connection Confirm (`0xD0`). Refuses non-RDP or closed ports (`connect_failed`, `not_rdp`).
- Reads `GET /1.0/instances/{instance}/state?project=` on the local Incus socket and picks the instance's main IPv4 (first global-scope non-`lo` IPv4 on a NIC, matching the hub's address rules).
- Connects TCP to `<ipv4>:<port>` (10 s timeout), sends `stream_opened`, and relays raw bytes between the TCP socket and the hub stream until either side closes.
- Errors (`stream_close.error.code` / RPC error): `bad_args`, `not_found`, `not_running`, `no_address`, `connect_failed`, `not_rdp`, `incus_unavailable`, `incus_error`.

## Hub: RD Gateway (`/remoteDesktopGateway/`)
- Outside `/api/v1` and `openapi.json`; fixed path required by native RDP clients.
- Accepts `RDG_OUT_DATA` with `Upgrade: websocket` (and echoes the first `Sec-WebSocket-Protocol` value when present, such as `binary` from Windows App). Any other method returns `405`.
- Speaks `MS-TSGU` over binary WebSocket frames:
  - `PKT_TYPE_HANDSHAKE_REQUEST` → offers `HTTP_EXTENDED_AUTH_PAA` (`0x02`).
  - `PKT_TYPE_TUNNEL_CREATE` → reads the UTF-16LE PAA cookie (`gatewayaccesstoken`) and validates it against either the in-memory quick-connect map or `rdp_tokens` in SQLite (SHA-256).
  - `PKT_TYPE_TUNNEL_AUTH` → responds `ERROR_SUCCESS` with `HTTP_TUNNEL_REDIR_ENABLE_ALL` and `idleTimeout = 0`.
  - `PKT_TYPE_CHANNEL_CREATE` → verifies the requested target equals `<target_uuid>.incus` (case-insensitive) for that token, opens `tcp.forward` on the instance's host agent, and replies `ERROR_SUCCESS` (`channelId = 1`).
  - `PKT_TYPE_DATA` ↔ agent stream bytes over split full-duplex send/receive halves (up to 16 KiB per `PKT_TYPE_DATA` packet, batched flushes up to 64 KiB so outgoing bursts never starve client input/ACKs); `PKT_TYPE_KEEPALIVE` ignored; `PKT_TYPE_CLOSE_CHANNEL` closes cleanly.
- Active sessions watch the in-memory revoke channel and, for saved tokens, re-check SQLite on `session_check` so revoking a token or running `admin sign-out-all` / `admin reset-login` ends open tunnels.
- Failed token checks are rate-limited per client IP (IPv6 `/64`, 20 failures per 15 min).

## Hub: Tokens and API
- People only (`403 key_forbidden` for API keys); normal session and CSRF rules apply.
- Both `rdp/connect` and `POST rdp/tokens` call `tcp.probe_rdp` on the host agent first and return `409 conflict` if the instance isn't running, has no IPv4, the port is unreachable, or the service doesn't speak RDP.
- **Quick connect (short-lived):** `POST /api/v1/hosts/{host}/instances/{name}/rdp/connect?project=` `{port?, username?}` → `200` `{rdp_file, filename, expires_at}` (`Cache-Control: no-store`).
  - Mints a 5-minute in-memory token bound to `(host_id, project, instance, port, target_uuid)`. Expiry only limits opening the tunnel; an established RDP session stays open.
- **Saved `.rdp` files (revocable):** migration `0010_rdp_tokens.sql` adds `rdp_tokens (id, host_id, project, instance, port, label, target_uuid, token_hash, created_at, expires_at, last_used_at)` (`ON DELETE CASCADE` on `hosts.id`).
  - `GET /api/v1/hosts/{host}/instances/{name}/rdp/tokens?project=` → `[RdpTokenSummary]` (metadata only, never the raw token).
  - `POST /api/v1/hosts/{host}/instances/{name}/rdp/tokens?project=` `{label, port?, username?, expires_in_days?}` → `201` `{token: RdpTokenSummary, rdp_file, filename}` (`Cache-Control: no-store`).
  - `DELETE /api/v1/hosts/{host}/instances/{name}/rdp/tokens/{id}?project=` → `204` (deletes row and closes active tunnels using that token).
- `admin sign-out-all` and `admin reset-login` delete all `rdp_tokens`. Deleting an instance deletes its `rdp_tokens` once Incus confirms deletion.
- Generated `.rdp` file sets `gatewayhostname:s:<host of public_origin>`, `full address:s:<target_uuid>.incus:<port>`, `gatewayusagemethod:i:1`, `gatewayprofileusagemethod:i:1`, `gatewaycredentialmethod:i:1`, `gatewaycredentialssource:i:5`, `gatewayaccesstoken:s:<token>`, `prompt for credentials:i:1`, `compression:i:1`, `bitmapcachepersistenable:i:1`, `connection type:i:7`, `networkautodetect:i:1`, `bandwidthautodetect:i:1`, `dynamic resolution:i:1`, and optional `username:s:<username>`.

## App
- **RDP** button on a running instance's detail page opens an RDP dialog:
  - Quick connect: optional port (default `3389`) and optional username, downloads `<instance>.rdp` (web download; copy/share on Android).
  - Saved `.rdp` files: create a named reusable `.rdp` file (optional expiry in days), view existing tokens with last-used / expiry timestamps, and revoke them.

## Decisions
- 2026-12-29: Use Microsoft RD Gateway (`MS-TSGU` WebSocket + PAA token) instead of a custom tunnel client so native `mstsc`/Windows App/FreeRDP work out of the box over `:443`.
- 2026-12-29: Use per-token UUID hostnames (`<uuid>.incus`) as `full address` instead of instance names or IPs, avoiding multi-host/project collisions and `mstsc` raw-IP issues.
- 2026-12-29: Support both 5-minute quick-connect tokens and revocable saved tokens in SQLite.

## See also
- [spec-agent](spec-agent.md), [spec-backend](spec-backend.md), [spec-api-keys](spec-api-keys.md), [reference-proxy](../reference/reference-proxy.md)
