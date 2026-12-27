---
id: plan-projects
type: plan
status: done
tags: [plan, backend, frontend, agent, incus-api, oci, storage]
updated: 2026-12-27
summary: Build plan for Incus projects: identity by project, a Projects page with moving, limits per project and instance.
---

# Projects: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Instances of every Incus project can be used in the app, projects can be managed, and a project's memory, CPU and disk can be capped.

**Architecture:** `?project=` on the endpoints of today, read by one extractor that also keeps API keys in `default`. In the hub a `Project` adds itself to Incus paths; an OCI job's `Target` holds one, so all its steps stay in it. New endpoints in `projects/`. In the app the project is a part of `InstanceRef`.

**Tech Stack:** Rust (`axum`, `utoipa`, `sqlx`), Flutter (`flutter_riverpod`, `go_router`, generated client). No new packages.

**Spec:** [spec-projects](../specs/spec-projects.md). Read it, and `DESIGN.md` for the app, before each task.

## Global Constraints
- Public repo: no secrets, real IPs, domains or names of private instances.
- Backend gate, in `backend/`: `cargo fmt --all --check && cargo clippy --locked --workspace --all-targets -- -D warnings && cargo test --locked --workspace --no-fail-fast`.
- App gate, in `frontend/`, inside `nix develop`: `dart format --output=none --set-exit-if-changed lib/core lib/features test && flutter analyze && flutter test`.
- After a route or schema change: `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then `dart run swagger_parser` in `frontend/`.
- No `project` in a request, reply, event or hello means `default` (or an agent that can't), so older and newer apps, hubs and agents go on together. New fields are `#[schema(required = false)]`.
- New endpoints take `AuthUser` and are `Rule::Never` in `tests/keys_table.rs`. `PROTOCOL_VERSION` stays.
- Paths for `default` stay as they are (no `project=default`).
- Values: parked `limits.memory` `1` (a byte; `1MiB` left no room in a full cap) and `limits.cpu` `1`; mark `user.incusui.limits`; new project names 1 to 40 of `[A-Za-z0-9.-]` with a letter or digit at both ends.
- No pull request, merge, release or real host until Harumi says so. Behaviour and its doc change in the same commit.

## Review Focus
- **Two projects with a `web` each:** an action, shell, file, lock, job, metric and event on one never touches the other. Pinned in Tasks 1, 2 and 4.
- **An agent from before this:** it would open the `web` of `default`. Refused with `409` before anything is sent. Pinned in Task 2.
- **An OCI update in a full project** (3 GB given out of 3 GB): works, and the rollback too, also after the split was changed. Pinned in Task 6.
- **The hub dies in the middle of such a swap:** no version is left at 1 MiB as the container after a repair. Pinned in Task 6.
- **A cap lower than what is given out, or an instance without a limit:** `400` that names them, nothing changed. Pinned in Task 7.

---

### Task 1: The hub's instances by project
**Files:** Create `server/src/projects/mod.rs`, `server/migrations/0008_projects.sql`, `server/tests/projects.rs`. Modify `instances/*`, `oci/*`, `images/{create,from_iso}.rs`, `jobs.rs`, `tasks.rs`, `events.rs`, `metrics/*`, `keys/extract.rs`, `storage/volumes.rs` (attach, detach), `docs/specs/{spec-backend,spec-api-keys}.md`.

**Produces:**
```rust
pub struct Project(String);                    // Default is "default"
impl Project {
    pub fn named(name: &str) -> Option<Project>;     // 1..=63, no '/', no control characters
    pub fn is_default(&self) -> bool;
    pub fn name(&self) -> &str;
    pub fn path(&self, path: &str) -> String;        // adds ?project= or &project=, percent-encoded; nothing for default
    pub fn key(&self, instance: &str) -> String;     // "web" or "media/web", for locks and metrics
    pub fn told(&self) -> Option<String>;            // None for default
}
pub struct InProject(pub Project);             // extractor of ?project=, 400 bad_request
pub struct ProjectQuery { project: Option<String> }  // IntoParams only
// target.rs
pub async fn check(state, host, project: &Project, name) -> Result<String, ApiError>
pub fn spawn_write(state, caller, job, host, project: &Project, name, write)   // sets job.project
// steps.rs
Target::new(state, host, project: Project)     // Target::call adds the project to every path
```
`project: String` on `InstanceSummary`, `InstanceUsage`, `instance.changed`, `instance.removed`; `project: Option<String>` on `Job`, `Task`.

