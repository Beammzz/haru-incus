---
id: plan-phase-5-ship
type: plan
status: done
tags: [plan, phase-5, backend, frontend, incus-api, cloud-init, android]
updated: 2026-12-23
summary: Build plan for phase 5: create Linux containers and VMs with cloud-init, the Android signing key, docs.
---

# Phase 5 (Ship) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Create a normal Linux container or VM from the browser or the phone, set up by cloud-init without looking up its YAML, and sign the Android app with a key of its own.

**Architecture:** The hub reads the public image list and checks and runs the create on the host through the existing `incus.request`. In the app, cloud-init is one text (`CloudConfig`); fields, the YAML box and snippets all read and write that text.

**Tech Stack:** As in phase 4. New in the hub: `yaml-rust2` 0.13, `flate2` 1.1, `tar` 0.4. New in the app: `yaml` 3.1, `yaml_edit` 2.2.4.

**Spec:** [spec-create-linux](../specs/spec-create-linux.md), [spec-apk-signing](../specs/spec-apk-signing.md). Read them before each task.

**Not in this phase:** package checks for other systems than Debian, Ubuntu and Alpine; forms for the big cloud-init settings; editing profiles or existing instances; the Updates page (phase 6).

## Checked before planning (2026-12-23)
- Incus 7.0.0 source: `qemu` needs `security.secureboot=false` or an `agent:config` disk when the record's `image.requirements.*` say so, and refuses the start without. VM defaults: 1 CPU, 1 GiB, 10 GiB disk.
- The hosts: `environment.driver` is `qemu | lxc` on `homelab` and `lxc` on the phones; all pools are btrfs. Not checked: that `/1.0/warnings` on the phones has the reason.
- `yaml_edit` 2.2.4 keeps comments, order and `|` blocks. Its traps, each a test in Task 7:
  - it writes `yes`, `on`, `1:30` without quotes, which cloud-init (YAML 1.1) reads as true or a number;
  - on a text with only `#cloud-config` it throws, or drops that line; removing the last key leaves `{}`, the last item `[]`;
  - an alias, and a key given twice, throw. Very deep nesting is a `StackOverflowError`, not an exception.
- The Debian and Ubuntu lookups and Alpine's index answer as the spec says.

## Global Constraints
- Public repo: no real IPs, domains, host logins or secrets in tracked files, fixtures and commit messages included. Hosts are `homelab`, `phone-1`, `phone-2`.
- Cloud-init text never reaches a log line, an error or a job message. Errors about it give line and column only.
- API prefix `/api/v1`, errors `{"error":{"code","message"}}`. A new write route follows the CSRF rules of the others (`AuthUser`).
- Limits: `user_data` and a snippet at most 64 KiB; image list 16 MiB, 30 s, kept 6 h; package lookup 10 s, kept 1 h; Alpine index 16 MiB packed, 64 MiB unpacked, kept 6 h; at most 50 names per package request. No redirects.
- The agent and `PROTOCOL_VERSION` don't change.
- Never edit `docs/INDEX.md`, `docs/reference/openapi.json` or `frontend/lib/api/` by hand. After a route change, in `backend/`:
  `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then in `frontend/`: `dart run swagger_parser`. Commit both with the change.
- After `frontend/pubspec.lock` changes: `cd frontend && nix shell nixpkgs#yq -c yq . pubspec.lock > pubspec.lock.json`.
- Flutter imports `package:material_ui/material_ui.dart`, not `flutter/material.dart`. Wide layout is ≥ 840 px (`isWide`).
- Run everything inside `nix develop`. Backend gate: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`. App gate: `flutter analyze && flutter test`, and `dart format` as in CI. One heavy build at a time.
- Tests never reach the internet: `tests/common/web.rs` (Task 1) plays every outside server.
- Each task updates its spec wherever the result differs from what the spec says, with the `updated:` date, in the same commit. Run `docs/index.sh` after doc changes.

## Review Focus
- A field gets text that YAML 1.1 reads as something else (`yes`, `on`, `012`, `1:30`, `~`, `#1`): cloud-init must get that very text. Test in Task 7.
- A pasted config with aliases, tabs, Windows line breaks, a doubled key or absurd nesting: nothing crashes, in the hub or the app, and the text stays as pasted. Tests in Tasks 3 and 7.
- Someone types quickly in the YAML box while the fields follow: the cursor never jumps and no letter is lost. Test in Task 8.
- The image server is slow or down when the form opens: OCI creates work as before, the Linux form says what is wrong and offers Try again. Tests in Tasks 1 and 6.
- The host changes, or goes offline, after half the form was filled in: what still fits stays, a VM can't be sent to a phone. Tests in Tasks 3 and 6.

---

## Hub

### Task 1: The image list

**Files:**
- Create: `backend/crates/server/src/fetch.rs`, `backend/crates/server/src/images/{mod.rs,catalog.rs}`, `backend/crates/server/tests/images.rs`, `backend/crates/server/tests/common/web.rs`
- Modify: `backend/crates/server/src/{lib.rs,app.rs,openapi.rs}`

