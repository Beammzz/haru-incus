---
id: plan-phase-0-1-core
type: plan
status: active
tags: [plan, phase-0, phase-1, backend, agent, frontend, nix]
updated: 2026-12-20
summary: Build plan for phase 0 (proxy WebSocket spike) and phase 1 (hub, agent, enrollment, instance list, start/stop, web app).
---

# Phase 0–1 (spike + core) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Prove WebSockets survive the public proxy, then ship a hub on `phone-1` and agents on all 3 hosts
so Harumi can log in on the web, see every host and instance, and start/stop them.

**Architecture:** A Rust Cargo workspace in `backend/`: `protocol` (shared wire types), `server` (the hub:
app API on :8484, agent mTLS listener on :8485) and `agent` (dials out to the hub, Incus over the unix socket).
The Flutter app in `frontend/` talks only to the hub's typed API. Nix builds both architectures by cross-compiling, with no emulation.

**Tech Stack:** Rust (edition 2024, toolchain from nixpkgs), axum, tokio, rustls, tokio-tungstenite, sqlx (SQLite),
argon2, totp-rs, rcgen, utoipa, hyper + hyperlocal (unix socket). Flutter 3.50.1 (nixpkgs), riverpod, go_router, dio, swagger_parser.

**Spec:** [spec-v1-overview](../specs/spec-v1-overview.md), [spec-backend](../specs/spec-backend.md),
[spec-agent](../specs/spec-agent.md), [spec-frontend](../specs/spec-frontend.md). Read the matching spec section before each task.

## Global Constraints
- Public repo: no real IPs, domains, host logins or secrets in tracked files. Real values go in `local/` (gitignored). Use `incus.example.com` in examples.
- Ports: app API + web `8484`, agents `8485`. API prefix `/api/v1`. Errors: `{"error":{"code","message"}}`.
- `PROTOCOL_VERSION = 1`. The hub accepts agent version `v` when `v == hub` or `v == hub - 1`.
- Sessions: 32 random bytes, only SHA-256 stored, idle 30 days, absolute 90 days. Cookie `__Host-session` (HttpOnly, Secure, SameSite=Strict). Bearer for Android.
- CSRF: cookie-authenticated writes need header `X-Incus-UI: 1`. Cookie WebSockets need `Origin == public_origin`.
- Login rate limits: 5 failures per client IP per 15 min, 20 in total per 15 min, then `429`. `X-Forwarded-For` is trusted only from `trusted_proxies`.
- TOTP: 6 digits, 30 s step, ±1 step. Fresh TOTP window: 10 min.
- Enrollment tokens: single use, valid 1 h. Agent ping 15 s. The hub marks a host offline 30 s after its last message. Reconnect backoff 1 s, doubling, capped at 30 s.
- Agent RPC default timeout 30 s. Instance cache refresh every 30 s and on lifecycle events. Incus project always `default`.
- Android package id `dev.harumi.haruincus`. Targets: web and Android only.
- Every behaviour change updates its spec and the spec's `updated:` date in the same commit. Run `docs/index.sh` after doc changes.

## Review Focus
- `phone-1`'s clock drifts (RTC runs fast while powered off; NTP corrects it later). TOTP codes ±30 s must pass and ±90 s must fail, and enrollment expiry must use the hub's clock only. Test in Task 4 and Task 7.
- A host dies in the middle of an RPC: the call must fail with `host_offline` within the 30 s timeout, and its job must go to `failure`, not hang. Test in Task 9.
- An agent reconnects while the hub still holds its old, dead socket: the new connection replaces the old one, and the host stays `online`. Test in Task 9.
- Copying an enrollment token from a terminal adds spaces or newlines: tokens are trimmed and parsed anyway. Test in Task 6.
- A request comes through the proxy without `X-Forwarded-For`, or from an untrusted peer with a forged one: the rate limiter keys on the TCP peer IP. Test in Task 5.

---

## Phase 0: proxy spike

### Task 1: Workspace, dev shell and cross builds

**Files:**
- Create: `flake.nix`, `backend/Cargo.toml` (workspace), `backend/crates/{protocol,server,agent}/Cargo.toml`, `backend/crates/protocol/src/lib.rs`, `backend/crates/server/src/{main.rs,config.rs}`, `backend/crates/agent/src/main.rs`, `docs/guides/guide-dev-setup.md`
- Test: `backend/crates/server/src/config.rs` (unit tests)

