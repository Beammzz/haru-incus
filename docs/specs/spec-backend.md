---
id: spec-backend
type: spec
status: active
tags: [backend, hub, rust, auth, incus-api, oci, events, shell, agent]
updated: 2026-12-20
summary: Rust backend (hub) design: auth, agent links, host status, typed REST API, events, shells, OCI update.
---

# Backend / hub (Rust)

## Context
- Runs on `phone-1` (aarch64 NixOS) as a systemd service on the host OS, not in an Incus container,
  so the UI can never stop or delete its own backend.
- The hub: it reaches every host only through that host's agent ([spec-agent](spec-agent.md)).
- Exposes a typed API to the app (see [decision-typed-backend-api](../decisions/decision-typed-backend-api.md)).

## Stack
- `axum` + `tokio`, `rustls` (mTLS listener for agents), `reqwest` (registry digest checks only).
- `sqlx` (SQLite) with migrations. `argon2`, `totp-rs`, `rcgen` (hub cert), `utoipa` (OpenAPI), `tracing`.
- Cargo workspace in `backend/`: `crates/server` (this hub), `crates/agent`, `crates/protocol` (shared wire types).
- `server` modules: `config`, `db`, `auth`, `agents` (link, enroll, rpc), `incus` (typed calls over `incus.request`),
  `hosts`, `oci`, `jobs`, `api/*`.

## Config and state
- `/etc/incus-ui/config.toml`: `bind` (NetBird IP:`8484`, app API + web), `agent_bind` (`0.0.0.0:8485`, agents; mTLS only),
  `agent_urls` (list put in enrollment tokens, LAN first), `public_origin` (`https://incus.example.com`),
  `trusted_proxies` (IPs allowed to set `X-Forwarded-For`), `data_dir`.
- `data_dir` (`/var/lib/incus-ui`): `incus-ui.db`, `hub.crt`, `hub.key`. The hub sets umask 077, makes `data_dir` 0700 (also when it already exists) and the db 0600: the db holds the password hash and the TOTP secret.
- DB tables: `users`, `sessions`, `hosts` (id, name, agent cert fingerprint, last hello), `enroll_tokens`, `registries`.
  Everything else is in memory and rebuilt from the agents.

