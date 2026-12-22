---
id: plan-phase-3-oci
type: plan
status: done
tags: [plan, phase-3, oci, backend, frontend, incus-api]
updated: 2026-12-22
summary: Build plan for phase 3: create OCI containers with env, ports and volumes, check for newer images, update and roll back.
---

# Phase 3 (OCI) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Launch a `ghcr.io` or `docker.io` image with env, ports and volumes from the web or phone, see when a newer image exists, update to it with data kept, and go back if it's bad.

**Architecture:** The hub asks the registry for digests itself and drives Incus through the agent as before; each write is one job made of several Incus calls.
An update makes a new container beside the old one and swaps their names, with an undo for every step. The agent doesn't change.

**Tech Stack:** As in phase 2, plus `reqwest` (rustls with `aws-lc-rs`, no OpenSSL) in `server`. No new Dart packages.

**Spec:** [spec-backend](../specs/spec-backend.md) (OCI, REST API), [spec-frontend](../specs/spec-frontend.md) (OCI create form, Screens),
[decision-oci-update-swap](../decisions/decision-oci-update-swap.md) (why a swap, and the Incus behaviour it rests on). Read them before each task.

**Not in this phase:** private images, adding registries, editing env/ports/volumes of an existing container, updating containers not made by incus-ui
(no host has any), profile and network pickers and `images:` creates (phase 5), an update badge in the instance list.

## Global Constraints
- Public repo: no real IPs, domains, host logins or secrets in tracked files, fixtures and commit messages included. Use documentation IP ranges.
- API prefix `/api/v1`. Errors: `{"error":{"code","message"}}`. Writes: `AuthUser` + normal CSRF rules, `202 {job_id}`. Only a create with a host path needs a fresh TOTP.
- Checks run in this order: body, names (`400 bad_request`), fresh TOTP if needed (`403 reauth_required`), unknown host (`404 not_found`), host not online (`409 host_offline`, at once).
- `PROTOCOL_VERSION` stays `1` and the agent crate isn't touched. Incus project is always `default`.
- Env values never reach a log line or a job message.
- Never edit `docs/INDEX.md`, `docs/reference/openapi.json` or `frontend/lib/api/` by hand. After a route or type change, in `backend/`:
  `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then in `frontend/`: `dart run swagger_parser`. Commit both with the change.
- Request types stay flat (no tagged unions): the Dart generator handles those badly.
- Flutter imports `package:material_ui/material_ui.dart`, not `flutter/material.dart`. Wide layout is ≥ 840 px (`isWide`).
- Run everything inside `nix develop`. Backend gate: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`.
  App gate: `flutter analyze && flutter test`.
- Every behaviour change updates its spec and the spec's `updated:` date in the same commit. Run `docs/index.sh` after doc changes.

## Review Focus
- The new image starts and exits at once: the old version must come back by itself, and the message must say why. Test in Task 3.
- The host drops off in the middle of a swap: the hub waits for it and finishes or undoes; never both names missing for good. Tests in Tasks 3 and 4.
- An image that runs as a non-root user gets a new volume: it must be able to write to it. Test in Task 2.
- Only the entrypoint or env of an image changed, same layers: an update must still pick it up. Test in Task 3.
- The instance's page is open on another device during an update: it may blink, but must not stay on "This instance no longer exists." Test in Task 6.

---

## Backend

### Task 1: Image references and registry digests

**Files:**
- Create: `backend/crates/server/src/oci/{mod.rs,image.rs,registry.rs}`, `backend/crates/server/tests/registries.rs`, `backend/crates/server/tests/common/registry.rs`
- Modify: `backend/crates/server/{Cargo.toml,src/lib.rs,src/app.rs,src/openapi.rs,tests/common/mod.rs}`

