---
id: plan-instance-editing
type: plan
status: active
tags: [plan, backend, frontend, incus-api, auth]
updated: 2026-12-27
summary: Build plan for instance editing: a versioned draft, typed settings and devices, YAML, and the Config tab.
---

# Instance editing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An instance's settings, devices, cloud-init, profiles and description can be changed after creation, by forms or YAML.

**Architecture:** The hub reads the editable part of an instance into a `Draft`, changes it by a form or by YAML, and writes the whole instance back with `If-Match`. Everything that changes a draft is a pure function, so [plan-profiles](plan-profiles.md) reuses it. The app's editor talks to an `EditorTarget`, so profiles can plug into it.

**Tech Stack:** Rust (`axum`, `utoipa`, `yaml-rust2`), Flutter (`flutter_riverpod`, generated client). No new dependency. The agent is unchanged (it already does `if_match`).

**Spec:** [spec-instance-editing](../specs/spec-instance-editing.md). Read it, and `DESIGN.md` for the app, before each task.

## Global Constraints
- Public repo: no secrets, real IPs, domains or private instance names. Examples use RFC 5737 addresses.
- Backend gate, in `backend/`: `cargo fmt --all --check && cargo clippy --locked --workspace --all-targets -- -D warnings && cargo test --locked --workspace --no-fail-fast`.
- App gate, in `frontend/`: `dart format --output=none --set-exit-if-changed lib/core lib/features test && flutter analyze && flutter test`.
- After a route or schema change: `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then `dart run swagger_parser` in `frontend/`.
- Every new endpoint takes `AuthUser`, never `Allow`, and is `Rule::Never` in `server/tests/keys_table.rs`.
- Every handler: names, then `target::check`, then the host. Writes answer `202 {job_id}` with job kind `instance.config`.
- Never in a log, job, error or event: env values, cloud-init text, YAML. Reads that carry them are `Cache-Control: no-store`.
- Behaviour and its doc change in the same commit. No pull request unless Harumi asks.

## Review Focus
- **A form edits a device that a profile gives:** every property the form doesn't have (`security.acls`, `limits.ingress`) is copied into the override. Task 2.
- **YAML typed by hand** has `boot.autostart: true` and `limits.cpu: 2` unquoted: stored as `"true"` and `"2"`. Task 4.
- **A whole section is deleted from the YAML by accident:** refused, not taken as "remove all". Task 4.
- **Only the profile list changes**, to one that is privileged: still asks for a fresh code. Task 3.
- **The kept version of an updated container** is opened and saved: refused, its marks stay. Task 3.

## Files
| File | Holds |
|---|---|
| `backend/crates/server/src/instances/edit/draft.rs` | `Draft`, hidden keys, the body of the write |
| `…/edit/settings.rs`, `…/edit/devices.rs`, `…/edit/yaml.rs` | pure changes to a `Draft` |
| `…/edit/api.rs` | routes, read model, the versioned write |
| `…/images/create.rs` | `host_openings`, the rule for what reaches the host |
| `frontend/lib/features/editor/{data,providers,widgets}/` | the editor, for instances and later profiles |
| `server/tests/edit.rs` | integration tests, on `Env`/`Fake` of `tests/common/incus.rs` |

---

### Task 1: The draft and what reaches the host

**Files:** Create `instances/edit/{mod.rs,draft.rs}`. Modify `images/create.rs`, `instances/mod.rs`.

**Interfaces (produces):**
```rust
pub struct Draft { pub description: String, pub ephemeral: bool, pub profiles: Vec<String>,
    pub config: BTreeMap<String, String>, pub devices: BTreeMap<String, BTreeMap<String, String>> }
