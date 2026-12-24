---
id: plan-phase-7-api-keys
type: plan
status: active
tags: [plan, phase-7, backend, frontend, agent, auth, shell, events]
updated: 2026-12-24
summary: Build plan for 1.1.0: API keys with none/read/write per area and host, changeable while in use.
---

# API Keys (1.1.0) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a script or AI agent use the hub's API with its own key, whose access is set per area and per host in the app and changes while it is in use.

**Architecture:** A new hub module `keys/` holds the keys (SQLite), what they may do, and an extractor `Allow<P>` that takes a person's session or a key. The old extractors `AuthUser` and `FreshAuthUser` refuse every key, so an endpoint is closed until its handler is changed. Nothing about a key is cached. The app gets two pages under Settings, the agent one new read-only op.

**Tech Stack:** Rust (`axum`, `sqlx`, `utoipa`, `protocol`), Flutter (`flutter_riverpod`, `go_router`, `material_ui`, generated client). No new crates or pub packages.

**Spec:** [spec-api-keys](../specs/spec-api-keys.md). Read it before each task, with [spec-backend](../specs/spec-backend.md) (Auth, Events, Shells) and [spec-frontend](../specs/spec-frontend.md).

## Global Constraints
- Public repo: neutral host names (`homelab`, `phone-1`, `phone-2`), example addresses from RFC 5737, `incus.example.com`. No secrets, real IPs or domains.
- No builds on Harumi's laptop. Run the gates in a cloud session (`nix develop`), or push to the draft pull request and read GitHub's result.
- Backend gate, in `backend/`: `cargo fmt --all --check && cargo clippy --locked --workspace --all-targets -- -D warnings && cargo test --locked --workspace`.
- App gate, in `frontend/`: `dart format --output=none --set-exit-if-changed lib/core lib/features test && flutter analyze && flutter test`.
- After a route or schema change: in `backend/` `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then in `frontend/` `dart run swagger_parser`. Never edit `docs/INDEX.md`, `openapi.json` or `frontend/lib/api/` by hand.
- Errors are `{"error":{"code","message"}}`. New codes: `key_forbidden` (403). Times are unix seconds on the hub clock (`state.clock`), never the system's.
- Values: token `iui_` + 32 random bytes base64url; at most 20 keys; names 1 to 60 characters; end in 7, 30 (default) or 90 days; host shell 1 h; 120 requests a minute; 4 open sockets; 500 activity entries; logs 200 lines by default, at most 1,000 and 256 KiB.
- A token, a request body, a query and what is typed in a shell never reach a log, the activity or an error.
- The app imports `package:material_ui/material_ui.dart`, not `flutter/material.dart`.
- Behaviour and its doc change in the same commit, with the doc's `updated:` date and `docs/index.sh`.
- Merging the version bump into `main` publishes. Only on Harumi's OK.

## Review Focus
- **Two pages open:** switching `logs` on the phone and `updates` on the web at once keeps both. Pinned in Task 3.
- **The hub's clock is set back** after host shell was turned on: more than 1 h left counts as off, not as a longer hour. Pinned in Task 2.
- **A host is removed and added again under the same name:** the key doesn't reach the new one. Pinned in Task 3.
- **A script that is killed** leaves its sockets behind: their places are free again, so four crashes don't lock the key out. Pinned in Task 7.
- **The reply to "create" is lost:** the key exists but nobody saw its token. The list shows it, and "New secret" repairs it. Pinned in Task 9.

## Files
| File | Holds |
|---|---|
| `backend/crates/server/migrations/0005_api_keys.sql` | tables |
| `server/src/keys/access.rs` | `Area`, `Level`, `Permissions`, `KeyGrant`, the rule for a fresh code. No I/O |
| `server/src/keys/store.rs` | the queries |
| `server/src/keys/extract.rs` | `Caller`, `Allow<P>` |
| `server/src/keys/api.rs` | `/keys`, `/key` |
| `server/src/keys/activity.rs`, `limits.rs` | entries and the middleware; requests and sockets per key |
| `server/src/host_logs.rs`, `agent/src/journal.rs` | system logs |
| `server/tests/keys.rs`, `keys_table.rs`, `keys_sockets.rs` | tests |
| `frontend/lib/features/keys/{data,providers,widgets}/` | the app's pages |

---

### Task 1: Can a cloud session reach the hub?
No code, and nothing to deploy. Harumi starts it, as it needs their cloud account and the real address. The requests are ones that succeed: many refused ones could cause a ban that normal use wouldn't.

- [ ] **Step 1:** In a cloud session, with the hub's address given in the chat: 40 requests, one a second, of `curl -s -o /dev/null -w '%{http_code}\n' <hub>/`.
  Expected: 40 times `200`. No connection at all: allow the domain in the cloud environment's network settings and repeat.
- [ ] **Step 2:** One `curl -i -H 'Authorization: Bearer iui_test' <hub>/api/v1/hosts`. Expected: `401` with the hub's own `{"error":{"code":"unauthorized",…}}`, not a page of the proxy.
- [ ] **Step 3:** If either is `403` or stops answering, CrowdSec refuses the address. Stop and ask Harumi: an exception for `/api/` in the proxy, or no keys from the cloud. Write the result in the spec's `Open`, without the address.

### Task 2: What a key may do

**Files:** Create `migrations/0005_api_keys.sql`, `server/src/keys/{mod,access,store}.rs`. Modify `server/src/lib.rs`. Test: in `access.rs`, `server/tests/keys.rs`.

**Interfaces (produces):**
```rust
pub enum Area { Hosts, Instances, Settings, Logs, SystemLogs, Snippets, Updates, Delete, Shell, HostShell }
#[derive(PartialOrd, Ord, Default)] pub enum Level { #[default] None, Read, Write } // "none" | "read" | "write"
#[derive(Default)] pub enum ReadLevel { #[default] None, Read }
pub struct Permissions { pub hosts: ReadLevel, pub instances: Level, pub settings: ReadLevel, pub logs: ReadLevel,
    pub system_logs: ReadLevel, pub snippets: Level, pub updates: Level, pub delete: bool, pub shell: bool }
