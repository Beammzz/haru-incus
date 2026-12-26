---
id: plan-storage-networks
type: plan
status: done
tags: [plan, backend, agent, frontend, incus-api, network, storage]
updated: 2026-12-26
summary: Build plan for volumes, ISOs, S3 buckets and networks: hub endpoints, two agent streams, two pages, VM from an ISO.
---

# Storage and networks: Implementation Plan

Built. The test on real hosts (Task 11, step 5) is open until Harumi says go.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Volumes, ISOs, S3 buckets and networks of every host are managed in the app, and a VM can be installed from an ISO.

**Architecture:** The hub gets typed endpoints per host in `storage/` and `networks/`; writes are jobs. The agent gets two streams that pass an ISO on to Incus, and `If-Match`. The app gets the pages Storage and Networks, which ask each online host by itself, so an offline one can't hold up the rest.

**Tech Stack:** Rust (`axum`, `hyper`, `utoipa`), Flutter (`flutter_riverpod`, `go_router`, generated client). New in the agent: `reqwest` and `sha2`, both already used by the hub. No new pub packages.

**Spec:** [spec-storage-networks](../specs/spec-storage-networks.md). Read it, and `DESIGN.md` for the app, before each task.

## Start
- **Rechecked against `main` at `adcd28b`** (2026-12-25), after the redesign merged as pull request #12; `5640bd9` of its branch is `3e128a2` there. The design stands. What changed here:
  - `VolumeKind` is taken by the OCI form, and two schemas of one name would overwrite each other in the API file: Task 1 has `StoredKind`.
  - `Caller` takes the place of `AuthUser` in `spawn_host_job` (Task 2), as in `spawn_write`. A handler makes it with `Caller::Person(user)`.
  - The existing `POST /instances` also takes API keys: `kind: iso` refuses them (Task 4).
  - Dashboard is there: the bottom bar has its five, and the sidebar and the helper `sidebarSelected` go by `Destination` (Task 7). Sample data for `screens_test.dart` is in `test/support/sample_hub.dart` (Task 11).
- **How it is built** (Harumi, 2026-12-25): subagent-driven, each task by a fresh agent and reviewed before the next starts, then a review of the whole branch.

## Global Constraints
- Public repo: no secrets, real IPs, domains or names of private instances. Examples use RFC 5737 addresses.
- Backend gate, in `backend/`: `cargo fmt --all --check && cargo clippy --locked --workspace --all-targets -- -D warnings && cargo test --locked --workspace --no-fail-fast`.
- App gate, in `frontend/`: `dart format --output=none --set-exit-if-changed lib/core lib/features test && flutter analyze && flutter test`.
- After a route or schema change: `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then `dart run swagger_parser` in `frontend/`.
- Every new endpoint takes `AuthUser` or `FreshAuthUser`, never `Allow`, and is `Rule::Never` in `tests/keys_table.rs`.
- Every handler: names, then `target::check_host`, then the host. `202 {job_id}` for writes, except bucket keys (Task 6) and the upload's body.
- No new `PROTOCOL_VERSION`. An older agent is found out by its answer and gives `ApiError::AGENT_TOO_OLD`.
- Values: S3 port `8555`; ISO `boot.priority` `10`; volume names `[A-Za-z0-9]([A-Za-z0-9._-]{0,61}[A-Za-z0-9])?`; bucket names 3 to 63 of `[a-z0-9.-]`, starting with a letter or digit; bridge names 2 to 15 of `[A-Za-z0-9._-]`, starting with a letter.
  Only new names are checked so; names that Incus gives are percent-encoded into paths.
- Behaviour and its doc change in the same commit. One pull request, opened only when Harumi asks.

## Review Focus
- **The link gives a web page, not an ISO** (an expired Windows link): refused as "this isn't an ISO", nothing is left. Pinned in Task 3.
- **The bridge was changed outside the app**, so S3 points to an address that is gone: red warning and "Turn off", before Incus restarts. Pinned in Task 6.
- **A volume comes from a profile**: Detach can't work on the instance; the message names the profile. Pinned in Task 2.
- **An instance and a volume have the same name**: a volume's task doesn't open that instance, and doesn't take its lock. Pinned in Tasks 1 and 8.
- **A phone goes to sleep during an upload**: the dialog says it stopped, and nothing half is on the host. Pinned in Tasks 3 and 9.

## Files
| File | Holds |
|---|---|
| `backend/crates/server/src/storage/mod.rs` | routes, name rules, path building, `GET /storage` |
| `…/storage/volumes.rs` | create, change, delete, attach, detach |
| `…/storage/isos.rs` | link and upload |
| `…/storage/buckets.rs` | buckets and keys |
| `…/storage/s3.rs` | the S3 address and its guard |
| `…/networks/mod.rs` | list, create, change, delete |
| `…/images/from_iso.rs` | the VM from an ISO |
| `backend/crates/agent/src/iso.rs` | streams `iso.upload`, `iso.download` |
| `frontend/lib/features/storage/{data,providers,widgets}/` | Storage page |
| `frontend/lib/features/networks/{data,providers,widgets}/` | Networks page |
| `server/tests/{storage,isos,buckets,networks}.rs`, `agent/tests/iso.rs` | tests, on the `Env`/`Fake` of `tests/common/incus.rs` |

---

### Task 1: Read storage and networks, and hear of changes

**Files:** Create `storage/mod.rs`, `networks/mod.rs`, `tests/storage.rs`, `tests/networks.rs`. Modify `app.rs`, `lib.rs`, `openapi.rs`, `events.rs`, `jobs.rs`, `tests/{keys_table,keys_sockets}.rs`.

**Interfaces (produces):**
```rust
// GET /api/v1/hosts/{host}/storage  (getStorage)
pub struct HostStorage { pub pools: Vec<Pool>, pub volumes: Vec<Volume>, pub buckets: Vec<Bucket>, pub s3: S3Status }
pub struct Pool { pub name: String, pub driver: String, pub used: Option<u64>, pub total: Option<u64>, pub buckets: bool }
pub enum StoredKind { Filesystem, Block, Iso }                      // lowercase in JSON
pub struct Volume { pub pool: String, pub name: String, pub kind: StoredKind, pub size: Option<u64>,
    pub instances: Vec<String>, pub profiles: Vec<String> }
