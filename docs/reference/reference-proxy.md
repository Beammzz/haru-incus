---
id: reference-proxy
type: reference
status: active
tags: [proxy, netbird, websocket, network]
updated: 2026-12-29
summary: Measured behaviour of the NetBird Reverse Proxy (beta) in front of the hub: WebSockets, throughput, headers.
---

# NetBird Reverse Proxy: measured behaviour

## Context
Phase 0 spike (2026-12-20): the hub's `/diag` routes behind the NetBird Reverse Proxy (beta, self-hosted management),
with the proxy route sending HTTPS traffic to the hub's NetBird IP on `:8484`. Tested from a client on the internet side.

## Content
| Test | Result |
|---|---|
| WebSocket idle 600 s, no server pings | stayed open, echo OK |
| WebSocket idle 600 s, server ping every 20 s | stayed open, echo OK |
| 100 KB/s for 60 s | every byte echoed (6,144,000 bytes) |
| Burst | 5 MB echoed in 1.8 s (about 2.9 MB/s) |
| `RDG_OUT_DATA /remoteDesktopGateway/` + `Upgrade: websocket` (2026-12-29) | `101 Switching Protocols`, 64 KiB echo OK, Windows `mstsc` → `xrdp` OK |

- Headers reaching the hub: `X-Forwarded-For` and `X-Real-IP` = client IP, `X-Forwarded-Proto: https`,
  `X-Forwarded-Host`, `X-Forwarded-Port: 443`. With "Pass Host Header" on, `Host` is the public name.
- The TCP peer is the proxy's NetBird IP. Put that IP in `trusted_proxies`, so the login limiter keys on the real client.
- Route settings used: Pass Host Header on, Rewrite Redirects off, no proxy-side authentication.
- The hub's host must allow TCP `8484` on its NetBird interface (`wt0`).

## Decisions
- 2026-12-20: Keep the NetBird Reverse Proxy. The Cloudflare Tunnel fallback isn't needed.

## See also
- [spec-backend](../specs/spec-backend.md)