impl Permissions { pub fn from_stored(json: &str) -> Permissions }
pub enum KeyHosts { All, Only(BTreeSet<String>) }
pub struct KeyGrant { pub id: i64, pub name: String, pub enabled: bool, pub expires_at: i64,
    pub hosts: KeyHosts, pub permissions: Permissions, pub host_shell_until: Option<i64> }
impl KeyGrant {
    pub fn live(&self, now: i64) -> bool;
    pub fn sees(&self, host: &str) -> bool;
    pub fn may(&self, area: Area, level: Level, now: i64) -> bool; // on/off areas: Level::Write is "on"
}
pub fn needs_fresh(before: &KeyGrant, after: &KeyGrant, now: i64) -> bool;
// store.rs
pub async fn create(pool, new: &NewKey, now: i64) -> Result<(i64, String), StoreError>; // id, token
pub async fn find(pool, token: &str) -> anyhow::Result<Option<KeyGrant>>;  // by SHA-256
pub async fn by_id(pool, id: i64) -> anyhow::Result<Option<KeyGrant>>;
pub async fn turn_off_all(executor) -> sqlx::Result<u64>;
```
- `api_keys.id` is `AUTOINCREMENT`, as for snippets. `StoreError`: `NameTaken`, `TooMany`, `Other(anyhow::Error)`.

- [ ] **Step 1: Failing tests in `access.rs`**
  - `write_includes_read`: `instances: Write` may read and write; `Read` may not write; `None` neither.
  - `stored_json_fails_closed`: `{"instances":"admin","logs":"read","new":"write"}` gives `instances == None`, `logs == Read`; `""` and `"[]"` give `Permissions::default()`.
  - `host_shell_lasts_an_hour`: with `host_shell_until = now + 3600` allowed at `now` and `now + 3599`, not at `now + 3600`; with `now + 3601` not allowed (clock set back).
  - `needs_fresh_only_for_more_risk`, one line per case, from a key with `updates: Write` on `{a}`:

    | Change | Fresh |
    |---|---|
    | `logs` none → read; name; `updates` write → read; host `a` removed; off; end date earlier | no |
    | `delete` or `shell` on; host `b` added; hosts → `All`; end date later; off → on; expired → extended; `host_shell_until` set or moved later | yes |
    | the same five for a key with reads only | no |
    | `delete` on while the key is off (turning it on asks) | no |
- [ ] **Step 2:** Run `cargo test -p server keys::access`. Expected: it doesn't compile.
- [ ] **Step 3:** Write `access.rs`. `needs_fresh`: for each risky area on in a live `after`, true unless `before` was live, had it on, covered every host of `after`, and ended no earlier (`host_shell`: no earlier `host_shell_until`).
- [ ] **Step 4: Failing tests in `tests/keys.rs`:** `create_stores_only_the_hash` (token matches `^iui_[A-Za-z0-9_-]{43}$`, and no column of the row contains it), `find_needs_the_whole_token`, `twenty_first_key_is_refused`, `deleting_a_host_takes_it_off_the_key`.
- [ ] **Step 5:** Write the migration (columns as in the spec) and `store.rs`, with `agents::enroll::random_b64(32)` and `auth::session::token_hash`.
- [ ] **Step 6:** Backend gate passes. Commit `feat(hub): what an API key may do`.

### Task 3: Managing keys

**Files:** Create `keys/api.rs`. Modify `keys/store.rs`, `app.rs`, `error.rs`, `openapi.rs`, `auth/mod.rs` (`reset_login`), `auth/session.rs` (`delete_all`). Test: `tests/keys.rs`, `tests/auth.rs`.

**Interfaces (produces):**
- `ApiKey {id, name, enabled, all_hosts, host_ids, permissions, host_shell_until, created_at, expires_at, last_used, last_ip}`; `CreateKey {name, all_hosts, host_ids, permissions, host_shell, expires_in_days}`; `CreatedKey {key, token}`.
- `UpdateKey`: each optional, unknown fields refused: `name, enabled, all_hosts, host_ids, permissions` (`PermissionsUpdate`, each area optional), `host_shell: bool, expires_in_days`.
- Operations: `listKeys`, `createKey`, `updateKey`, `deleteKey`, `newKeySecret` (tag `keys`).
- `AppState::key_changes: broadcast::Sender<i64>`: a key's id after each change, new secret or delete.
- `ApiError::{KEY_NOT_FOUND, KEY_EXISTS, TOO_MANY_KEYS}` (404, 409, 409).

- [ ] **Step 1: Failing tests**
  - `create_needs_a_fresh_code`: also for a key with no permission, `403 reauth_required`; fresh, `201` with `Cache-Control: no-store` and the token; `listKeys` never has it.
  - `two_changes_at_once_keep_both`: `{"permissions":{"logs":"read"}}` and `{"permissions":{"updates":"read"}}` in parallel; both are set after.
  - `less_access_needs_no_code` and `more_risk_needs_one`: one `PATCH` per row of Task 2's table, with a session that isn't fresh.
  - `host_shell_true_starts_a_new_hour`: `host_shell_until == now + 3600`, and again after 10 min; `false` sets null.
  - `new_secret_ends_the_old_one`: `store::find(old)` is `None`, permissions unchanged.
  - `a_host_added_again_is_not_the_keys`: delete host `a`, insert another with the same name; `host_ids` is empty.
  - `bad_values`: `hosts: "write"`, `expires_in_days: 31`, an unknown host id, an empty or 61 character name, an unknown field: `400 bad_request`.
  - in `tests/auth.rs`: `sign_out_all_turns_keys_off`, `reset_login_turns_keys_off`.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. `PATCH` reads, applies and writes in one `BEGIN IMMEDIATE` transaction, and asks `needs_fresh` inside it. Handlers take `AuthUser`, so a key can't reach them. Send on `key_changes` after the commit.
- [ ] **Step 4:** Regenerate `openapi.json` and the client. Update `sign-out-all` and `reset-login` in `spec-backend.md`. Both gates pass. Commit `feat(hub): create and change API keys`.

### Task 4: Keys can read

**Files:** Create `keys/extract.rs`, `tests/keys_table.rs`. Modify `auth/extract.rs`, `error.rs`, and the read handlers in `hosts/api.rs`, `instances/{api,detail,log,snapshots}.rs`, `images/mod.rs`, `oci/{mod,options,update}.rs`, `packages/mod.rs`, `cloud_init/snippets.rs`, `updates/{api,manager}.rs`, `jobs.rs`.

**Interfaces (produces):**
```rust
pub enum Caller { Person(AuthUser), Key(KeyGrant) }   // an extractor: signed in, nothing more checked
impl Caller {
    pub fn sees(&self, host: &str) -> bool;                       // a person sees all
    pub fn require(&self, area: Area, level: Level, now: i64) -> Result<(), ApiError>;
    pub fn key(&self) -> Option<&KeyGrant>;
}
pub trait Permission { const AREA: Area; const LEVEL: Level; }
pub struct Allow<P>(pub Caller, PhantomData<P>);
```
- One marker type per pair in use: `ReadHosts, ReadInstances, WriteInstances, ReadLogs, ReadSystemLogs, ReadSnippets, WriteSnippets, ReadUpdates, WriteUpdates, Delete, Shell, HostShell`.
- `ApiError::key_forbidden(area, level)`: `this key may not: Containers and VMs, write`, with the area names of the spec.
- `KeyInfo {name, all_hosts, host_ids, permissions, host_shell_until, expires_at}` from `GET /key` (`currentKey`); a person gets `404`.
- `InstanceDetail.settings_hidden: bool`.

- [ ] **Step 1: The table, failing.** `keys_table.rs` has one row per operation id: `(operation_id, Rule)`.
  ```rust
  enum Rule { Never, Public, Needs(Area, Level), AnyKey, Later }
  ```
  `every_operation_is_decided` compares its ids with those in `server::openapi::spec_json()`: missing or extra ones fail with their names. `Later` marks what Tasks 5, 6 and 8 open; it must answer `403 key_forbidden`, like `Never`.
  `AnyKey` is for `currentKey` and `getJob` (its own tests are in Step 2), and `events` from Task 6 on.
  From the table, for each `Needs` row, with a key on all hosts, `{host}` and names filled in and no agent connected, so that an allowed call gets past the check to some other answer:
  - `without_the_area`: every other area at its highest → `403 key_forbidden`;
  - `on_another_host` (rows with `{host}`, a key with a list): → `404`, the same body as for an unknown host;
  - `off_or_expired`: → `401 unauthorized`;
  - `with_exactly_the_area`: neither `401` nor `403`.
- [ ] **Step 2: Failing tests for what no path shows** (in `tests/keys.rs`, hosts `a` and `b`, key on `a`):
  - `lists_show_only_the_keys_hosts`: `/hosts`, `/instances`, `/updates` (hosts, and both rollouts null).
  - `runs_and_jobs_of_another_host_are_not_found`; a `host.reboot` job needs `updates`, others `instances`.
  - `settings_are_hidden`: without `settings`, `config == []`, `devices == []`, `settings_hidden == true`, and the test password in the fixture is nowhere in the body.
  - `check_without_a_host_checks_only_the_keys`.
  - `a_change_counts_from_the_next_request`: `200`, then `logs` off, then `403`, without a new connection.
  - `a_key_in_the_cookie_is_nothing`: `401`.
- [ ] **Step 3:** Run both files. Expected: FAIL.
- [ ] **Step 4:** Implement. A bearer token that starts with `iui_` is only ever looked up as a key. `Allow` checks in the spec's order: live, `{host}` in the path, area. `AuthUser` authenticates the key first, then answers `403 key_forbidden`, so a wrong one is still `401`. Handlers with another path parameter (`getHost`, `getJob`, `getUpdateRun`) ask `sees` themselves.
- [ ] **Step 5:** Regenerate the API files. Both gates pass. Commit `feat(hub): API keys can read`.

### Task 5: Keys can act

**Files:** Modify the write handlers in `instances/{api,snapshots}.rs`, `oci/{create,update,rollback}.rs`, `images/create.rs`, `cloud_init/snippets.rs`, `updates/api.rs`, `jobs.rs`. Test: `tests/keys.rs`, `tests/keys_table.rs`.

**Interfaces:**
- Consumes `Allow<P>`, `Caller`.
- Produces `Caller::host_access(&self, host: &str, now: i64) -> Result<(), ApiError>`: a person needs `fresh` (else `REAUTH_REQUIRED`), a key `HostShell` on that host (else `key_forbidden`). `Jobs::started_by(&self, id: &str, key: i64)`.
- `images::create::gives_host_access(config: &Value, devices: &Value) -> bool`: takes the two parts, so it fits a profile and an instance's `expanded_*`.

- [ ] **Step 1: Failing tests:** change the `Later` rows of these operations to their rule, and add
  - `updates_need_no_code_from_a_key`: `updates: write` starts an update, a rollback and a reboot without `reauth_required`.
  - `update_all_needs_all_hosts`: a key with a list gets `403 key_forbidden`.
  - `host_path_needs_host_shell` and `privileged_profile_needs_host_shell`: `403` with `instances: write`, `202` once host shell is on.
  - `delete_alone_can_follow_its_job`: `202 {job_id}`, then `GET /jobs/{id}` is `200`; another key on that host without `instances` gets `403`.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement; replace each `user.fresh` in `oci/create.rs` and `images/create.rs` by `host_access`. A person's behaviour stays as it is: the existing tests aren't changed.
- [ ] **Step 4:** Regenerate the API files. Both gates pass. Commit `feat(hub): API keys can act`.

### Task 6: Open sockets follow the key

**Files:** Modify `auth/guard.rs`, `events.rs`, `shells/mod.rs`. Create `tests/keys_sockets.rs`.

**Interfaces (produces):**
- `guard::Guard`: `Session(SessionGuard)` or `Key(KeyGuard)`; `guarded(socket, guard, serve)` takes it. The Close is `1008` with `session ended` or `access ended`.
- `KeyGuard::new(state: &AppState, grant: KeyGrant, needs: Option<(Area, String)>)`: reads the key again on its id in `key_changes`, on `Lagged`, and every `state.session_check`. Ends if the key isn't live, the database can't say, or `needs` isn't met. `KeyGuard::grant(&self) -> watch::Receiver<KeyGrant>`.
- `events::visible(event: &AppEvent, grant: &KeyGrant, now: i64) -> bool`.

- [ ] **Step 1: Failing tests**
  - `visible` as a table in `events.rs`: every `AppEvent` variant, with and without its area (spec: `GET /events`), and on another host.
  - `events_follow_a_change`: `instances` turned off → a `resync`, then no more `instance.*`; on again → they come back, on the same socket.
  - `events_without_any_area_are_refused`: `403`.
  - `a_shell_ends_with_its_permission`: for each of `shell` off, host removed from the key, key off, key deleted: Close `1008 access ended` within 1 s, with `session_check` at its 5 s, so the announcement works.
  - `the_check_catches_what_nobody_announced`: `store::turn_off_all` straight in the database, as `admin sign-out-all` does; the shell ends at the next check.
  - `a_host_shell_ends_with_its_hour`: the clock moved on 3600 s.
  - `a_privileged_container_needs_host_shell`: `shell` on, instance with `security.privileged=true`, and one with a host path: an `error` message `key_forbidden`; also when the read of the instance fails.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. For a key, `check` in `shells/mod.rs` reads the instance (`instances::read::one`) and asks `gives_host_access`; a person's shell doesn't get that read.
- [ ] **Step 4:** Set the three operations in the table and regenerate the API files. Update Events and Shells in `spec-backend.md`. Backend gate passes. Commit `feat(hub): open sockets follow an API key's permissions`.