## Auth (user → backend)
- No public sign-up. Make the user on the host: `incus-ui admin init` asks for a username and a password (twice, not echoed), prints a TOTP URI/QR in the terminal, and saves only after one valid code is typed.
- Single user: `admin init` and the user-creation code refuse when a user already exists. Username: 1–64 characters of letters, digits, `.`, `_`, `-`, `@`. Password: at least 12 characters.
- `POST /api/v1/auth/login` `{username, password, totp}`. Password hash: argon2id. TOTP: 6 digits, 30 s, ±1 step.
- A TOTP code works once: the hub stores the last accepted time step (`users.last_totp_step`) and accepts only a newer one, so a replayed or older code is refused even inside the ±1 step window. Wrong codes do not use up a step.
- Session: 32 random bytes; the DB stores only its SHA-256. Idle expiry 30 days, absolute expiry 90 days.
- Web: cookie `__Host-session` (HttpOnly, Secure, SameSite=Strict). Android: `Authorization: Bearer <token>`.
- CSRF: cookie-authenticated writes must carry `X-Incus-UI: 1`. Cookie WebSockets must have `Origin == public_origin`.
- Fresh TOTP: `POST /api/v1/auth/reauth {totp}` marks the session fresh for 10 min. Opening a host shell needs it.
- Rate limits: 5 failed logins per client IP per 15 min, 20 in total per 15 min, then `429`.
  Client IP comes from `X-Forwarded-For` only when the TCP peer is in `trusted_proxies`
  (behind the NetBird Reverse Proxy: the proxy's NetBird IP; see [reference-proxy](../reference/reference-proxy.md)).

## Hosts and agents
- Adding a host and the agent link: see [spec-agent](spec-agent.md).
- Host status: `online` (agent connected), `offline` (with `last_seen`), `pending` (token made, never connected),
  `error` (for example, protocol version mismatch).
- Incus project: always `default` in v1.

## Instance cache
- Per host, from `incus.request GET /1.0/instances?recursion=2`. Refreshed when the agent connects,
  on lifecycle events and every 30 s.
- An offline host's instances are still returned, marked `stale: true`. No request ever waits on an offline host:
  writes to one fail at once with `host_offline`.

## Events
- Agents push Incus events up their link. The hub turns them into its own events and sends them
  to every app client on `GET /api/v1/events` (WS): `host.status`, `host.stats`, `instance.updated`,
  `instance.removed`, `job.updated`.

## Jobs (Incus async operations)
- Every write endpoint returns `202 {job_id}` straight away.
- The backend follows the Incus operation (`incus.request GET /1.0/operations/{id}/wait?timeout=30`, repeated) and sends `job.updated`
  (`running`, `success`, `failure` + message). `GET /api/v1/jobs/{id}` is there for polling.
- Jobs live in memory for 1 h.

## REST API (`/api/v1`, JSON)
| Method | Path | Does |
|---|---|---|
| POST | `/auth/login`, `/auth/logout` | sign in / out |
| GET | `/auth/me` | current user |
| GET, POST | `/hosts` | list hosts with status / add a host `{name}` → enrollment token + install command |
| GET, DELETE | `/hosts/{host}` | host detail with `host.info` / forget host (drops its pinned agent cert) |
| POST | `/auth/reauth` | fresh TOTP for 10 min |
| GET | `/hosts/{host}/options` | storage pools, profiles, networks (for create forms) |
| GET | `/instances?host=` | instances across all hosts (or one host) |
| POST | `/hosts/{host}/instances` | create: `{kind: image|oci, ...}` |
| GET, DELETE | `/hosts/{host}/instances/{name}` | detail with state / delete (UI asks to force-stop a running one first) |
| POST | `/hosts/{host}/instances/{name}/actions` | `{action: start|stop|restart, force}` |
| GET, POST | `.../{name}/snapshots` | list / create `{name?, stateful: false}` |
| POST, DELETE | `.../{name}/snapshots/{snap}[/restore]` | restore / delete |
| GET | `.../{name}/log` | console log (OCI app output) |
| GET | `.../{name}/oci/update-check` | `{running_digest, latest_digest, update_available}` |
| POST | `.../{name}/oci/update` | update in place (see OCI) |
| GET | `/registries` | configured OCI registries |
| GET, POST | `/updates`, `/updates/rollout` | update status per host / update all ([spec-updates](spec-updates.md)) |
| POST | `/hosts/{host}/update`, `/rollback`, `/reboot` | per-host update actions (fresh TOTP) |
| GET | `/jobs/{id}` | job status |
| WS | `/events` | event stream |
| WS | `.../{name}/shell?kind=exec|console` | instance terminal |
| WS | `/hosts/{host}/shell` | host terminal (needs a fresh TOTP) |
- `utoipa` serves `/api/v1/openapi.json`. A committed copy goes in `docs/reference/openapi.json`, and the Dart client is generated from it.
- Errors: `{error: {code, message}}`, `code` from a fixed list (`host_offline`, `not_found`, `conflict`, `reauth_required`, ...).

## Shells
- App side: WS. Binary frames are terminal bytes both ways. Text frames are JSON control:
  client sends `{"type":"resize","cols":N,"rows":N}`, server sends `{"type":"exit","code":N}`.
- Hub side: each app shell opens one agent stream (`incus.exec`, `incus.console` or `host.shell`, see spec-agent)
  and relays bytes and resizes.
- Exec command: `["sh","-c","command -v bash >/dev/null && exec bash -l || exec sh -l"]` with `TERM=xterm-256color`.
- The hub pings app sockets every 20 s so idle proxies don't cut them.
- VMs need `incus-agent` running for exec. Without it, return `code: agent_unavailable` and the UI offers the console.

## OCI
- Registries: seeded with `docker.io` and `ghcr.io` (anonymous). The UI can add more.
- Create: `incus.request POST /1.0/instances` with `source: {type: image, protocol: oci, server, alias: "repo:tag"}`.
  The form gives env vars (`environment.KEY`), ports (proxy devices `tcp:0.0.0.0:H` → `tcp:127.0.0.1:C`),
  volumes (disk devices backed by custom storage volumes, or host paths), and an optional entrypoint (`oci.entrypoint`).
- The backend stores `user.incusui.image` (full ref) and `user.incusui.digest` in the instance config.
- Update check: anonymous registry token → `HEAD /v2/<repo>/manifests/<tag>` (index and manifest Accept types)
  → `Docker-Content-Digest`, compared with `user.incusui.digest`.
- Update (one job): snapshot `pre-update-YYYYMMDD-HHMM` → stop → `POST /1.0/instances/{n}/rebuild` with the same source
  → start → save the new digest. Keep the last 3 `pre-update-*` snapshots. On failure, leave it stopped and report.
- Rebuild replaces only the root disk. Config, env, devices and custom volumes stay. Data kept in the root disk
  is lost, and the create form must say so.
- Private images (if ever): needs a registry credential on each host (an agent op could set it). Out of v1 until Harumi needs it.

## Open
- The `/api/v1/diag/*` and `/diag` routes exist for the proxy spike (unauthenticated). Remove them or put them behind auth before the hub is public long-term.
- Whether Incus OCI accepts `repo@sha256:...` as the alias. If it does, update by digest to avoid a race with a tag push.

## See also
- [spec-agent](spec-agent.md), [spec-frontend](spec-frontend.md), [decision-typed-backend-api](../decisions/decision-typed-backend-api.md)
