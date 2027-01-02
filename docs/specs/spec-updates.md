---
id: spec-updates
type: spec
status: active
tags: [updates, nix, agent, backend, frontend, rollout]
updated: 2027-01-02
summary: Self-contained NixOS updates from the UI: each host checks, builds and switches its own local flake, with rollback.
---

# Updates from the UI (phase 6)

## Context and intent
- Each managed NixOS host has its own local flake directory on disk (such as `/etc/nixos`), and builds and switches its own updates locally.
- Why (Harumi, 2026-12-23): avoid extra cloud/cache infrastructure (no Attic binary cache, no private manifest repo, no laptop `publish` script) so `incus-ui` is plug-and-use and adding a new NixOS host only requires enabling the agent's update option.
- Two update scopes per host: update only the `incus-ui` input (fast, avoids triggering unrelated `nixpkgs`/kernel rebuilds on phones) or update all flake inputs (`nix flake update`).
- Earlier design (2026-12-20) used an Attic cache on `homelab`, a laptop `publish` script, and a central `manifest.json`; superseded by this self-contained per-host model.

## Goals
- Check every configured NixOS host for available `incus-ui` and system flake input updates, automatically on a schedule and on demand, without modifying `flake.lock`.
- On-demand dry-build preview per host and scope (`nix build --dry-run`) showing what derivations will be built locally, what paths will be downloaded (with download/unpacked size), and exact input changes before committing to an update.
- One-tap per-host update (`incus-ui` only or all inputs) and "Update all" rollout across hosts, from web and Android.
- Live build and switch logs that survive closing the app, brief Wi-Fi drops, agent restarts, and hub restarts.
- List NixOS system generations per host and roll back to a previous generation.
- Delete old generations, and what nothing uses in the Nix store, from the app and by itself once a week.
- Detect kernel changes after a switch and offer Reboot where supported, or show a configurable manual-reboot note where not.
- Require a fresh TOTP for every update, rollout, rollback, and reboot.

## Non-goals (v1)
- Binary caches (Attic), central manifest repos, or a laptop `publish` script. (Since 1.0.2, GitHub Actions releases HaruIncus itself: [spec-releases](spec-releases.md).)
- Auto-running `git pull` or `git commit` on host flake directories; hosts manage their local `flake.lock` on disk, and git remains the operator's job.
- Automatic scheduled installs (updates only run when triggered in the UI).
- Cancelling an in-flight `switch-to-configuration` or mid-build cancellation.
- Non-NixOS host updates (`apt`/`apk` — v2).

## Anti-goals (fail even if it works)
- `switch-to-configuration` killed mid-flight when `incus-ui-agent` restarts itself.
- Losing an active update's status, logs, or remaining "Update all" hosts when the hub host (`phone-1`) restarts during its own update.
- Leaving a modified or broken `flake.lock` on disk after a failed build.
- Breaking hosts where updates are disabled (default) or non-NixOS hosts.
- Hardcoding real hostnames, IPs, or private paths in tracked files.

## Approaches considered
- **A. Detached `systemd-run` runner + agent log/status files + SQLite run state on the hub (chosen by Harumi, 2026-12-23):** updates and rollbacks run in a transient systemd unit outside `incus-ui-agent.service`, writing a log file and atomic status JSON; the hub persists active runs and rollouts in SQLite and tails logs over RPC. Survives phone Wi-Fi drops, agent restarts, and hub self-restarts.
- **B. Two-phase split (direct build in agent, `systemd-run` only for switch, in-memory hub jobs):** less code, but a dropped agent link aborts long phone builds and a hub restart loses active logs and remaining rollout hosts.
- **C. Direct child process in agent + in-memory hub jobs:** simplest, but restarting `incus-ui-agent` during `switch-to-configuration` kills the switch process unless unit isolation is weakened, and hub restarts drop state.