impl Draft {
    pub fn from_record(record: &Value) -> Draft;          // own config and devices, without hidden keys
    pub fn into_put(self, record: &Value) -> Value;       // architecture, stateful and hidden keys from `record`
}
pub fn hidden(key: &str) -> bool;                         // "volatile.", "image.", "user.incusui."
// images/create.rs
pub fn host_openings(config: &Value, devices: &Value) -> BTreeSet<(String, String)>;
pub fn gives_host_access(config: &Value, devices: &Value) -> bool;   // !host_openings(..).is_empty()
```

- [ ] **Step 1: Write the failing tests** (unit tests in both files)
  - `a_draft_round_trip_keeps_hidden_keys`: a record with `volatile.eth0.hwaddr`, `image.os`, `user.incusui.image`, `limits.cpu`; `from_record` has only `limits.cpu`; `into_put` has all four, plus `architecture` and `stateful`.
  - `each_opening_is_listed`: `security.privileged=yes`, `raw.lxc`, a disk with `source=/srv`, `type=gpu`, a nic with `nictype=physical`, one with `nictype=sriov`, a proxy with `bind=instance` each give exactly one entry. A nic with `network`, a volume disk and a `tcp:`→`tcp:` proxy give none.
  - `an_entry_names_its_value`: changing a path disk's `source` changes its entry.
- [ ] **Step 2: Run** `cargo test -p server draft host_openings` → FAIL (not defined).
- [ ] **Step 3: Implement.** An entry is `("config.<key>", value)` or `("device.<name>", device JSON)`. Keep today's rules of `gives_host_access` and add the two new ones to `is_harmless`.
- [ ] **Step 4: Run** the backend gate → PASS. Fix any API-key test that expected the old rule, and add to `docs/specs/spec-api-keys.md` that physical NICs and `bind=instance` proxies now count.
- [ ] **Step 5: Commit** `feat(hub): the editable part of an instance, and what reaches the host`.

### Task 2: Settings and device changes

**Files:** Create `instances/edit/{settings.rs,devices.rs}`.

**Interfaces (consumes `Draft`; produces):**
```rust
pub struct Settings { pub description: Option<String>, pub profiles: Option<Vec<String>>,
    pub set: BTreeMap<String, String>, pub unset: Vec<String> }
pub fn apply_settings(draft: &mut Draft, settings: &Settings) -> Result<(), String>;

#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeviceSpec {
    RootDisk { size_gib: u32 },
    HostPath { source: String, path: String, readonly: bool },
    Nic { network: String, managed: bool, ipv4: Option<Ipv4Addr>, mac: Option<String> },
    PortForward { protocol: PortProtocol, listen_address: IpAddr, listen_port: u16, connect_port: u16 },
    Gpu { pci: Option<String> },
    Removed,
}
/// `inherited` are the devices the instance's profiles give, by name.
pub fn set_device(draft: &mut Draft, name: &str, spec: &DeviceSpec, inherited: &Map<String, Value>) -> Result<(), String>;
pub fn remove_device(draft: &mut Draft, name: &str) -> Result<(), String>;
```

- [ ] **Step 1: Write the failing tests**
  - `only_listed_keys`: `set` takes `boot.autostart`, `boot.autostart.priority`, `boot.autostart.delay`, `security.nesting`, `security.privileged`, `security.protection.delete`, `security.secureboot`, `cloud-init.user-data`, `cloud-init.network-config`, `environment.TZ`; `raw.lxc` and `limits.memory` are refused (memory and CPUs stay with `PATCH .../limits`).
  - `bad_cloud_init_is_refused_without_quoting_it`: uses `cloud_init::check`.
  - `an_override_keeps_what_the_form_lacks`: inherited `eth0` with `security.acls`; `Nic{network: "br1", managed: true, ..}` gives an own `eth0` with `network=br1` and the same `security.acls`.
  - `an_unmanaged_bridge`: `managed: false` gives `nictype=bridged`, `parent`, and no `network`.
  - `root_disk_size`: copies the inherited root (`path=/`), sets `size=30GiB`; refused without any root disk.
  - `a_port_forward`: the shape of `CreateOci::port_devices` (`listen=tcp:0.0.0.0:8080`, `connect=tcp:127.0.0.1:80`); port `0` refused.
  - `removed_hides_a_profile_device`: `Removed` gives `{type: none}`; `remove_device` of that brings the profile's back; `remove_device` of an inherited-only name is refused, naming `Removed`.
  - `device_names`: `[A-Za-z0-9][A-Za-z0-9._-]{0,62}`.
- [ ] **Step 2: Run** `cargo test -p server edit::` → FAIL.
- [ ] **Step 3: Implement.** A spec owns only its own properties: start from the own or inherited device of the same type, replace those, drop an owned optional one that is `None`. Another type replaces the whole device.
- [ ] **Step 4: Run** `cargo test -p server edit::` → PASS.
- [ ] **Step 5: Commit** `feat(hub): changes to settings and devices`.

### Task 3: The endpoints and the versioned write

**Files:** Create `instances/edit/api.rs`, `tests/edit.rs`. Modify `instances/api.rs` (routes), `storage/volumes.rs` (use `Draft::into_put`), `openapi.rs`, `tests/{keys_table,keys_sockets}.rs`, `docs/specs/spec-backend.md`.

**Interfaces (produces):**
```rust
// GET    /api/v1/hosts/{host}/instances/{name}/editable?project=          (getEditableInstance) → Editable
// PATCH  .../{name}/settings   {version, description?, profiles?, set, unset}   (updateInstanceSettings)
// PUT    .../{name}/devices/{device}   {version, device: DeviceSpec}           (setInstanceDevice)
// DELETE .../{name}/devices/{device}?version=                                  (removeInstanceDevice)
pub struct Editable { pub version: String, pub kind: String /* container|vm|oci|profile */, pub running: bool,
    pub description: String, pub ephemeral: bool, pub profiles: Vec<String>,
    pub config: Vec<ConfigEntry>, pub devices: Vec<Device>, pub inherited: Vec<Device>, pub gpus: Vec<Gpu> }