**Interfaces:**
- Produces:
  - `fetch.rs`: `struct Fetch` (client built on first use, as in `Registries`), `async fn get(&self, url: &Url, max: usize, timeout: Duration) -> Result<Vec<u8>, FetchError>`; `enum FetchError { NotFound, Unreachable, TooLarge, BadReply }`.
  - `catalog.rs`: `fn parse(json: &[u8]) -> Result<Catalog, FetchError>`; `Catalog::for_arch(&self, arch: &str) -> Vec<LinuxImage>`; `Catalog::find(&self, arch: &str, alias: &str) -> Option<&Product>` with `Product { container: bool, vm: bool, cloud: bool, .. }`, cloud variants included.
    `arch` is the agent's (`x86_64`, `aarch64`, `armv7l`), mapped to `amd64`, `arm64`, `armhf`.
  - `struct LinuxImage { alias: String, os: String, release: String, version: Option<String>, variant: String, search: Vec<String>, container: bool, vm: bool, cloud_alias: Option<String> }`.
  - `images::Images`: `fn new(base: Url)`, `async fn catalog(&self) -> Result<Arc<Catalog>, ApiError>`; `AppState.images: Arc<Images>` with base `images::SERVER` = `https://images.linuxcontainers.org`.
  - `GET /hosts/{host}/images` → `[LinuxImage]` (`listLinuxImages`).
  - Tests: `FakeWeb::new()`, `.url`, `.set(path_and_query, status, body)`, `.requests() -> Vec<String>`.
- Rules:
  - Only the newest version of a product counts. `container` = it has `squashfs` or `root.tar.xz`, `vm` = it has `disk-kvm.img`. A product with neither is left out, and so is one that doesn't parse: one bad entry never costs the list.
  - `alias` is the product's first alias. `version` is the first release part of its aliases that starts with a digit, when `release` doesn't (`trixie` → `13`). `search` has all aliases.
  - `variant` `cloud` and `cloud+X` aren't rows; they are the `cloud_alias` of `default` and `default+X`.
  - Order: `os`, then version or release as numbers, newest first, names without a number last, then variant with `default` first.
  - Two requests at once fetch once. A failed refresh keeps the old list and is tried again after 5 min. Without a list: `502 registry_error` "can't read the image server".

- [ ] **Step 1: Write failing tests.** Unit, in `catalog.rs`, on a small fixture with the real format: `debian_has_name_and_version` (`release` `trixie`, `version` `13`, `cloud_alias` `debian/trixie/cloud`), `cloud_variants_are_not_rows`, `freebsd_zfs_pairs_with_its_cloud`,
  `desktop_is_vm_only`, `ten_is_newer_than_nine`, `a_bad_product_is_skipped`. In `tests/images.rs`: `a_host_gets_images_of_its_arch`, `two_requests_fetch_once`, `a_failed_refresh_keeps_the_old_list`, `no_list_is_502`,
  `an_oversized_list_is_502`, `unknown_and_offline_hosts` (`404`, `409`), `needs_a_session`.
- [ ] **Step 2:** `cargo test -p server --test images` → FAIL. **Step 3:** Implement; regenerate `openapi.json` and the Dart client. **Step 4:** Backend gate PASS.
- [ ] **Step 5:** Commit `feat(server): list the images of images.linuxcontainers.org`.

### Task 2: VMs, profiles and networks in the options

**Files:**
- Modify: `backend/crates/server/src/oci/options.rs`, `backend/crates/server/tests/oci_create.rs` (the options tests), `frontend/test/support/{harness.dart,fake_hub.dart}` (new fields in the fake reply)

**Interfaces:**
- Produces:
  - `HostOptions` also has `vms: bool`, `no_vms_reason: Option<String>`, `profiles: Vec<String>`, `networks: Vec<String>`.
  - `async fn vm_support(registry: &Registry, host: &str) -> Result<Result<(), String>, IncusError>`: `Err(reason)` inside when there is no `qemu`. Task 3 uses it.
- Rules:
  - `GET /1.0`: `environment.driver`, split at `|` and trimmed, has `qemu`. If not: `GET /1.0/warnings?recursion=1`, the `last_message` of the entry with type `Instance type not operational` whose message isn't about `lxc`. No such entry, or an error: "This host can't run VMs".
  - `GET /1.0/profiles?recursion=1` and `/1.0/networks?recursion=1` (only `managed: true`), names sorted, `default` first among the profiles.

- [ ] **Step 1: Write failing tests:** `options_with_vms`, `options_without_vms_give_incuss_reason` ("KVM support is missing (no /dev/kvm)"), `no_warning_gives_the_plain_reason`, `warnings_failing_is_not_an_error`, `only_managed_networks`, `profiles_start_with_default`.
- [ ] **Step 2:** `cargo test -p server --test oci_create options` → FAIL. **Step 3:** Implement; regenerate the API files. **Step 4:** Both gates PASS.
- [ ] **Step 5:** Commit `feat(server): say if a host can run VMs, and its profiles and networks`.

### Task 3: Create a container or VM from an image

