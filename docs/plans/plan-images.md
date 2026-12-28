---
id: plan-images
type: plan
status: draft
tags: [plan, backend, agent, frontend, incus-api, storage]
updated: 2026-12-28
summary: Build plan for host images: list, delete, create from, publish, and two agent streams for upload and download.
---

# Images Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The images of every host are listed, deleted, used for Create, published from instances, uploaded and downloaded.

**Architecture:** A `local_images/` module in the hub (`/images` is already the image server's list). The agent gets `image.upload` and `image.download`, which pass files to and from Incus without keeping them, as `iso.rs` does.

**Tech Stack:** Rust (`axum`, `hyper`, `utoipa`; `multer` new in the agent, to split Incus's two-file reply), Flutter. No new pub package.

**Spec:** [spec-images](../specs/spec-images.md). Read it, `iso.rs`, and `DESIGN.md` for the app, before each task.

## Global Constraints
- The gates, the client generation, the public-repo and secret rules of [plan-instance-editing](plan-instance-editing.md#global-constraints) apply unchanged.
- Every new endpoint takes `AuthUser` and is `Rule::Never` in `server/tests/keys_table.rs`. `local: true` on create refuses API keys.
- Writes are jobs `image.update|delete|publish|upload`.
- Fingerprints: 12 to 64 hex digits. Aliases: 1 to 63 of letters, digits, `-`, `_`, `.`, `:`, `/`, starting and ending with a letter or digit, with no empty, `.` or `..` part between slashes.
- No new `PROTOCOL_VERSION`; an older agent gives `ApiError::AGENT_TOO_OLD`.

## Review Focus
- **The alias is taken** on upload or publish: `409` before anything is sent or made. Tasks 3 and 5.
- **The two files are picked the wrong way round:** Incus's refusal is shown, nothing is left. Task 5.
- **An image with no alias and no description** (a cached one): listed by its short fingerprint, every action works. Tasks 1 and 6.
- **The same image is uploaded again:** Incus's "already exists" is shown, the first stays as it was. Task 5.
- **A download cut off in the second file:** the app says so, the file doesn't look whole. Task 4.

## Files
| File | Holds |
|---|---|
| `backend/crates/server/src/local_images/{mod.rs,publish.rs,transfer.rs}` | list, names, delete; publish; upload and download |
| `backend/crates/agent/src/image.rs` | streams `image.upload`, `image.download` |
| `frontend/lib/features/images/{data,providers,widgets}/` | Images page |
| `server/tests/local_images.rs`, `agent/tests/image.rs` | tests |

---

### Task 1: List, names, delete

**Files:** Create `local_images/mod.rs`, `tests/local_images.rs`. Modify `lib.rs`, `app.rs`, `openapi.rs`, `events.rs`, `jobs.rs`, `tests/{keys_table,keys_sockets}.rs`.

**Interfaces (produces):**
```rust
// GET    /api/v1/hosts/{host}/local-images                        (listLocalImages) → Vec<LocalImage>
// PATCH  /api/v1/hosts/{host}/local-images/{fingerprint}?project= {aliases, description}  (updateLocalImage)
// DELETE /api/v1/hosts/{host}/local-images/{fingerprint}?project=                         (deleteLocalImage)
pub struct LocalImage { pub fingerprint: String, pub project: String, pub aliases: Vec<String>, pub description: String,
    pub kind: ImageType, pub oci: bool, pub architecture: String, pub size: u64, pub created_at: Option<i64>,
    pub cached: bool, pub cloud_init: bool /* property `variant` has "cloud" */ }
// events.rs: AppEvent::LocalImagesChanged { host_id } → "local_images.changed" (from `image-*`)
```

- [ ] **Step 1: Write the failing tests**
  - `lists_all_projects` from `/1.0/images?recursion=1&all-projects=true`, newest first.
  - `an_oci_and_a_cached_image_say_so`.
  - `names_change_by_difference`: one alias added (`POST /1.0/images/aliases {name, target}`), one removed, kept ones untouched; the description goes into all `properties` with `if_match`.
  - `delete` sends `DELETE /1.0/images/{fp}`; a bad fingerprint is `400`; keys get `403`.
- [ ] **Step 2: Run** `cargo test -p server --test local_images` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the backend gate → PASS.
- [ ] **Step 5: Commit** `feat(hub): the images of a host`.

### Task 2: Create from a local image

**Files:** Modify `images/create.rs`, `oci/create.rs`, `tests/image_create.rs`.

**Interfaces:** `CreateImage` gets `#[serde(default)] local: bool`. With it, `alias` is a fingerprint of the host, and the body's `source` is `{"type": "image", "fingerprint": …}`.

- [ ] **Step 1: Write the failing tests**
  - `from_a_local_image`: that source; `type` and `architecture` must fit the image (`400`); `requirements.secureboot` and `requirements.cdrom_agent` in its properties act as for the image server.
  - `an_oci_image_is_refused` ("the OCI form makes those").
  - `user_data_is_allowed` on an image without cloud-init (the app warns).
  - `the_project_of_the_image` is the one it is made in.
- [ ] **Step 2: Run** `cargo test -p server --test image_create` → FAIL.
- [ ] **Step 3: Implement**; without `local` nothing changes.
- [ ] **Step 4: Run** the backend gate; regenerate the API file and client → PASS.
- [ ] **Step 5: Commit** `feat(hub): create from an image of the host`.

### Task 3: Publish

**Files:** Create `local_images/publish.rs`. Modify `openapi.rs`, `tests/{local_images,keys_table,keys_sockets}.rs`.

**Interfaces (produces):** `POST /api/v1/hosts/{host}/instances/{name}/publish?project= {alias, description, snapshot?}` (publishImage). Incus: `POST /1.0/images {"source": {"type": "instance"|"snapshot", "name": "web"|"web/s1"}, "aliases": [{"name": alias}], "properties": {"description": …}}`.

- [ ] **Step 1: Write the failing tests**
  - `a_stopped_instance` and `a_snapshot_of_a_running_one` send those sources.
  - `running_without_a_snapshot` is `409` "stop it first, or pick a snapshot".
  - `a_taken_alias` is `409`, no job.
  - The job holds the instance's write lock.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** with `target::spawn_write`; publishing may take long, so wait with `incus::wait`.
- [ ] **Step 4: Run** the backend gate → PASS.
- [ ] **Step 5: Commit** `feat(hub): publish an instance as an image`.

### Task 4: Download

**Files:** Create `agent/src/image.rs`, `local_images/transfer.rs`, `agent/tests/image.rs`. Modify `agent/src/{lib.rs,streams.rs}`, `agent/Cargo.toml`, `docs/specs/spec-agent.md`.

**Interfaces (produces):**
```rust
// stream image.download {project, fingerprint, part?}: without part, one line {"parts": [{"part": "metadata", "file": "…"}, …]};
// with it, that part's bytes. A part is "image" (one file), "metadata", "rootfs" or "rootfs.img".
pub async fn download(ctx: &Ctx, args: Value, io: StreamIo) -> StreamEnd;
// GET /api/v1/hosts/{host}/local-images/{fp}/files?project=          (listLocalImageFiles) → {files: [{part, name}]}
// GET /api/v1/hosts/{host}/local-images/{fp}/files/{part}?project=   (downloadLocalImage)  → the file
```

- [ ] **Step 1: Write the failing tests** (a fake Incus on a unix socket, as in `tests/iso.rs`)
  - `a_unified_image_is_one_part`; `a_split_image_gives_the_part_asked_for` byte for byte.
  - `a_cut_reply_ends_in_an_error`: no closing boundary, or fewer bytes than `Content-Length`.
  - Hub: headers as the file download's (`attachment`, `nosniff`, CSP `sandbox`, `no-store`); a stream that fails cuts the response; an unknown part is `404`.
- [ ] **Step 2: Run** `cargo test -p agent --test image` → FAIL.
- [ ] **Step 3: Implement.** `GET /1.0/images/{fp}/export?project=`; `multipart/form-data` replies are split with `multer`. The hub streams as `files.rs` `download` does, holding one of the host's 16 streams.
- [ ] **Step 4: Run** the backend gate → PASS.
- [ ] **Step 5: Commit** `feat: download images`.

### Task 5: Upload

**Files:** Modify `agent/src/image.rs`, `local_images/transfer.rs`, `openapi.rs`, `agent/tests/image.rs`, `tests/{local_images,keys_table,keys_sockets}.rs`.

**Interfaces (produces):**
```rust
// stream image.upload {project, alias, vm, size, metadata_size?}: takes `size` bytes, then {"operation": …}
// PUT /api/v1/hosts/{host}/local-image-uploads/{alias}?project=&description=&vm=&metadata_size=   (uploadLocalImage)
```
The body is the unified file, or the metadata file and the disk file joined, with `metadata_size` the length of the first.

- [ ] **Step 1: Write the failing tests**
  - `unified` goes as `application/octet-stream` with `X-Incus-aliases: alias=<url-encoded>`. No `X-Incus-properties`, which can crash Incus 7.0.2: the hub's job
    writes the description with `PATCH /1.0/images/{fingerprint}` once the image is there.
  - `split` goes as `multipart/form-data`, parts `metadata` then `rootfs`, or `rootfs.img` with `vm`, each byte for byte.
  - `a_short_body_leaves_nothing`: the connection to Incus is cut before the closing boundary.
  - `no_room` (as `iso.rs`), `metadata_size >= size`, a taken alias, no `Content-Length`: refused before the stream opens.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement** on the `Import` pattern of `iso.rs` (move it to a shared `agent/src/import.rs`); the hub follows `storage/isos.rs` `upload`, with its `SessionGuard`.
- [ ] **Step 4: Run** the backend gate; regenerate the API file and client → PASS.
- [ ] **Step 5: Commit** `feat: upload images`.

### Task 6: The app

**Files:** Create `features/images/{data/image_view.dart,providers/images_provider.dart,widgets/{images_page.dart,image_dialogs.dart,upload_dialog.dart,publish_dialog.dart}}`, `test/features/images/images_test.dart`. Modify `router.dart`, `destinations.dart`, the host Overview, `features/create/{data/linux_form.dart,widgets/image_picker.dart,widgets/linux_fields.dart}`, the instance page and `snapshots_tab.dart`, `features/files/data/device_files{,_io,_web}.dart` and the Android side of the channel `dev.harumi.haruincus/documents` (picking two files), `task_view.dart`, `screens_test.dart`, `spec-frontend.md`.

**Interfaces:** `DeviceFiles.sendParts(List<DeviceFile> files, String endpoint) → Transfer` (one `PUT`, files joined in order); `DeviceFiles.save(String endpoint, String name) → Future<Transfer?>`. `Destination.images` after `profiles`, `onPhone: false`.

- [ ] **Step 1: Write the failing tests**
  - List: short fingerprint without an alias, "cached" mark, no Create for an OCI image.
  - Upload: one or two files, the estimate at 2.9 MB/s, leaving while it runs asks; `metadata_size` is the first file's size.
  - Download of a split image offers two files.
  - Create: "On this host" group; an image without cloud-init keeps the switch off and warns when it is on.
  - Publish: a running instance offers only its snapshots; the form says that the image holds all files, passwords too.
  - Delete asks first.
- [ ] **Step 2: Run** `flutter test test/features/images` → FAIL.
- [ ] **Step 3: Implement**; on the web `sendParts` sends a `Blob` of both files.
- [ ] **Step 4: Run** the app gate → PASS.
- [ ] **Step 5: Commit** `feat(app): images`.

### Task 7: Real Incus and docs

**Files:** Modify `nix/tests/modules.nix`, `docs/specs/spec-images.md`, `docs/reference/reference-feature-gaps.md`, `docs/INDEX.md`.

- [ ] **Step 1:** VM test: publish a stopped container, download it, delete the image, upload it and see the same fingerprint, create from it.
- [ ] **Step 2: Run** `nix build .#checks.x86_64-linux.modules -L` → passes.
- [ ] **Step 3:** Remove the images gap; set the spec `status: active`; run `docs/index.sh`.
- [ ] **Step 4: Commit** `test(nix): images on a real Incus`.