**Interfaces:**
- Produces:
  - `struct ImageRef { registry: String, repo: String, tag: String }`:
    `fn new(registry: &str, repo: &str, tag: &str) -> Option<ImageRef>` (checks; adds `library/` for a one-part `docker.io` repo),
    `fn parse(&str) -> Option<ImageRef>` for what `Display` writes (`docker.io/library/redis:7`), `fn alias(&self, digest: &str) -> String` (`library/redis:7@sha256:...`).
    Repo: lowercase parts `[a-z0-9]+(?:(?:\.|_|__|-+)[a-z0-9]+)*` joined by `/`, at most 255 characters. Tag: `[A-Za-z0-9_][A-Za-z0-9._-]{0,127}`.
  - `struct Registries` in `AppState.oci`: `async fn digest(&self, server: &Url, image: &ImageRef) -> Result<String, RegistryError>`,
    where `server` is the `registries.url` of the image's registry. Host `docker.io` is asked at `https://registry-1.docker.io`, any other as given.
    `HEAD` with the four Accept types (OCI index and manifest, Docker manifest list and v2); on `401`, one anonymous `GET` of the `WWW-Authenticate: Bearer` realm
    with its `service` and `scope`, then one retry. The realm must be `https` or have the registry's own origin. 10 s per request, no redirects, token reply at most 64 KiB.
    The digest must match `sha256:[0-9a-f]{64}`.
  - `RegistryError` with `Display`: `NotFound` "image not found, or it's private" (404, or 401/403 from the token or the retry),
    `RateLimited` "the registry's rate limit is reached; try again later" (429), `Unreachable` "can't reach the registry", `BadReply` "unexpected reply from the registry".
    `impl From<RegistryError> for ApiError`: `404 image_not_found`, `429 rate_limited`, `502 registry_error` for the other two.
  - `GET /api/v1/registries` (`listRegistries`) → `[Registry { name }]`, by name.
  - `tests/common/registry.rs`: `FakeRegistry` on loopback HTTP: `new().await`, `set(repo, tag, digest)`, `requests() -> Vec<String>`, always asking for a token first,
    and `use_for(&Hub, name)`, which points the row `name` of `registries` at it.

- [ ] **Step 1: Write failing unit tests** in `image.rs`: `docker_short_names_get_library` (`redis` → `docker.io/library/redis:7`, `grafana/grafana` stays, `ghcr.io` + `redis` stays),
  `display_and_parse_round_trip`, `alias_pins_the_digest`, `bad_refs_are_refused` (repo `Redis`, `a//b`, `../x`, `a b`, `x@sha256:1`, `""`; tag `""`, `.x`, `a/b`, 129 characters).
- [ ] **Step 2: Write failing tests** in `tests/registries.rs`: `digest_uses_an_anonymous_token` (HEAD, token, HEAD), `digest_of_a_missing_image_is_not_found`,
  `digest_denied_token_is_not_found` (token `403`), `digest_rate_limit`, `digest_refuses_a_foreign_http_realm` (nothing is sent there), `digest_missing_header_is_a_bad_reply`,
  `registries_are_listed` (`[{"name":"docker.io"},{"name":"ghcr.io"}]`), `registries_need_a_session`.
- [ ] **Step 3:** `cargo test -p server --test registries` → FAIL. **Step 4:** Implement; regenerate `openapi.json` and the Dart client. **Step 5:** Backend gate PASS.
- [ ] **Step 6:** `nix build .#hub` still passes (TLS roots come from the system: check that `serve` finds them under the hardened unit in Task 7). Commit `feat(server): image digests from registries`.

### Task 2: Create an OCI container

**Files:**
- Create: `backend/crates/server/src/oci/{create.rs,options.rs,steps.rs}`, `backend/crates/server/tests/oci_create.rs`
- Modify: `backend/crates/server/src/{error.rs,openapi.rs,incus.rs}`, `backend/crates/server/src/instances/{api.rs,target.rs}`