pub struct Gpu { pub pci: String, pub name: String }     // from Incus GET /1.0/resources
/// Read, check, change, check again, write with If-Match, as a job.
pub async fn save(state: &AppState, caller: &Caller, host: &str, project: &Project, name: &str, version: &str,
    change: impl FnOnce(&mut Draft, &Map<String, Value>) -> Result<(), ApiError>) -> Result<Accepted, ApiError>;
/// Expanded config and devices of a draft: its profiles in order, then its own.
pub async fn expanded(registry: &Registry, host: &str, project: &Project, draft: &Draft) -> Result<(Value, Value), ApiError>;
```

- [ ] **Step 1: Write the failing tests** in `tests/edit.rs` (the fake gives an `etag` on the instance)
  - `a_save_writes_everything_back_with_its_version`: the `PUT` has `if_match` = the etag and keeps `volatile.*`, `user.incusui.*` and a device no form knows.
  - `an_old_version_is_refused`: `version` differs → `409 conflict` "it was changed meanwhile; read it again", no `PUT`. A `412` from Incus fails the job with the same text.
  - `an_agent_without_etag`: `409 agent_too_old`.
  - `reaching_the_host_needs_a_fresh_code`: stale session; `security.privileged=true`, a path disk, a GPU, and `profiles: ["priv"]` alone each give `403 reauth_required` and no `PUT`. Removing a path disk, and changing `boot.autostart` of an already privileged instance, pass.
  - `a_kept_or_unfinished_version_is_not_saved`: with `user.incusui.previous_of` or `.new_for` → `409 conflict`; `.previous_of` = own name → "its last update was cut short; roll back first".
  - `during_an_update`: `409 conflict` (`state.locks`).
  - `secrets_stay_out_of_job_errors`: Incus refuses with a text holding an env value → the job says `***` (`Target::hide_secrets`).
  - `keys_get_403` for all four.
- [ ] **Step 2: Run** `cargo test -p server --test edit` → FAIL (404 routes).
- [ ] **Step 3: Implement.** `save`: `incus::get_tagged`, compare versions, `Draft::from_record`, `change`, `expanded` of the new draft against the record's `expanded_config`/`expanded_devices`; if `host_openings(after) - host_openings(before)` isn't empty, `caller.host_access(host, now)?`; then `spawn_write` with `incus::put_tagged`.
- [ ] **Step 4: Run** the backend gate, then regenerate `openapi.json` and the Dart client → PASS.
- [ ] **Step 5: Commit** `feat(hub): change an instance's settings and devices`.

### Task 4: YAML

**Files:** Create `instances/edit/yaml.rs`. Modify `edit/api.rs`, `openapi.rs`, `tests/{edit,keys_table,keys_sockets}.rs`.

**Interfaces (produces):**
```rust
pub fn to_yaml(draft: &Draft) -> String;
pub fn from_yaml(text: &str) -> Result<Draft, String>;       // the message has the line
// GET .../{name}/yaml → {version, yaml}   (getInstanceYaml)      PUT .../{name}/yaml {version, yaml}   (setInstanceYaml)
```