### Task 7: Activity and limits

**Files:** Create `keys/{activity,limits}.rs`. Modify `keys/extract.rs`, `keys/api.rs`, `app.rs`, `access_log.rs`, `shells/mod.rs`, `events.rs`. Test: `tests/keys.rs`, `tests/keys_sockets.rs`, `tests/access_log.rs`.

**Interfaces (produces):**
- `KeyUse {id: i64, area: Option<Area>, refused: bool}` in an `Arc<OnceLock<_>>` that `activity::record` (a middleware) puts in the request; the extractors fill it, `access_log` reads `key` from it.
- `activity::note(state, key: i64, entry: Entry)`; `ActivityEntry {first_at, last_at, count, method, path, status, area, ip}` from `GET /keys/{id}/activity` (`keyActivity`).
- `limits::KeyLimits::request(&self, id: i64, now: SystemTime) -> Result<(), ApiError>`; `socket(&self, id: i64) -> Result<SocketSlot, ApiError>`, freed on drop. Both `429 rate_limited`, with "at most 120 requests a minute with this key" and "at most 4 open connections with this key".

- [ ] **Step 1: Failing tests**
  - `writes_and_refusals_are_noted`: a write, a `403`, a `404` for another host, a `401` of a key that is off. A read that worked isn't. An unknown token isn't.
  - `equal_ones_become_one`: 3 equal refusals → one entry, `count == 3`. The 501st different one drops the oldest.
  - `nothing_secret_is_noted`: a create with `env` and `?x=secret`; neither the value, the query nor the token is in the table or in the captured log.
  - `a_shell_is_noted_twice`: opened and closed.
  - `the_121st_request_in_a_minute`: `429`, not noted, so a flood doesn't write to the database; one minute later `200`.
  - `dropped_sockets_free_their_place`: 4 open, the 5th `429`; drop the 4 TCP connections without a Close; a new one opens.
  - `last_used_is_written_once_a_minute`, with the client's IP from `client_ip::resolve`.
  - `access_log.rs`: the line of a key's request has `key=<id>`; a person's has none.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement. Backend gate passes. Regenerate the API files. Commit `feat(hub): what API keys did, and their limits`.