pub struct Bucket { pub pool: String, pub name: String, pub size: Option<u64>, pub keys: u32, pub url: Option<String> }
pub struct S3Status { pub mode: S3Mode, pub address: Option<String>, pub network: Option<String>, pub certificate: Option<String>, pub server_name: String }
pub enum S3Mode { Off, Bridge, Everywhere, Broken }                 // lowercase in JSON
// GET /api/v1/hosts/{host}/networks  (listNetworks) → Vec<Network>
pub struct Network { pub name: String, pub kind: String, pub managed: bool, pub description: String,
    pub ipv4: IpSettings, pub ipv6: IpSettings, pub other: BTreeMap<String, String>, pub instances: Vec<String>, pub profiles: Vec<String> }
pub struct IpSettings { pub address: Option<String>, pub nat: bool, pub dhcp: bool, pub ranges: Option<String> }
// storage/mod.rs
pub fn valid_volume_name(&str) -> bool;  pub fn valid_bucket_name(&str) -> bool;
pub fn volume_path(pool: &str, name: &str) -> String;               // "/1.0/storage-pools/{pool}/volumes/custom/{name}"
pub fn users(used_by: &Value) -> (Vec<String>, Vec<String>);        // instances, profiles
// events.rs
AppEvent::StorageChanged { host_id }  // "storage.changed"
AppEvent::NetworksChanged { host_id } // "networks.changed"
// jobs.rs
pub fn area(kind: &str) -> Option<Area>;   // None: people only (volume.*, iso.*, bucket.*, s3.*, network.*)
```
- Reads: `/1.0`, `/1.0/storage-pools?recursion=1`, `/1.0/networks?recursion=1`, and for each pool `/resources`, `/volumes/custom?recursion=1`, `/buckets?recursion=1`, `/buckets/{b}/keys`. A pool whose `/resources` fails has no `used` and `total`; any other failure fails the request.
- `dhcp` is true and `nat` false when unset, as Incus takes them.
- Kind is `content_type`. Snapshots (a `/` in the name) and the network type `loopback` are left out. Two devices of one instance count once. `ipv4.address` is `None` for `none` or unset.
- `S3Mode`: no address `Off`; host part empty, `0.0.0.0` or `[::]` `Everywhere`; the IPv4 or IPv6 of a managed bridge `Bridge`; anything else `Broken`. `url` is `https://<bridge address, or server_name when everywhere>:<port>/<bucket>`, none when `Off` or `Broken`.