**Files:**
- Create: `backend/crates/server/src/cloud_init/mod.rs` (the check), `backend/crates/server/src/images/create.rs`, `backend/crates/server/tests/image_create.rs`
- Modify: `backend/crates/server/src/{lib.rs,openapi.rs,instances/target.rs,oci/create.rs,oci/steps.rs}`, `backend/crates/server/Cargo.toml`, `frontend/lib/features/create/data/create_form.dart` (the request type's new name)

**Interfaces:**
- Consumes: `Catalog::find` (Task 1), `vm_support` (Task 2), `Target::{call, discard}`.
- Produces:
  - `CreateInstance` becomes an enum tagged by `kind`: `Oci(CreateOci)` (today's fields, same JSON) and `Image(CreateImage)`, each with a `title` for the Dart generator.
    `CreateImage { name, type: ImageType (container|vm), alias, cpus: Option<u16>, memory_mib: Option<u32>, disk_gib: Option<u32>, profile: String, network: Option<String>, user_data: Option<String> }`.
  - `cloud_init::check(text: &str) -> Result<(), String>`. Task 4 uses it.
  - `Target::hide_text(&mut self, text: &str)`: errors show `***` for the whole text, for each of its trimmed lines and for what follows the first `: ` or `- ` in a line, if at least 4 characters long.
  - `valid_new_name` moves to `instances/target.rs`.
- Rules:
  - `check`: the first line (without `\r`) is `#cloud-config`, `## template: jinja` or starts with `#!`; else "has to start with #cloud-config or #!". Only for `#cloud-config` is the YAML read, with `yaml-rust2`'s `Parser::next_token` in a loop:
    no tree is built, so aliases aren't expanded and nesting doesn't recurse. Nesting over 100: "nested too deeply". The root must be a mapping or empty: "has to be a list of settings (key: value)". A syntax error: "line 3, column 5: not valid YAML", never the parser's own text.
  - Refusals (`400` names the field), in this order: name, ranges (`cpus` 1 to 256, `memory_mib` 64 to 1048576, `disk_gib` 1 to 65536), `user_data`, unknown host, offline host, `alias` not in the list for this arch and type, `user_data` with an alias that isn't a cloud variant,
    a VM without `vm_support` (`400` with the reason), `profile` unknown, `disk_gib` with a profile that has no root disk, then the fresh code.
  - Fresh code (`reauth_required`) when the profile has a disk device whose `source` starts with `/`, `security.privileged` true, or any `raw.*` key.
  - Job: `POST /1.0/instances` with `type` (`container` or `virtual-machine`), `profiles: [profile]`, `source {type: image, mode: pull, protocol: simplestreams, server, alias}`, config `limits.cpu` `"2"`, `limits.memory` `"512MiB"`, `cloud-init.user-data`,
    devices: the profile's root disk device under its own name with `size: "20GiB"` (at the create, since a VM's disk can't shrink later), and `eth0 {type: nic, name: eth0, network}`.
    Then `GET` the record; for a VM `PATCH` in one request what `image.requirements.secureboot` = `false` (`security.secureboot: "false"`) and `image.requirements.cdrom_agent` = `true` (device `agent {type: disk, source: agent:config}`) ask for; then start.
  - Failures as for OCI, with the same texts: `_notStarted` in the app matches on them.

- [ ] **Step 1: Write failing tests.** Unit, in `cloud_init/mod.rs`: `accepts` (header only, a mapping, `\r\n`, `#!/bin/sh`, jinja), `refuses` (empty, no header, `#cloud-config-archive`, a list as root, a tab as indent), `errors_never_quote_the_text`,
  `deep_nesting_is_refused` (60,000 `[`), `aliases_are_not_expanded` (nine levels of ten aliases, under 1 s). In `tests/image_create.rs`: `container_with_everything` and `vm_with_everything` (the exact calls), `blank_limits_are_left_out`,
  `secure_boot_goes_off_when_the_image_says_so`, `rhel_vm_gets_the_agent_disk`, `a_container_gets_neither`, `every_refusal` (a table in the order above), `vm_on_a_host_without_kvm`, `a_profile_with_host_access_needs_a_fresh_code` (each of the three; with a fresh session it works),
  `a_failure_before_the_start_deletes_it`, `a_failed_start_keeps_it`, `user_data_never_reaches_a_message_or_log` (Incus's error quotes a line of it). The tests of `oci_create.rs` stay as they are and pass.
- [ ] **Step 2:** `cargo test -p server --test image_create` → FAIL. **Step 3:** Implement; regenerate the API files. **Step 4:** Both gates PASS.
- [ ] **Step 5:** Update spec-backend (REST API, a link to spec-create-linux). Commit `feat(server): create containers and VMs from images`.

### Task 4: Snippets

**Files:**
- Create: `backend/crates/server/migrations/0003_snippets.sql`, `backend/crates/server/src/cloud_init/snippets.rs`, `backend/crates/server/tests/snippets.rs`
- Modify: `backend/crates/server/src/{app.rs,openapi.rs,cloud_init/mod.rs}`

**Interfaces:**
- Consumes: `cloud_init::check` (Task 3).
- Produces: table `cloud_init_snippets (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, text TEXT NOT NULL, updated_at INTEGER NOT NULL)`; `GET /cloud-init/snippets` → `[{id, name, updated_at}]` by name, `POST` `{name, text}` → `201 Snippet`,
  `GET`, `PUT` `{name, text}` → `Snippet {id, name, text, updated_at}`, `DELETE` → `204`. Operation ids `listSnippets`, `createSnippet`, `getSnippet`, `updateSnippet`, `deleteSnippet`.
- Rules: `name` is trimmed, 1 to 60 characters, no control characters. A taken name is `409 conflict` "there is already a snippet with this name". Unknown id: `404 not_found`.

- [ ] **Step 1: Write failing tests:** `crud`, `the_list_has_no_texts`, `names_are_checked_and_unique` (also on `PUT`; its own name is fine), `the_text_is_checked` (too long, not cloud-init), `unknown_id_is_404`, `needs_a_session_and_csrf`.
- [ ] **Step 2:** `cargo test -p server --test snippets` → FAIL. **Step 3:** Implement; regenerate the API files. **Step 4:** Backend gate PASS. **Step 5:** Commit `feat(server): saved cloud-init snippets`.

### Task 5: The package check

**Files:**
- Create: `backend/crates/server/src/packages/{mod.rs,apt.rs,alpine.rs}`, `backend/crates/server/tests/packages.rs`
- Modify: `backend/crates/server/src/{lib.rs,app.rs,openapi.rs}`, `backend/crates/server/Cargo.toml`

**Interfaces:**
- Consumes: `Fetch` (Task 1), `FakeWeb`.
- Produces:
  - `GET /packages?os=&release=&arch=&name=&name=` (`checkPackages`) → `[{name, state: found|missing|unknown, version?}]` in the order asked. `os`, `release` as in `LinuxImage`, `arch` as in `HostSummary`.
  - `AppState.packages: Arc<Packages>`, `Packages::new(Sources { debian: Url, ubuntu: Url, alpine: Url })`; the defaults are the spec's servers.
- Rules:
  - `400`: no name, over 50, or one that doesn't match `[A-Za-z0-9][A-Za-z0-9+._-]{0,99}`; `release` must match `[A-Za-z0-9.-]{1,40}`: both go into a URL.
  - Debian: `/madison?package=a+b&s=<release>&a=<arch>,all&f=json`, with `+` in a name sent as `%2B`. Ubuntu: `/~ubuntu-archive/madison.cgi?package=a+b&s=<release>,<release>-updates&a=<arch>,all&text=on`, lines `name | version | suite | arch`, the last line of a name wins.
  - Alpine: `/alpine/v<release>/{main,community}/<arch>/APKINDEX.tar.gz` (`edge` without `v`). The file is several gzip parts, so `MultiGzDecoder`; read `P:` and `V:` lines off the async threads. Both parts are needed for `missing`.
  - Another `os`, an error or a limit reached: `unknown` for the names it concerns, with `200`. `unknown` isn't cached.

- [ ] **Step 1: Write failing tests:** `debian_found_and_missing`, `a_plus_in_a_name` (`g++`), `ubuntu_prefers_updates`, `alpine_reads_both_indexes`, `half_an_alpine_index_is_unknown_not_missing`, `other_systems_are_unknown`, `a_dead_server_is_unknown_and_asked_again`, `answers_are_kept_for_an_hour` (test clock),
  `an_unpacked_index_over_the_limit_is_unknown`, `bad_names_are_400`, `only_names_are_sent` (the exact requests).
- [ ] **Step 2:** `cargo test -p server --test packages` → FAIL. **Step 3:** Implement; regenerate the API files. **Step 4:** Backend gate PASS. **Step 5:** Commit `feat(server): check package names for Debian, Ubuntu and Alpine`.

## App

### Task 6: The Linux form, without cloud-init

**Files:**
- Create: `frontend/lib/features/create/data/linux_form.dart`, `frontend/lib/features/create/widgets/{oci_fields.dart,linux_fields.dart,image_picker.dart}`, `frontend/test/features/create/{linux_form_test.dart,linux_page_test.dart}`
- Modify: `frontend/lib/features/create/{widgets/create_page.dart,data/create_form.dart,providers/create_provider.dart}`, `frontend/test/support/{fake_hub.dart,harness.dart}`

**Interfaces:**
- Consumes: the Dart client of Tasks 1 to 3.
- Produces:
  - `enum CreateMode { oci, container, vm }`; the page keeps host, name and mode, and shows `OciFields` (today's fields, moved) or `LinuxFields`.
  - `class LinuxForm`: `LinuxImage? image`, `String cpus`, `String memory`, `MemoryUnit unit` (`mib`, `gib`), `String disk`, `String profile`, `String? network`, `bool cloudInit`, `String userData` (the last two stay off and empty until Task 8);
    `void useHost(List<LinuxImage> images, HostOptions options)`, `Map<String, String> errors(CreateMode mode)`, `CreateInstance toRequest(String name, CreateMode mode)`.
  - `linuxImagesProvider` (family by host id), `String? nameError(String name)` taken out of `CreateForm`.
  - `ImagePicker({images, mode, selected, onPicked})`: a field that opens a searchable list (a dialog; on phones full screen).
- Rules:
  - Rows read "Debian 13 (trixie)", "Alpine 3.22", with the variant behind when it isn't `default`. All words of the search must be in the title or `search`: `deb 13` finds it.
  - Only images for the mode are listed. Changing the mode or host keeps the picked image if the new list has the same alias and it fits, else clears it; a profile or network that isn't there goes back to `default` and "As in the profile".
  - "Virtual machine" is off with `no_vms_reason` under it. If it was picked and the host changes to one without VMs, the mode becomes Linux container and a line says why.
  - Memory with `gib` is sent as MiB. Blank limits aren't sent. Hints for a VM: "Empty: 1 CPU", "Empty: 1 GiB", "Empty: 10 GiB"; for a container "Empty: no limit".
  - A profile with host access makes the hub ask for a fresh code (`withFreshCode`), with the reason "This profile gives access to the host."
  - The image list is read only when a Linux mode is picked, so OCI never waits for it. A failure shows with Try again.

- [ ] **Step 1: Write failing tests.** `linux_form_test.dart`: ranges, GiB to MiB, `useHost` keeps and clears, `toRequest` for both types. `linux_page_test.dart`: `oci_form_is_first_and_unchanged`, `container_is_sent_and_opens`, `vm_is_off_with_the_reason`,
  `changing_to_a_host_without_vms_says_so`, `search_finds_by_name_and_number`, `mode_filters_the_images`, `image_list_failure_leaves_oci_alone`, `retry_reads_the_images_again`, `an_offline_host_keeps_what_was_typed`, `a_profile_with_host_access_asks_for_a_code`, `phone_layout_fits` (400 px).
- [ ] **Step 2:** `flutter test test/features/create` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS; the old create tests pass with no more than the new request type changed. **Step 5:** Commit `feat(app): create Linux containers and VMs`.

### Task 7: Cloud-init as one text

**Files:**
- Create: `frontend/lib/features/cloud_init/data/cloud_config.dart`, `frontend/test/features/cloud_init/cloud_config_test.dart`
- Modify: `frontend/pubspec.yaml`, `frontend/pubspec.lock`, `frontend/pubspec.lock.json`

**Interfaces:**
- Produces (pure Dart, no Flutter import):
  - `class CloudConfig { factory CloudConfig.parse(String text); final String text; final CloudProblem? problem; List<String> get keys; List<String> get packageNames; Object? read(List<String> path); CloudConfig write(List<String> path, Object? value); }`
  - `class CloudProblem { final String message; final int? line; }`: no fields while it is set.
  - `const emptyCloudConfig = '#cloud-config\n'`; `class CloudEditRefused implements Exception { final String message; }`, thrown by `write`, which then has changed nothing.
- Rules:
  - `write` takes a `String`, `bool`, `List<String>`, a `List<Map<String, String>>` (files) or `null`. `null`, `''` and an empty list remove the key, and a mapping that becomes empty goes too. A list is changed item by item, so the comments of the others stay.
  - With no keys yet, the header and the new key are written directly. After the last key goes, only the header and comments are left, never `{}`.
  - A string is written in double quotes when YAML 1.1 or 1.2 would read it bare as something else: `y|yes|n|no|true|false|on|off|~|null` in any case, whatever looks like a number, date or `1:30`.
  - After each edit the result is parsed again; it must start with the same first line and `read(path)` must give the value, else `CloudEditRefused`. Any throw of `yaml_edit`, `StackOverflowError` included, is that too.
  - `problem`: not valid YAML ("Line 3: ..." without the text), a script (`#!`) or jinja text ("This is a script. Edit it as YAML."), a doubled key, no header.
  - `packageNames`: strings up to `=`, the first of a `[name, version]` pair, and what is under `apt:`; `snap:` isn't one.

- [ ] **Step 1: Write failing tests:** `comments_and_order_stay` (the sample below, for add, change and remove of `packages`, `timezone`, `user.name`), `first_key_keeps_the_header`, `last_key_leaves_the_header`, `last_item_removes_the_key`,
  `strings_stay_strings` (table: `yes`, `On`, `012`, `1:30`, `~`, `null`, `2026-12-23`, `#1`, `a: b`, ` x`, `ไทย`), `windows_line_breaks`, `aliases_refuse_the_edit_and_keep_the_text`, `doubled_key_is_a_problem`, `deep_nesting_is_a_problem` (60,000 `[`), `half_typed_line_is_a_problem_with_its_line`,
  `scripts_and_jinja_have_no_fields`, `package_names`.
  ```yaml
  #cloud-config
  # my notes
  packages: # tools
    - git   # vcs
    - htop

  # clock
  timezone: UTC
  runcmd:
    - [ls, -l]
    - |
      echo a
      echo b
  ```
- [ ] **Step 2:** `flutter test test/features/cloud_init` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS. **Step 5:** Commit `feat(app): edit cloud-init text in place`.

### Task 8: Fields and YAML side by side

**Files:**
- Create: `frontend/lib/features/cloud_init/widgets/{cloud_init_editor.dart,config_fields.dart}`, `frontend/test/features/cloud_init/cloud_init_editor_test.dart`
- Modify: `frontend/lib/features/create/{data/linux_form.dart,widgets/linux_fields.dart,widgets/create_page.dart}`, `frontend/test/features/create/linux_page_test.dart`

**Interfaces:**
- Consumes: `CloudConfig` (Task 7), `LinuxForm.cloudInit`, `.userData` (Task 6).
- Produces: `CloudInitEditor({required String text, required ValueChanged<String> onChanged, String? error, CloudTarget? target})`, `typedef CloudTarget = ({String os, String release, String arch})`. Tasks 9 to 11 add to it. Widget keys: `ci-user`, `ci-keys.N`, `ci-packages.N`, `ci-yaml`, `ci-tab-fields`, `ci-tab-yaml`.
- Rules:
  - The side that is typed in is never rewritten: the YAML box changes only by a field's edit, and a field only when the text gives another value than it shows. When the YAML box is rewritten, its selection moves along with the text.
  - While `problem` is set, the fields show their last values, are locked, and the message is above them. A field whose key has another form is locked alone: "Set in another way in the YAML."
  - Under the fields: "2 more settings are in the YAML: apt, mounts", from `keys` without the ones with a field.
  - Side by side when the editor is at least 720 px wide, else the two tabs. The YAML box uses JetBrains Mono, has no autocorrect, and Tab puts in two spaces.
  - The switch starts off. On: the text is `emptyCloudConfig` or what was there before. The create page is as wide as 1080 px while it is on, 720 px otherwise.
  - It can be on only for an image with `cloud_alias`, which is then sent as `alias`; else "This image has no version with cloud-init." Another such image switches it off with that line, and the text is kept.
  - Create checks the text by the hub's rules (header, 64 KiB, YAML). An empty text (only the header) isn't sent.
  - After success a snack bar: "Cloud-init is still setting up web1. `cloud-init status --wait` in the Terminal shows when it is done."

- [ ] **Step 1: Write failing tests:** `a_field_shows_in_the_yaml_at_once`, `yaml_shows_in_the_fields_at_once`, `half_typed_yaml_locks_the_fields_and_keeps_them`, `the_cursor_stays_while_typing_yaml` (30 single letters, also in the middle of the text), `clearing_a_field_removes_its_key`,
  `an_unusual_form_locks_one_field`, `other_settings_are_named`, `tabs_on_a_phone_share_the_text`, `the_cloud_alias_is_sent`, `an_image_without_cloud_init_turns_it_off_and_keeps_the_text`, `a_header_alone_is_not_sent`, `success_says_that_setup_goes_on`.
- [ ] **Step 2:** `flutter test test/features/cloud_init test/features/create` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS.
- [ ] **Step 5:** Look at it in the browser pane, wide and at 375 px, light and dark. **Step 6:** Commit `feat(app): cloud-init as fields and YAML`.

### Task 9: Add setting

**Files:**
- Create: `frontend/lib/features/cloud_init/data/settings.dart` (pure Dart), `frontend/lib/features/cloud_init/widgets/{add_setting.dart,setting_field.dart}`, `frontend/tool/{dump_settings.dart,check_cloud_init.py}`, `frontend/test/features/cloud_init/{settings_test.dart,add_setting_test.dart}`
- Modify: `frontend/lib/features/cloud_init/{widgets/config_fields.dart,data/cloud_config.dart}`

**Interfaces:**
- Produces: `class Setting { final String key, label, help; final SettingGroup group; final SettingKind kind; final List<String> systems; final List<String> choices; final String? example; }`, `enum SettingKind { onOff, choice, text, list, commands, files, example }`, `const settings = <Setting>[...]`, `const knownKeys = <String>{...}` (all top-level keys of the schema),
  `CloudConfig.insert(String example) → ({CloudConfig config, int start, int end})`.
- The list (systems in brackets; none means all):

  | Group | Fields | Examples |
  |---|---|---|
  | Users and SSH | `ssh_import_id` list, `ssh_pwauth` on/off, `disable_root` on/off, `password` text | `users`, `groups`, `chpasswd`, `ssh_keys` |
  | Packages | `package_update`, `package_upgrade`, `package_reboot_if_required` on/off | `apt` [Debian, Ubuntu, Devuan, Kali, Mint], `apk_repos` [Alpine], `yum_repos` [Almalinux, Rockylinux, Centos, Oracle, Fedora], `zypper` [Opensuse], `snap`, `ubuntu_pro` [Ubuntu] |
  | Files and commands | `runcmd`, `bootcmd` commands; `write_files` files | |
  | System | `hostname`, `fqdn`, `timezone`, `locale` text; `preserve_hostname`, `manage_resolv_conf` on/off | `manage_etc_hosts`, `keyboard`, `ntp`, `ca_certs`, `resolv_conf`, `swap` |
  | Storage | `resize_rootfs` choice (`true`, `false`, `noblock`) | `mounts`, `disk_setup`, `fs_setup`, `growpart` |
  | Network | | `wireguard` |
  | Other | `final_message` text | `power_state`, `phone_home`, `output`, `rsyslog`, `ansible`, `puppet`, `salt_minion`, `chef`, `landscape` [Ubuntu] |
- Rules:
  - Labels are plain ("Run commands on first boot"), `help` is one sentence, both written by us; `bootcmd`'s says "on every boot, very early". `password`'s says that it is stored readable and that an SSH key is better.
  - `commands`: one row per command, a string each; a row that is a list in the YAML (`[ls, -l]`) is shown locked. `files`: path, content (several lines), permissions (`0644` when blank, always quoted); other keys of a file stay.
  - An example is at most 12 lines, starts with a comment on what to change, and is appended with a blank line before. The YAML tab is then shown with the example selected.
  - The x of a field removes its key; it asks first only if there is more than one value.
  - A top-level key that isn't in `knownKeys` gives a warning above the YAML: "`pakages` isn't a cloud-init setting." It doesn't stop Create.
  - `check_cloud_init.py` reads the dump on stdin, gets the schema (URL in the spec), and fails when a key is unknown or deprecated, `knownKeys` differs, or an example or a sample value of a kind is refused, reading YAML with PyYAML as cloud-init does. Run by hand, not in CI:
    `dart run tool/dump_settings.dart | nix-shell -p 'python3.withPackages (p: [ p.jsonschema p.pyyaml ])' --run 'python3 tool/check_cloud_init.py'`.

- [ ] **Step 1: Write failing tests.** `settings_test.dart`: keys unique, every example parses with exactly its own key, no example over 12 lines, all in `knownKeys`. `add_setting_test.dart`: `search_by_label_and_key`, `on_off_adds_a_switch_and_the_key`, `an_example_lands_in_the_yaml_selected`,
  `a_setting_in_the_yaml_shows_its_field`, `apt_is_hidden_for_alpine`, `without_an_image_systems_are_named`, `used_settings_cannot_be_added_twice`, `commands_and_files_round_trip`, `an_unknown_key_warns_and_can_be_sent`.
- [ ] **Step 2:** `flutter test test/features/cloud_init` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS; `check_cloud_init.py` passes (paste its output in the report).
- [ ] **Step 5:** Commit `feat(app): add cloud-init settings from a list`.

### Task 10: Snippets in the app

**Files:**
- Create: `frontend/lib/features/cloud_init/{providers/snippets_provider.dart,widgets/snippets_page.dart,widgets/snippet_page.dart,widgets/snippet_menu.dart}`, `frontend/test/features/cloud_init/snippets_test.dart`
- Modify: `frontend/lib/router.dart`, `frontend/lib/features/auth/widgets/settings_page.dart`, `frontend/lib/features/create/widgets/linux_fields.dart`

**Interfaces:**
- Consumes: the client of Task 4, `CloudInitEditor`.
- Produces: routes `/settings/snippets`, `/settings/snippets/new`, `/settings/snippets/:id` (Settings stays highlighted; Back goes one level up), `SnippetMenu` with "Load snippet" and "Save as snippet".
- Rules:
  - Load asks "Replace what you typed?" only when the text differs from `emptyCloudConfig` and from the snippet loaded last.
  - Save as snippet asks for a name. A taken name offers to replace that snippet. A text with a `problem` can still be saved if the hub takes it (scripts).
  - Leaving a changed snippet page asks; delete asks. The page says: "Snippets are stored readable on the hub. Don't put passwords in them."

- [ ] **Step 1: Write failing tests:** `load_fills_the_form`, `load_asks_before_replacing`, `save_then_load`, `a_taken_name_offers_to_replace`, `edit_rename_delete`, `leaving_unsaved_changes_asks`, `a_failed_list_offers_retry`.
- [ ] **Step 2:** `flutter test test/features/cloud_init` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS. **Step 5:** Commit `feat(app): saved cloud-init snippets`.

### Task 11: Package marks

**Files:**
- Create: `frontend/lib/features/cloud_init/providers/package_check_provider.dart`, `frontend/test/features/cloud_init/package_check_test.dart`
- Modify: `frontend/lib/features/cloud_init/widgets/{cloud_init_editor.dart,config_fields.dart}`

**Interfaces:**
- Consumes: `checkPackages` (Task 5), `CloudConfig.packageNames`, `CloudTarget`.
- Produces: `packageCheckProvider` (family by target and name), asked together for all names not known yet, 800 ms after the last change.
- Rules:
  - Found: a check mark and the version. Missing: "Not found in Debian 13. It may still work if another package provides it." Unknown: "Can't check for this system", once under the list. Names that are only in the YAML, because the field is locked, are listed under the YAML.
  - No target (snippets page), no names or a name that the hub would refuse: nothing is asked for it. A failed request shows nothing but unknown.
  - With an SSH key and none of `openssh-server`, `openssh`: a button "Add openssh-server" (`openssh` for Alpine, Archlinux and Opensuse) with "The image has no SSH server."

- [ ] **Step 1: Write failing tests:** `marks_found_and_missing`, `asks_once_after_typing_stops` (`fake_async` timing), `another_image_asks_again`, `a_failure_is_unknown_and_create_still_works`, `no_target_asks_nothing`, `ssh_key_offers_the_server`, `alpine_offers_openssh`.
- [ ] **Step 2:** `flutter test test/features/cloud_init` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS. **Step 5:** Commit `feat(app): check cloud-init package names`.

## Ship

### Task 12: The Android signing key

**Files:**
- Create: `tools/apk/keygen.sh`, `tools/apk/release-cert.sha256`
- Modify: `tools/apk/build.sh`, `frontend/android/app/build.gradle.kts`, `docs/guides/guide-dev-setup.md`

**Rules:**
- `keygen.sh`, as the user `build`: refuses if `~/keys/` exists; `umask 077`; a random 32-byte password that is only ever in a file or the environment (`keytool -storepass:env`), never in an argument or the output; RSA 4096, 10,000 days, `CN=incus-ui`; writes `~/keys/release.p12` and `~/keys/key.properties`
  (`storeFile`, `storePassword`, `keyAlias`, `keyPassword`); prints only the certificate's SHA-256.
- Gradle reads the file named by `INCUS_UI_KEY_PROPERTIES`. Without the variable it signs with the debug key; with a missing or incomplete file it fails.
- `build.sh` sets the variable, fails without `~/keys/key.properties`, and compares the signer's SHA-256 from `apksigner verify --print-certs` with `tools/apk/release-cert.sha256` in the source tar.

- [ ] **Step 1:** Write the scripts and the Gradle part. **Step 2:** `bash -n` and `shellcheck` on both scripts → clean. A second `keygen.sh` run in a temporary home → refuses and changes nothing.
- [ ] **Step 3 (ask Harumi first: it changes the build container on `homelab`):** Push the scripts, run `keygen.sh`, put the printed SHA-256 into `release-cert.sha256`, build → `BUILD_OK` with that signer. Build with a changed `release-cert.sha256` → fails.
- [ ] **Step 4:** Guide: how to make the key, back up `/home/build/keys/` (Harumi does this, to a place outside `homelab`), restore it in a new container, and the one-time uninstall. **Step 5:** Commit `build: sign the Android app with its own key`.

### Task 13: Docs, version, and the real hosts

**Files:**
- Modify: `README.md`, `docs/specs/{spec-v1-overview.md,spec-frontend.md,spec-backend.md,spec-create-linux.md}`, `docs/plans/plan-phase-5-ship.md`, `backend/Cargo.toml`, `backend/Cargo.lock`, `frontend/pubspec.yaml`, `frontend/lib/core/version.dart`

- [ ] **Step 1:** README: what it does (shells, Linux containers and VMs, cloud-init, Android), version 0.5, what is missing (updating the hosts). spec-frontend: `/create`, `/settings/snippets`. spec-backend: the new routes and modules. Remove "comes with phase 5" everywhere.
- [ ] **Step 2:** Version 0.5.0 (app `0.5.0+8`). Both gates PASS, `nix build .#hub-aarch64 .#web` passes. Commit `chore: version 0.5.0`.
- [x] **Step 3 (ask Harumi first):** Deploy the hub and web app to `phone-1`; keep the old generation number for going back. The agents stay. (Done 2026-12-23: generation 26, rollback generation 25; DB backed up before migration.)
- [x] **Step 4 (ask Harumi first; names start with `p5-`):** On the live site, and note each result here (all 7 `p5-` instances verified and deleted 2026-12-23):
  - `homelab`: Debian 13 container (`p5-deb-ct`) and VM (`p5-deb-vm`) with user, SSH key, `git` and `openssh-server`: `cloud-init status --wait` → `done` (`errors: []`), SSH with that key and `git` worked on both. AlmaLinux 10 VM (`p5-alma-vm`) got `agent:config` disk and started (`volatile.last_state.agent: STARTED`); Alpine 3.25 VM (`p5-alpine-vm`) got `security.secureboot: "false"` and started; Alpine container with 1 CPU, 512 MiB, 5 GiB (`p5-limits-ct`) showed `nproc=1`, `509 MiB` available, `limits.cpu=1` / `limits.memory=512MiB` / `size=5GiB`; Alpine container on profile `lan` (`p5-lan-ct`) started on `lan` with a LAN DHCP lease.
  - `phone-1`: Alpine 3.25 container (`p5-sunstone-alpine`) created and running; "Virtual machine" disabled with `"Virtual machine is off: KVM support is missing (no /dev/kvm)"`. `phone-2`: Debian 13 container (`p5-phone2-deb`) created and running (same VM-disabled reason).
  - Package marks: `git` and `openssh-server` found with versions, `htpo` marked `"Not found in Debian 13. It may still work if another package provides it."`. Snippet `p5-snippet` saved in browser and loaded into `p5-deb-vm` (kept for Harumi to test loading on the phone).
  - Deleted all 7 `p5-` instances across all 3 hosts.
- [x] **Step 5:** APK 0.5.0 to Harumi (uninstall, install, sign in), after the key's backup is made. (Done 2026-12-23: release-signed APK 0.5.0+8 built in `incus-ui-build`, verified `CN=incus-ui`, installed on phone and verified with snippet on `phone-2`.)
- [x] **Step 6:** Mark this plan `done`, phase 5 done in the overview. Commit `docs: phase 5 done`.

## Order
- Tasks 1 to 5 in order (3 needs 1 and 2; 4 needs 3; 5 needs 1), then 6 to 11 in order. Task 12 depends on none and can run at any time. Task 13 is last.