### Task 8: System logs

**Files:** Create `agent/src/journal.rs`, `server/src/host_logs.rs`. Modify `agent/src/link.rs`, `agent/src/lib.rs`, `server/src/{app,openapi,lib}.rs`. Test: in `journal.rs`, `server/tests/host_logs.rs`, `nix/tests/modules.nix`.

**Interfaces (produces):**
- Agent op `host.logs {unit: "hub"|"agent", lines: u32}` → `{text, truncated}`; errors `bad_args`, `no_such_unit` (`hub` where `is_hub_host` is false), `logs_failed`.
- `journal::read(journalctl: &Path, unit: Unit, lines: u32) -> Result<Value, RpcError>`, 10 s timeout, `kill_on_drop`.
- `GET /api/v1/hosts/{host}/logs?unit=&lines=` (`hostLogs`) → `HostLog {text, truncated}`.

- [ ] **Step 1: Failing agent tests** with a fake `journalctl` script: `runs_only_the_two_units` (its arguments are exactly `-u incus-ui.service -n 200 -o short-iso --no-pager`; `"unit": "sshd"` is `bad_args` and nothing runs), `keeps_the_newest_256_kib` (cut at a line, `truncated: true`), `a_hub_log_only_on_the_hubs_host`.
- [ ] **Step 2: Failing hub tests:** `lines` 0 and 1001 are `400`; default 200; `no_such_unit` → `404`; `unknown_op` → `409 conflict` "update incus-ui on this host first"; `Cache-Control: no-store`; the table row `Needs(SystemLogs, Read)`.
- [ ] **Step 3:** Run both. Expected: FAIL. Implement.
- [ ] **Step 4:** In `nix/tests/modules.nix`, ask the real agent for its own log through the hub: `200` and "incus-ui-agent" in the text. This shows that `journalctl` is on the service's `PATH`.
- [ ] **Step 5:** Update `spec-agent.md` (ops). Regenerate the API files. Gates pass. Commit `feat: read the hub's and agents' logs`.