- [ ] **Step 1: Failing tests**
  - `storage.rs`: `lists_pools_volumes_and_buckets` (all three kinds, a snapshot left out, users split); `pool_without_resources`; `s3_modes` (table: `""`, `:8555`, `0.0.0.0:8555`, `[::]:8555`, `192.0.2.1:8555` with and without a bridge that has it); `no_secret_in_storage`: the fake's `secret-key` is nowhere in the reply; `offline_host` is `409 host_offline`.
  - `networks.rs`: `managed_and_unmanaged`; `other_settings_are_listed` (`dns.domain` is in `other`, `ipv4.nat` isn't).
  - `events.rs`: `storage-volume-created`, `storage-bucket-key-deleted`, `storage-pool-updated` give `storage.changed`; `network-updated` gives `networks.changed` (the old test said nothing); another project's gives none.
  - `keys_sockets.rs`: a key with all areas gets neither event, nor `job.updated` of `volume.create`; `GET /jobs/{id}` of it is `403`.
- [ ] **Step 2:** `cargo test -p server --test storage --test networks` fails to compile.
- [ ] **Step 3:** Implement. `visible()` and `jobs::show` both use `jobs::area`.
- [ ] **Step 4:** Regenerate spec and client. Both gates pass. Update `spec-backend.md` (events, endpoints), `spec-api-keys.md`. Commit `feat(hub): list storage and networks of a host`.

### Task 2: Change, attach and detach volumes

**Files:** Create `storage/volumes.rs`. Modify `storage/mod.rs`, `incus.rs`, `agent/src/incus.rs`, `instances/target.rs`. Tests: `tests/storage.rs`, `agent/tests/incus_forward.rs`.

**Interfaces (produces):**
```rust
// agent: `incus.request` takes `if_match: Option<String>`, and its reply gains `etag` when Incus sent one
// incus.rs
pub struct Tagged { pub value: Value, pub etag: String }
pub async fn get_tagged(reg, host, path) -> Result<Tagged, IncusError>;      // no `etag`: code "agent_too_old"
pub async fn put_tagged(reg, host, path, body: Value, etag: &str) -> Result<(), IncusError>;  // waits for the operation
// target.rs
pub fn spawn_host_job(state, caller: &Caller, job: NewJob, write: impl Future<…>) -> (StatusCode, Json<ActionResponse>);
```
| Method, path under `/api/v1/hosts/{host}` | Body | Job |
|---|---|---|
| POST `/volumes` | `{pool, name, kind: filesystem\|block, size_mib?}` | `volume.create` |
| PATCH `/pools/{pool}/volumes/{name}` | `{name?, size_mib?}`, one of them; `size_mib: 0` is no limit | `volume.rename`, `volume.resize` |
| DELETE `/pools/{pool}/volumes/{name}` | | `volume.delete` |
| POST `/instances/{name}/volumes` | `{pool, volume, path?}` | `volume.attach` |
| DELETE `/instances/{name}/volumes/{device}` | | `volume.detach` |

- The job's `target` is the volume, for attach and detach the instance. Attach and detach go through `spawn_write` (the instance's lock), the others through `spawn_host_job`.
- Attach: `PATCH` of the instance with device `vol-<n>`, the lowest free one: `{type: disk, pool, source, path?}`. `path` is needed for a filesystem and refused for the other kinds; the rules of `path` are those of `oci/create.rs`.
- Detach: `get_tagged` the instance, take the device out, `put_tagged` with its `architecture, config, description, devices, ephemeral, profiles, stateful`. A `412` becomes "it was changed meanwhile; try again".

- [ ] **Step 1: Failing tests**
  - agent: `if_match_is_sent_and_etag_returned`.
  - hub: `create_sends` (`{"name", "type": "custom", "content_type": "filesystem", "config": {"size": "1024MiB"}}`); `a_block_volume_needs_a_size` `400`; `a_block_volume_doesnt_shrink` `400`; `rename_while_running` gives Incus's text; `delete_in_use` and `delete_used_by_a_profile` `409` naming the user, no `DELETE` sent; `bad_names` `400`.
  - `attach_block_to_a_container` and `attach_a_used_block_volume` `400`; `attach_a_filesystem` sends device `vol-1` when `vol-0` is taken.
  - `detach_keeps_everything_else`: the `PUT` equals the read but for the device; `detach_after_a_change` with `412`; `detach_from_a_profile` `400`, "it comes from the profile `lan`"; `detach_of_the_root_disk` `400`; `detach_with_an_old_agent` is `AGENT_TOO_OLD`'s text.
  - `detach_during_an_image_update` `409 conflict`; `a_volume_named_like_an_instance_takes_no_lock`.