**Interfaces:**
- Consumes: Task 1's `ImageRef`, `Registries::digest`; `incus::{get, send, wait}`, `Jobs::spawn`, `FreshAuthUser`'s freshness check.
- Produces:
  - `GET /api/v1/hosts/{host}/options` (`hostOptions`) → `HostOptions { pools: Vec<String>, volumes: Vec<VolumeOption { pool, name, used_by: Vec<String> }> }`,
    from `GET /1.0/storage-pools` and `GET /1.0/storage-pools/{pool}/volumes/custom?recursion=1`; only `content_type: filesystem`; `used_by` holds instance names.
  - `POST /api/v1/hosts/{host}/instances` (`createInstance`) → `202 {job_id}`, job kind `instance.create`, with:
    ```rust
    struct CreateInstance {
        kind: CreateKind,              // only `oci` for now
        name: String,                  // 1-59 of letters, digits, `-` (room for `-old` and `-new`); starts with a letter, no `-` at the end
        registry: String, image: String, tag: String,
        env: Vec<ConfigEntry>,         // key [A-Za-z_][A-Za-z0-9_.-]*, no duplicates; value without control characters except tab
        ports: Vec<PortMap>,           // { protocol: tcp|udp, host: u16, container: u16 }, not 0, no duplicate protocol + host
        volumes: Vec<VolumeMount>,     // { kind: new|existing|path, pool: Option<String>, source: String, path: String }
        entrypoint: Option<String>,    // as typed, into `oci.entrypoint`; blank counts as none
    }
    ```
    Volume `source`: a volume name (`[A-Za-z0-9][A-Za-z0-9._-]{0,62}`; `pool` needed) or, for `path`, an absolute host path. `path` is absolute and not `/`; no `..` part in either; no duplicate `path`.
    Every refusal is `400 bad_request` with a message that names the field. Any `kind: path` needs a fresh TOTP. An unknown `registry` is a `400`.
  - `oci/steps.rs`, shared with Task 3: `struct Target { state: AppState, host: String }` with `call(method, path, body) -> Result<Value, IncusError>`, which also waits for an
    operation; `evict(&ImageRef, server: &str, digest: &str)`; `create_stopped(name, config, devices, profiles, description, &ImageRef, server, digest) -> Result<Value, IncusError>`,
    which gives the new instance's record and writes `user.incusui.{image,digest,defaults}`.
    `defaults` is the JSON object of those `oci.{entrypoint,cwd,uid,gid}` that weren't in `config` and that Incus filled in.