**Interfaces:**
- Produces: `protocol::PROTOCOL_VERSION: u32 = 1`. `server::config::Config { bind: SocketAddr, agent_bind: SocketAddr, agent_urls: Vec<Url>, public_origin: Url, trusted_proxies: Vec<IpAddr>, data_dir: PathBuf, web_dir: Option<PathBuf> }`, `Config::load(path: &Path) -> anyhow::Result<Config>` (TOML). Flake outputs: `devShells.x86_64-linux.default`, `packages.x86_64-linux.{hub,agent,hub-aarch64,agent-aarch64}`.

- [ ] **Step 1: Write failing tests** `config_parses_full_example` (all fields from a TOML string) and `config_rejects_missing_bind`.
- [ ] **Step 2:** `cargo test -p server config` → FAIL (no `Config`).
- [ ] **Step 3: Implement** `Config::load`. `flake.nix`: dev shell with cargo, rustc, clippy, rustfmt, rust-analyzer, flutter, sqlite, pkg-config. Packages via `rustPlatform.buildRustPackage` (`cargoLock.lockFile`), and `pkgsCross.aarch64-multiplatform` for the `-aarch64` outputs. The laptop has no aarch64 emulation, so it must be true cross-compilation.
- [ ] **Step 4:** `cargo test -p server config` → PASS. `nix build .#hub-aarch64 .#agent-aarch64` → `file result*/bin/*` reports `ARM aarch64`.
- [ ] **Step 5:** Write `guide-dev-setup.md` (`nix develop`, test, cross build). `docs/index.sh`. Commit `build: cargo workspace, nix dev shell and aarch64 cross builds`.

### Task 2: Hub HTTP skeleton and WebSocket diagnostics

**Files:**
- Create: `backend/crates/server/src/{app.rs,diag.rs}`, `backend/crates/server/assets/diag.html`
- Test: `backend/crates/server/tests/diag.rs`

**Interfaces:**
- Consumes: `Config` (Task 1).
- Produces: `app::router(state: AppState) -> axum::Router`, `AppState` (`Clone`, holds `Arc<Config>`, extended by later tasks). Routes: `GET /healthz` → `200 "ok"`. `GET /api/v1/diag/headers` → JSON `{peer, headers}`. WS `GET /api/v1/diag/echo?ping=<secs>` echoes every frame and, when `ping > 0`, sends a WS ping every `ping` seconds. `GET /diag` → `diag.html`.

- [ ] **Step 1: Write failing tests:** `healthz_ok`, `diag_headers_shows_x_forwarded_for` (send `X-Forwarded-For: 203.0.113.7`, expect it in `headers`), `echo_returns_text_and_binary` (real server on `127.0.0.1:0` + tokio-tungstenite client).
- [ ] **Step 2:** `cargo test -p server --test diag` → FAIL.
- [ ] **Step 3: Implement** the routes. `diag.html` (no framework):
  - buttons: "Idle test" (opens `echo?ping=0`, logs the time the socket closes, if it does) and "Idle test with pings" (`ping=20`);
  - "Throughput" (sends 100 KB/s of binary for 60 s, counts echoed bytes, shows KB/s);
  - shows the result of `/api/v1/diag/headers`.
- [ ] **Step 4:** Tests PASS. `cargo clippy --all-targets -- -D warnings` is clean.
- [ ] **Step 5:** Commit `feat(server): http skeleton and websocket diagnostics`.

### Task 3: Run the spike through the NetBird proxy (with Harumi)

**Files:**
- Create: `docs/reference/reference-proxy.md` (results only, no domain or IP)

- [ ] **Step 1:** `nix build .#hub-aarch64`, then `nix copy --to ssh://<phone-1>` (address in `local/README.md`). On phone-1, run it with a throwaway config (`bind` = its NetBird IP:8484) using `systemd-run --unit incus-ui-spike`.
- [ ] **Step 2:** Ask Harumi to add a NetBird Reverse Proxy route `incus.<domain>` → phone-1 NetBird IP:8484.
- [ ] **Step 3:** Open `https://incus.<domain>/diag`. Run:
  - "Idle test" for 10 min, and record whether and when the socket closed;
  - "Idle test with pings" for 10 min;
  - "Throughput" for 60 s;
  - note which header carries the client IP, and the proxy's peer IP (that becomes `trusted_proxies`).