- [ ] **Step 2:** They fail. **Step 3:** Implement. **Step 4:** Regenerate, gates, `spec-backend.md`, `spec-agent.md`. Commit `feat(hub): manage volumes`.

### Task 3: ISOs through the agent

**Files:** Create `agent/src/iso.rs`, `agent/tests/iso.rs`, `storage/isos.rs`, `tests/isos.rs`. Modify `agent/src/{streams,incus}.rs`, `agent/Cargo.toml`, `jobs.rs`.

**Interfaces (produces):**
- Agent stream `iso.upload {pool, name, size}`: input and its answers as in `files.write`. After the last answer one JSON line `{"operation": "/1.0/operations/…"}`, then the end.
- Agent stream `iso.download {pool, name, url, sha256?}`: JSON lines `{"done": n, "total": n?}`, at most one a second, then the `operation` line.
- Both send `POST /1.0/storage-pools/{pool}/volumes/custom` with `Content-Type: application/octet-stream`, `X-Incus-type: iso`, `X-Incus-name`, chunked, on a connection of their own, and end it properly only when all is there and right. Otherwise the connection is dropped, which Incus takes as an error.
```rust
// agent: false until byte 32,774; an ISO has "CD001" or "BEA01" at 32,769
fn is_iso(start: &[u8]) -> bool;
// jobs.rs: `Job.progress: Option<Progress>` in JSON, sent with `job.updated` at most once a second
pub struct Progress { pub done: u64, pub total: Option<u64> }
pub fn spawn_with_progress<F>(self: &Arc<Self>, new: NewJob, f: impl FnOnce(ProgressTx) -> F) -> JobId;
```
| Method, path under `/api/v1/hosts/{host}` | Body | Answer |
|---|---|---|
| POST `/isos` | `{pool, name, url, sha256?}` | `202`, job `iso.download` |
| PUT `/pools/{pool}/isos/{name}` | the file; needs `Content-Length` | `202` once Incus has all of it, job `iso.import` |

- Before the start: the host can run VMs (`vm_support`), the name is free (`409`), the pool has room if the size is known (`400`). The agent also refuses if the file system of `/var/lib/incus` has less room than that.
- Download: `http` and `https` only, also after a redirect; at most 10 redirects; 30 s to connect, 60 s without data. Its URL can hold a token: it isn't in the job, a log or an error.
- The upload ends with the session, like `files.rs`; share its `Pieces`, `Answers` and `send_upload` instead of copying them.

- [ ] **Step 1: Failing agent tests**, against a socket that acts as Incus: `an_upload_arrives_whole` (headers, bytes, `operation`); `a_cut_upload_never_ends_the_body`; `a_download_reports_progress`; `a_wrong_sum_never_ends_the_body`, "the SHA-256 is …, not …"; `a_web_page_is_no_iso`; `a_cut_download`; `a_redirect_to_file_is_refused`; `incus_refuses` gives its text.
- [ ] **Step 2: Failing hub tests:** `a_link_becomes_a_job` with progress, `success` after the operation; `the_url_is_nowhere` (job, task, log); `an_upload_answers_with_a_job`; `without_a_length` `411`; `a_name_that_is_taken`; `no_room`; `a_host_without_vms`; `an_old_agent` (`unknown_kind`) is `409`; `a_lost_link_fails_the_download`; `sign_out_ends_the_upload`.
- [ ] **Step 3:** Implement; take the hub's `reqwest` version and features. Check that both static musl builds (`nix build`, x86_64 and aarch64) still work.
- [ ] **Step 4:** Regenerate, gates, `spec-agent.md`, `spec-backend.md`. Commit `feat: add ISOs from a link or an upload`.

### Task 4: A VM from an ISO

**Files:** Create `images/from_iso.rs`. Modify `images/mod.rs`, `images/create.rs` (share limits, profile, root disk and NIC), `oci/create.rs` (`CreateInstance`). Test: `tests/isos.rs`.