- [x] Tests in `tests/projects.rs`: the list has `web` of `default` and of `media`, asked with `all-projects=true`; an action with `?project=media` calls `PUT /1.0/instances/web/state?project=media` and its job has `project: media`; a removed `web` of `media` leaves that of `default`; an update claim on `media`'s `web` doesn't lock `default`'s; `?project=a%2Fb` is `400`; a key gets `403` for `?project=media` and neither lists nor hears of it.
- [x] Run `cargo test -p server --test projects`: they fail. Implement. The backend gate passes.
- [x] Commit `feat(hub): instances of every Incus project`.

### Task 2: Shells, screen, files and logs by project
**Files:** `protocol/src/msg.rs` (`Hello.projects: bool`, `#[serde(default)]`), `agent/src/{exec,screen,files,incus,link}.rs`, `server/src/{shells/mod,files}.rs`, `instances/target.rs`, `docs/specs/{spec-agent,spec-files}.md`.

**Consumes:** `Project`, `InProject`. **Produces:** optional arg `project` of `incus.exec`, `incus.console`, `incus.screen`, `files.*`; events with `all-projects=true`; container logs from `<project>_<name>/console.log`.

- [x] Agent tests: an exec with `project: "media"` posts to `/1.0/instances/web/exec?project=media`; a file list upgrades at `…/sftp?project=media`; the log of `media`'s `web` is read from `media_web`; a project with `/` is `bad_args`.
- [x] Hub test: a hello without `projects` gives `409` on `?project=media` and no call reaches the agent; with it the stream's args have `project`.
- [x] Implement; gate; commit `feat(agent): shells, files and logs of any project`.

### Task 3: The app knows projects
**Files:** generated client; `instances/{data,providers,widgets}`, `terminal/data`, `files/{data,widgets}`, `tasks`, `dashboard`, `shell_layout`, `create`, `router.dart`, `docs/specs/spec-frontend.md`.

**Produces:** `typedef InstanceRef = ({String hostId, String project, String name})`; `const defaultProject = 'default'`; `instancePath` with `project=` when it isn't `default`; `InstanceRef.queryProject` (`null` for `default`); `ProjectLabel(String project)` widget; `InstanceFilter.project`.

- [x] Tests: paths and keys of both `web`s differ, and those of `default` are as before; a pin saved before still counts; a removed event of `media` keeps the row of `default`; filter and label only with a second project; Create sends `project=` and asks the options of it.
- [x] Implement; app gate; commit `feat(app): instances of every project`.

### Task 4: Projects in the hub, and moving
**Files:** Create `server/src/projects/{api,moving}.rs`. Modify `openapi.rs`, `app.rs`, `tests/{projects,keys_table}.rs`, `events.rs` (`projects.changed`), `docs/specs/spec-backend.md`.

**Produces:**
```rust
// GET /hosts/{host}/projects (listProjects) -> Vec<ProjectInfo>
pub struct ProjectInfo { name, description: String, separate: bool, instances: u32, others: u32,
    memory: Budget, cpus: Budget, disk: Budget }           // bytes, CPUs, bytes
pub struct Budget { limit: Option<u64>, given: u64 }
// POST /hosts/{host}/projects (createProject) {name, description, separate}
// PATCH, DELETE /hosts/{host}/projects/{project} (updateProject {description}, deleteProject)
// POST /hosts/{host}/instances/{name}/move?project= (moveInstance) {to}
```
Jobs `project.create|update|delete`, `target` the project; `instance.move`.

- [x] Tests: a shared one is created with `features.{images,profiles,storage.volumes,storage.buckets}` `false`; a separate one gets the default profile's config and devices, and is deleted again if that fails; delete removes cached images first and refuses what else is in it (`409`), and `default` (`400`); a move sends `{name, migration: true, project}` for `web` and `web-old`, and refuses a running one, an unfinished one, and a taken name.
- [x] Implement; gate; commit `feat(hub): manage projects and move instances`.