- [ ] **Step 4:** Pass = the socket with pings stays open for 10 min, throughput ≥ 100 KB/s, and the client IP is visible in a header.
  On fail: stop, write the results, and switch the plan to Cloudflare Tunnel with Harumi before phase 1.
- [ ] **Step 5:** Write the results to `reference-proxy.md`, fill the backend spec's Open items, then `systemctl stop incus-ui-spike`. Commit `docs: netbird proxy websocket results`.

---

## Phase 1: core

### Task 4: Database, users and `admin init`

**Files:**
- Create: `backend/crates/server/migrations/0001_init.sql`, `backend/crates/server/src/{db.rs,auth/mod.rs,auth/password.rs,auth/totp.rs,cli.rs}`
- Test: unit tests in `auth/password.rs`, `auth/totp.rs`. `backend/crates/server/tests/db.rs`

**Interfaces:**
- Produces: `db::open(data_dir: &Path) -> Result<SqlitePool>` (creates the dir with 0700 and runs migrations).
  Tables:
  - `users(id, username UNIQUE, password_hash, totp_secret, created_at)`
  - `sessions(id, user_id, token_hash UNIQUE, created_at, last_seen, fresh_until)`
  - `hosts(id TEXT PK, name UNIQUE, agent_fingerprint NULL, status_note NULL, created_at, last_hello NULL)`
  - `enroll_tokens(host_id, secret_hash, expires_at, used_at NULL)`
  - `registries(name PK, url)`, seeded with `docker.io` → `https://docker.io` and `ghcr.io` → `https://ghcr.io`
- `password::hash(&str) -> String`, `password::verify(&str, &str) -> bool` (argon2id).
- `totp::new_secret() -> String` (base32), `totp::verify(secret: &str, code: &str, now: SystemTime) -> bool`, `totp::otpauth_uri(secret, username) -> String` (issuer `incus-ui`).
- CLI: `incus-ui serve --config <path>`, `incus-ui admin init --config <path>`. `admin init` asks for a username and a password twice (minimum 12 characters), prints the otpauth URI and a terminal QR, asks for one code to confirm, then saves. It refuses if a user already exists.

- [ ] **Step 1: Write failing tests:**
  - `password_roundtrip`, `password_rejects_wrong`;
  - `totp_accepts_now_and_plus_minus_30s`, `totp_rejects_plus_minus_90s`, `totp_rejects_non_digits`;
  - `migrations_seed_two_registries`, `admin_init_refuses_second_user` (call the non-interactive core `create_user(pool, username, password, secret)`).
- [ ] **Step 2:** Run → FAIL.
- [ ] **Step 3: Implement.** Keep the prompting in `cli.rs` and the logic in `create_user` so it can be tested.
- [ ] **Step 4:** `cargo test -p server` → PASS.
- [ ] **Step 5:** Commit `feat(server): sqlite schema, users, totp and admin init`.

### Task 5: Auth API, sessions, CSRF and rate limits

**Files:**
- Create: `backend/crates/server/src/auth/{session.rs,api.rs,limiter.rs,extract.rs}`, `backend/crates/server/src/client_ip.rs`
- Test: `backend/crates/server/tests/auth.rs`

**Interfaces:**
- Consumes: `db`, `password`, `totp` (Task 4). `Config.trusted_proxies`, `Config.public_origin`.
- Produces:
  - Routes: `POST /api/v1/auth/login {username,password,totp}` → `200 {token, user}` plus a `Set-Cookie` header. `POST /auth/logout`. `GET /auth/me`. `POST /auth/reauth {totp}` → sets `fresh_until = now + 10 min`.
  - Extractors: `AuthUser { user_id, session_id, fresh: bool }` (cookie or `Authorization: Bearer`, CSRF enforced for cookie writes) and `FreshAuthUser` (rejects with `403 reauth_required`).
  - `client_ip::resolve(peer: IpAddr, headers: &HeaderMap, trusted: &[IpAddr]) -> IpAddr` (right-most untrusted `X-Forwarded-For` hop).
  - Error codes: `unauthorized`, `bad_credentials`, `rate_limited`, `csrf`, `reauth_required`.