- [ ] **Step 1: Write the failing tests**
  - `yaml_round_trip`: `from_yaml(to_yaml(d)) == d`, with values `"true"`, `"007"`, a multi-line cloud-init and an empty string.
  - `unquoted_values_become_text`: `true` → `"true"`, `2` → `"2"`.
  - `all_five_sections_are_needed`: `description`, `ephemeral`, `profiles`, `config`, `devices`; a missing one says "`devices` is missing; write `devices: {}` to remove all".
  - `refused`: an unknown top-level key, a list or map as a config value, a `volatile.`, `image.` or `user.incusui.` key, a device without `type`, broken YAML (message has the line, not the text).
  - In `tests/edit.rs`: `yaml_needs_the_same_fresh_code` (`raw.lxc`), `yaml_keeps_hidden_keys`, read is `no-store`.
- [ ] **Step 2: Run** `cargo test -p server yaml` → FAIL.
- [ ] **Step 3: Implement** with `yaml-rust2`'s loader and emitter; the `PUT` calls `save` and replaces the draft.
- [ ] **Step 4: Run** the backend gate; regenerate API file and client → PASS.
- [ ] **Step 5: Commit** `feat(hub): an instance as YAML`.

### Task 5: The editor in the app

**Files:** Create `features/editor/data/{editor_target.dart,edit_form.dart}`, `features/editor/providers/editor_provider.dart`, `features/editor/widgets/{editor_sections.dart,settings_dialog.dart,device_dialog.dart,yaml_page.dart}`, `test/features/editor/{edit_form_test.dart,editor_test.dart}`. Modify `features/instances/widgets/detail/config_tab.dart`, `router.dart`, `features/tasks/data/task_view.dart`, `test/screens_test.dart`, `test/support/sample_hub.dart`, `docs/specs/spec-frontend.md`.

**Interfaces (consumes the generated client; produces, for [plan-profiles](plan-profiles.md)):**
```dart
abstract interface class EditorTarget {
  String get hostId;
  Future<Editable> read();
  Future<String> settings(SettingsUpdate update);              // job id
  Future<String> setDevice(String name, DeviceUpdate update);
  Future<String> removeDevice(String name, String version);
  Future<YamlDocument> readYaml();
  Future<String> writeYaml(YamlDocument document);
}
class EditorSections extends ConsumerWidget { const EditorSections({required this.target}); }
SettingsUpdate settingsDiff(Editable now, SettingsDraft edited);   // only what changed
```

- [ ] **Step 1: Write the failing tests**
  - `settingsDiff` sends only changed keys; a cleared field goes to `unset`; no change sends nothing.
  - The Config tab shows General, Resources, Boot, Security, Environment, Cloud-init, Devices and "Edit as YAML"; Environment values are hidden until shown (`isSecretKey`); Secure Boot only for a VM.
  - A device of a profile is marked with its name and offers "Override" and "Remove from this instance".
  - `reauth_required` asks for a code and sends again (`withFreshCode`); `409` shows "changed meanwhile" and reads again.
  - Host offline: every Edit is off. YAML page: leaving with changes asks first.
  - The Cloud-init form says that it acts on the first start.
- [ ] **Step 2: Run** `flutter test test/features/editor` → FAIL.
- [ ] **Step 3: Implement.** Resources uses today's limits form (`setInstanceLimits`) and `RootDisk`; volumes keep today's attach and detach. Writes follow the job pattern of `storage/widgets/job_dialog.dart`. Route `/hosts/:h/instances/:n/yaml`.
- [ ] **Step 4: Run** the app gate → PASS; `screens_test.dart` covers the tab at 400, 840 and 1600 px.
- [ ] **Step 5: Commit** `feat(app): edit instances`.

### Task 6: Real Incus and docs

**Files:** Modify `nix/tests/modules.nix`, `docs/specs/{spec-instance-editing,spec-frontend}.md`, `docs/reference/reference-feature-gaps.md`, `docs/INDEX.md`.

- [x] **Step 1:** In the VM test: on the OCI container, set `boot.autostart`, add a port forward, save a change by YAML, run an update, and assert the forward and the setting are still there. Then send a save with an old version and assert `409`.
- [x] **Step 2: Run** `nix build .#checks.x86_64-linux.modules -L` → the test passes.
- [x] **Step 3:** Remove the closed gaps from the gap list, set the spec `status: active`, run `docs/index.sh`.
- [ ] **Step 4:** With Harumi's go-ahead, on `homelab` with a throwaway instance: note which keys and devices apply live for a container and a VM, and write them in the spec and the form's hints.
- [x] **Step 5: Commit** `test(nix): editing on a real Incus`.