## Constraints
- Public repo: neutral host names (`homelab`, `phone-1`, `phone-2`) only; no secrets, real IPs, or real domains in code, tests, or docs.
- All update writes follow existing auth, CSRF (`AuthUser` / `FreshAuthUser`), and API error conventions (`{"error":{"code","message"}}` under `/api/v1`).
- Keep `PROTOCOL_VERSION` rules intact: bump `PROTOCOL_VERSION` from `2` to `3` (our call: signals update ops support, which the hub requires as a fixed minimum of 3 rather than its own version; hub v3 still accepts v2 agents per `is_compatible`, showing them as "Agent too old for updates").
- One update/rollback per host at a time (`409 conflict` / agent `busy`). No concurrent rollouts, and no manual update, rollback or reboot on any host while a rollout is active (`409 conflict`).
- Never log secrets; store log tails bounded (e.g. keep last 10 run logs on agent, cap stored log per run at 512 KiB on hub).

## Agent and NixOS module

### Module (`services.incus-ui-agent.update` in `nix/modules/agent.nix`)
- `enable` (`bool`, default `false`): opts the host in to OS-level update actions (update, rollback, and reboot). When `false`, `allow_reboot` is forced `false`, no extra update tools are added to `PATH`, and mutating ops refuse with `not_configured` (our call: keeps `update.enable = false` a clean default opt-out).
- `flake` (`str`, default `"/etc/nixos"`): local directory containing `flake.nix` and `flake.lock`.
- `target` (1 to 128 letters, digits, `.`, `_` or `-`, default `config.networking.hostName`): `nixosConfigurations.<target>` attribute to build.
- `incusUiInput` (the same characters, default `"incus-ui"`): input name in `flake.nix` for the `incus-ui` scope. A bad `target` or `incusUiInput` fails at evaluation, as an agent that refuses its arguments would be offline.
- `allowReboot` (`bool`, default `config.boot.kernel.enable`): enables `host.reboot` when `update.enable` is `true`. Hosts with `boot.kernel.enable = false` (manual boot-image flash) default to `false`; hosts with normal bootloaders or external boot hooks default to `true`.
- `rebootNote` (`nullOr str`, default `null`): optional instructions shown in the UI when `allowReboot` is `false` and a reboot/reflash is needed.
- `isHubHost` (`bool`, default `config.services.incus-ui-hub.enable`, or `false` where the hub module isn't imported): automatically flags the host running the hub so rollout ordering needs no manual hub config (our call).
- `undoIfLost` (`bool`, default `true`) and `undoAfterMinutes` (1 to 25, default 10; the hub gives up on a run after 30): see [below](#a-host-that-loses-the-hub).
- `cleanup.automatic` (`bool`, default: on unless the host has `nix.gc.automatic`) and `cleanup.keep` (from 1, default 5): see [Cleanup](#cleanup).
- When `update.enable` is `true`, the agent unit adds `config.nix.package`, `pkgs.git`, `pkgs.coreutils`, and `config.systemd.package` to its `PATH`.
- On the branch `stable`, both modules install the released files, so an update of HaruIncus only downloads them ([spec-releases](spec-releases.md)). Elsewhere the host builds them, without the tests.
- The agent's unit and the updater's transient unit have `OOMPolicy=continue`: a nix killed for want of memory ends neither the agent, with its open shells, nor the updater, which reports the failure.

### `Hello` additions (`protocol` crate)
- Backward-compatible optional fields on `Hello` (`#[serde(default)]` so v2 agents still deserialize):
  - `update_enabled: bool`
  - `allow_reboot: bool`
  - `reboot_note: Option<String>`
  - `is_hub_host: bool`
  - `current_kernel: Option<String>` (target of `/run/current-system/kernel`, or fallback `/run/current-system/kernel-modules` when `kernel` is absent; `booted_kernel` uses the same fallback under `/run/booted-system/`).

### Agent runner and ops
- Runner subcommand: `incus-ui-agent apply-update ...` (internal CLI subcommand), launched by the agent via `systemd-run --unit=incus-ui-update-<run_id> --collect --no-block --property=OOMPolicy=continue --setenv=PATH=<agent's PATH> -- <self-exe> apply-update ...`. The transient unit doesn't inherit the agent's environment, so its `PATH` is passed on (left out if unset); that is where the runner finds `nix`, `nix-env` and `git`.
- Every `nix` call passes `--extra-experimental-features "nix-command flakes"`, so the host needn't enable them.
- The flake may belong to a normal user. nix (libgit2) and git, run as root, refuse a git repository of someone else unless `SUDO_UID` names its owner, which a systemd service doesn't have. So when the agent runs as root and the flake's directory belongs to another uid, its `nix` calls that read the flake (check, preview, update) get `SUDO_UID=<that uid>`, and nothing else does: the trust `sudo nixos-rebuild` gives.
- `nix flake update` gets `--reference-lock-file <flake>/flake.lock` if that file exists: nix doesn't see a lock git doesn't track, and would re-lock every input even when asked for one. Its symlinks are resolved first, as nix refuses them in this option (so `flake` may be a link).
- State on disk under `<state_dir>/updates/`:
  - `<run_id>.log` (combined stdout/stderr of nix + switch commands)
  - `<run_id>.json` (atomically replaced: `{run_id, kind, scope?, state: running|succeeded|failed, started_at, finished_at?, previous_system?, target_system?, exit_code?, error?}`)
  - `active` marker (current `run_id`, cleared on exit; stale marker whose systemd unit is inactive is reconciled to `failed` on read). It stays when the final status can't be written, as on a full disk, so that this settles the run.
  - A run that says `running` but isn't the active one and whose unit doesn't run is answered as `failed` too, even if that can't be written.
  - If systemd can't be asked (no answer in time, or `systemctl is-active` prints no state, which it does even for an unknown unit), the run stays active.
  - If `systemd-run` times out, the start still counts, as the unit may be queued; the status settles it.
  - Prune to the newest 10 runs on start.
- **Update execution (`apply-update --kind update`):**
  1. Record `previous_system` (`/run/current-system`).
  2. Run `nix flake update [incus_ui_input] --flake <flake> --output-lock-file <tmp_lock> --reference-lock-file <flake>/flake.lock`.
     For root inputs with the same `narHash` (and the same `original`), `<tmp_lock>` then gets the `locked` entry of `<flake>/flake.lock` back, in the preview too: neither the build nor the saved lock loses the `rev` and date of a pinned tarball (since 1.0.4).
  3. Run `nix build <flake>#nixosConfigurations.<target>.config.system.build.toplevel --reference-lock-file <tmp_lock> --no-write-lock-file --out-link <tmp>/system --print-out-paths` (the real `flake.lock` is untouched while building; the link, in the run's temp directory, keeps a garbage collection from taking the result before the profile has it).
  4. Only if build succeeds: log `nix store diff-closures /run/current-system <store_path>` (best-effort, so exact package version diffs appear in the run log), then atomically write `<tmp_lock>` over `<flake>/flake.lock`, keeping its mode, uid and gid.
  5. Run `nix-env -p /nix/var/nix/profiles/system --set <store_path>`.
  6. Store `target_system`, then run `<store_path>/bin/switch-to-configuration switch`. Its exit codes 2 (activation script) and 4 (units) come after the system was switched: the run is `failed`, and if `/run/current-system` is the target, the error says that the new system is active, but part of its activation failed or some units failed to start or restart.
  7. Write `succeeded` (with `target_system`) or `failed` (with error + exit code) to `<run_id>.json`.
- **Rollback execution (`apply-update --kind rollback --generation N`):**
  1. Resolve `/nix/var/nix/profiles/system-<N>-link` to `<store_path>`.
  2. Run `nix-env -p /nix/var/nix/profiles/system --switch-generation <N>` (or `--set <store_path>`).
  3. Run `<store_path>/bin/switch-to-configuration switch`, with the exit codes as above.
  4. Write `succeeded` (with `target_system`) or `failed`.

<a id="a-host-that-loses-the-hub"></a>
- **A host that loses the hub** (`runner.rs`, `loses_the_hub` and `undo`; since 2027-01-01): a release that breaks the agent, the network or, on its own host, the hub, leaves a host that the app can't mend.
  1. The module passes the agent `--link-file=/run/incus-ui-agent.linked`. After a switch, of an update or a rollback, the updater looks for that flag in the unit of the *new* system. A system without it (an older release, or `undoIfLost = false`) isn't waited for.
  2. It deletes the file and waits until the new agent has made it again, which it does when it hears from the hub.
  3. If it doesn't in time: `flake.lock` gets its content from before back (unless someone has changed it since), the profile and the running system go back, and the run is `failed` with the reason and `lost_hub` in its `<run_id>.json`.
  - Limits: the old agent does the updating, so the first update *to* a release with this isn't covered yet. A kernel that doesn't boot isn't either, as a reboot comes later. If the hub is down for another reason for that long, a good update is undone too: start it again.
<a id="cleanup"></a>
- **Cleanup (`apply-update --kind cleanup --delete-generation N …`; since 2027-01-02, asked for by Harumi):** every update adds a generation, and nothing ever went.
  - What stays: the `cleanup.keep` newest generations, the current one, the booted one, and the one that runs, if that is another one. If the current one can't be told, all of them.
  1. `nix-env -p /nix/var/nix/profiles/system --delete-generations N …`, if there are any.
  2. `<current system>/bin/switch-to-configuration boot`, so that the boot menu has no entry whose files are about to go. If it fails, the run does, and the store is left as it is. Also without step 1, as it may have failed the last time.
  3. `nix store gc --quiet`: everything that nothing uses, also what other things than generations left there. Profiles of users keep their generations.
  - It runs as an update does, in a transient unit with a log and status of its own, and with the `active` marker: none starts during an update, a rollback or a preview, and none of those during a cleanup (`busy`). Its unit has the lowest CPU and disk priority.
  - Its status also has `deleted`, `freed` (as nix says it, such as `4.2 GiB`) and `automatic`. Only the newest cleanup is kept, beside the 10 runs: those tell which system lost the hub.
  - Once a week the agent starts one by itself, in its own process, so that the same locks hold. `<state_dir>/updates/cleaned-at` has the time of the last one, by hand too. The first week starts when the agent first looks, so a host isn't cleaned right after it got this. It looks every 30 min, and tries again then if something was in the way.
  - The catch: what was only needed to build goes too, so the next update may download or build more.
- **RPC ops (`HubMsg::Req`):**
  - `host.update.check {}` → `{configured, flake?, target?, incus_ui_input?, current_system?, booted_kernel?, current_kernel?, reboot_needed, allow_reboot, reboot_note?, inputs: [{name, current_rev, current_date?, latest_rev, latest_date?, update_available}], incus_ui_update, any_update, checked_at}`. Runs `nix flake update --flake <flake> --output-lock-file <tmp>` (5 min timeout, as a phone needs minutes; single-flight per host) and diffs root inputs against `<flake>/flake.lock` without mutating it. An input with the same `narHash` has no update: locking a pinned tarball anew can lose its `rev` and date, but not its content (since 1.0.4; the preview does the same).
  - `host.update.preview {scope: "incus_ui" | "all"}` → `{scope, inputs: [FlakeInputStatus], to_build: [String], to_fetch: [String], download_size?, unpacked_size?, raw_output}`. On-demand only (never on background polls; 10 min timeout, as evaluating its system took a phone 3). Runs `nix flake update [input] --output-lock-file <tmp>` then `nix build ... --reference-lock-file <tmp> --no-write-lock-file --dry-run`, parses derivations to build locally, paths to download, and download/unpacked sizes, and deletes `<tmp>`. Refuses `not_configured`, `busy`.
  - `host.update.start {run_id, scope: "incus_ui" | "all"}` → `{run_id}`. Refuses `not_configured`, `busy`.
  - `host.rollback {run_id, generation?: u32}` → `{run_id, target_generation, target_system}`. When `generation` is omitted, picks the one before the current one, or the newest if the current one is the oldest. It skips the system that runs now, and one that was undone for losing the hub and hasn't worked since. Refuses `not_configured`, `not_found`, `busy`.
  - `host.update.status {run_id?, log_offset?, max_bytes?}` → `{run?: RunStatus, log_chunk, next_offset, truncated, current_system?, booted_kernel?, current_kernel?}`. Always returns live system/kernel symlinks so the hub detects completed switches even when the agent did not restart.
  - `host.generations {}` → `[{number, system, created_at, current, booted, kernel?, nixos_version?}]`, newest first, read-only from `/nix/var/nix/profiles/system-*-link` (works on any NixOS host even if `update.enable` is `false`; returns `[]` on non-NixOS).
  - `host.cleanup {run_id, generations: [u32]}` → `{run_id}`. Of `generations`, those that are old now go: what the user wasn't asked about stays. Refuses `not_configured`, `bad_args`, `busy`.
  - `host.cleanup.info {}` → `{keep, automatic, removable: [u32], last?: RunStatus, log}`, with the first 64 KiB of the log of `last`. Refuses `not_configured`. An agent from before cleanups answers both with `unknown_op`.
  - `host.reboot {}` → `{}`. Refuses `not_configured` if `!update_enabled`, `reboot_disabled` if `!allow_reboot`, `busy` if an update/rollback is running. Schedules `systemctl reboot` after a 1 s delay so the RPC reply returns cleanly.
  - `host.shutdown {}` → `{}`. Same guards as `host.reboot` (`update_enabled`, `allow_reboot`, no active update/rollback). Schedules `systemctl poweroff` after a 1 s delay so the RPC reply returns cleanly.

## Hub (backend)

### Persistence (`migrations/0004_updates.sql`)
- `host_update_runs`: `id`, `host_id`, `rollout_id`, `kind` (`update`|`rollback`), `scope` (`incus_ui`|`all`|null), `state` (`running`|`verifying`|`succeeded`|`failed`), `previous_system`, `target_system`, `message`, `started_at`, `finished_at`, `log` (capped at 512 KiB tail), `log_offset` (where the agent's log goes on after `log`; internal, not in the API).
- `update_rollouts`: `id`, `scope` (`incus_ui`|`all`), `state` (`running`|`succeeded`|`failed`), `host_ids` (JSON array in execution order), `current_index`, `message`, `started_at`, `finished_at`.
- The newest 50 ended runs of a host and the newest 50 ended rollouts are kept; one that runs always is.
- Both have `by_key` (migration 6): an API key started it. The runs of a rollout take it from the rollout. Without it they are also in `GET /tasks` ([spec-backend](spec-backend.md)).

### Orchestration
- **Check cache:** In-memory per host. Background poller checks online update-enabled hosts every 30 min (skipping hosts with an active run) and once shortly after a host comes online if never checked. `POST /api/v1/updates/check` triggers an immediate background refresh (for one host or all online hosts) and emits `update.status` as each finishes. The hub waits 310 s, so that the agent's own timeout message wins.
- **Starting a run:** The run is stored as `running` before the agent is asked to start it. If the host isn't connected or the agent refuses, the row is deleted and the error returned. If the answer is lost (the link drops or the call times out), the start still returns its `run_id`: the watcher finds out what became of it, and a rollout waits for that same run instead of starting another.
- **Run watcher:** Polls `host.update.status` every 1 s while a run is active, appends new log bytes to SQLite, and broadcasts `update.log`.
  - While the last known state is `running`, the agent may be out of reach for up to 30 min: the build goes on without the hub. While `verifying`, and for an agent that answers but doesn't know the run, it is 3 min.
  - The final state of a run or rollout, and what is read to go on with an active one, is tried again at growing intervals (up to 30 s) until the database takes it, so that none stays active with nobody at it.
  - **Health check:** Once the runner reports `succeeded` with `target_system`, the run enters `verifying` and must observe `current_system == target_system` from an online agent within 3 min (updating the registry's cached `system` and `current_kernel` so `GET /hosts/{id}` stays accurate even when the agent didn't restart). Otherwise marks the run `failed`.
  - An agent from before updates (protocol 2, for example after a rollback to an old generation) can't report the run: it is verified by the `system` in that agent's `hello` instead, within the same 3 min.
  - **Hub restart recovery:** On hub startup, any `running` or `verifying` runs and `running` rollouts in SQLite are automatically resumed, logs from the stored `log_offset`.
- **Cleanup:** the job `host.cleanup` ([spec-backend](spec-backend.md)), which polls `host.update.status` until the run ends. It isn't a row of `host_update_runs`: a hub of an older release, back after a rollback, fails on a `kind` that it doesn't know, and with it `GET /updates`. So no `UpdateRunKind` may be added there either. If the hub restarts meanwhile, the job's end is unknown, but `GET .../cleanup` has the run.
- **"Update all" rollout order:**
  - Selects online, update-enabled hosts that currently have an available update for the requested `scope` (returns `409 conflict` if none have updates available or a rollout/update is already running).
  - Order: if `scope == "incus_ui"`, or if `scope == "all"` and the hub host has an `incus_ui` update, the hub host (`is_hub_host`) goes **first** (its build finishes while the hub stays up, and switching it first brings any new `PROTOCOL_VERSION` online before other hosts switch). Otherwise the hub host goes **last**. Remaining hosts run alphabetically by name.
  - A host whose agent is `busy` (a preview may take 10 min) is tried again for up to 11 min, then the rollout fails and says so. A manual start is refused at once.
  - Runs strictly one host at a time, stopping at the first failure. Manual updates, rollbacks and reboots get `409 conflict` until it ends, and it isn't started while one of the first two is starting or running.

### REST API (`/api/v1`) and events
| Method | Path | Auth | Does |
|---|---|---|---|
| `GET` | `/updates` | `AuthUser` | `{hosts: [HostUpdateSummary], active_rollout?: RolloutSummary, last_rollout?: RolloutSummary}` |
| `POST` | `/updates/check` | `AuthUser` | `{host_id?}` → `202` trigger background update check |
| `POST` | `/updates/rollout` | `FreshAuthUser` | `{scope: incus_ui\|all}` → `202 {rollout_id}` |
| `GET` | `/updates/runs/{id}` | `AuthUser` | `UpdateRunDetail` (metadata + full stored log) |
| `POST` | `/hosts/{host}/update/preview` | `AuthUser` | `{scope: incus_ui\|all}` → `200 UpdatePreview` (on-demand dry build; the agent has 10 min, the hub waits 610 s and the app 620 s so that the agent's own message wins) |
| `POST` | `/hosts/{host}/update` | `FreshAuthUser` | `{scope: incus_ui\|all}` → `202 {run_id}` |
| `POST` | `/hosts/{host}/rollback` | `FreshAuthUser` | `{generation?: u32}`, no other field → `202 {run_id}` |
| `GET` | `/hosts/{host}/generations` | `AuthUser` | `[HostGeneration]` (live from agent) |
| `GET` | `/hosts/{host}/cleanup` | `AuthUser` | `{keep, automatic, removable, last?: {state, automatic, started_at, finished_at?, deleted, freed?, error?, log}}` (live from agent) |
| `POST` | `/hosts/{host}/cleanup` | `FreshAuthUser` | `{generations: [u32]}`, no other field → `202 {job_id}`; the job ends with the cleanup |
| `POST` | `/hosts/{host}/reboot` | `FreshAuthUser` | `202 {job_id}` (calls `host.reboot`, marks success once sent) |
| `POST` | `/hosts/{host}/shutdown` | `FreshAuthUser` | `202 {job_id}` (calls `host.shutdown`, marks success once sent) |
- Errors: an unknown host, run or generation is `404 not_found`. `409` is `host_offline`, `agent_too_old` (protocol < 3), `not_configured`, `reboot_disabled` or `conflict` (something is in the way, or the agent is `busy`). Any other agent failure is `502 agent_error`, and no answer in time is `504 timeout` (but see "Starting a run").
- New `AppEvent` variants on `/api/v1/events`: `update.status` (`host_id`), `update.run` (`run`), `update.log` (`run_id`, `host_id`, `chunk`), `update.rollout` (`rollout`).

## App (Flutter: web + Android)

### Navigation and `/updates`
- Add `Updates` (`/updates`) to the sidebar and bottom navigation bar (between `Hosts` and `Settings`) with a badge showing the number of hosts with available updates.
- Header: `Check now` button and `Update all` button (dialog to pick `Update HaruIncus` vs `Update all inputs`, then fresh TOTP once). While open, the dialog follows the checks: the hosts of each scope, their number, and no start when none is left.
- Active rollout banner showing progress (`Updating 2 of 3: homelab…`, per-host step states, stop/error message on failure).
- Per-host cards (wide and phone responsive):
  - Host name (links to `/hosts/:h?tab=updates`), status badge, "Hub" tag if `is_hub_host`.
  - Update summary: "Up to date", "`incus-ui` update available" (short rev `old → new` + date), "System updates available (N inputs)" with expandable input diff, "Updates not configured" (with short config hint), "Agent too old for updates", or check error with Retry.
  - Per-host actions: `Update HaruIncus` and `Update all inputs` open a confirmation dialog that automatically runs the dry-build preview for that scope first (reusing a recent preview if already loaded), showing input changes, derivations to build locally, paths to download with sizes, and expandable raw output before the user confirms (and enters a fresh TOTP) to start the rebuild; if preview fails, the dialog shows the error with `Retry` and an option to proceed anyway. A standalone `Preview` button is also available without starting an update. When `reboot_needed`: `Reboot` button (if `allow_reboot`, confirms + asks fresh TOTP) or a notice banner showing `reboot_note` / "Reboot needed: update boot image manually".
  - Live / last-run log viewer (dark monospace box, auto-scrolls unless user scrolled up, Copy button). Reopening the page loads `GET /updates/runs/{id}` and appends live `update.log` events seamlessly.

### Host detail Overview & Updates tab (`/hosts/:h`)
- Overview tab (`?tab=overview`): includes a **Power** card with `Reboot` and `Shut down` buttons (confirmation + fresh TOTP; disabled when offline or `allow_reboot` is false, showing `reboot_note` when set).
- Updates tab (`?tab=updates`): shows this host's update status card, Update / Reboot controls, active/last run log viewer, and **Generations** list (generation number, timestamp, NixOS version, `Current` / `Booted` chips, `Roll back` button on non-current generations with confirmation + fresh TOTP). The app can't know which incus-ui a generation holds, so the confirmation always says that going forward again needs SSH if it is from before incus-ui 1.0, and on the hub host also that the other hosts can go offline then.

- Below it, where updates are set up, the **Cleanup** card: what stays, whether the host does it by itself, the last one (what it freed, or why it failed) with its log, and `Clean up`. Its dialog names the generations that go, then asks for a fresh TOTP. While one runs, the card asks the host every 5 s, as no event tells of one that the host started. With an older agent it says to update HaruIncus first; with an older hub it isn't there.

## What keeps updates working
A release that can't update its host from the app can't be replaced from the app. So these tests have the real parts on both sides, and a release must not go out if one fails:
- `backend/crates/agent/tests/ota.rs`: the hub with its database on disk, the enrolled agent without an Incus, and its updater; only NixOS's programs are scripts. An update that restarts both, a failed one and the next, "Update all", a rollback. With Chrome and the built web app, the same by clicks (job `app-web` of `ci.yml`).
- `backend/crates/server/tests/release_compat.rs`: released migrations never change by a byte; the database of every release opens with data in it; a host with the agent of an older release can be updated. Its data is frozen: add to it, never change it. A new migration gets a line in `RELEASED`, and rows in `IN_USE` if it makes a table.
- `frontend/test/features/updates/updates_page_test.dart`: an update starts with every other endpoint failing, sending nonsense or hanging.
- `nix/tests/ota.nix`: on a NixOS machine, an update that restarts hub and agent, then a release whose Incus doesn't start, and back from it, then one whose agent can't reach the hub, which the host leaves by itself, and a cleanup of old generations, all through the API; then a backup of the hub is restored (`release.yml`, on x86_64).

Not covered: a release that only fails after a reboot. It takes the host's console, where the boot menu has the generations before.

## Left to the builder
- Exact Dart widget/provider decomposition, icons, spacing, and copy polishing (matching existing `material_ui` style and 840 px `isWide` layout).
- Exact Rust module breakdown inside `agent/src/updates/` and `server/src/updates/`, fake-binary test harnesses, and NixOS VM test additions.
- Timeout tuning for `nix flake update` checks (5 min default) and log chunk/polling cadence (1 s default).

## See also
- [spec-agent](spec-agent.md), [spec-backend](spec-backend.md), [spec-frontend](spec-frontend.md), [spec-v1-overview](spec-v1-overview.md)