- [ ] **Step 1: Write failing tests:**
  - `login_ok_sets_host_cookie` (cookie name `__Host-session`, HttpOnly, Secure, SameSite=Strict), `login_wrong_totp_is_bad_credentials`, `bearer_token_works_for_me`, `logout_kills_session`;
  - `session_idle_30d_expires`, `session_absolute_90d_expires` (injectable clock);
  - `cookie_write_without_header_is_csrf`, `bearer_write_without_header_ok`;
  - `sixth_failure_from_one_ip_is_429`, `twenty_first_failure_total_is_429`;
  - `xff_ignored_from_untrusted_peer`, `xff_used_from_trusted_peer`, `missing_xff_uses_peer`;
  - `reauth_makes_session_fresh_for_10_min`.
- [ ] **Step 2:** Run → FAIL.
- [ ] **Step 3: Implement.** The limiter is an in-memory sliding window keyed by `resolve()`'s IP plus a global counter. Only failures count.
- [ ] **Step 4:** PASS. Clippy clean.
- [ ] **Step 5:** Commit `feat(server): login, sessions, csrf, reauth and rate limits`.

### Task 6: Wire protocol crate

**Files:**
- Create: `backend/crates/protocol/src/{lib.rs,msg.rs,frame.rs,token.rs}`
- Test: unit tests in each file

**Interfaces:**
- Produces (all `serde`, JSON `#[serde(tag = "type", rename_all = "snake_case")]`):
  - `enum AgentMsg { Hello(Hello), Res{id: u64, ok: bool, data: Option<Value>, error: Option<RpcError>}, Event{data: Value}, Stats{data: Value}, StreamClose{stream_id: u32, code: i32} }`
  - `enum HubMsg { Req{id: u64, op: String, args: Value}, StreamOpen{stream_id: u32, kind: String, args: Value}, StreamResize{stream_id: u32, cols: u16, rows: u16}, StreamClose{stream_id: u32} }`
  - `struct Hello { agent_version, protocol_version: u32, hostname, arch, os, kernel, incus_version, system: Option<String>, booted_kernel: Option<String> }`
  - `struct RpcError { code: String, message: String }`
  - `frame::encode(stream_id: u32, bytes: &[u8]) -> Vec<u8>` (u32 big-endian prefix), `frame::decode(&[u8]) -> Result<(u32, &[u8])>`
  - `fn is_compatible(hub: u32, agent: u32) -> bool`
  - `struct EnrollToken { hub_urls: Vec<String>, hub_fingerprint: String, host_id: String, secret: String }` with `encode() -> String` (base64url JSON) and `decode(&str) -> Result<Self>`
  - `fn fingerprint(der: &[u8]) -> String` (lowercase hex SHA-256)

- [ ] **Step 1: Write failing tests:** `hello_json_roundtrip`, `req_has_type_tag` (`{"type":"req",...}`), `frame_roundtrip`, `frame_rejects_short`, `compat_same_and_one_older_only` (`(1,1)` true, `(2,1)` true, `(1,2)` false, `(3,1)` false), `token_roundtrip`, `token_decode_trims_whitespace_and_newlines`, `token_decode_rejects_garbage`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(protocol): wire messages, frames and enrollment token`.

### Task 7: Hub identity, enrollment and agent listener

**Files:**
- Create: `backend/crates/server/src/agents/{identity.rs,enroll.rs,listener.rs}`, `backend/crates/server/src/hosts/api.rs`
- Test: `backend/crates/server/tests/enroll.rs`

**Interfaces:**
- Consumes: `protocol::{EnrollToken, fingerprint}`, `db`, `AuthUser`.
- Produces:
  - `identity::load_or_create(data_dir) -> Identity { cert_der, key_der, fingerprint }` (EC P-384, 10 years, `hub.key` 0600).
  - `POST /api/v1/hosts {name}` → `201 {host_id, token, install_command}`, where `install_command = "incus-ui-agent enroll <token>"`. Host status `pending`.
  - Agent listener on `agent_bind` (rustls; accepts any client cert at the TLS layer, then checks in the app):
    - `POST /enroll {host_id, secret}`: secret valid, unused and not expired, measured on the hub's clock → pin the client cert fingerprint and mark the token used → `200`. Otherwise `403`.
    - WS `GET /agent`: the client cert fingerprint must match a host's `agent_fingerprint`. Otherwise refuse before upgrading.

- [ ] **Step 1: Write failing tests** (real TLS on 127.0.0.1, test certs from rcgen):
  - `identity_persists_across_loads`;
  - `create_host_returns_decodable_token` (fingerprint matches identity);
  - `enroll_pins_fingerprint`, `enroll_token_single_use`, `enroll_token_expires_after_1h` (injectable clock);
  - `agent_ws_rejects_unknown_cert`, `agent_ws_accepts_pinned_cert`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(server): hub identity, agent enrollment and mtls listener`.

