---
id: plan-profiles
type: plan
status: draft
tags: [plan, backend, frontend, incus-api, auth]
updated: 2026-12-27
summary: Build plan for profiles: list, create, copy, rename, delete, and editing with the instance editor.
---

# Profiles Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Profiles of every host can be listed, created, edited, copied, renamed and deleted in the app.

**Architecture:** A `profiles/` module in the hub, reusing `Draft` and its changes from instance editing. The app gets a Profiles page, and a profile page that implements `EditorTarget`.

**Tech Stack:** Rust (`axum`, `utoipa`), Flutter (`flutter_riverpod`, `go_router`, generated client). No new dependency.

**Spec:** [spec-profiles](../specs/spec-profiles.md). Read it, and `DESIGN.md` for the app, before each task.

**Needs:** [plan-instance-editing](plan-instance-editing.md) built (`Draft`, `apply_settings`, `set_device`, `remove_device`, `to_yaml`, `from_yaml`, `host_openings`, `Editable`, `EditorTarget`).

## Global Constraints
- The gates, the client generation, the public-repo and secret rules of [plan-instance-editing](plan-instance-editing.md#global-constraints) apply unchanged.
- Every new endpoint takes `AuthUser` and is `Rule::Never` in `server/tests/keys_table.rs`.
- Writes are jobs `profile.create|update|rename|delete`; a save takes `state.locks.host_wide(host)`.
- Names are percent-encoded into paths (`incus::segment`). New names: 1 to 63 of letters, digits, `-`, `_`, `.`, starting with a letter or digit.
- `default` is never renamed or deleted.

## Review Focus
- **A profile shared by instances of several projects:** all of them are listed before a save. Task 1.
- **Incus saves the profile but some instances can't take it:** the job fails with their names and says the profile was saved. Task 2.
- **A profile that got a user after the page was read** is deleted: refused, naming the instance. Task 3.
- **A name that Incus allows but the hub wouldn't make** (with a space): still opens, edits and deletes. Task 1.
- **A profile page of a host that goes offline:** everything is off, nothing is lost. Task 4.

## Files
| File | Holds |
|---|---|
| `backend/crates/server/src/profiles/{mod.rs,write.rs}` | read; create, edit, copy, rename, delete |
| `server/tests/profiles.rs` | integration tests |
| `frontend/lib/features/profiles/{data,providers,widgets}/` | list and profile pages |

---

### Task 1: Read profiles

**Files:** Create `profiles/mod.rs`, `tests/profiles.rs`. Modify `lib.rs`, `app.rs`, `openapi.rs`, `events.rs`, `tests/{keys_table,keys_sockets}.rs`.

**Interfaces (produces):**
```rust
// GET /api/v1/hosts/{host}/profiles                      (listProfiles)  → Vec<ProfileSummary>
// GET /api/v1/hosts/{host}/profiles/{profile}?project=   (getProfile)    → ProfileDetail
pub struct ProfileSummary { pub name: String, pub project: String, pub description: String,
    pub devices: Vec<String>, pub used_by: Vec<ProfileUser> }
pub struct ProfileUser { pub project: String, pub name: String }
pub struct ProfileDetail { pub editable: Editable /* kind "profile" */, pub used_by: Vec<ProfileUser> }
// events.rs: AppEvent::ProfilesChanged { host_id }  → "profiles.changed"
```

- [ ] **Step 1: Write the failing tests**
  - `lists_every_project`: the hub asks `/1.0/profiles?recursion=1&all-projects=true`.
  - `used_by_names_projects`: `["/1.0/instances/web", "/1.0/instances/web?project=media"]` → both, with `default` and `media`.
  - `a_name_with_a_space_opens`.
  - `detail_has_the_version`; `an_agent_without_etag` is `409`.
  - `profile_events`: `profile-updated` → `profiles.changed`; keys get neither it nor the endpoints.
- [ ] **Step 2: Run** `cargo test -p server --test profiles` → FAIL.
- [ ] **Step 3: Implement.** `editable` is `Draft::from_record` with `ephemeral: false`, `profiles: []`, `inherited: []`.
- [ ] **Step 4: Run** the backend gate → PASS.
- [ ] **Step 5: Commit** `feat(hub): read profiles`.

### Task 2: Edit a profile

**Files:** Create `profiles/write.rs`. Modify `profiles/mod.rs`, `openapi.rs`, `tests/{profiles,keys_table,keys_sockets}.rs`.

**Interfaces (produces):** the bodies of the instance endpoints, on `/api/v1/hosts/{host}/profiles/{profile}`:
`PATCH .../settings` (updateProfileSettings), `PUT|DELETE .../devices/{device}` (setProfileDevice, removeProfileDevice), `GET|PUT .../yaml` (getProfileYaml, setProfileYaml). Each takes `?project=`.

- [ ] **Step 1: Write the failing tests**
  - `a_save_sends_config_devices_description_with_if_match`.
  - `only_description`: settings with `profiles` or an unknown key is `400`; YAML needs `description`, `config`, `devices` and refuses `ephemeral`, `profiles`.
  - `a_fresh_code`: `security.privileged` or a path disk on the profile → `403 reauth_required` on a stale session.
  - `partly_failed`: Incus answers "The following instances failed to update (profile change still saved): …" → the job fails with that text.
  - `secrets_stay_out_of_errors`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** like `edit::api::save`, comparing the profile's own `host_openings` before and after. A profile's YAML has three sections: give `from_yaml`/`to_yaml` a `sections: &[Section]` parameter and use all five for instances.
- [ ] **Step 4: Run** the backend gate → PASS.
- [ ] **Step 5: Commit** `feat(hub): edit profiles`.

### Task 3: Create, copy, rename, delete

**Files:** Modify `profiles/write.rs`, `openapi.rs`, `tests/{profiles,keys_table,keys_sockets}.rs`, `docs/specs/spec-backend.md`.

**Interfaces (produces):**
```rust
// POST   /api/v1/hosts/{host}/profiles?project=            {name, description}  (createProfile)
// POST   /api/v1/hosts/{host}/profiles/{profile}/copy      {name}               (copyProfile)
// POST   /api/v1/hosts/{host}/profiles/{profile}/rename    {name}               (renameProfile)
// DELETE /api/v1/hosts/{host}/profiles/{profile}                                (deleteProfile)
```

- [ ] **Step 1: Write the failing tests**
  - `create_and_copy`: a copy posts the source's description, config and devices under the new name; a taken name is `409` before the job.
  - `copy_of_a_profile_that_reaches_the_host_needs_a_fresh_code`.
  - `default_is_kept`: rename or delete `default` → `409 conflict`.
  - `used_is_not_deleted`: `409` naming the first user.
  - `bad_names` are `400`.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement**; read again inside the delete job before the `DELETE`.
- [ ] **Step 4: Run** the backend gate; regenerate the API file and the client → PASS.
- [ ] **Step 5: Commit** `feat(hub): create, copy, rename and delete profiles`.

### Task 4: The app

**Files:** Create `features/profiles/data/profile_target.dart`, `features/profiles/providers/profiles_provider.dart`, `features/profiles/widgets/{profiles_page.dart,profile_page.dart,profile_dialogs.dart}`, `test/features/profiles/profiles_test.dart`. Modify `router.dart`, `features/shell_layout/data/destinations.dart`, `features/hosts/widgets/host_page.dart` (row on a host's Overview, as for Networks), `features/tasks/data/task_view.dart`, `test/screens_test.dart`, `test/support/sample_hub.dart`, `docs/specs/spec-frontend.md`.

**Interfaces:** `class ProfileTarget implements EditorTarget`. Routes `/profiles?host=`, `/hosts/:h/profiles/:p?project=`, `…/yaml`.

- [ ] **Step 1: Write the failing tests**
  - The list shows every online host's profiles, names offline hosts as not shown, and has the project column only when one isn't `default`.
  - A save on a used profile lists the users and asks; Cancel sends nothing.
  - `default` has no Rename or Delete; Delete asks to type the name.
  - `profiles.changed` and a finished `profile.*` job read again.
- [ ] **Step 2: Run** `flutter test test/features/profiles` → FAIL.
- [ ] **Step 3: Implement** with `HostReadController` as `networks_provider.dart` does. `Destination.profiles` sits after `networks`, `onPhone: false`.
- [ ] **Step 4: Run** the app gate → PASS.
- [ ] **Step 5: Commit** `feat(app): profiles`.

### Task 5: Real Incus and docs

**Files:** Modify `nix/tests/modules.nix`, `docs/specs/{spec-profiles,spec-v1-overview}.md`, `docs/reference/reference-feature-gaps.md`, `docs/INDEX.md`.

- [ ] **Step 1:** VM test: create a profile, give it to a container, change a `boot.` setting in it and see the container's expanded config follow; delete is refused, then works once unused.
- [ ] **Step 2: Run** `nix build .#checks.x86_64-linux.modules -L` → passes.
- [ ] **Step 3:** Remove profiles from the non-goals of `spec-v1-overview` and from the gap list; set the spec `status: active`; run `docs/index.sh`.
- [ ] **Step 4: Commit** `test(nix): profiles on a real Incus`.