- Job order: digest → evict → create without volumes (`source: {type: image, mode: pull, protocol: oci, server, alias}`, `profiles: ["default"]`) →
  new volumes (`initial.uid`/`initial.gid` from the record's `oci.uid`/`oci.gid`) → `PATCH` the devices in → start (`timeout: 30`).
  On a failure before the start: delete the instance, then the volumes made here, and report the first error. A failed start keeps everything:
  "created, but it didn't start: <Incus's text>".
- Evict: `GET /1.0/images?recursion=1`; delete those with `cached`, `properties.type == "oci"`, the same `update_source.server`, a `properties.id` of the same repo (the part before `:` or `@`)
  and not ending in this digest. A failure here is logged and ignored.

- [ ] **Step 1: Check on a host, with Harumi's OK and a throwaway:** a volume made with `initial.uid=1000` and `initial.gid=1000` is writable for a container with `oci.uid: "1000"`,
  and a `shift: "true"` host path mounts. Try both on a phone (its kernel may lack idmapped mounts). Write the result into spec-backend and adjust this task before coding.
- [ ] **Step 2: Write failing tests** (`FakeRegistry` + `Fake`; each checks exact methods, paths and bodies):
  - `create_sends_the_whole_container`: env `A=b c`, ports tcp 8080→80 and udp 53→53, one volume of each kind, an entrypoint; the call order above; the source alias ends in `@` and the digest;
  - `create_records_what_the_image_set`: `defaults` lists `oci.cwd`, `oci.uid`, `oci.gid`, and not the `oci.entrypoint` we gave;
  - `new_volume_belongs_to_the_image_user`: record with `oci.uid: "472"` → `initial.uid: "472"`;
  - `stale_cached_images_are_dropped`: deletes the cached one at another digest; keeps the same digest, `cached: false`, and other repos;
  - `failed_volume_cleans_up`, `failed_pull_makes_no_volume`, `failed_start_keeps_the_container`;
  - `missing_image_fails_the_job` with "image not found, or it's private", and nothing reaches Incus;
  - `bad_requests_are_400`: a table with one case per rule above;
  - `host_path_needs_a_fresh_code`: `403 reauth_required` with a stale session, `202` after `/auth/reauth`; a create without one never asks;
  - `create_on_offline_host_is_409_now`, `create_needs_the_csrf_header`, `options_list_pools_and_volumes`;
  - `env_values_stay_out_of_errors`: an Incus error is reported, the env value is in neither the job message nor the log.
- [ ] **Step 3:** `cargo test -p server --test oci_create` → FAIL. **Step 4:** Implement; regenerate `openapi.json` and the Dart client. **Step 5:** Backend gate PASS.
- [ ] **Step 6:** Update spec-backend. Commit `feat(server): create oci containers`.

### Task 3: Update check and update

**Files:**
- Create: `backend/crates/server/src/oci/{update.rs,swap.rs}`, `backend/crates/server/tests/oci_update.rs`
- Modify: `backend/crates/server/src/{app.rs,error.rs,openapi.rs}`, `backend/crates/server/src/instances/{api.rs,model.rs,detail.rs}`, `backend/crates/server/tests/common/incus.rs`

**Interfaces:**
- Consumes: `Target`, `evict`, `create_stopped` (Task 2).
- Produces:
  - `InstanceSummary.previous_of: Option<String>` (from `user.incusui.previous_of`) and `InstanceDetail.oci_image: Option<String>` (from `user.incusui.image`), both always present.
  - `GET .../{name}/oci/update-check` (`checkUpdate`) → `UpdateCheck { image: String, running_digest: Option<String>, latest_digest: String, update_available: bool }`, `Cache-Control: no-store`.
    Without a valid `user.incusui.image`: `409 not_updatable` "only containers made by incus-ui can be updated". The same goes for the update.
  - `POST .../{name}/oci/update` (`updateInstance`) → `202 {job_id}`, kind `instance.update`.
  - `AppState.swapping: Arc<Mutex<HashSet<(String, String)>>>`, held by a guard that frees it on drop: a second update or rollback of the same instance is `409 conflict` "an update is already running".
  - `swap.rs`: `async fn swap(target: &Target, name: &str, incoming: &str, start: bool) -> Result<(), String>`: makes `incoming` the new `name` and the current one `<name>-old`. Task 4 uses it.
- Update job, in order:
  1. Read the instance. Fail, with nothing changed, if: it's ephemeral ("an ephemeral container is deleted when it stops"); its status is neither `Running` nor `Stopped`;
     its name is over 59 characters; it's a kept version (`previous_of`) or an unfinished new one (`new_for`); the digest is already the newest ("already up to date").
  2. `<name>-old` must be absent, or have `previous_of == name` and be stopped; `<name>-new` must be absent, or have `user.incusui.new_for == name` (a leftover: delete it).
     Otherwise fail: "<other> is in the way; rename or delete it first".
  3. `evict`, then `create_stopped("<name>-new", ...)` with the local (not expanded) config, devices, profiles and description. Config leaves out `volatile.*`, `image.*`,
     `user.incusui.*`, and each `oci.*` key whose value equals the one in `defaults`. No `defaults` → every `oci.*` key is kept. Add `user.incusui.new_for: name`,
     `boot.autostart: "false"` and its own `boot.autostart` as `user.incusui.autostart`, so a leftover never starts at boot beside the old version, on the same volumes.
  4. Read `name` again, since the download may take minutes. It must pass 1 again and be the same instance (`volatile.uuid`) with the same config (without `volatile.*`), devices, profiles
     and description. Otherwise delete `<name>-new` and fail: "it was changed during the download; try again".
  5. `swap`, with `start` = whether it runs in this second read.
- `swap`, each step with its undo, undone in reverse on a failure. The mark comes before anything that can't be seen from outside, so Task 4 can repair a swap cut short at any point:
  1. Mark `name` with all a repair needs, in one `PATCH`: `previous_of: name`, `user.incusui.autostart` = its own `boot.autostart` or `""`, `boot.autostart: "false"`,
     `user.incusui.macs` = its `volatile.<nic>.hwaddr` keys as a JSON object, `user.incusui.running` = `"true"` or `""`. Undo: the old values.
  2. Stop `name` if it runs (`timeout: 30`); if that fails, once more with `force: true`. Undo: start it.
  3. For every `volatile.<nic>.hwaddr` of `name`: `PATCH` it to `""` there, then set it on `incoming`. Undo: the other way round.
  4. Free the name `<name>-old`: delete it (no undo), or, when it is `incoming`, rename it to `<name>-new` (undo: back).
  5. Rename `name` → `<name>-old`, then `incoming` → `name`. Undo: back.
  6. If `start`: start it, wait 5 s (a field on `AppState`, short in tests), and it must be `Running`, else "the new version stopped right after it started". Undo: force-stop it.
  7. Last, unmark the new `name`: `boot.autostart` back from its `user.incusui.autostart` (removed if that is empty), and every `user.incusui.*` mark above and `new_for` to `""`. Undo: the old values.
  - Stop and rename only an instance with our mark: someone may replace one while the link is lost.
  - After an undo that worked: "<why>; the previous version is back". If the undo fails too: "<why>; going back failed: <text>. The old version is <name>-old".
    After an undo, an update deletes the `<name>-new` it made; a rollback deletes nothing.
  - Losing the link (`host_offline`, `timeout`) isn't a failure of the step: wait up to 2 min for the host to be online, read whether the step already happened, then go on or repeat it.

- [ ] **Step 1: Make the fake keep state.** Add `FakeIncus` to `tests/common/incus.rs`: instances with config, devices, status and snapshots; create, `PATCH`, state, rename and delete work on them. It must refuse what
  Incus refuses: renaming a running instance, starting one whose `volatile.*.hwaddr` another instance has, two running ones with the same proxy `listen`, a taken name. It gives new instances a MAC, and
  `fail_next(method, path_part, text)` and `exits_after_start(digest)` make the bad cases.
- [ ] **Step 2: Write failing tests:**
  - `check_compares_digests`, `check_of_a_plain_container_is_409`, `check_registry_errors_have_their_codes`;
  - `update_swaps_and_keeps_the_old_one`: afterwards `web` runs the new digest with the same env, devices and MAC; `web-old` is stopped, has its snapshots, `previous_of` and `boot.autostart: "false"`;
  - `update_downloads_before_it_stops`: the create call ends before the stop call;
  - `update_takes_the_new_entrypoint`: `oci.entrypoint` equal to `defaults` isn't sent; `update_keeps_a_changed_uid`: one changed by hand is; `update_without_defaults_keeps_every_oci_key`;
  - `same_layers_new_digest_drops_the_cached_image`;
  - `second_update_replaces_the_old_backup`, `foreign_old_name_is_in_the_way` (nothing stopped), `leftover_new_is_replaced`;
  - `stopped_container_stays_stopped`, `stop_that_times_out_is_forced`;
  - `failed_start_brings_the_old_one_back` and `new_version_that_exits_brings_the_old_one_back`: the old one runs under its name with its MAC and its old `boot.autostart`, `web-new` is gone, the message says so;
  - `every_failing_step_is_undone`: loops over each call of the swap;
  - `link_drop_in_the_swap_is_waited_out`: drop the agent after the first rename, connect it again, the job succeeds;
  - `two_updates_at_once_are_409`, `ephemeral_is_refused`, `update_on_an_offline_host_is_409_now`, `update_needs_the_csrf_header`.
- [ ] **Step 3:** `cargo test -p server --test oci_update` → FAIL. **Step 4:** Implement; regenerate `openapi.json` and the Dart client. **Step 5:** Backend gate PASS.
- [ ] **Step 6:** Update spec-backend (new fields, codes, messages). Commit `feat(server): update oci containers by swapping`.

### Task 4: Rollback

**Files:**
- Create: `backend/crates/server/src/oci/rollback.rs`, `backend/crates/server/tests/oci_rollback.rs`
- Modify: `backend/crates/server/src/{openapi.rs,instances/api.rs,oci/swap.rs}`

**Interfaces:**
- Consumes: `swap`, `AppState.swapping`, `FakeIncus` (Task 3).
- Produces: `POST .../{name}/oci/rollback` (`rollbackInstance`) → `202 {job_id}`, kind `instance.rollback`.
  - Normal: `name` exists without `previous_of` and `new_for`, and `<name>-old` has `previous_of == name`: `swap(name, "<name>-old", start)`, where `start` is whether `name` runs
    or the kept version's `user.incusui.running` is `"true"`: a new version that crashed is a main reason to roll back, and the old one ran when it was replaced.
    Both must have the same `user.incusui.image`. Otherwise `name` is someone else's, made after the container was deleted: "<name> is in the way; rename or delete it first".
    The version left behind is the new `<name>-old`, so a rollback can be undone with another one.
    A leftover `<name>-new` with `new_for == name` is deleted first, as in an update; any other `<name>-new` is in the way.
  - Repair, when a swap was cut short (the hub restarted): `name` is missing, or has `previous_of == name` or `new_for == name` itself. The version to bring back is the first of `name`, `<name>-old`,
    `<name>-new` that has `previous_of == name`; "the others" are the rest of the three that carry one of the two marks with `name`. In this order, so that a repair cut short can be repaired again:
    1. Stop the others that run. Take the MACs in the version's `user.incusui.macs` off them, and give them to the version.
    2. If another has the name, rename it to `<name>-new`. Rename the version to `name`.
    3. An other that is `<name>-new` with `previous_of == name` (from a rollback cut short) becomes `<name>-old`, else it would be in the way of every later update.
    4. Start the version if its `user.incusui.running` is `"true"`, then unmark it (step 7 of `swap`), then delete `<name>-new` if its `new_for` is `name`.
       If it doesn't start, it is unmarked all the same and the job fails with "the old version is back, but it didn't start: <why>", plus "; roll back again to go to <name>-old" if there is a kept one.
       Else every repair would pick the same broken version again.
  - `name` has `new_for == name` and there is no kept version (deleted by hand): finish the update. Start it if its `user.incusui.running` is `"true"`, unmark it, and fail with
    "there is no kept version of <name>, so its update was finished instead".
  - In a rollback both versions have `previous_of`, and the marks on the one coming back are from the last update. So `swap` also writes the fresh `user.incusui.macs` and `user.incusui.running`
    on `incoming`, in the `PATCH` that gives it the MACs (undo: the old values): whichever version a repair picks, it knows what ran.
  - Neither: the job fails with "there is no kept version of <name>".

- [ ] **Step 1: Write failing tests:** `rollback_swaps_back` (old digest runs, same MAC, own `boot.autostart` again), `rollback_twice_returns_to_the_new_version`, `rollback_without_a_kept_version_fails`,
  `rollback_repairs_a_cut_short_swap` (abort the job after each call of an update's swap from the mark on, and after each call of its undo, then roll back: the old version runs as `name` with its MAC and `boot.autostart`), `rollback_repairs_a_cut_short_rollback` (the same, also when the kept version was stopped at its update: one of the two versions runs as `name`, the other is `<name>-old` or gone, nothing is left as `<name>-new`), `repair_can_be_repaired` (abort the repair after each of its calls, then roll back again), `failed_rollback_is_undone`, `rollback_during_an_update_is_409`.
- [ ] **Step 2:** `cargo test -p server --test oci_rollback` → FAIL. **Step 3:** Implement; regenerate `openapi.json` and the Dart client. **Step 4:** Backend gate PASS.
- [ ] **Step 5:** Update spec-backend. Commit `feat(server): roll back an oci update`.

## App

### Task 5: Create form

**Files:**
- Create: `frontend/lib/features/create/data/create_form.dart`, `frontend/lib/features/create/providers/create_provider.dart`,
  `frontend/lib/features/create/widgets/{create_page.dart,env_fields.dart,port_fields.dart,volume_fields.dart}`, `frontend/lib/core/reauth.dart`
- Modify: `frontend/lib/router.dart`, `frontend/lib/features/instances/widgets/instances_page.dart`, `frontend/test/support/harness.dart`
- Test: `frontend/test/features/create/{create_form_test.dart,create_page_test.dart}`

**Interfaces:**
- Consumes: `createInstance`, `hostOptions`, `listRegistries`, `reauth`, `jobsProvider.follow`, `instancePath`, `errorCode`, `errorMessage`.
- Produces:
  - Route `/create`, opened by a "Create" button in the header of the Instances page (key `create`). The sidebar highlights Instances.
  - `create_form.dart`: `class CreateForm` (the fields as typed) with `Map<String, String> errors()` (by field, such as `name`, `ports.0.host`; the same rules as the hub) and `CreateInstance toRequest()`.
    Pasting `ghcr.io/owner/app:1.2` or `docker.io/redis` into Image splits it into registry, image and tag.
  - `reauth.dart`: `Future<bool> withFreshCode(BuildContext, WidgetRef, Future<void> Function() body)`: runs `body`; on `reauth_required` asks for a 6-digit code, sends it to `/auth/reauth` and runs `body` once more.
    A wrong code shows in the dialog; Cancel gives `false`. Phase 4 reuses it for host shells.
- Page rules:
  - One scrolling column, at most 720 px wide: Host (online hosts only; the only one is preselected), Name, Registry, Image, Tag (`latest`), then Env, Ports and Volumes as rows with Add and Remove, then Entrypoint.
  - Volume row: New volume / Existing volume / Host path. Pool only shows for a new one and starts at `default`, or the first. An existing one shows who uses it. Changing the host reads its options again and clears picked volumes.
  - Under Volumes, always: "Data outside a volume doesn't move to the new version when you update."
  - Errors show under their fields after the first Create. Create is disabled while a job runs, with "Downloading and creating. This can take a few minutes."
  - Success opens the instance's page. A failure shows its message above the button and keeps everything typed. "created, but it didn't start" also gets an "Open <name>" button.

- [ ] **Step 1: Write failing tests.** `create_form_test.dart`: `pasted_reference_is_split`, `a_digest_reference_is_refused`, `errors_match_the_hub_rules` (the table of Task 2), `blank_rows_are_dropped`, `to_request`.
  `create_page_test.dart`: `create_sends_the_form_and_opens_the_instance`, `failure_keeps_the_form`, `not_started_offers_the_instance`, `only_online_hosts_are_offered`, `changing_the_host_reloads_volumes`,
  `host_path_asks_for_a_code_then_retries`, `cancelled_code_creates_nothing`, `fits_a_phone` (400 px wide, no overflow with two rows of each kind).
- [ ] **Step 2:** `flutter test test/features/create` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS, `flutter build web --no-web-resources-cdn` succeeds.
- [ ] **Step 5:** Update spec-frontend. Commit `feat(app): create oci containers`.

### Task 6: Update and roll back in the app

**Files:**
- Create: `frontend/lib/features/instances/providers/update_check_provider.dart`, `frontend/lib/features/instances/widgets/detail/image_card.dart`
- Modify: `backend/crates/server/src/instances/detail.rs` and its test, `frontend/lib/features/instances/data/instance_op.dart`, `frontend/lib/features/instances/providers/{instance_actions.dart,instance_detail_provider.dart}`,
  `frontend/lib/features/instances/widgets/{instance_table.dart,instance_card.dart,detail/overview_tab.dart}`
- Test: `frontend/test/features/instances/image_card_test.dart`, `frontend/test/features/instances/instance_detail_test.dart`

**Interfaces:**
- Consumes: `checkUpdate`, `updateInstance`, `rollbackInstance`, `InstanceSummary.previousOf`, `InstanceDetail.ociImage`, `runOp`, `confirm`.
- Produces: `InstanceOp.update` ("Update") and `InstanceOp.rollback` ("Roll back"); `InstanceActionsController.update(InstanceRef)` and `.rollback(InstanceRef)`, both `Future<bool>`;
  `updateCheckProvider(InstanceRef)`, an auto-dispose `AsyncNotifier` of `UpdateCheck` that reads when opened, on `refresh()` and after an update or rollback here, never on events.
- Rules:
  - The Image card is on Overview only when `ociImage` is set: the reference, the first 12 characters of the running digest, "Up to date", an "Update available" badge or the reason a check failed, "Check again", Update, and Roll back while the list has an
    instance with `previousOf` equal to this name on the same host.
  - Update asks: "Update <name>? The new image is downloaded first, then it's down for a few seconds. Its volumes, env and ports stay. Files outside a volume, and its snapshots, stay in <name>-old."
    With a kept version already there, add: "This replaces the current <name>-old and its snapshots."
  - Roll back asks: "Roll <name> back? The version running now is kept as <name>-old."
  - Hub: `InstanceSummary.new_for: Option<String>` (from `user.incusui.new_for`), always present, next to `previous_of`: the list must know it, since the texts below depend on another instance's marks.
  - `<name>` with `newFor == <name>`: the card says "An update is running, or was cut short.", has no check and no Update, and has Roll back also without a kept version (the hub finishes the update then).
    It asks: "Finish or undo the update of <name>? If the version before it is still there, it comes back and the new one is deleted."
  - An instance with `newFor` naming another shows "Unfinished new version of <x>" where a kept one shows "Previous version of <x>"; its card has no check and no buttons.
  - While an update or rollback started here runs on `<x>`, the cards of `<x>` and of its other version show only "Updating…" or "Rolling back…": the marks change under way.
  - The buttons are off until the instance list is loaded: without it the card can't say what is deleted.
  - An instance with `previousOf` shows "Previous version of <x>" under its name in the list, the cards and on its page, and its Image card has only "Restore as <x>", which calls `rollback` on `<x>`. It works when `<x>` is missing, and when `<x>` is this instance itself (a swap cut short).
    What it asks depends on what the hub will do. One pure function of the list and the instance decides it:
    - `<x>` is there without marks: what Roll back asks for `<x>`.
    - `<x>` has `newFor == <x>`: "Restore <x>? This version becomes <x> again. The unfinished new version that is <x> now is deleted, with its files outside a volume."
    - `<x>` is another instance with `previousOf == <x>`: "Finish the rollback of <x>? It was cut short. The version that is <x> now stays, and this one is kept as <x>-old."
    - `<x>` is this instance: "Restore <x>? An update or rollback of it was cut short. This version stays <x>, and an unfinished new version is deleted."
    - `<x>` is missing: "Restore <x>? It is missing. This version becomes <x> again, and an unfinished new version is deleted." But for `<x>-new` while `<x>-old` has `previousOf == <x>`:
      "Restore <x>? It is missing. <x>-old becomes <x> again, and this version is kept as <x>-old."
  - `instance_detail_provider`: `instance.changed` for a gone instance makes one read; if it's there again, so is the page.

- [ ] **Step 1: Write failing tests:** `image_card_only_for_oci_made_here`, `shows_up_to_date` / `shows_update_available` / `shows_why_the_check_failed`, `update_asks_then_sends`, `update_warns_about_the_old_version`,
  `check_runs_again_after_an_update`, `check_does_not_run_on_events`, `rollback_only_with_a_kept_version`, `previous_version_offers_restore`, `restore_of_a_missing_one_says_what_is_deleted`, `cut_short_update_offers_only_roll_back`, `failed_update_shows_the_message`,
  and in `instance_detail_test.dart` `page_comes_back_after_a_swap` (a `404`, then `instance.changed` with the detail back) next to the unchanged `removed_elsewhere_shows_gone`.
- [ ] **Step 2:** `flutter test test/features/instances` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS, `flutter build web --no-web-resources-cdn` succeeds.
- [ ] **Step 5:** Update spec-frontend. Commit `feat(app): update and roll back oci containers`.

## Ship

### Task 7: Roll out and check (with Harumi)

**Files:**
- Modify: the version (`0.3.0`) in `flake.nix`, `backend/Cargo.toml`, `backend/Cargo.lock`, `frontend/pubspec.yaml`, `frontend/lib/core/version.dart`; this plan (`status: done`); `docs/INDEX.md` (by `docs/index.sh`)

- [x] **Step 1:** Builds pass: `nix build .#hub .#web` and the modules VM test for this machine (`nix build .#checks.<system>.modules -L`).
- [x] **Step 2:** Check that `incusd` finds `skopeo` and `umoci` on homelab (they aren't on the login user's `PATH`; both phones have them). Without them its NixOS config needs them, and that is Harumi's change.
- [x] **Step 3:** Ask Harumi before deploying. Only the hub changes; the agents can stay on 0.2.1. Check that `update-check` reaches both registries from the hardened unit.
- [x] **Step 4: Phase 3 done check**, on the laptop and in the phone's browser, with a throwaway made from one of Harumi's own ghcr images:
  - create it with one env var, one port and one new volume: it runs, the port answers, the env is there, and the app can write to the volume;
  - Harumi pushes a new image to the same tag: "Update available" shows after Check again; Update takes it, the volume's data and the IP are the same, and the down time is noted in this plan;
  - roll back, then roll forward again;
  - push an image that exits at once: the update fails, says so, and the old version runs;
  - keep the page open on the other device meanwhile: it ends up right without a reload;
  - restart the hub in the middle of an update: "Restore as" repairs it.
- [x] **Step 5:** Delete the throwaways and their volumes. Set this plan to `done`, run `docs/index.sh`, commit `docs: phase 3 done`.

**Result (2026-12-22, on a phone host with Incus 7.0.2, public images only):**
- Create took about 19 s. A non-root ghcr image could write to its new volume.
- Down time: update 8.4 to 8.6 s, roll back 8.3 to 8.5 s, a failed update about 22 s until the old version ran again.
- Hub restarted in the middle of an update: the new version ran on, and Roll back brought the old one back.
- Three images that can't stay up (can't start, exits after 3 s, after 5 s): each time the old version came back by itself.
  The first try stopped halfway: a crashed container's stop hook reaches Incus late and by name, see
  [decision-oci-update-swap](../decisions/decision-oci-update-swap.md).
- Checked live later on 2026-12-22 (`phone-2`, a small image made for it): a tag that really moves, an update where only the
  entrypoint differs, a host path (asks for a fresh TOTP, kept by updates), and a host that reboots right after the swap: the hub waited
  for the agent, started the new version and finished the update. A Stop sent during the download is kept: the new version stays stopped.
- A second device with the page open showed the old digest and "Update available" after the update. Fixed: it checks once when `created_at` changes.

## See also
- [plan-phase-2-detail](plan-phase-2-detail.md), [spec-v1-overview](../specs/spec-v1-overview.md), [decision-oci-update-swap](../decisions/decision-oci-update-swap.md)