### Task 5: Projects page and moving in the app
**Files:** Create `features/projects/{providers,widgets}/`. Modify `router.dart` (`/projects`), `shell_layout/data/destinations.dart`, sidebar, `hosts/widgets/host_page.dart`, instance Overview, task labels, `spec-frontend.md`.

- [x] Tests: rows with given-out bars; create sends `separate`; delete asks for the name and is off with something in it; an older hub (`404` on the route) gives "update"; Move lists the other projects and is off while it runs, then the page goes to the new address.
- [x] Implement; app gate; commit `feat(app): the Projects page, and moving an instance`.

### Task 6: OCI updates under a cap
**Files:** Create `oci/parking.rs`. Modify `oci/{update,rollback,swap}.rs`, `tests/{oci_update,oci_rollback}.rs`, the fake Incus, `decision-oci-update-swap.md`.

**Produces:** `pub const LIMITS: &str = "user.incusui.limits"`; `parked(record: &Value) -> Map` (idempotent); `own_limits(record) -> Map`; `Target::is_capped() -> Result<bool, String>`.

- [x] Fake Incus: a project cap that refuses a write which goes over it or leaves an instance without a limit, with Incus's texts.
- [x] Tests, all in a project whose cap is given out in full: update works, the kept one is parked, `web` has its limits; rollback too, also after the split changed; a failing new version leaves everything as before; the link lost and the hub dead at every call, then a repair, leave `web` with its limits; without a cap no limit changes.
- [x] Implement; gate; commit `feat(hub): image updates keep within a project's limits`.

### Task 7: Limits in the hub
**Files:** Create `projects/limits.rs`. Modify `oci/create.rs` (`cpus`, `memory_mib`), `openapi.rs`, tests, `spec-backend.md`.

**Produces:**
```rust
// GET  /hosts/{host}/projects/{project}/limits (getProjectLimits) -> ProjectLimits
pub struct ProjectLimits { memory_mib, cpus, disk_gib: Option<u64>, kept_cpus: u32, volumes_bytes: u64,
    instances: Vec<InstanceLimits> }
pub struct InstanceLimits { name: String, vm: bool, memory_mib, cpus, disk_gib: Option<u64> }
// PUT the same path (setProjectLimits) with {memory_mib?, cpus?, disk_gib?, instances: [{name, …?}]} -> 202
// PATCH /hosts/{host}/instances/{name}/limits?project= (setInstanceLimits) {memory_mib?, cpus?}; 0 takes it away -> 202
```
- [x] Tests: the order down, cap, up in both directions; a missing limit and a sum over the cap are `400` with names and numbers; kept versions are parked first; a cap taken away; `default` can be capped by the same rules.
- [x] Implement; gate; commit `feat(hub): limits of projects and instances`.

### Task 8: Limits in the app
**Files:** `projects/widgets/limits_dialog.dart`, instance Overview card, OCI form, docs.

- [x] Tests: the form shows the sum against the cap as one types, Save is off with one missing or over; clearing a cap; the instance's Limits; the OCI form sends them.
- [x] Implement; app gate; commit `feat(app): limits of projects and instances`.

### Task 9: Storage by project
**Files:** `storage/{mod,volumes,buckets}.rs`, the app's storage tabs, `spec-storage-networks.md`.

**Produces:** `project` on `Volume` and `Bucket`; `Volume.users: Vec<InstanceUser { project, name }>` beside `instances`; `?project=` on their endpoints, but not on create.

- [x] Tests: a volume of a separate project is listed and deleted with `project=`; one name in two projects gives two rows; "used by" of `media` leads to its page.
- [x] Implement; both gates; commit `feat: volumes and buckets of separate projects`.

### Task 10: Whole
- [x] Both gates, `docs/index.sh`, screenshots of Projects and Instances, wide and narrow. One review of the whole branch by the builder, then a separate one; its findings are fixed.
- [x] Set the plan to `done` but for the test on real hosts, which waits for Harumi. Push the branch.
- [x] The VM test moves, parks and limits containers on a real Incus.
- [ ] Test on real hosts: moving, parking and the limits. Waits for Harumi.