### Task 8: Agent: enroll, link, Incus forward, host info

**Files:**
- Create: `backend/crates/agent/src/{main.rs,state.rs,enroll.rs,link.rs,incus.rs,info.rs,backoff.rs}`
- Test: `backend/crates/agent/tests/{incus_forward.rs,link.rs}`, unit tests in `backoff.rs`

**Interfaces:**
- Consumes: `protocol::*` (Task 6), the hub endpoints from Task 7.
- Produces:
  - CLI: `incus-ui-agent enroll <token> [--state-dir /var/lib/incus-ui-agent]` and `incus-ui-agent run [--state-dir ..] [--incus-socket /var/lib/incus/unix.socket] [--shell-user root]`.
  - State files: `agent.crt`, `agent.key` (0600), `hub.toml {hub_urls, hub_fingerprint, host_id}`.
  - `backoff::delay(attempt: u32) -> Duration` (1, 2, 4, 8, 16, 30, 30… s).
  - Ops: `incus.request {method, path, body}` → `{status, body}` (via hyperlocal on the socket); `host.info` → `{hostname, uptime_s, load1, mem_total, mem_used, disk_total, disk_used}`.
  - Events: subscribes to the socket's `/1.0/events?type=lifecycle,operation` and sends `AgentMsg::Event`.
  - On link: sends `Hello` first, then pings every 15 s, and pushes `AgentMsg::Stats` (the `host.info` data) every 15 s. Unknown op → `Res{ok:false, error.code:"unknown_op"}`.

- [ ] **Step 1: Write failing tests:**
  - `backoff_schedule`, `stats_pushed_every_15s` (injectable clock);
  - `incus_request_forwards_method_path_body` (fake Incus = axum on a `UnixListener` in a temp dir);
  - `unknown_op_returns_error`;
  - `enroll_then_link_sends_hello_first` (uses the Task 7 hub in-process);
  - `link_refuses_hub_with_other_fingerprint`;
  - `events_are_forwarded` (the fake Incus events WS pushes one lifecycle event).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(agent): enroll, outbound link, incus forwarding and host info`.

### Task 9: Hub agent registry, RPC and host status

**Files:**
- Create: `backend/crates/server/src/agents/{registry.rs,rpc.rs}`, `backend/crates/server/src/hosts/status.rs`
- Test: `backend/crates/server/tests/registry.rs`

**Interfaces:**
- Consumes: the listener (Task 7), `protocol` (Task 6).
- Produces:
  - `Registry::call(&self, host_id: &str, op: &str, args: Value, timeout: Duration) -> Result<Value, RpcError>`. Error codes: `host_offline`, `timeout`, or the agent's own code.
  - `Registry::subscribe() -> broadcast::Receiver<HubEvent>`.
  - `enum HubEvent { HostStatus{host_id, status}, IncusEvent{host_id, data}, HostStats{host_id, data} }`.
  - `enum HostStatus { Pending, Online, Offline{last_seen}, Error{message} }`.
  - `GET /api/v1/hosts` → `[{id, name, status, last_seen, arch, os, incus_version, agent_version}]`. `GET /hosts/{id}` adds `host.info`. `DELETE /hosts/{id}` drops the pin and disconnects the agent.

- [ ] **Step 1: Write failing tests** (in-process hub + test agent client):
  - `call_roundtrip`;
  - `call_on_unconnected_host_is_host_offline_immediately`;
  - `agent_dies_mid_call_fails_within_timeout` (kill the socket after `Req`; expect an error within 30 s, using a short test timeout);
  - `offline_after_30s_silence` (injectable clock);
  - `reconnect_replaces_old_connection` (second link with the same cert; the first is dropped and status stays `Online`);
  - `incompatible_protocol_sets_error_status` (agent sends `protocol_version: 3`);
  - `one_older_protocol_accepted`;
  - `delete_host_disconnects_agent`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(server): agent registry, rpc and host status`.