### Task 9: App: the list and a new key

**Files:** Create `features/keys/data/areas.dart`, `providers/keys_provider.dart`, `widgets/{keys_page,new_key_dialog,permission_rows,token_dialog}.dart`. Modify `router.dart`, `features/auth/widgets/settings_page.dart`. Test: `test/features/keys/keys_page_test.dart`.

**Interfaces (produces):**
- `const areas`: one `KeyArea {title, note, levels, risky}` per area, in the spec's order and with its titles.
- `keysProvider` (`AsyncNotifier<List<ApiKey>>`): `create(CreateKey) → CreatedKey`, `change(int id, UpdateKey)`, `remove(int id)`, `newSecret(int id) → String`.
- `PermissionRows({permissions, hostShellUntil, onChanged})`: used by the dialog and the key's page. It shows each area's `note` and, before a (!) is turned on, the warning.
- `showToken(context, String token)`: Copy and Done; only Done closes it, as in `AddHostDialog`.

- [ ] **Step 1: Failing tests** (`signedInHub()`, `pumpApp`): Settings has "API keys" → `/settings/keys`; the list shows name, hosts, end date, last use, "Off" and "Expired"; "New key" starts with everything None, no host and 30 days, and can't be sent without a name or a host; the notes of the spec are at container settings, both logs and snippets; it asks for a code (`reauth_required` once), then shows the token, and neither Back nor a tap outside closes that; a `create` whose reply is lost shows the error, and the list is read again and has the key.
- [ ] **Step 2:** Run `flutter test test/features/keys`. Expected: FAIL. Implement, with `withFreshCode` for the code.
- [ ] **Step 3:** App gate passes. Commit `feat(app): API keys, list and create`.