**Interfaces (produces):** `POST /hosts/{host}/instances` also takes
`{kind: "iso", name, pool, iso, cpus?, memory_mib?, disk_gib, profile, network?, secure_boot, windows}`, job `instance.create`.
- Body to Incus: `type: virtual-machine`, `source: {"type": "none"}`, root disk with `size`, device `iso` `{type: disk, pool, source, "boot.priority": "10"}`. `secure_boot: false` → `security.secureboot: "false"`. `windows` → `image.os: "Windows"` and device `tpm` `{type: tpm}`.
- Checks and their order as for an image, with the ISO's existence in the place of the alias. A profile that opens the host needs a fresh code, as there. An API key gets `403 key_forbidden`.

- [ ] **Step 1: Failing tests:** `the_body` for Linux and for Windows without Secure Boot, compared whole; `no_such_iso`; `a_block_volume_is_no_iso`; `a_host_without_vms`; `a_profile_without_a_root_disk`; `a_privileged_profile_needs_a_code`; `a_key_is_refused`; `eject`: `DELETE …/volumes/iso` leaves all else.
- [ ] **Step 2:** They fail. **Step 3:** Implement. **Step 4:** Regenerate, gates, `spec-create-linux.md` (non-goal and hub). Commit `feat(hub): create a VM from an ISO`.

### Task 5: Networks

**Files:** Modify `networks/mod.rs`. Test: `tests/networks.rs`.

**Interfaces (produces):**
| Method, path under `/api/v1/hosts/{host}` | Body | Job |
|---|---|---|
| POST `/networks` | `{name, description?, ipv4, ipv6}` | `network.create` |
| PATCH `/networks/{name}` | `{description?, ipv4?, ipv6?}` | `network.update` |
| DELETE `/networks/{name}` | | `network.delete` |

- `ipv4`, `ipv6`: `{address: "auto" | "none" | "<address>/<prefix>", nat, dhcp, ranges?}` → `ipvX.address`, `.nat`, `.dhcp`, `.dhcp.ranges`. IPv6 `ranges` also sets `ipv6.dhcp.stateful: "true"`. Only keys whose value differs from the host's are sent; `""` takes one away.
- `pub async fn apply(state, host, name, change: Change) -> Result<(), String>` with `enum Change { Update(Value), Delete }` does the write: Task 6 puts the S3 guard there.