### Task 10: Instances, jobs and actions

**Files:**
- Create: `backend/crates/server/src/{incus.rs,jobs.rs}`, `backend/crates/server/src/instances/{cache.rs,api.rs,model.rs}`, `backend/crates/server/tests/fixtures/instances_recursion2.json` (a scrubbed copy of real output from a host: names fine, no IPs from `local/`, replace them with documentation ranges)
- Test: `backend/crates/server/tests/instances.rs`

**Interfaces:**
- Consumes: `Registry::call` (Task 9) with op `incus.request`.
- Produces:
  - `incus::get(reg, host, path) -> Result<Value>` and `incus::send(reg, host, method, path, body) -> Result<Value>` (unwrap Incus's `{type, metadata}`; an async response returns the operation path).
  - `InstanceSummary { host_id, host_name, name, kind: Container|Vm|Oci, status, ipv4: Vec<String>, image: Option<String>, stale: bool }`. `kind = Oci` when the instance config has `image.type == "oci"`. Check this on a real host with a throwaway `docker:hello-world` launch, note the result in spec-backend, then delete the instance.
  - `GET /api/v1/instances?host=` (from the cache; an offline host's entries have `stale: true`).
  - `POST /api/v1/hosts/{host}/instances/{name}/actions {action: start|stop|restart, force: bool}` → `202 {job_id}`. Offline host → `409 host_offline` at once.
  - `Jobs::spawn(kind, host, fut) -> JobId`. Job status `Running|Success|Failure{message}`, kept for 1 h. `GET /api/v1/jobs/{id}`. Actions wait with repeated `GET /1.0/operations/{id}/wait?timeout=30`.
  - The cache refreshes when an agent connects, on lifecycle `IncusEvent`s and every 30 s.

- [ ] **Step 1: Write failing tests:**
  - `map_fixture_to_summaries` (kinds, status, IPv4 from `state.network`, image from `config["image.description"]`);
  - `offline_host_entries_are_stale`;
  - `action_on_offline_host_is_409_now`;
  - `start_action_creates_job_that_succeeds` (fake agent answers `PUT /1.0/instances/x/state` with an async op, then the wait returns success);
  - `failed_operation_sets_job_failure_with_message`;
  - `lifecycle_event_triggers_refresh`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(server): instance cache, actions and jobs`.

### Task 11: App event stream and OpenAPI

**Files:**
- Create: `backend/crates/server/src/{events.rs,openapi.rs}`, `docs/reference/openapi.json` (generated)
- Test: `backend/crates/server/tests/events.rs`

**Interfaces:**
- Consumes: `Registry::subscribe`, `Jobs`, the instance cache.
- Produces:
  - WS `GET /api/v1/events` (auth; cookie needs a valid Origin). JSON messages `{"type":"host.status"|"host.stats"|"instance.updated"|"instance.removed"|"job.updated", ...}`, WS ping every 20 s.
  - `incus-ui openapi` prints the OpenAPI JSON. A test fails if `docs/reference/openapi.json` is out of date.

- [ ] **Step 1: Write failing tests:** `events_require_auth`, `cookie_ws_bad_origin_rejected`, `job_update_is_pushed`, `host_status_change_is_pushed`, `openapi_file_is_current`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. Annotate all routes so far with `utoipa`. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(server): app event stream and openapi spec`.

### Task 12: Flutter app: login, hosts, instances

**Files:**
- Create: `frontend/` (`flutter create --org dev.harumi --project-name incusui --platforms web,android`), `frontend/lib/{main.dart,router.dart}`, `frontend/lib/api/` (generated by swagger_parser from `docs/reference/openapi.json`), `frontend/lib/features/{auth,hosts,instances,shell_layout}/...`, `frontend/lib/core/{events.dart,theme.dart}`
- Test: `frontend/test/...`

**Interfaces:**
- Consumes: the API and events from Tasks 5–11.
- Produces:
  - Routes `/login`, `/instances`, `/hosts`, `/settings`. Any `401` → `/login`.
  - Web uses cookies and sends `X-Incus-UI: 1` on writes. Android asks for the server URL on first run, then stores the bearer token in `flutter_secure_storage`.
  - Layout (spec-frontend): sidebar at ≥ 840 px, bottom navigation below that. Instance table columns: name, host, type, status, IPv4, image. Filters: host, status, type. Search.
  - Hosts page: status, arch, Incus version, last seen. "Add host" → name → shows the install command with a copy button.
  - Start/Stop/Restart buttons show a spinner until `job.updated`. Offline host rows are greyed out with "last seen" and actions disabled.

- [ ] **Step 1: Write failing widget tests** (mock API with `dio` interceptors):
  - `login_flow_navigates_to_instances`, `bad_credentials_shows_message`;
  - `instances_table_shows_columns`, `filter_by_host`, `offline_host_rows_disabled`;
  - `start_button_spins_until_job_done`;
  - `narrow_width_uses_bottom_nav`;
  - `add_host_shows_install_command`.
- [ ] **Step 2:** `flutter test` → FAIL. **Step 3:** Implement. **Step 4:** `flutter test` PASS and `flutter build web` succeeds.
- [ ] **Step 5:** Commit `feat(app): login, hosts and instances for web and android`.

### Task 13: Hub serves the web app

**Files:**
- Modify: `backend/crates/server/src/app.rs`
- Test: `backend/crates/server/tests/web.rs`

**Interfaces:**
- Consumes: `Config.web_dir`.
- Produces: `GET /` and static files from `web_dir`. Any non-`/api/` path that isn't a file returns `index.html` (SPA fallback). `/api/...` 404s stay JSON.

- [ ] **Step 1: Write failing tests:** `root_serves_index`, `deep_link_falls_back_to_index`, `unknown_api_path_is_json_404`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(server): serve the flutter web build`.

### Task 14: Minimal NixOS modules

**Files:**
- Create: `nix/modules/{hub.nix,agent.nix}`. Modify: `flake.nix` (`nixosModules.{hub,agent}`, a `web` package from `flutter build web`, and `hub` built with `web_dir` pointing at it)
- Test: `nix/tests/modules.nix` (NixOS VM test, x86_64: hub + agent on one node with Incus, enroll, and `GET /api/v1/hosts` shows `online`)

**Interfaces:**
- Produces:
  - `services.incus-ui-hub = { enable; settings (TOML → /etc/incus-ui/config.toml); }`: systemd, DynamicUser, `StateDirectory=incus-ui`, opens 8484 and 8485 only on `settings`' interfaces.
  - `services.incus-ui-agent = { enable; shellUser ? "root"; }`: runs as root, `StateDirectory=incus-ui-agent`, needs Incus, starts after `incus.service`, `Restart=always`. It does nothing until enrolled (it exits 0 with a log line when there's no state).

- [ ] **Step 1:** Write the VM test → `nix build .#checks.x86_64-linux.modules` FAIL.
- [ ] **Step 2:** Implement the modules. **Step 3:** The VM test PASSES.
- [ ] **Step 4:** Update `guide-dev-setup.md` with how a host config imports the modules (a `git+file:` input now; github later).
- [ ] **Step 5:** Commit `feat(nix): hub and agent nixos modules`.

### Task 15: Roll out to the 3 hosts (with Harumi)

**Files:**
- Modify (outside this repo, private): each host's NixOS config. Create: `docs/guides/guide-enroll-host.md` (generic, no addresses)

- [ ] **Step 1:** phone-1: add the `incus-ui` flake input, `services.incus-ui-hub` (bind to its NetBird IP, `trusted_proxies` from Task 3) and `services.incus-ui-agent`. Deploy with the command in `local/README.md`.
- [ ] **Step 2:** Harumi runs `incus-ui admin init` on phone-1 and scans the QR code. Harumi types the password, never Claude.
- [ ] **Step 3:** Add the agent to phone-2's config and deploy. For homelab, Harumi adds the module to its config (not in this machine's projects).
- [ ] **Step 4:** For each host, run "Add host" in the UI, then the install command on the host, as root.
- [ ] **Step 5: Phase 1 done check** at `https://incus.<domain>` on the laptop and the phone's browser: log in, see all 3 hosts `online`, see homelab's instances, stop and start `Linux-VM` (ask Harumi first, it's theirs), then stop phone-1's agent and confirm only that host goes offline and the UI keeps working. Write `guide-enroll-host.md`, then commit `docs: enrolling a host`.