### Task 10: App: a key's page

**Files:** Create `widgets/{key_page,key_activity,key_hosts_dialog}.dart`, `providers/key_activity_provider.dart`. Modify `router.dart`. Test: `test/features/keys/key_page_test.dart`.

- [ ] **Step 1: Failing tests**
  - A switch sends exactly `PATCH {"permissions":{"logs":"read"}}`, and nothing else of the key.
  - It shows the new value at once; on an error the old one again, with the error in a SnackBar.
  - Turning on (!) shows its warning (texts in the spec) and then asks for a code; Cancel at either sends nothing more and leaves it off. Turning it off asks nothing.
  - Host shell shows "On until 14:32" and goes to Off by itself at that time.
  - Extend offers 7, 30 and 90 days; New secret and Delete ask first; New secret then shows the token with `showToken`; Delete goes to the list.
  - Activity shows time, method, path, "refused" for 401, 403 and 404, and "×3".
  - An unknown id: "This key no longer exists."
  - At 360 px wide nothing overflows.
- [ ] **Step 2:** Run them. Expected: FAIL. Implement.
- [ ] **Step 3:** Look at both pages once, wide and at 360 px, light and dark, in a real browser against a test hub. Update `spec-frontend.md` (routes and an "API keys" section). App gate passes. Commit `feat(app): change an API key while it is in use`.

### Task 11: Guide, whole-feature check, version

**Files:** Create `docs/guides/guide-agent-api.md`. Modify `README.md`, `spec-api-keys.md`, `AGENTS.md`; version in `backend/Cargo.toml`, `backend/Cargo.lock` (3×), `frontend/pubspec.yaml` (also raise `+N`), `frontend/lib/core/version.dart`, and the generated files.

- [ ] **Step 1:** The guide as the spec's "For the agent" says. Each command in it is run once against a test hub with a key. One line in `AGENTS.md` points to it: with `INCUS_UI_URL` and `INCUS_UI_KEY` set, the hosts can be read through it.
- [ ] **Step 2:** `keys_table.rs`: no `Later` is left; remove that variant.
- [ ] **Step 3:** Go through the spec section by section and name the test for each rule. Write the missing ones.
- [ ] **Step 4:** Version 1.1.0. All checks of the pull request pass, the NixOS tests and static binaries included. Commit `feat: API keys, and release 1.1.0`.
- [ ] **Step 5:** Ask Harumi before merging: it publishes. After their update of the hosts, by hand: a read-only key in a cloud session, a switch turned off while it is used, and a rollback of the hub to 1.0.4 and forward again.