- [ ] **Step 1: Failing tests:** `create_a_bridge` (`type: bridge`, the exact config); `an_edit_sends_only_what_changed`: with `dns.domain` set on the host, the `PATCH` has just `ipv4.nat`; `removing_a_range_sends_an_empty_value`; `bad_addresses` `400` (`192.0.2.0/24` as the network's own address, a range outside the subnet, an IPv6 in `ipv4`); `unmanaged_is_read_only` `409` for PATCH and DELETE; `delete_in_use` `409` naming the users; `only_bridges`: a managed `macvlan` is `409` for PATCH.
- [ ] **Step 2:** They fail. **Step 3:** Implement. **Step 4:** Regenerate, gates, `spec-backend.md`. Commit `feat(hub): manage bridge networks`.

### Task 6: Buckets and S3

**Files:** Create `storage/buckets.rs`, `storage/s3.rs`, `tests/buckets.rs`. Modify `networks/mod.rs`, `app.rs` (one lock per host for S3 and network writes), `nix/tests/modules.nix`.

**Interfaces (consumes):** `networks::apply`, `S3Status` from Task 1. **(produces):**
| Method, path under `/api/v1/hosts/{host}` | Body | Answer |
|---|---|---|
| POST `/buckets` | `{pool, name, size_mib?}` | job `bucket.create` |
| PATCH, DELETE `/pools/{pool}/buckets/{name}` | `{size_mib}` | jobs `bucket.resize`, `bucket.delete` |
| GET `…/{name}/keys` | | `[{name, role, access_key}]` |
| POST `…/{name}/keys`, fresh code | `{name, role: read-only\|admin}` | `201 {name, role, access_key, secret_key}`, `no-store` |
| GET `…/{name}/keys/{key}/secret`, fresh code | | `{secret_key}`, `no-store` |
| DELETE `…/{name}/keys/{key}` | | `204` |
| PUT `/s3` | `{mode: off\|bridge\|everywhere, network?}` | job `s3.set`; `everywhere` needs a fresh code |

```rust
pub async fn set_address(state, host, address: &str) -> Result<(), IncusError>; // PATCH /1.0 {"config": {"core.storage_buckets_address": …}}
```
- `bridge` takes a managed bridge that has an IPv4 now, read in the job; `network` may be left out if there is just one. A LAN or NetBird address can't be given at all.
- The guard, in `networks::apply`, when S3 is on this bridge's address and that address changes or the bridge goes: `set_address("")` → the write → read the bridge again → `set_address(new)`. If the first step fails, nothing else is done. After any later failure S3 stays off, and the job says "…, and S3 is off: turn it on again under Storage". Without a new address the job succeeds and S3 is off.

- [ ] **Step 1: Failing tests**
  - Buckets: `the_same_name_in_another_pool` `409`; `bad_names` (`Ab`, `ab`, `-ab`, 64 characters); `delete_sends_one_request`.
  - Keys: `listing_has_no_secret`; `create_and_show_need_a_code` `403 reauth_required`; `secrets_are_no_store`; `no_secret_in_logs`, also when Incus's error quotes it.
  - S3: `bridge_mode_takes_its_address`; `a_bridge_without_ipv4` `400`; `two_bridges_need_a_choice` `400`; `everywhere_needs_a_code`; `a_changed_bridge_is_broken` (`mode: broken`, and `off` works from there).
  - Guard, each checking the order of calls: `an_edit_moves_s3`; `an_edit_of_nat_leaves_s3_alone`; `a_failed_edit_leaves_s3_off`; `a_failed_first_step_changes_nothing`; `deleting_the_bridge_turns_s3_off`; `an_edit_and_s3_set_dont_cross`.
- [ ] **Step 2:** They fail. **Step 3:** Implement.
- [ ] **Step 4: NixOS VM test:** add a bridge to the preseed. Through the hub: turn S3 on, make a bucket and an `admin` key, `PUT` and `GET` an object at the bridge's address with `curl --aws-sigv4 "aws:amz:us-east-1:s3" --cacert`; change the bridge's address and read the object at the new one; `systemctl restart incus` comes back; remove `ipv4.dhcp.ranges` with `""` and find it gone. Run `nix build .#checks.x86_64-linux.modules -L` (the check's name as in `flake.nix`); without KVM here, leave it to CI and say so.
- [ ] **Step 5:** Regenerate, gates, `spec-backend.md`, `reference-hosts.md` (S3 port, firewall line). Commit `feat(hub): S3 buckets, keys and address`.

### Task 7: The app's frame for both pages

**Files:** Create `features/storage/{data/storage_view.dart,providers/storage_provider.dart,widgets/storage_page.dart}`, `features/networks/{providers/networks_provider.dart,widgets/networks_page.dart}`. Modify `destinations.dart`, `sidebar.dart`, `shell_layout.dart`, `host_page.dart`, `router.dart`, `task_view.dart`. Tests: `test/features/{storage/storage_page,networks/networks_page,shell_layout/sidebar,tasks/tasks}_test.dart`, `test/support/fake_hub.dart`.

**Interfaces (produces):**
```dart
enum Destination { …, storage('Storage', '/storage', …), networks('Networks', '/networks', …) }  // new: `bool onPhone`
final storageProvider;   // AsyncNotifierProvider.autoDispose.family<…, HostStorage, String hostId>; reads again on storage.changed, resync, host online
final networksProvider;  // the same for List<Network> and networks.changed
enum StorageTab { volumes, isos, buckets }   // `/storage?tab=&host=`, `/networks?host=`
String formatLimit(int? bytes);              // "No limit" for null
```
- [ ] **Step 1: Failing tests:** both in the sidebar under Hosts, not in the bottom bar, which marks Hosts for them; a phone gets there from two rows on a host's Overview, with that host picked, and Back returns; two hosts in one table, with a host filter in the URL; one host fails: its error with "Try again" above the other's rows; an offline host: "Not shown: phone-2 is offline"; no online host; pools with their bars, `—` without numbers; `storage.changed` reads just that host; empty texts "No volumes yet.", "No ISOs yet.", "No buckets yet."; no overflow at 400, 840, 950, 1600 px with 63 character names.
  - Tasks: titles for every new kind; a `volume.*` task whose target is also an instance's name opens Storage; `volume.attach` opens the instance; `progress` shows as `2.1 of 5.8 GiB`.
- [ ] **Step 2:** Implement, lists only. App gate, `spec-frontend.md`. Commit `feat(app): Storage and Networks pages`.

### Task 8: Volumes in the app

**Files:** Create `storage/widgets/{volumes_tab,new_volume_dialog,attach_dialog}.dart`, `features/instances/widgets/detail/volumes_card.dart`. Modify `overview_tab.dart`. Test: `test/features/storage/volumes_test.dart`.
- [ ] **Step 1: Failing tests:** create, with a size needed for Block; "Change size" of a block volume refuses less; Delete is off while used, with who uses it, else asks for the name; Attach offers only VMs for a block volume, asks for a path only for a filesystem; Overview lists attached volumes with Detach, and "from profile `lan`" without a button; a detach asks, naming the instance; a failed job shows its text and keeps what was typed.
- [ ] **Step 2:** Implement with `confirm_name_dialog.dart`, `core/jobs.dart`. App gate, `spec-frontend.md`. Commit `feat(app): manage volumes`.

### Task 9: ISOs in the app

**Files:** Create `storage/widgets/{isos_tab,add_iso_dialog}.dart`, `create/widgets/iso_fields.dart`, `create/data/iso_form.dart`. Modify `create_page.dart`, `volumes_card.dart`, `files/widgets/transfer_dialog.dart` (used for the upload), `core/form_fields.dart`. Tests: `test/features/storage/isos_test.dart`, `test/features/create/iso_page_test.dart`.
- [ ] **Step 1: Failing tests:** hosts without VMs aren't offered; from a link, with a bad SHA-256 (not 64 hex digits) refused in the form, and progress in the list after closing; upload: the name comes from the file, "About 35 min for 6 GB from outside your network", progress, leaving asks, a cut one says "The upload stopped. Nothing was kept."
  - Create: "Image | ISO" under Virtual machine; no cloud-init; disk required; Secure Boot on; Windows shows the note about the disk driver with a way to add its ISO; changing the host clears an ISO it doesn't have; after success the instance's screen opens.
  - Eject on Overview and in the ISO's row for each VM that has it.
- [ ] **Step 2:** Implement. App gate, `spec-frontend.md`, `spec-create-linux.md`. Commit `feat(app): ISOs and VMs from them`.

### Task 10: Buckets and networks in the app

**Files:** Create `storage/widgets/{buckets_tab,s3_card,bucket_keys_dialog}.dart`, `networks/widgets/{network_dialog,network_page_parts}.dart`. Tests: `test/features/storage/buckets_test.dart`, `test/features/networks/networks_test.dart`.
- [ ] **Step 1: Failing tests**
  - S3 card per host: off with "Turn on"; bridge; LAN and NetBird asks for a code and says who can connect; `broken` in the error colour with "Incus may not start again with this address" and "Turn off"; the firewall line for the state, with the bridge's name, "Copy certificate" and the `/etc/hosts` line.
  - Buckets: a limit; delete asks for the name and says that all in it goes; address and copy; keys with role; a new key's secret shown once more only after a code; closing the dialog forgets it.
  - Networks: an edit sends the address the bridge has, and `auto` only when picked, as Incus then takes a new one; edit shows the instances and profiles that use it before Save; other settings listed, not editable; an unmanaged one has no buttons, with "Not managed by Incus"; delete off while used, else asks for the name; S3 on this bridge: "S3 moves to the new address".
- [ ] **Step 2:** Implement with `withFreshCode`. App gate, `spec-frontend.md`. Commit `feat(app): buckets, S3 and networks`.

### Task 11: Close

- [ ] **Step 1:** Extend the redesign's `screens_test.dart` by both pages and their dialogs, light and dark, with samples in `sample_hub.dart`.
- [ ] **Step 2:** Web build in the browser against a hub with sample data (`test/support/sample_hub.dart` has some); screenshots, wide and phone, for Harumi.
- [ ] **Step 3:** Docs: `spec-storage-networks.md` `active`; the non-goals in `spec-v1-overview.md`; `guide-dev-setup.md` (firewall line, `preseed` writes networks back); `README.md`; this plan `done`; `docs/index.sh`.
- [ ] **Step 4:** Both gates, the VM test in CI. Commit and push.
- [ ] **Step 5:** With Harumi's go-ahead only: a Linux install from an ISO on `homelab`, and S3 on one host.
