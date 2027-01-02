---
id: spec-backend
type: spec
status: active
tags: [backend, hub, rust, auth, incus-api, oci, events, shell, agent]
updated: 2027-01-02
summary: Rust backend (hub) design: auth, agent links, host status, typed REST API, events, shells, creates, OCI update.
---

# Backend / hub (Rust)

## Context
- Runs on `phone-1` (aarch64 NixOS) as a systemd service on the host OS, not in an Incus container,
  so the UI can never stop or delete its own backend.
- The hub: it reaches every host only through that host's agent ([spec-agent](spec-agent.md)).
- Exposes a typed API to the app (see [decision-typed-backend-api](../decisions/decision-typed-backend-api.md)).

## Stack
- `axum` + `tokio`, `rustls` (mTLS listener for agents), `reqwest` (registry digests, the image list, package lists; in the agent the download of ISOs).
- `yaml-rust2` (checks cloud-init text), `flate2` (Alpine's package index).
- `sqlx` (SQLite) with migrations. `argon2`, `totp-rs`, `rcgen` (hub cert), `utoipa` (OpenAPI), `tracing`.
- Cargo workspace in `backend/`: `crates/server` (this hub), `crates/agent`, `crates/protocol` (shared wire types).
- `server` modules: `config`, `db`, `auth`, `access_log`, `client_ip`, `cli`, `clock`, `error`, `listen`, `diag`, `agents` (link, enroll, rpc, streams), `shells`, `rdp` (RD Gateway HTTP tunnel and token management), `events`, `files`, `host_logs`, `incus` (typed calls over `incus.request`),
  `hosts`, `instances` (cache, model, API), `storage`, `networks`, `profiles`, `projects`, `oci`, `images` (list of the image server, create of containers and VMs),
  `local_images` (the images a host keeps), `transfers` (rename, copy, pool move, export, import, cross-host migrate), `metrics`, `keys`, `updates`,
  `cloud_init` (check of the text, snippets), `packages` (lookup at Debian, Ubuntu, Alpine), `fetch` (bounded reads from outside servers), `jobs`, `tasks` (their history), `openapi`.

## Config and state
- On NixOS: `services.incus-ui-hub` (`nixosModules.hub` in the flake). Its `settings` (TOML) become `/etc/incus-ui/config.toml`;
  `data_dir` is `/var/lib/incus-ui` and `web_dir` defaults to the flake's `web-release` package (downloads the tagged web build on `stable`, builds `web` elsewhere). Unit `incus-ui` runs as the static system user/group
  `incus-ui`, `StateDirectory=incus-ui` (0700), `Restart=always` (5 s), hardened (`ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`,
  `NoNewPrivileges`, no capabilities, `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`, `MemoryDenyWriteExecute`, `@system-service` syscalls, no core dumps, as they would have its keys).
  `openFirewallOn` (default none) opens the `bind` port and `openAgentFirewallOn` (default none) the `agent_bind` port on the listed interfaces only
  (per-interface rules, for example `[ "wt0" ]`); they are separate because agents may reach the hub through a LAN interface that browsers do not use.
  The user is made with `sudo -u incus-ui incus-ui admin init --config /etc/incus-ui/config.toml`, also before the first start (`data_dir` is made by tmpfiles).
- Watchdog (`watchdog.rs`, `WatchdogSec=120`): the hub pings systemd only while its database answers a query within some seconds; else, or when it hangs, systemd starts it again.
- Backup (`backup.rs`): `incus-ui admin backup --config FILE --to DIR [--keep 14]` copies the database (`VACUUM INTO`, then `quick_check`), `hub.crt` and `hub.key` into `DIR/incus-ui-<UTC time>/`, while the hub runs, and removes all but the newest `--keep`.
  Only a finished one gets that name. On NixOS `services.incus-ui-hub.backup = { enable ? true; dir ? "/var/lib/incus-ui-backup"; keep ? 14; startAt ? "*-*-* 03:40:00"; }` runs it daily as `incus-ui-backup.service`.
  A backup holds the password hash, the TOTP secret and the hub's key. How to restore one: [guide-recovery](../guides/guide-recovery.md).
- `/etc/incus-ui/config.toml`: `bind` (NetBird IP:`8484`, app API + web), `agent_bind` (`0.0.0.0:8485`, agents; mTLS only),
  `agent_urls` (list put in enrollment tokens, LAN first; at least one, each a plain `https://host[:port]/`: no user, path, query or fragment, else the hub refuses to start), `public_origin` (`https://incus.example.com`),
  `trusted_proxies` (IPs allowed to set `X-Forwarded-For`), `data_dir`, `web_dir` (optional), `diag` (bool, default `false`, see Diagnostics).
- An address of `bind` or `agent_bind` that no interface has is waited for, up to 2 min; then the hub exits and systemd starts it again. An update can restart NetBird along with the hub:
  exiting at once made the switch report `incus-ui.service` as failed, and so the update, though all was well seconds later (until 1.0.4). Any other error is final at once.
- Logs: the hub (like the agent) logs with `tracing` to stderr (the journal under systemd). `RUST_LOG` sets the filter (default `info`; an empty or invalid value falls back to it).
  The prompts of `admin` commands are plain stdout/stderr text, not log lines.
- `data_dir` (`/var/lib/incus-ui`): `incus-ui.db`, `hub.crt`, `hub.key` (PEM, key 0600). The hub makes the cert pair on first start
  and only loads it after that; if just one of the two files exists it refuses to start rather than replace it (that would lock out every agent). The hub sets umask 077, makes `data_dir` 0700 (also when it already exists) and the db 0600: the db holds the password hash and the TOTP secret.
- DB tables: `users`, `sessions`, `hosts` (id, name, agent cert fingerprint, last hello), `enroll_tokens`, `registries`, `cloud_init_snippets` (id, never reused; unique name, text, updated_at),
  `update_rollouts`, `host_update_runs`, `api_keys`, `api_key_hosts`, `api_key_activity`, `jobs` (includes `project` since migration 8),
  `host_samples` and `host_samples_5m` (include battery columns since migration 9), `metrics_settings`, `rdp_tokens` (migration 10, [spec-rdp-gateway](spec-rdp-gateway.md)).
  Everything else is in memory: rebuilt from the agents, or, for the image list and package answers, read again from their servers.

## Auth (user → backend)
- No public sign-up. Make the user on the host: `incus-ui admin init` asks for a username and a password (twice, not echoed), prints a TOTP URI/QR in the terminal, and saves only after one valid code is typed.
- Single user: `admin init` and the user-creation code refuse when a user already exists. Username: 1–64 characters of letters, digits, `.`, `_`, `-`, `@`. Password: at least 12 characters.
- `incus-ui admin sign-out-all` ends every session, such as a lost phone's, and turns off every API key and the export for Prometheus. `incus-ui admin reset-login` also gives the user a new password and TOTP secret, asked for and confirmed as in `admin init`;
  nothing changes before that code. Both take `--config` and run like `admin init`, also while the hub runs. Open sockets end at their next check.
- `POST /api/v1/auth/login` `{username, password, totp, bearer?}` → `200 {user: {id, username}}` + `Set-Cookie`. The body also has `token` only when the request
  has `"bearer": true` (default `false`): the web app never gets the token in JSON, only the HttpOnly cookie.
  Order: rate limit (`429` before any work), password, TOTP. Any failure (unknown user, wrong password,
  wrong or reused code, malformed body) is the same `401 bad_credentials` and counts once.
- Password hash: argon2id, pinned `m=19456,t=2,p=1` (OWASP baseline). Checked in `spawn_blocking`;
  an unknown username is checked against a fixed dummy hash so timing does not reveal it.
- TOTP: 6 digits, 30 s, ±1 step.
- A TOTP code works once: the hub stores the last accepted time step (`users.last_totp_step`) and accepts only a newer one, so a replayed or older code is refused even inside the ±1 step window. Wrong codes do not use up a step.
- Session: 32 random bytes (hex); the DB stores only its SHA-256. Idle expiry 30 days (since `last_seen`), absolute
  90 days (since `created_at`); an expired session is deleted when used, all expired ones at each login.
  `last_seen` is written at most once a minute. A new session is fresh for 10 min (login used a TOTP code). If the hub's clock is set back after a code, the session isn't fresh until that time comes again or a new code is given.
- Web: cookie `__Host-session=<token>; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=7776000`.
  Android: `Authorization: Bearer <token>` (it logs in with `"bearer": true`, so the body carries the token). With an `Authorization` header the cookie is ignored.
- `POST /api/v1/auth/logout` → `204`, deletes the session row, ends the session's open sockets (see Events), clears the cookie (`Max-Age=0`; also on `401`).
  `GET /api/v1/auth/me` → `{user: {id, username}, fresh}`.
- CSRF: cookie-authenticated writes (not GET/HEAD/OPTIONS) must carry `X-Incus-UI: 1`, else `403 csrf`.
  Any cookie request (so also WebSocket upgrades) with an `Origin` whose scheme, host and port differ from `public_origin` is `403 csrf`. Bearer requests skip both checks.
- Fresh TOTP: `POST /api/v1/auth/reauth {totp}` → `204`, marks the session fresh for 10 min. Opening a host shell needs it
  (checked after the upgrade, see Shells); routes with the `FreshAuthUser` extractor answer `403 reauth_required` without it. Wrong, reused or malformed codes are `401 bad_credentials`.
- Rate limits (`429 rate_limited`), sliding 15 min windows on the hub clock, in memory (a restart clears them):
  - Login: 5 failures per client IP, 20 in total. An IP with a successful login in the last 30 days skips the total
    cap (still 5 per IP), so a flood from elsewhere cannot lock the owner out. Known-good set: at most 1,000, oldest dropped.
  - Reauth: 5 failures per session, apart from the login counts (a login flood cannot block going fresh).
  - IPv6 is keyed by its /64. An attempt counts as a failure while in flight, so parallel guesses cannot overshoot;
    a success takes back only its own count.
- Client IP: the TCP peer, unless the peer is in `trusted_proxies`; then the right-most `X-Forwarded-For` address
  that is not itself a trusted proxy; entries left of it are not parsed. Missing XFF, only proxies in it, or that hop
  (or a proxy hop right of it) unparsable → the peer.
  (Behind the NetBird Reverse Proxy: the proxy's NetBird IP; see [reference-proxy](../reference/reference-proxy.md).)
- Auth error codes: `unauthorized` (401), `bad_credentials` (401), `rate_limited` (429), `csrf` (403),
  `reauth_required` (403), `internal` (500).

## Hosts and agents
- Adding a host and the agent link: see [spec-agent](spec-agent.md). `serve` runs the web listener on `bind` and the agent listener on `agent_bind`.
- `POST /api/v1/hosts {name}` (signed in, normal CSRF rules) → `201 {host_id, token, install_command}` with `Cache-Control: no-store`;
  the host is `pending`. Name: 1–64 characters of letters, digits, `-`, `_`, `.`; a bad name or body is `400 bad_request`, a taken name `409 conflict`.
- Host status: `online` (agent connected), `offline` (with `last_seen`), `pending` (token made, never connected),
  `error` (for example, protocol version mismatch). JSON, flat and tagged by `state`: `{"state":"pending"}`, `{"state":"online"}`,
  `{"state":"offline","last_seen":<unix s>}`, `{"state":"error","message":"…"}`.
- In memory (`agents::registry`): the live link per host, status, `last_seen`, the last `hello` and the last `stats`.
  Only `hosts.last_hello` (unix s) is written. After a hub restart a host that ever said hello shows `offline` with `last_seen` = `last_hello`
  and null agent fields until its agent reconnects; one that never did is `pending`. An `error` status is not kept across restarts.
- `GET /api/v1/hosts` (signed in) → `200 [{id, name, status, last_seen, arch, os, incus_version, agent_version, protocol_version, is_hub_host, update_enabled, host_info}]`, by name;
  `last_seen` is unix seconds or null, the agent fields are null until a hello, and `host_info` is the latest `stats` push (or null).
- `GET /api/v1/hosts/{id}` (signed in) → the same object plus `hostname`, `kernel`, `system`, `booted_kernel`, `current_kernel`, `allow_reboot`, `reboot_note` and `host_info`
  (no live call). Unknown id: `404 not_found`.
- `DELETE /api/v1/hosts/{id}` (fresh TOTP, normal CSRF rules) → `204`: deletes the host row, its tokens and pinned cert,
  closes the agent link (waiting calls and open shells fail with `host_offline`) and broadcasts `host.removed`. Unknown id: `404 not_found`.
- **Incus projects** ([spec-projects](spec-projects.md)): every endpoint below `/hosts/{host}/instances`, and `/hosts/{host}/options`, takes `?project=`; without it `default`.
  - `projects::Project` adds itself to Incus's paths (nothing for `default`). A job's `Target` holds one, so all its steps stay in it. Locks go by `Project::key` (`web`, `media/web`).
  - A bad name (empty, over 63 characters, `/`, control characters, given twice) is `400 bad_request`. An API key with any other than `default` is `403 key_forbidden`.

## Instance cache
- Per host, from `incus.request GET /1.0/instances?recursion=2&all-projects=true`. Refreshed when the agent connects (host status `online`),
  on lifecycle events (any `lifecycle` `IncusEvent` of the host) and every 30 s (all online hosts). One refresh per host runs at a time;
  requests that arrive meanwhile collapse into a single further run, so an event burst is a few requests, not one per event.
- That reply has every snapshot and cloud-init text, and an agent passes on at most 4 MiB. When it says `too_large`, the hub reads the names (`GET /1.0/instances?all-projects=true`), then each instance and its `/state`.
- `GET /api/v1/instances?host=` → `[InstanceSummary]` by host name, instance name, then project; `host` is optional (a host id); an unknown host gives `[]`.
  Only those of `default`, unless `all_projects=true`.
  `InstanceSummary`: `{host_id, host_name, project, name, kind: container|vm|oci, status, ipv4: [..], networks: [{nic, address, role}], image, previous_of, new_for, stale}`.
  - `status`: Incus's `status` string as is (`Running`, `Stopped`, ...).
  - `ipv4`: global-scope `inet` addresses in `state.network` of every NIC but `lo`; empty when the instance has no state (stopped).
  - `networks`: the same addresses with their interface and `role` (`instances::network`), the first that fits: on an Incus NIC (its MAC is that of a `nic` device in the expanded config, or its name if Incus knows no MAC) `main` for the first one of the first NIC by device name, else `nic`; `internal` for `docker0`, `br-*`, `veth*`; `vpn` for a point-to-point interface; else `other`.
  - `image`: `config["image.description"]` or null.
  - `previous_of`: on the version an update kept, the name of its container (`user.incusui.previous_of`), else null.
  - `new_for`: on an update's new version until the update is done, the name of its container (`user.incusui.new_for`), else null.
  - `kind`: `oci` when `config["image.type"] == "oci"` (whatever `type` says), else `vm` for `type: virtual-machine`, else `container`.
    Checked on Incus on 2026-12-21 with a throwaway `incus launch docker:hello-world` (aarch64 host): the record has
    `type: "container"`, `config["image.type"] = "oci"`, `config["image.description"] = "docker.io/library/hello-world (OCI)"` and
    `config["image.id"] = "hello-world"`.
- An offline host's instances are still returned, marked `stale: true`; so are a host's entries when a refresh of it fails.
  A host that goes `pending`, `offline` or `error` is flagged at once; the next good refresh clears it. Deleting a host drops its entries.
  No request ever waits on an offline host: writes to one fail at once with `409 host_offline`.
- Incus replies: a `type: error` reply or an HTTP status of 400 or more is an `incus_error` with Incus's `error` text; the agent's and
  registry's errors (`host_offline`, `timeout`, `incus_unavailable`, ...) keep their codes. `incus::send` gives the `metadata` of a sync reply
  and the operation path of an async one.

## Metrics
- `server/src/metrics/`: what hosts and instances use, over time ([spec-redesign-metrics](spec-redesign-metrics.md)). It works from the agents' `stats` and the instance cache, and asks Incus for nothing.
- Samples wait in memory and are written every minute, and on `SIGTERM` or `SIGINT`: `serve` then writes them and exits with 0. A crash loses up to a minute.
- `host_samples` has 15-second rows for 24 hours, `host_samples_5m` averages with their number of samples, and highest values, for 7, 30 or 90 days. The 5-minute rows are made again from the others at each write.
- A rate needs two readings 5 to 60 s apart. A counter that went back, a restart or a longer gap gives null, never a guess.
- `GET /metrics` for Prometheus is outside `/api/v1` and `openapi.json`, has a token of its own (stored as a SHA-256) and is `404` while off: [guide-prometheus](../guides/guide-prometheus.md).

## Instance detail
- `GET /api/v1/hosts/{host}/instances/{name}` → `InstanceDetail`, read live from `GET /1.0/instances/{name}?recursion=1` (no cache, `Cache-Control: no-store`:
  the config can hold passwords; `too_large` with its snapshots: without them and with `/state`, as in the list). `summary` is the same `InstanceSummary` as in the list; the rest is `description`, `architecture`, `ephemeral`, `profiles`,
  `created_at`, `last_used_at` (unix s, null for Incus's year 1), `addresses` (global scope, not `lo`, each with its `role`), `disks` (also when stopped), `oci_image` (`user.incusui.image` or null), `running`,
  `config` (`expanded_config` without `volatile.*`) and `devices` (`expanded_devices`). Lists are sorted by key or name.
- Each device has `profile`: the one it comes from (the last of the instance's that has it), absent for the instance's own, one that takes a profile's place too.
  The profiles are read only for devices that aren't its own, until all are found; if one can't be read, they have no `profile` and the detail still answers.
- `running` is null unless the status is `Running`: `started_at`, `processes`, `cpu_ns`, `cpu_allocated` (ns per second), `memory_used`, `memory_total`, `sampled_at_ms`
  (hub clock). The app works out the CPU load from two samples. Where Incus says `0` for a total, or `-1` processes, the field is null.
- Every per-instance endpoint checks in this order: body, names (`400 bad_request`), known host (`404 not_found`), host online (`409 host_offline`, at once).
- A read that Incus refuses: its `404` → `404 not_found`; the agent's `timeout` → `504 timeout`; `busy` → `503 busy`; anything else → `502 incus_error` with Incus's text.

## Instance editing
- What and why: [spec-instance-editing](spec-instance-editing.md). Code: `instances/edit/`. People only (`403 key_forbidden`).
- `GET .../{name}/editable?project=` → `{version, kind: container|vm|oci, running, description, ephemeral, profiles, config: [{key, value}], devices, inherited, gpus: [{pci, name}], built_in_gpus?: [{driver?, renders}]}`,
  read live, `Cache-Control: no-store`. `config` and `devices` are the instance's own, without `volatile.*`, `image.*` and `user.incusui.*`.
  `inherited` are the devices its profiles give, each with its `profile`, also those an own device takes the place of. `gpus` are the PCI cards of
  Incus's `/1.0/resources`, empty if that read fails; `name` is the product, else the vendor, else `Unknown GPU`.
  `built_in_gpus` are the cards without a PCI address (a phone's), `renders` if they have a render node; left out if that read fails. They are apart from `gpus` as an older app needs a `pci` there. `version` is a SHA-256 of what can be edited (description, ephemeral, profiles, the config and
  devices as above), so what Incus keeps for itself doesn't change it.
- `GET .../{name}/yaml?project=` → `{version, yaml}`: the same own settings and devices as YAML, `no-store`, with the same `version`.
- Writes, each `202 {job_id}` with job kind `instance.config`:
  - `PATCH .../{name}/settings` `SettingsUpdate {version, description?, profiles?, set, unset}`: only the keys that have a form (including `snapshots.schedule`, `snapshots.schedule.stopped`, `snapshots.expiry`, `snapshots.pattern`).
  - `PUT .../{name}/devices/{device}` `DeviceUpdate {version, device: {kind: root_disk|host_path|nic|port_forward|gpu|agent_disk|removed, ...}}`.
    A new `host_path` in a container gets `shift=true`. A new device's name is 1 to 63 letters, digits, `.`, `_`, `-`; one the instance or a
    profile has may be any Incus took, without control characters (percent-encoded in the path). `host_path` starts only from a disk with a
    `path`, `gpu` only from one whose `gputype` is unset or `physical`; else the device is replaced whole.
  - `DELETE .../{name}/devices/{device}?version=`: an own device only (`400`).
  - `PUT .../{name}/yaml` `YamlDocument {version, yaml}`: what is the instance's own becomes what the YAML says
    ([what it takes](spec-instance-editing.md#edit-as-yaml)). `400` has the line or the key, never a value.
  - A `PATCH` or `PUT` body of the wrong shape, or over 2 MiB, is `400` "body: not what this endpoint takes": nothing of it is
    quoted, as it can hold passwords.
- A save reads the instance, changes the editable part and `PUT`s the whole instance with that read's ETag as `If-Match`, its hidden keys kept.
  `409 conflict` before the `202` if `version` differs ("it was changed meanwhile; read it again"; Incus's `412` fails the job with the same text),
  if it is a kept or unfinished version of an OCI update, or while an update or rollback runs. An agent without `etag` is `409 agent_too_old`.
- Fresh TOTP (`403 reauth_required`) if the profiles and own config and devices together then reach into the host in a way they didn't
  (`host_openings`, [spec-create-linux](spec-create-linux.md#hub)), or a new or altered network card is on a `physical` or `sriov` network.
  An empty value of an own key counts as not set, so the profile's applies.
- The job's message has `***` for env values, cloud-init text, `systemd.credential*` and `smbios11.*`, old and new, the
  profiles' too, also as Go's `%q` escapes them, which is how Incus quotes a value.
- A save has the host's turn (`Locks::host_wide`, after the instance's write guard) from its first read to the end of its job,
  so no profile is changed between its check and its write ([Profiles](#profiles)). It waits up to 10 s in the request for what
  else has it, then answers `409 conflict` ("something else is being changed on this host; try again") with nothing applied.
- A job waits for the turn as long as it takes. A snapshot restore changes the profiles that apply, so it takes it too, in its
  job. A move to another project does as well, from the request on ([projects](#snapshots-and-delete)).

## Profiles
- What and why: [spec-profiles](spec-profiles.md). Code: `profiles/`. People only (`403 key_forbidden`).
- `GET /api/v1/hosts/{host}/profiles` → `[{name, project, description, devices, used_by: [{project, name}]}]`, those of every project,
  read live with `GET /1.0/profiles?recursion=1&all-projects=true`. `default`'s come first, then by project and name. `devices` are the
  names; `used_by` are the instances of every project that have the profile, `default`'s first (a project without profiles of its own
  uses those of `default`).
- `GET .../profiles/{profile}?project=` → `{editable, used_by, used_by_digest}`, `Cache-Control: no-store`. `editable` is that of
  [Instance editing](#instance-editing), with `kind: profile`: `running` and `ephemeral` are false, `profiles` and `inherited` empty,
  and `version` is made the same way. `used_by_digest` is a SHA-256 of the users. An agent without `etag` is `409 agent_too_old`;
  no such profile is `404 not_found`.
- A profile that is there may have any name without `/` or control characters (spaces too), percent-encoded into Incus's path.
  `.` and `..` are `400 bad_request`, as they change what is asked for.
- Editing takes the bodies of [Instance editing](#instance-editing), with `?project=`, and each write is `202 {job_id}` with job kind
  `profile.update` (`profiles/write.rs`). All four take `used_by_digest=` in the query, the one the person was shown:
  - `PATCH .../{profile}/settings`: `profiles` is `400`, as a profile has none. `limits.cpu` and `limits.memory` can be set besides
    the keys an instance's form has, as a profile has no limits endpoint.
  - `PUT` and `DELETE .../{profile}/devices/{device}`: nothing is inherited. A new `host_path` gets `shift=true`, as in a container:
    a profile can serve one. Incus refuses `shift`, for a VM too, in a project with restricted disk paths; the YAML can leave it out.
    `root_disk` is `400`: it is changed in the YAML.
  - `GET` and `PUT .../{profile}/yaml`: `description`, `config` and `devices`, all three; `ephemeral` and `profiles` are unknown keys.
- A save is that of an instance: the version, `If-Match` (`412` fails the job), the hidden keys kept, a new line end refused in YAML,
  nothing quoted of a body of the wrong shape, `409 agent_too_old`. Incus gets `{config, description, devices}`.
- A profile that instances have is saved only if `used_by_digest` is that of its users now, else (also without one) it is `409 conflict`
  ("the instances that use it changed, so nothing was saved; try again to see them") with nothing written. It is compared under the
  turn, before the `202`. An instance that Incus is creating right then is not in the list yet.
- It changes every instance that has the profile. Fresh TOTP (`403 reauth_required`) if the profile itself, or any of those
  instances, then reaches into the host in a way it didn't, a `physical` or `sriov` network of an added or altered card included.
  For the instances the hub reads all instances and all profiles (`?recursion=1&all-projects=true`): taking something from a profile
  can bring what another of an instance's profiles gives.
- `409 conflict`, naming it, if the list doesn't show one of them with its profiles, this one among them: Incus lists an instance
  that it can't load without profiles and config.
- Incus saves the profile even when some instances can't take the change: the job then fails with Incus's text, which names them and
  says so. `***` replaces the secrets as for an instance, those of the profile and of every instance that has it.
  A write that got no answer fails with "(the profile may still have been saved)". One that the agent gave up on after 30 s
  (`timeout`) of a profile that instances have fails with "(the profile may have been saved, and some instances that use it may not
  have the change yet)": Incus updates them one by one for as long as the request lasts.
- One save at a time on a host, from its first read to the end of its job, and none while an instance is saved, restored or moved
  (`Locks::host_wide`), for which it waits as an instance save does: 10 s, then `409`. It takes no instance's lock, so it isn't
  refused while an OCI update or rollback of one that has the profile runs.
- Creating, copying, renaming and deleting are `202 {job_id}` too, with `?project=`. They take the same turn as a save, from the first
  read to the end of the job, as they change what a name stands for.
  - `POST /hosts/{host}/profiles {name, description?}` → `profile.create`: an empty profile. In a project without profiles of its own
    Incus keeps it in `default`, which the job then says; no such project is `404 not_found`.
  - `POST .../{profile}/copy {name}` → `profile.create`: the source's `description`, `config` and `devices` as Incus has them, hidden
    keys too, in the same project. Fresh TOTP if it reaches into the host, a `physical` or `sriov` network included.
  - `POST .../{profile}/rename {name}` → `profile.rename`, the job's `target` the old name. The instances that have it keep it.
  - `DELETE .../{profile}` → `profile.delete`. `409 conflict` naming the first instance that has it, checked before the `202` and again
    right before the delete, as creating an instance takes no turn.
  - Renaming or deleting a profile that has any config or devices needs a fresh TOTP (`403 reauth_required`), judged from what is read
    under the turn; an empty one needs none. An image or ISO create and an OCI update check profiles by name, and Incus links them by
    name later, inside the operation: without this, another profile could take a checked name meanwhile. It is wider than what reaches
    the host, as a profile that only keeps another's access away must not be swapped either.
  - A new name is 1 to 63 of letters, digits, `-`, `_` and `.`, starting and ending with a letter or digit (`400`). A name that the
    project already sees is `409 conflict`. `default` is never renamed or deleted (`409 conflict`). Errors of a copy show `***` for the
    source's secrets. A write that got no answer fails with "(the profile may still have been created)", "renamed" or "deleted".

## Local images
- What and why: [spec-images](spec-images.md). Code: `local_images/` (`/images` is the image server's list). People only (`403 key_forbidden`).
- `GET /api/v1/hosts/{host}/local-images` → `[{fingerprint, project, aliases, description, kind: container|vm, oci, architecture, size,
  created_at, cached, cloud_init}]`, those of every project, read live with `GET /1.0/images?recursion=1&all-projects=true`. Newest
  first; one without a time (`created_at: null`) is last. `oci` is the property `type: oci`; `cloud_init` is a `variant` with `cloud` in it.
- Writes take `?project=` and are `202 {job_id}`, the job's `target` the fingerprint in the path (12 to 64 hex digits, else `400`).
  No such image is `404 not_found`, before the `202`.
  - `PATCH .../local-images/{fingerprint} {aliases, description}` → `image.update`. Both fields are needed: `aliases` are all the names
    the image is to have. The job adds the new ones (`POST /1.0/images/aliases`), writes the description, then removes the others, so a
    refused name (one that is taken) takes nothing away; names added before the refused one stay.
  - A change that stops says why, and then of each of its writes what happened: "('a' was added; 'b' was not added; the description
    was not saved; 'old' was not removed)". One that Incus didn't answer "may still have been" added, saved or removed; so too a
    delete, "(the image may still have been deleted)".
  - The description is a property: a `PUT` of the image with all its `properties`, `public`, `auto_update`, `expires_at` and `profiles`,
    with the read's ETag as `If-Match` (changed meanwhile: the job fails with "it was changed meanwhile; read it again"). Empty takes
    the property away. Nothing is written if it is the same. An agent without `etag` is `409 agent_too_old`.
  - A new name is 1 to 63 of letters, digits, `-`, `_`, `.`, `:` and `/`, starting and ending with a letter or digit (as Incus
    asks), with no empty, `.` or `..` part between slashes (`400`). One that the image has may be anything Incus took and can be kept.
  - To remove a name it goes into Incus's path with its `/` as they are, each part percent-encoded: Incus takes all after
    `images/aliases/` as the name. One with an empty, `.` or `..` part (Incus takes `a//b`) can't go into a path: removing it is
    `400`, naming it, with nothing written. It goes when the image is deleted.
  - `DELETE` of the same path → `image.delete`. Instances made from the image are not touched.
- Download (code: `local_images/transfer.rs`), through the agent's `image.download` ([spec-agent](spec-agent.md#images)). Both need a
  fresh TOTP (`403 reauth_required`): an image is a whole disk, passwords too.
  - `GET .../local-images/{fingerprint}/files?project=` → `{files: [{part, name}]}`, one or two. `no-store`.
  - `GET .../local-images/{fingerprint}/files/{part}?project=` → the file, a plain `GET` that a browser can save with its cookie:
    `attachment` with Incus's file name, `nosniff`, CSP `sandbox`, `no-store`. An unknown part, or one the image hasn't, is `404`.
  - No `Content-Length`: the size of one file of two isn't known. A failure before the first byte has a status; after it the
    connection is cut, as it is when the session is signed out or the client takes nothing for a minute. HTTP/1.0 is `505`:
    there a cut would look like the end, so a proxy in front must speak HTTP/1.1 to the hub.
  - Each holds one of the host's 16 streams (`503 busy`). The hub asks for the list before the file, to have its name.
- Upload (code: `local_images/transfer.rs`), through the agent's `image.upload` ([spec-agent](spec-agent.md#images)):
  `PUT /hosts/{host}/local-image-uploads/{alias}?project=&description=&vm=&metadata_size=` → `202`, job `image.upload` (`target`
  the alias).
  - The body is the unified file, or the metadata file and the disk file joined, with `metadata_size` the length of the first;
    `vm` says that the second is a VM's disk. It needs a `Content-Length` (`411`).
  - Needs a fresh TOTP (`403 reauth_required`, [why](spec-images.md#rules)), asked before anything of the body is read.
  - Checked before the agent gets any of it: `alias` is a new name as above (a `/` is sent as `%2F`), `description` at most
    1024 characters without control characters, `metadata_size` less than the size, the size not 0 (`400`). A name that an image
    has where this one lands is `409 conflict`, as for a publish. Too little room on the host is `400`, with the agent's message.
  - The answer comes once Incus has all of it; the job is what Incus then does. A part leaves nothing behind. It ends with the
    session. It holds one of the host's 16 streams.
  - A description is written by the job once the image is there, with `PATCH /1.0/images/{fingerprint}?project=`
    `{"properties": {"description": …}}`, the fingerprint from the finished operation: given with the upload, it can crash
    Incus ([spec-agent](spec-agent.md#images)). Incus merges it into the image's properties and leaves the rest. If the write
    fails, or the operation names no fingerprint, the job fails and says "(the image was stored without its description)",
    or, without an answer, that the description may not have been saved. Without one, the image keeps what its metadata says.
  - A job that fails with Incus's refusal ("Image with same fingerprint already exists", a file that is no tarball or has no
    `metadata.yaml`) left nothing. Not so a metadata tarball without a root file system sent as one file: Incus 7.0.2 (by its
    source) refuses it with "Invalid instance type" only after moving it into its `images/` directory. No image is listed, but
    the file stays on the host's disk until Incus starts again. The job adds "the file has no root file system; an image of two
    files needs both".
    One that fails on the name says "(the image may exist without its name)", one that can't be followed "(the image may exist)";
    so does the answer to the `PUT` when Incus had all of it and no reply came. None of these has had its description written.
- Create from one: `POST /hosts/{host}/instances {kind: image, alias: <fingerprint>, local: true, ...}`
  ([spec-create-linux](spec-create-linux.md#from-an-image-of-the-host)).
- Publish: `POST /hosts/{host}/instances/{name}/publish?project= {alias, description, snapshot?}` → `202`, job `image.publish`
  (`target` the instance). Code: `local_images/publish.rs`.
  - Without `snapshot` the job has the instance's name to itself (`Locks::publish`): Incus looks only once whether it runs, so a
    start while it is read would give an image of a changing disk and a job that succeeds. Every write on it (action, snapshot,
    delete, settings, limits, volumes, move, update, rollback, another publish) is `409 conflict` "it is being published as an image;
    try again when that is done" until the job ends, and the publish is `409` while another write or an update or rollback of it
    runs. Nothing waits for it.
  - With `snapshot` it shares the instance's write lock like other writes: `409` while an update or rollback needs the name, or the
    instance is being published as it is. An update whose download ends meanwhile waits 2 minutes for it, then fails.
  - Not held: a profile save (a profile's root disk size can change the volume being read), what doesn't go through the hub
    (the Incus CLI, autostart when the host boots), and the Files page's writes. The hold ends with the job, so after
    "(the image may exist)" Incus may still be publishing. It is in memory: a restart of the hub loses it.
  - While the job follows the operation, a lost link (`host_offline`, `busy`, `incus_unavailable`, Incus's `503`) doesn't end
    it: it asks for the same operation again every second, keeping the hold, for what is left of the about one hour.
  - Without `snapshot` the instance must be `Stopped`, else `409 conflict` "stop it first, or pick a snapshot". No such instance or
    snapshot is `404`. `alias` is a new name as above; `description` is needed, and empty gives the image none.
  - A name that an image already has is `409 conflict`, naming the project, before anything is made. The names looked at are those
    where the image lands: the instance's project, or `default` if that one has no images of its own (`features.images`).
  - The job sends `POST /1.0/images {source: {type: instance|snapshot, name: "<name>[/<snapshot>]"}, aliases: [{name}], properties:
    {description}}` in the instance's project and waits for the operation. Incus adds `description` to the instance's image properties.
    It publishes one image at a time on a host, so the time a publish waits for others counts against the hub's about one hour.
  - Incus makes the image first and names it after. A name taken meanwhile fails the job with Incus's text and "(the image may exist
    without its name)". With no answer to the `POST`, an operation that is gone (Incus restarted), or when the hub stops
    following (about an hour), it says "(the image may exist)".

## Console log
- `GET .../{name}/log` → `{text, truncated}` (`Cache-Control: no-store`), read live with `GET /1.0/instances/{name}/console` (for a container the agent reads the log file, so reading empties nothing): what the console printed, for an OCI
  instance its app's output. At most the last 256 KiB, cut at a character (`truncated: true`). Escape sequences are left in; the app strips them.
- Asked for with the agent's `text: true` ([spec-agent](spec-agent.md)). An older agent ignores that and may parse a log that is valid JSON; the hub turns it back into text.

## Snapshots and delete
- `GET .../{name}/snapshots` → `[{name, created_at, expires_at, stateful, size}]`, newest first, read live. `size` is null when the storage driver cannot tell.
- Jobs (`202 {job_id}`, kind in brackets): `POST .../snapshots {name?, expires_at?}` (`snapshot.create`, never stateful; no name: Incus picks one; optional RFC 3339 `expires_at`),
  `PATCH .../snapshots/{snap} {expires_at}` (`snapshot.update`; null clears expiry), `POST .../snapshots/{snap}/rename {name}` (`snapshot.rename`),
  `POST .../snapshots/{snap}/restore` (`snapshot.restore`; Incus restarts a running instance), `DELETE .../snapshots/{snap}` (`snapshot.delete`),
  `POST .../snapshots:delete {names}` (bulk `snapshot.delete`, deletes snapshots sequentially),
  `DELETE .../{name}` (`instance.delete`; snapshots go too, also revokes/deletes the instance's `rdp_tokens`, a running instance fails with Incus's text).
- A new snapshot name: 1–63 letters, digits, `-`, `_`, `.`. An existing one may be anything without `/` or control characters (other tools use spaces and `:`).
  Neither may be `.` or `..`. Else `400 bad_request`.
- A restore puts back the whole config, so a version of an updated container (see OCI) would lose its marks and get back the MAC the container has now. The job reads the instance
  first and refuses: marked as `previous_of` another, "it is the kept version of `<x>`; restore it as `<x>` first"; as `new_for` another, "it is the unfinished new version of `<x>`";
  marked for its own name, "its last update was cut short; roll back first".
- A restore needs a fresh TOTP (a key: `host_shell` `write`) if the snapshot gives the instance access to the host that it doesn't have now: an old snapshot must not
  bring back what was taken away. The job looks again, without the code, before it writes.

## Events
- Agents push Incus events up their link. The hub turns them into its own events and sends them
  to every app client on `GET /api/v1/events` (WS). Raw Incus events are not forwarded.
- `instance.*` of other projects than `default` only with `?all_projects=true`, as an older app doesn't look at the `project`. `job.updated` comes for all.
- Auth: a person's session (bearer token or session cookie) or a live API key (`Caller`). A cookie request needs an `Origin` equal to `public_origin`
  (rule R10); a cookie request with no `Origin` is refused too, because browsers always send one on a WebSocket: `403 csrf`.
  Not signed in (or key off/expired): `401`. An API key with none of `hosts`, `instances` or `updates` at `read` or above: `403 key_forbidden`. Signed in but not a WebSocket upgrade: `400 bad_request`.
- For an API key, each event is filtered against the key's current grant (`events::visible`): `host.*` needs `hosts: read` and the host; `instance.*` needs `instances: read` and the host; `job.updated` too for `instance.*` (including `instance.migrate`) and `snapshot.*` jobs, `updates: read` for `host.reboot` and `host.shutdown`, and no key gets any other kind (`jobs::area`); no key gets `storage.changed`, `networks.changed`, `projects.changed`, `profiles.changed` or `local_images.changed`; `update.*` needs `updates: read` and the host (`update.rollout` needs `all_hosts`); `resync` always passes.
- Messages (server to app, one JSON text message each, `type` first; the `AppEvent` schema in `openapi.json` describes them):
  | `type` | Other fields | When |
  |---|---|---|
  | `host.status` | `host_id`, `status` (as in `GET /hosts`: `{state: pending|online|offline|error, ...}`) | a host's status changed |
  | `host.removed` | `host_id` | the host was deleted |
  | `host.stats` | `host_id`, `data` (the agent's `stats`: `host.info` data and `cpu_used`) | the agent pushed stats |
  | `instance.updated` | `instance` (an `InstanceSummary`) | an instance is new or changed, including `stale` flipping |
  | `instance.changed` | `host_id`, `project`, `name` | Incus raised a lifecycle event for the instance or one of its snapshots (not the `*-retrieved` reads): read its open page again |
  | `instance.removed` | `host_id`, `project`, `name` | an instance vanished, or its host was deleted |
  | `storage.changed` | `host_id` | Incus raised a `storage-*` lifecycle event (volume, bucket, key or pool; of any project, not `*-retrieved`): read the host's storage again |
  | `networks.changed` | `host_id` | the same for a `network-*` event: read the host's networks again |
  | `projects.changed` | `host_id` | the same for a `project-*` event: read the host's projects again |
  | `profiles.changed` | `host_id` | the same for a `profile-*` event: read the host's profiles again |
  | `local_images.changed` | `host_id` | the same for an `image-*` event (images and their aliases): read the host's local images again |
  | `job.updated` | `job` (as `GET /jobs/{id}`) | a job started (`running`), got on (`progress`, at most once a second) or ended (`success`, `failure`) |
  | `update.status`, `update.run`, `update.log`, `update.rollout` | see [spec-updates](spec-updates.md) | host NixOS update checks, runs, live build logs, and rollouts |
  | `resync` | none | this client was too slow and missed events, or its API key's permissions changed: read the lists again |
- `host.removed` and the `instance.removed` of that host's instances may arrive in either order (they come from two channels).
- Nothing is replayed. The app connects first, then fetches `/hosts` and `/instances`, then applies events on top.
- Slow client: each connection reads from broadcast channels (capacity 1024). If it lags, the hub sends one `{"type":"resync"}`
  and carries on with the newest events; the app refetches its lists.
- Messages from the app are ignored; at most 4 KiB each, a bigger one closes the socket. The hub pings every 20 s, and closes
  a socket that does not take a message within 40 s (a client that stopped reading).
- One guard for every app socket (`auth/guard.rs`; also `/api/v1/diag/echo`): the `Origin` and upgrade checks above (then a bad query is
  `400 bad_request`), then it ends the socket as soon as the session or API key access is gone. A logout ends that session's sockets at once;
  a key change (`key_changes`) re-reads the key at once — an events socket sends `resync` and continues with the new grant while the key stays live,
  and ends if the key is turned off, expired or deleted. A deleted row or an expiry (idle, absolute, key expiry, or `host_shell` hour, hub clock) is
  noticed by a check every 5 s; a failed database check ends the socket too. The check writes nothing: an open socket
  does not count as use, so it does not put off idle expiry.
- When access ends, the socket's work is dropped wherever it is, also in the middle of a send to a client that stopped reading. The hub
  then sends Close `1008` `session ended` (for a person) or `1008` `access ended` (for an API key), giving the client 5 s to take it.
- Inside the hub: `Registry::subscribe()` gives a broadcast (capacity 1024; a lagging receiver misses events) of
  `HostStatus` (on change only), `HostRemoved`, `IncusEvent` (raw agent `event`) and `HostStats` (raw agent `stats`).
  `AppState::changes` is a second broadcast (capacity 1024) of `AppEvent`s the hub makes itself: `Jobs` sends `job.updated` on every
  status change and the instance cache sends `instance.updated` / `instance.removed` for every change to what `GET /instances` shows.
  The event stream merges both.

## Jobs (Incus async operations)
- Every write endpoint returns `202 {job_id}` straight away.
- The backend follows the Incus operation (`incus.request GET /1.0/operations/{id}/wait?timeout=30`, repeated; a `timeout` from the agent
  just means poll again; about an hour of polls at most) and sends `job.updated`
  (`running`, `success`, `failure` + message). `GET /api/v1/jobs/{id}` is there for polling:
  `{id, kind, host_id, action?, target?, state: running|success|failure, message?, started_at, finished_at?, by_key?, progress?}`; unknown or expired is `404 not_found`.
- A failed or cancelled operation, an Incus error reply, a lost link or a panic is a `failure` whose `message` is Incus's text (or the error's).
- `progress` is `{done, total?}` in bytes, only while the job runs and only for `iso.download`. It isn't in the history.
- A job on an instance has its `target` and, outside of `default`, its `project`; tasks have them too.
- Jobs live in memory; a finished job is kept for 1 h on the hub clock (running ones until they end).
- **History** (`tasks.rs`, migration 6): the jobs people start are also in the table `jobs`, the newest 10,000. It keeps the host's name and has no foreign key, so a removed host's jobs stay.
  - `GET /tasks` is that table and the update and rollback runs ([spec-updates](spec-updates.md)) as one list, newest first, in pages. The runs of a removed host are gone with it.
  - A job neither waits for the database nor fails because of it: a write that fails is one `WARN` line. What the hub still knows of a job counts more than a row without an end.
  - A row without an end that the hub knows nothing of is `interrupted`: it was cut off by a restart, and how it ended is unknown. This is found when read; nothing is written for it.
  - What an API key starts is left out: it is in the key's activity ([spec-api-keys](spec-api-keys.md)). Its jobs, runs and rollouts say `by_key: true` in `job.updated`, `update.run` and `update.rollout`, so the app can leave them out too.
- A job that fails is logged as one `WARN` line: kind, host id and its message, with line breaks escaped.
- `POST /api/v1/hosts/{host}/instances/{name}/actions {action: start|stop|restart|freeze|unfreeze, force}` (signed in, normal CSRF rules) → `202 {job_id}`.
  It sends `PUT /1.0/instances/{name}/state {action, force, timeout: 60}`; `force` only applies to stop and restart.
  Unknown host `404 not_found`, host not `online` `409 host_offline` at once, bad name (letters, digits, `-`, up to 63) or body `400 bad_request`.
- A start or restart reads the instance first. If it is marked as a version of another one that exists and has the same `user.incusui.image`, it is refused, as both would write to the same volumes:
  "it is the kept version of `<x>`; restore it as `<x>` instead" or "it is the unfinished new version of `<x>`". A stop is never refused for that.
- Env values, cloud-init text, `systemd.credential*` and `smbios11.*`, those of the profiles too, are replaced with `***` in the errors of an action and a snapshot restore, as for a create (see OCI). So a stop reads the instance first too.
- Every write on an instance (action, snapshot create, restore and delete, delete, create) answers `409 conflict` "an update or rollback of it is running" while a swap has its name (see OCI), "it is being renamed; try again when that is done" while a rename has it ([Rename](#rename)), "it is being copied; try again when that is done" on the name of a copy that is being made ([Copy](#copy)), and "it is being published as an image; ..." while a publish has it ([Local images](#local-images)).

## Projects
- Read live from Incus, people only ([spec-projects](spec-projects.md)). Code: `projects/`. Writes are jobs: `project.create|update|delete`, `target` the project, and `instance.move`, `action` the project it goes to.
- `GET /api/v1/hosts/{host}/projects` → `[{name, description, separate, instances, others, memory, cpus, disk}]`, `default` first. `others` counts what else keeps it from being deleted.
  - `memory`, `cpus`, `disk`: `{limit, given}` from Incus's `/1.0/projects/{name}/state`, in bytes and CPUs. `given` adds up the limits of its instances, not what they use. The fields there are `Limit` and `Usage` in the 7.0.2 release and in lower case in later builds that call themselves 7.0.2 too, so either is read.
- `POST` of it: `{name, description?, separate}`. Shared: `features.images|profiles|storage.volumes|storage.buckets` are `"false"`. Separate: `"true"`, then the `default` profile is copied in; if that fails the project is deleted again.
- `PATCH .../{project} {description}`. `DELETE`: `400` for `default`, `409` naming what is in it; images that Incus only cached are deleted first.
- Limits (`projects/limits.rs`). `GET .../projects/{project}/limits` → `{memory_mib, cpus, disk_gib, kept_cpus, other_disk_mib, instances: [{name, vm, memory_mib, cpus, disk_gib}]}`, own or from a profile. Kept and unfinished versions aren't in the list.
  - `PUT` the same path: the caps (null takes one away) and the `instances` to change (0 takes memory or CPUs away). `PATCH .../instances/{name}/limits?project= {memory_mib, cpus}` for one.
  - All of it is checked before the `202`: each instance needs a limit for what is capped, the sum must fit, a VM's disk can't get smaller. `400` with names and numbers.
  - Jobs `project.limits` and `instance.limits`: park the kept versions, limits that go down or are new, the caps, limits that go up or away. No undo: a failure says what was changed before it.
  - The caps are a `PUT` of the whole project with `If-Match`, as Incus doesn't merge its config. It is read and checked again in the job, one at a time on a host (`Locks::host_wide`).
  - `409` for a memory or CPU cap while a kept or unfinished version runs.
  - A job of a project holds the write locks of all its instances with their `-old` and `-new`, so it is `409` while one is updated.
- `POST /hosts/{host}/instances/{name}/move?project= {to}`: `409` if it runs, is or has an unfinished version, or the target has a `<name>` or `<name>-old`. The locks of a rollback, in both projects.
  - The request takes the host's turn after the claims, waiting up to 10 s (`409`), and the job keeps it until it ends.
  - Under it, the instance and its kept version are expanded with the profiles that their names stand for in the target, and
    the networks of their cards are read there. Fresh TOTP (`403 reauth_required`) if either then reaches into the host in a way it
    doesn't now (`host_openings`, or a card on a `physical` or `sriov` network). A profile or network that the target lacks is `404`.
  - The kept version goes first, then the instance; if that fails, the first goes back. A lost link is waited out, then where the instance is says what is left to do. A move cut short in between can be asked for again.

## Rename
- `POST /hosts/{host}/instances/{name}/rename?project= {to}` (`renameInstance`, people only) → `202`, job `instance.rename`, `target` the old name. Code: `transfers/rename.rs`.
- `to` is a new name as for a create, and not `name`: `400`. `409 conflict` before anything moves if it runs, is a kept or unfinished version
  (`previous_of`, `new_for`), its update or rollback was cut short, or `to` or `<to>-old` is taken. Its own name doesn't count (`db-old` → `db`).
- Its kept version has to be stopped, and is renamed with it: `<name>-old` → `<to>-old`, then `previous_of = <to>` on it, then the instance.
  So its rollback works under the new name. It is `<name>-old` with `previous_of = <name>` and `successor` the instance's uuid (without that mark: the same image).
  Else it is whichever instance of the project has a name ending in `-old`, that `successor` and a `previous_of`, where a rename that was cut short left it;
  two of those are `409`. A copy of it, or one renamed to keep it, under a name without `-old` stays where it is.
- Where `<to>-old` is `name` itself (`db-old` → `db`), the instance goes first, then its kept version and the mark.
- Locks: `name`, `to`, the `-old` and `-new` of both, and a kept version found under another name, from before it is read until the job ends. Refused while another
  write, an update, a rollback or a publish has one of them. Whoever asks for one meanwhile is told "it is being renamed; try again when that is done".
- The job first waits, as a rollback does, up to 2 min for operations still running on these names (a dead hub may have left one), and up to 15 s while
  `volatile.last_state.power` of an instance it renames reads `RUNNING` ([decision-oci-update-swap](../decisions/decision-oci-update-swap.md)); then it reads and checks
  all of it again. It waits so again before it puts anything back.
- A lost link is waited out: each operation is followed for up to about an hour (`incus::follow`, as for a publish). If the answer to a write is lost, or Incus no longer
  knows the operation, the job waits for the host.
- After a step that didn't succeed, the host is read first: Incus can fail a rename after its database has the new name. A step that is done counts as done, and the job
  goes on; if Incus reported an error for it, the job ends as "renamed to `<to>`, but Incus reported: …".
- Only when Incus says that a step failed, and the host shows that it isn't done, does the job put the earlier ones back: the mark, the kept version's name, the
  instance's. Else nothing is moved back, and the message says what may have happened and what finishes it: the same rename again, or, where the instance has its new
  name already (only `db-old` → `db`), renaming it to another name and back.

## Move to pool
- `POST /hosts/{host}/instances/{name}/pool?project= {pool}` (`moveInstancePool`, people only) → `202`, job `instance.pool`, `action` the pool. Code: `transfers/pool.rs`.
- `404` for a pool the host lacks, `400` if it and its kept version are on it already. `409` if either runs, or `name` is a version or its update was cut short.
  The locks of a rollback, and of a kept version found under another name (as [Rename](#rename) finds it). Waits as a rename does.
- The kept version goes first, then the instance, each with `POST /1.0/instances/{x} {name: x, migration: true, pool}`; one already on the pool is skipped, so asking
  again finishes a move cut short. If the second fails, the first goes back. A lost link and a failure are checked and undone as for a rename.
- Incus 7.0.2 copies to `move-of-<number from the uuid>` with the snapshots, deletes the source and renames the copy. Config, MACs and uuid stay; the instance gets a
  root disk of its own (also where a profile gave it, and going back keeps it); cloud-init runs again. A project with limits needs room for both for a moment.
  - Source deleted, copy not renamed: the job renames it, or a later move to the same pool does (with a kept version), or a rename (without).
  - Source and copy both there: the job fails naming the copy, which is not deleted: it may be the only whole one.

## Copy
- `POST /hosts/{host}/instances/{name}/copy?project= {to, project?, pool?, snapshots, snapshot?, keep?}` (`copyInstance`, people only) → `202`, job `instance.copy`, `target` the
  source, `project` the source's. Code: `transfers/copy.rs`. The source may run, and may be a kept or unfinished version. When `snapshot` is given, Incus copies from that single snapshot (`source: "<name>/<snapshot>"`) instead of the live instance.
- `to` is a new name as for a create, `project` the copy's (the source's if not given), `pool` that of its root disk. `409 conflict` if `to` is taken there.
- Left out unless `keep` names them, of its own devices: disks with a `source` (a volume or a host path; not those Incus makes: `agent:config`,
  `cloud-init:config`, `tmpfs:`, `tmpfs-overlay:`), proxies, and what hands over hardware of the host (`unix-block`, `unix-char`, `unix-hotplug`, `usb`, `gpu`,
  `pci`, `infiniband`, a NIC with `nictype: physical` or on a `network` of type `physical`, in the source's project or the copy's). A name in `keep` that is none of these is `400`. What a profile gives comes along.
- `400` before the job, too:
  - with `snapshots`, a snapshot has one of these that `keep` doesn't name: Incus can't change a snapshot's devices, so restoring it would bring the device back.
    The message names them. A snapshot is looked at by device name only.
  - a kept disk with a `pool`, into a project that sees other custom volumes (`features.storage.volumes`): the same name is another volume there.
  - the instance has a `dependent` disk: its volume is copied with it, and Incus 7.0.2 refuses or fails a copy that has a `none` in its place or leaves it as it is.
- A fresh TOTP is needed if the copy reaches the host at all (as for a create, and a NIC on a `physical` or `sriov` network): what it keeps of its own, with the
  profiles that the source's names stand for in the copy's project. A profile that is missing there is `404`.
- The create is `source: {type: "copy", source, project, instance_only}` with `boot.autostart: "false"` and the source's description; with `pool`, the root disk too.
  Incus adds every key and device of the source that the request lacks, and the request's device of a name wins (7.0.2, `createFromCopy`). So it has
  `{"type": "none"}` for each left-out device, and each own NIC without `hwaddr`, `host_name`, `ipv4.address`, `ipv6.address` (`none` stays), `ipv4.routes`,
  `ipv6.routes`, their `.external` forms, and `ipv4.address.external` and `ipv6.address.external`. With a CIDR `ipvN.address` its `ipvN.gateway` goes too,
  unless it is `none`. The copy has none of that from the start, whatever becomes of the job.
- The job then writes the copy once: no `user.incusui.*` key, no `none` of its making, the source's own `boot.autostart` (a version's is in its mark), and for a
  parked source its own limits. A `none` stays where the profiles of the copy's project have a device of that name, which would show without it.
  Incus itself copies no `volatile.*` but the image's, so the copy gets new MACs and no last power state. It is never started.
  Its snapshots are the source's as they were, addresses and marks too.
- A copy has no `user.incusui.image`, so one of an app container can't be updated.
- Locks: `to`, `<to>-old` and `<to>-new` from before the reads until the job ends ("it is being copied; try again when that is done"), so nothing starts, attaches to
  or deletes a copy that isn't cleaned up; a source that is one of these names isn't locked. The source has a write lock, so it can't be renamed meanwhile, and an
  update doesn't swap it.
- The create is followed through a lost link (`incus::follow`). If it fails, or its end can't be learned (the answer to the create is lost, Incus restarted),
  nothing is deleted or changed, and the message says that an instance of the name may be there, and isn't cleaned up.
- If the write of the clean up fails, the copy that the job made (by its `volatile.uuid`) is deleted, its delete protection taken off first. A lost answer is
  checked: a copy that is clean stays. If the delete fails too, the message says to delete it.
- A hub that stops during the job leaves the copy as far as it got; it doesn't start by itself.

## Export and import
Code: `transfers/backup.rs`. Both need a fresh TOTP code, checked before anything else, and refuse API keys.
- `GET /api/v1/hosts/{host}/instances/{name}/export?project=&snapshots=` streams `<name>-<yyyymmdd>.tar.gz` without a `Content-Length`.
  What fails before the first byte is a JSON error, what fails later cuts the reply. HTTP/1.0 is `505`. It holds the instance's write lock as long as it runs.
- `PUT /api/v1/hosts/{host}/instance-imports/{name}?project=&pool=`, the file as the body → `202 {job_id}` (`instance.import`). Refused before anything is sent:
  a bad or taken name, no `Content-Length` (`411`), a pool with less free space than the file. The names are locked ("it is being imported; ...") until the job ends.
- Once Incus has made it, the job sets `boot.autostart` to `false` and takes off the `user.incusui.*` keys and each `volatile.<nic>.hwaddr` that another instance of the host has.
  Snapshots keep their marks, MACs and `boot.autostart` (restoring one brings them back), and fixed `ipv4.address` / `ipv6.address` values on cards stay.
  It never starts or deletes the instance. Where Incus's end or the clean-up fails, the message says that it may be there and wasn't cleaned up; so also after a restart of the hub.
- An Incus error that may quote the file's settings is replaced with a fixed text.

## Migrate
Code: `transfers/migrate.rs`. Needs a fresh TOTP code and refuses API keys.
- `POST /api/v1/hosts/{host}/instances/{name}/migrate?project= {target_host, to?, project?, pool, snapshots?, delete_source?}` (`migrateInstance`) → `202 {job_id}`, job `instance.migrate`, `target` the source instance, `project` the source's.
- Streams the source agent's `backup.export` directly into the destination agent's `backup.import` (with `size` omitted so it streams chunked) through the hub without writing the archive to disk. Both agents hold a stream; destination back-pressure caps unwritten bytes at 512 KiB.
- Refused before the job: same host, offline/unknown source or target host, taken destination name, missing target project or pool, or a kept/unfinished OCI update version. With `delete_source: true` (move), also requires the source instance to be `Stopped` and without sibling `-old`/`-new` OCI update versions.
- Locks: destination `<to>`, `<to>-old`, `<to>-new` exclusively; source holds a shared write lock for copy or an exclusive claim for `delete_source: true`.
- Destination clean-up matches import (`boot.autostart: "false"`, clears `user.incusui.*`, drops clashing MACs; never started). When `delete_source: true`, the source instance is deleted (and its `rdp_tokens` revoked) only after destination creation and clean-up succeed. Attached custom volumes are not included.

## Storage and networks
- Read live from Incus, people only ([spec-storage-networks](spec-storage-networks.md)). Code: `storage/`, `networks/`.
- `GET /api/v1/hosts/{host}/storage` → `{pools, volumes, buckets, s3}`.
  - `pools`: `{name, driver, used, total, buckets}`. `used` and `total` are null when Incus can't say. `buckets` is false when Incus answers that the driver has none.
  - `volumes`: custom volumes and ISOs, no snapshots: `{pool, name, kind: filesystem|block|iso, size, instances, profiles}`.
  - `buckets`: `{pool, name, size, keys, url}`. `keys` is a count; the hub lists the keys without `recursion`, so no secret reaches it.
  - `s3`: `{mode, address, network, certificate, server_name}` from `core.storage_buckets_address`. `mode` is `off` (none), `everywhere` (no host part, `0.0.0.0`, `[::]`),
    `bridge` (the address of a managed bridge) or `broken` (anything else). No port means `9000`, Incus's own default.
  - A bucket's `url` uses the bridge's address, or `server_name` when everywhere; null when off or broken.
- `GET /api/v1/hosts/{host}/networks?project=` → `[{name, kind, managed, description, ipv4, ipv6, other, instances, profiles}]`, without `loopback`:
  what an instance of that project can use, `default` if it isn't given.
  - `ipv4` and `ipv6`: `{address, nat, dhcp, ranges}`; `address` is null for `none` or unset. Unset `nat` is false and unset `dhcp` true. `other` is every other config key.
- Network writes are jobs (`network.create|update|delete`), `target` the network. They take no instance's lock.
  - `POST /hosts/{host}/networks {name, description?, ipv4, ipv6}` makes a `bridge`. A new name is 2 to 15 of letters, digits, `.`, `_`, `-`, starting with a letter.
  - `ipv4`, `ipv6`: `{address, nat, dhcp, ranges?}`. `address` is `auto`, `none` or `<address>/<prefix>` of that family; an IPv4 one can't be the subnet's own or its broadcast address, nor above `/30`, an IPv6 one not `::`. `ranges` (`FIRST-LAST,...`) only with an own address, inside its subnet (`400`).
    What the host already has isn't checked again, so an address or a range set by hand doesn't block other edits; a range is, once its address changes.
  - `PATCH /hosts/{host}/networks/{name} {description?, ipv4?, ipv6?}`, only for a managed bridge (else `409`). Only keys that differ from the host's are sent, with an unset one counted as Incus does; a family left out is left alone.
  - `auto` is always sent: Incus picks a new subnet. To keep the address, send the address.
  - `ranges` left out removes the range (`""`). IPv6 ranges that are written set `ipv6.dhcp.stateful: "true"`; nothing turns it off again.
  - With `none` only the address is sent and the ranges removed; `nat` and `dhcp` are ignored.
  - With no difference the job succeeds and Incus gets no request. The description is sent with every `PATCH`, as Incus would clear it.
  - `DELETE` of the same path, only for a managed network: `409 conflict` naming whatever uses it (instances, profiles, anything else), checked before the `202` and again right before the delete.
  - Where S3 listens follows a change here, see below. Only one job of a host at a time creates, changes or deletes networks, sets S3 or makes a bucket (`Locks::host_wide`).
- `volumes` and `buckets` are those of `default`, with `?all_projects=true` those of every Incus project, with their `project`; `users` of a volume are `[{project, name}]` (`instances` has only the names, for older apps).
  The endpoints of one volume or bucket take `?project=`, and its job has the `project`. New ones are made in `default`.
- Buckets. Writes are jobs (`bucket.create|resize|delete`), `target` the bucket.
  - `POST /hosts/{host}/buckets {pool, name, size_mib?}`. A name is 3 to 63 of `a-z`, digits, `.`, `-`, starting with a letter or digit.
    `409 conflict` when any pool of the host has a bucket of that name, in any project, as S3 clients find it by its name alone; checked before the `202` and again in the job. Incus makes a first key, `admin`.
  - `PATCH /hosts/{host}/pools/{pool}/buckets/{name} {size_mib}` (0 is no limit); `DELETE` of the same path, with all in it.
- Keys of a bucket, under its path, answer at once:
  - `GET .../keys` → `[{name, role: read-only|admin, access_key}]`. `POST .../keys {name, role}` → `201 {name, role, access_key, secret_key}` and `GET .../keys/{key}/secret` → `{secret_key}`, both with a fresh TOTP and `no-store`. `DELETE .../keys/{key}` → `204`.
  - The hub makes the secret, so that it can take it out of an error of Incus that quotes the request. Both keys are hex: Incus refuses one that doesn't start with a letter or a digit. An error to a read of keys is passed on without Incus's text.
- `PUT /hosts/{host}/s3 {mode: off|bridge|everywhere, network?}` → job `s3.set`, without a `target`. Port `8555`.
  - `bridge`: the IPv4 of a managed bridge, read in the job. `400` when `network` isn't one, or is left out and there isn't exactly one. `everywhere` (`:8555`) needs a fresh TOTP. No other address can be given.
  - Incus doesn't start when it can't open the address. So `networks::apply`, when a change takes away the bridge's address that S3 has (IPv4 or IPv6), turns S3 off, does the change, reads the bridge and turns S3 on at the new address, on the same port. Without a new address it stays off, also with an IPv6 without a host part, as Incus makes that part itself (then the job fails and says so).
  - If turning off fails, nothing else is done. If the reply to that is lost, the job says that S3 "may be off". After a later failure S3 is off and the job says so. If the reply to the new address is lost, the job says "may be off": then it is off, right or at `127.0.0.1` (next bullets).
  - An address is always changed over off, then `127.0.0.1:0` (any free port), then the new one. Incus that can't open a new address goes back to the one before, which may be gone; from off it listens on every address at port `9000`, though its setting says off (seen with Incus 7.0.2, 2026-12-25). From `127.0.0.1` it goes back there, and the hub turns it off.
  - So S3 can be open while its setting is empty, after `incus config set` with an address that can't be opened. The hub can't see that. An empty setting set to empty is no change to Incus and closes nothing, so `off` reads the setting first: if it is empty, it sets `127.0.0.1:0`, then empty; else only empty.
  - If `127.0.0.1:0` itself is refused, or its reply is lost, the job says that S3 "may be open on every address: turn it on and off again under Storage".
  - If the hub or the link goes away in between, S3 can stay at `127.0.0.1:0`: nobody else reaches it, and `mode` is `broken` until it is turned off.
- A name that Incus gave is percent-encoded into a path (`incus::segment`).
- A `404` of Incus to a storage read says what is missing ("no such volume", "no such pool", "no such bucket", "no such network").
- Volume writes are jobs (`volume.create|rename|resize|delete|attach|detach`). The job's `target` is the volume; for attach and detach the instance.
  - `POST /hosts/{host}/volumes {pool, name, kind: filesystem|block, size_mib?}`. A block volume needs a size. A new name is 1 to 63 of letters, digits, `.`, `_`, `-`, with a letter or digit at both ends.
  - `PATCH /hosts/{host}/pools/{pool}/volumes/{name} {name?, size_mib?}`, one of them. `size_mib: 0` is no limit. A block volume only grows, an ISO keeps its size (both `400`).
    Incus refuses to rename a volume that a running instance uses: the job fails with its text. The description is sent along, as Incus would clear it.
  - `DELETE` of the same path: `409 conflict` naming the instances and profiles that use it, checked before the `202` and again right before the delete.
  - `POST /hosts/{host}/instances/{name}/volumes {pool, volume, path?}` adds the disk device `vol-<n>`, the lowest free one.
    `path` is needed for a filesystem and refused for the others, with the rules of the create form. An ISO goes to a VM whose expanded `image.os` starts with `windows` (any case) with `io.bus: usb`. A block volume and an ISO need a VM; a block volume nothing else may use (`400`).
    The attaches of a host run one after the other, so two can't take the same name.
  - `DELETE /hosts/{host}/instances/{name}/volumes/{device}` reads the instance and `PUT`s it without the device, with `If-Match`; a change in between fails the job ("it was changed meanwhile; try again").
    `400` for a device that is no custom volume, or comes from a profile (named). An agent without `etag` is `409 agent_too_old`.
  - Attach and detach take the instance's write lock like other writes on it; the others take none, even if a volume has an instance's name.
- ISOs, for hosts that can run VMs. Both check first that the name is free (`409 conflict`) and that the pool has room (`400`); the names are as for a volume, and the job's `target` is the name.
  - `POST /hosts/{host}/isos {pool, name, url, sha256?}` → `202`, job `iso.download`: the agent fetches the link ([spec-agent](spec-agent.md#isos)). It goes on after signing out, and fails when the host's link is lost.
    The size is known only then, so too little room in the pool fails the job right after the download has begun. The URL is in no job, log or error.
  - `PUT /hosts/{host}/pools/{pool}/isos/{name}` with the file as the body and a `Content-Length` (else `411`) → `202` once Incus has all of it, job `iso.import` for the move into the pool. It ends with the session, like an upload of [spec-files](spec-files.md), and shares its code.
  - An upload whose client goes away after the agent has the last byte can still become a whole ISO, without a job.
  - An agent that doesn't know the streams is `409 agent_too_old`, "update HaruIncus on this host first".

## REST API (`/api/v1`, JSON)
| Method | Path | Does |
|---|---|---|
| POST | `/auth/login`, `/auth/logout` | sign in / out |
| GET | `/auth/me` | current user |
| GET, POST | `/hosts` | list hosts with status and the latest stats (`host_info`, null until the agent has pushed since it connected) / add a host `{name}` → enrollment token + install command |
| GET, DELETE | `/hosts/{host}` | host detail with cached `host.info` / forget host (fresh TOTP; drops its pinned agent cert) |
| POST | `/auth/reauth` | fresh TOTP for 10 min |
| GET | `/hosts/{host}/options` | what the create form can pick from: pools, custom volumes, VM support, profiles, networks |
| GET | `/hosts/{host}/images` | Linux images for the host's architecture, from images.linuxcontainers.org ([spec-create-linux](spec-create-linux.md)) |
| GET | `/hosts/{host}/storage` | pools, volumes, ISOs, buckets and S3 ([Storage and networks](#storage-and-networks)). Not for API keys |
| GET, POST | `/hosts/{host}/projects` | the host's Incus projects / create one ([Projects](#projects)). Not for API keys |
| PATCH, DELETE | `/hosts/{host}/projects/{project}` | change / delete one. Not for API keys |
| GET | `/hosts/{host}/profiles`, `.../{profile}` | the host's profiles / one, with what uses it ([Profiles](#profiles)). Not for API keys |
| POST, DELETE | `/hosts/{host}/profiles`, `.../{profile}`, `.../{profile}/copy`, `.../{profile}/rename` | create, delete, copy, rename a profile ([Profiles](#profiles)). Not for API keys |
| PATCH, PUT, DELETE, GET | `.../profiles/{profile}/settings`, `.../devices/{device}`, `.../yaml` | change a profile ([Profiles](#profiles)). Not for API keys |
| GET | `/hosts/{host}/local-images` | the images the host keeps ([Local images](#local-images)). Not for API keys |
| PATCH, DELETE | `/hosts/{host}/local-images/{fingerprint}` | change its names and description / delete it. Not for API keys |
| GET | `/hosts/{host}/local-images/{fingerprint}/files`, `.../files/{part}` | the image's files / download one; needs a fresh TOTP ([Local images](#local-images)). Not for API keys |
| PUT | `/hosts/{host}/local-image-uploads/{alias}` | upload an image; needs a fresh TOTP ([Local images](#local-images)). Not for API keys |
| POST | `/hosts/{host}/instances/{name}/publish` | publish it or a snapshot as an image ([Local images](#local-images)). Not for API keys |
| GET, PUT | `/hosts/{host}/projects/{project}/limits` | the limits of a project and its instances. Not for API keys |
| PATCH | `/hosts/{host}/instances/{name}/limits` | memory and CPUs of one. Not for API keys |
| POST | `/hosts/{host}/instances/{name}/move` | move an instance to another project. Not for API keys |
| POST | `/hosts/{host}/instances/{name}/rename` | rename a stopped instance and its kept version ([Rename](#rename)). Not for API keys |
| POST | `/hosts/{host}/instances/{name}/copy` | copy it on its host ([Copy](#copy)). Not for API keys |
| POST | `/hosts/{host}/instances/{name}/pool` | move it to another storage pool ([Move to pool](#move-to-pool)). Not for API keys |
| POST | `/hosts/{host}/instances/{name}/migrate` | copy or move it to another host (fresh TOTP, [Migrate](#migrate)). Not for API keys |
| GET | `/hosts/{host}/instances/{name}/export` | stream `<name>-<yyyymmdd>.tar.gz` (fresh TOTP, [Export and import](#export-and-import)). Not for API keys |
| PUT | `/hosts/{host}/instance-imports/{name}` | import an exported instance (fresh TOTP, [Export and import](#export-and-import)). Not for API keys |
| GET, POST | `/hosts/{host}/networks` | the host's networks / create a bridge. Not for API keys |
| PATCH, DELETE | `/hosts/{host}/networks/{name}` | change a bridge / delete a network ([Storage and networks](#storage-and-networks)). Not for API keys |
| POST | `/hosts/{host}/volumes` | create a volume. Volume writes: [Storage and networks](#storage-and-networks), not for API keys |
| PATCH, DELETE | `/hosts/{host}/pools/{pool}/volumes/{name}` | rename or resize / delete |
| POST | `/hosts/{host}/buckets` | create a bucket. Buckets, keys and S3: [Storage and networks](#storage-and-networks), not for API keys |
| PATCH, DELETE | `/hosts/{host}/pools/{pool}/buckets/{name}` | resize / delete |
| GET, POST | `/hosts/{host}/pools/{pool}/buckets/{name}/keys` | its keys / create one (fresh TOTP) |
| DELETE, GET | `/hosts/{host}/pools/{pool}/buckets/{name}/keys/{key}[/secret]` | delete a key / its secret (fresh TOTP) |
| PUT | `/hosts/{host}/s3` | who can reach S3: nobody, a bridge or everyone (fresh TOTP) |
| POST | `/hosts/{host}/isos` | have the host download an ISO, not for API keys |
| PUT | `/hosts/{host}/pools/{pool}/isos/{name}` | upload an ISO (the body is the file), not for API keys |
| POST | `/hosts/{host}/instances/{name}/volumes` | attach a volume |
| DELETE | `/hosts/{host}/instances/{name}/volumes/{device}` | detach it |
| GET | `/packages?os=&release=&arch=&name=` | whether a distro has these packages: `found`, `missing` or `unknown` ([spec-create-linux](spec-create-linux.md)) |
| GET | `/instances?host=` | instances across all hosts (or one host) |
| POST | `/hosts/{host}/instances` | create: `{kind: oci, ...}` (see OCI), `{kind: image, ...}`, a container or VM, or `{kind: iso, ...}`, a VM from an ISO, people only ([spec-create-linux](spec-create-linux.md)) |
| GET, DELETE | `/hosts/{host}/instances/{name}` | detail with state / delete (UI asks to force-stop a running one first) |
| POST | `/hosts/{host}/instances/{name}/actions` | `{action: start|stop|restart|freeze|unfreeze, force}` |
| GET, POST | `.../{name}/snapshots` | list / create `{name?, expires_at?}` |
| PATCH, POST, DELETE | `.../{name}/snapshots/{snap}[/rename\|/restore]` | update expiry / rename / restore / delete |
| POST | `.../{name}/snapshots:delete` | bulk delete snapshots `{names}` |
| GET | `.../{name}/log` | console log (OCI app output) |
| GET | `.../{name}/editable` | its own settings and devices, and what its profiles give ([Instance editing](#instance-editing)). Not for API keys |
| PATCH | `.../{name}/settings` | description, profiles and settings. Not for API keys |
| PUT, DELETE | `.../{name}/devices/{device}` | set / remove a device. Not for API keys |
| GET, PUT | `.../{name}/yaml` | read / write the same as YAML. Not for API keys |
| POST | `.../{name}/rdp/connect` | issue a short-lived RD Gateway `.rdp` file, for as long as the session is signed in ([spec-rdp-gateway](spec-rdp-gateway.md)). Not for API keys |
| GET, POST | `.../{name}/rdp/tokens` | list saved RD Gateway tokens / create a long-lived saved `.rdp` token (fresh TOTP). Not for API keys |
| DELETE | `.../{name}/rdp/tokens/{id}` | revoke a saved RD Gateway token and close its active tunnels. Not for API keys |
| GET | `.../{name}/oci/update-check` | `{image, running_digest, latest_digest, update_available}` |
| POST | `.../{name}/oci/update`, `.../{name}/oci/rollback` | swap to the newest image / back to the kept version (see OCI) |
| POST | `.../{name}/rebuild` | swap to a fresh system from an image (see OCI). Not for API keys |
| GET | `/registries` | configured OCI registries |
| GET | `/updates`, `/updates/runs/{id}` | update status per host and the rollout / one run with its log ([spec-updates](spec-updates.md)) |
| POST | `/updates/check`, `/updates/rollout` | check now / update all (fresh TOTP) |
| POST | `/hosts/{host}/update/preview` | what an update would build and download |
| POST | `/hosts/{host}/update`, `/rollback`, `/reboot`, `/shutdown` | per-host update and power actions (fresh TOTP) |
| GET | `/hosts/{host}/generations` | the host's NixOS generations |
| GET, POST | `/hosts/{host}/cleanup` | what a cleanup would delete and the last one / delete old generations and what nothing uses in the Nix store (fresh TOTP, job `host.cleanup`) |
| GET | `/hosts/{host}/logs?unit=&lines=` | journal of the hub or agent (`hub` or `agent`, [spec-api-keys](spec-api-keys.md)) |
| GET, POST | `/keys` | list / create API keys (people only; [spec-api-keys](spec-api-keys.md)) |
| PATCH, DELETE | `/keys/{id}` | update / delete an API key (people only) |
| POST | `/keys/{id}/secret` | rotate an API key secret (fresh TOTP, people only) |
| GET | `/keys/{id}/activity` | recent API key activity (people only) |
| GET | `/key` | the calling API key's own grants and expiry |
| GET, POST | `/cloud-init/snippets` | list snippets `{id, name, updated_at}` / save `{name, text}` ([spec-create-linux](spec-create-linux.md)) |
| GET, PUT, DELETE | `/cloud-init/snippets/{id}` | one snippet with its text / change `{name, text}` / delete |
| GET | `/metrics/hosts?range=`, `/metrics/instances` | use of the hosts over `live`, `1h`, `24h`, `7d`, `30d` or `90d` / of running instances now ([Metrics](#metrics)) |
| GET, PATCH | `/settings/metrics` | `{keep_days, prometheus, has_token, last_read_at}` / change the first two (turning the export on: fresh TOTP). Not for API keys |
| POST | `/settings/metrics/token` | a new token for `/metrics`, shown once (fresh TOTP). Not for API keys |
| GET | `/jobs/{id}` | job status |
| GET | `/tasks?before=&limit=` | what people started, newest first: `{tasks, next?}`, 50 per page and at most 200; `next` is the `before` of the next page. Not for API keys |
| WS | `/events` | event stream |
| WS | `.../{name}/shell?kind=exec|console|screen&force=&cols=&rows=` | instance terminal, see [Shells](#shells); `screen` is a VM's graphical console, see [spec-screen](spec-screen.md) |
| * | `.../{name}/files...`, `/hosts/{host}/files...` | list, change, up- and download files, see [spec-files](spec-files.md) |
| WS | `/hosts/{host}/shell?cols=&rows=` | host terminal (needs a fresh TOTP), see [Shells](#shells) |
- OpenAPI (`utoipa`, annotations next to the handlers, list in `server/src/openapi.rs`): `incus-ui openapi` prints it. The committed copy is
  `docs/reference/openapi.json` and the Dart client is generated from it. After changing a route or a type run
  `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json` in `backend/`; the test `openapi_file_is_current` fails otherwise.
  Keep schemas generator-friendly: `Job` has a hand-written flat schema (`JobSchema` in `jobs.rs`; a flattened tagged enum came out as
  `allOf` over `oneOf`), and tagged-enum variants carry a `title`, which names the Dart classes (`HostStatusOffline`, `AppEventJobUpdated`).
  The hub does not serve it.
- Errors: `{error: {code, message}}`, `code` from a fixed list (`host_offline`, `not_found`, `conflict`, `reauth_required`, `not_updatable`, `image_not_found`, `registry_error`, ...).

## Access log
- One `tracing` event per request to the web listener (`bind`): API, static files and unmatched probes. Target `access`, level `info`,
  so on by default; `RUST_LOG=info,access=off` turns it off. A successful `/healthz` is `debug` (`RUST_LOG=info,access=debug`).
- Fields: `ip` (as for rate limits, see Client IP), `method`, `path`, `status`, `latency_ms` (to the response head; a WebSocket is
  its `101`), `user_agent`, and `code` (the API error code, on error responses that have one). A missing value is left out.
- Privacy: nothing else is ever logged. No query string, no body (the login body holds the password and TOTP), no `Cookie`,
  `Authorization`, `Proxy-Authorization` or other header, no token.
- `method`, `path` and `user_agent` are the client's text: quoted, escaped and cut at 256 characters.
- Not logged: the agent listener (`agent_bind`), and requests the HTTP server rejects before routing.
- Read it with `journalctl -u incus-ui | grep ' access: '`. Tests: `tests/access_log.rs`.

## Web app (static files)
- `web_dir` (optional) is the Flutter web build (`flutter build web --no-web-resources-cdn`, so CanvasKit and the fonts come from the hub, not a CDN).
  Without it the hub serves no web app: `/` and every other unmatched path answer a JSON `404 not_found`.
- Routes win over files: `/healthz`, `/metrics`, `/remoteDesktopGateway/` (`RDG_OUT_DATA` for RD Gateway, [spec-rdp-gateway](spec-rdp-gateway.md)), `/diag` (only with `diag = true`) and `/api/...` are matched first. Of what is left, a path that is a file in `web_dir` serves
  that file. A missing path whose last segment has no `.` (an app route such as `/instances/web-1`) serves `index.html` (200, so deep links load the app).
  A missing path whose last segment has a `.` (`/favicon.ico`, `/main.dart.js.map`) is a plain 404, not HTML. An unmatched `/api` or `/api/...` path is always
  the JSON `404 not_found`, never `index.html`. Paths that climb out of `web_dir` (`..`, also percent-encoded) never serve a file outside it
  (`tower-http` `ServeDir`; test `traversal_stays_in_web_dir`).
- Every static response (files, the index fallback, 304s and static 404s; not API or `/diag` responses) carries
  `Content-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'`,
  `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and `Cache-Control: no-cache`.
  `no-cache` means "revalidate": the browser keeps its copy and asks with `If-None-Match`, which costs a 304.
  It is on every file, not just `index.html`: a build in the Nix store has a 1970 mtime, so without it browsers would treat `main.dart.js` as fresh for years.
- `Strict-Transport-Security: max-age=63072000; includeSubDomains` rides on *every* response (API, static, errors — not only static), set by a router-wide layer (`safe_headers` in `app.rs`).
  That layer also gives every response that has none of its own: `nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`, `Content-Security-Policy: default-src 'none'; frame-ancestors 'none'`, `Cache-Control: no-store`,
  `Cross-Origin-Opener-Policy` and `-Resource-Policy: same-origin`, and a `Permissions-Policy` without camera, microphone and the like.
  TLS is terminated at the reverse proxy, but the header reaches the browser over the proxied HTTPS connection, so the browser pins HTTPS and skips the cleartext
  first hop sslstrip needs. No `preload` (that needs a separate submission to the browser preload list). Reducing the first-ever-visit window further is an edge concern
  (HSTS preload, and a canonical HTTP→HTTPS redirect at the proxy that does not echo the request `Host`).
- Each file (and the index fallback) carries a strong `ETag`, `"<SHA-256 hex of the content>"`, hashed once at hub startup for every file under `web_dir`
  (so a changed `web_dir` needs a hub restart; on NixOS a new build is a new store path and restarts the service anyway).
  A matching `If-None-Match` (a listed tag, `W/` ignored, or `*`) turns a `200` into a `304` with the `ETag` and the headers above.
  There is no `Last-Modified`, and `If-Modified-Since` is ignored: Nix-store mtimes are all 1970, so a date (or a size + mtime tag) would miss a
  same-size change such as `flutter_bootstrap.js` or `version.json` after an upgrade (tests `if_none_match_is_304_with_the_headers`, `same_size_change_with_same_mtime_gets_a_new_etag`).
  `'wasm-unsafe-eval'` is for CanvasKit's WebAssembly; `'unsafe-inline'` styles are for Flutter's injected `<style>` elements. The app's own `index.html` has no inline script.
- The hub does not compress responses. The reverse proxy should (`main.dart.js` and CanvasKit are several MB).
- The app calls the API from the same origin (`connect-src 'self'`, which covers the event WebSocket). Android builds are not subject to this CSP.
- Known gap: Flutter's engine would fetch Noto fallback fonts (for glyphs Roboto lacks, such as CJK or emoji) from `fonts.gstatic.com`;
  the CSP blocks that, so such glyphs show as empty boxes.

## Health
- `GET /healthz` needs no sign-in: `200 ok`, or `503` when the database doesn't answer. For a monitor outside ([guide-redeploy](../guides/guide-redeploy.md#watch-it-from-outside)). A hub that hangs doesn't answer at all.

## Diagnostics
- For testing a reverse proxy, not for normal use. Config `diag = true` adds `GET /diag` (an HTML page), `GET /api/v1/diag/headers` (the TCP peer and
  the request headers as the hub sees them, `cookie`, `authorization` and `proxy-authorization` as `<redacted>`) and the WebSocket `GET /api/v1/diag/echo?ping=N`.
  With `diag = false` (the default) none of the three routes exist: `/api/v1/diag/*` answers the JSON `404 not_found` like any unknown `/api` path
  and `/diag` follows the static-file rules (`404`, or the app's `index.html` when `web_dir` is set).
- When on, all three need a signed-in session (`AuthUser`, so `401` without one; the page works in a browser that has the cookie).
  The echo is behind the session guard of Events (`403 csrf`, `400 bad_request` also for a bad query, ends with the session), accepts messages and frames up to 1 MiB and closes the socket on a larger one; pings are 1 to 3600 s apart.
- Tests: `diag_routes_do_not_exist_by_default`, `diag_routes_need_a_session_when_on`, `echo_closes_on_a_message_over_1_mib`.

## Shells
`GET /api/v1/hosts/{host}/instances/{name}/shell` for instances, `GET /api/v1/hosts/{host}/shell` for the host itself. Code: `shells/` (routes, relay) and `agents/streams.rs`.
- App side: WS, one per shell, `?kind=exec|console|screen` (instances only), `force=false`, and `cols=80&rows=24` for the first size, each 1 to 1000. Binary frames are terminal bytes both ways (for `screen` the messages of [spec-screen](spec-screen.md)), at most 64 KiB from the app. Text frames are JSON:
  the app sends `{"type":"resize","cols":N,"rows":N}`; the hub sends `{"type":"opened"}` first, then at the end `{"type":"exit","code":N}` (`null` when there is none)
  or `{"type":"error","code":"...","message":"..."}`, and closes with `1000`. A resize out of range and any other text from the app are ignored; a message over 64 KiB ends the shell with Close `1009`.
  A Close from the app is answered.
- Browsers hide the status and body of a failed upgrade. So only `401`, `403 csrf`, `403 key_forbidden` / `404 not_found` (for an API key without the area or host), and `400` (not an upgrade, bad query) come before it, as for `/events`. All other refusals are an `error` message after it:
  - from the hub: `reauth_required`, `key_forbidden` (API key opening a shell in an instance that gives host access without `host_shell`, or when reading the instance fails), `bad_request` (name), `not_found`, `host_offline`, `agent_too_old` (protocol version 1, or a kind that the agent doesn't know), `busy`.
    Checked in this order: for a host shell a fresh session, then the name, the host, online, for an API key's instance shell `gives_host_access` on the instance's `expanded_config`/`expanded_devices` (a person's shell skips that read), then the session or key once more (for a person's host shell its freshness too), so no shell starts for one that has just lost access; then the agent;
  - at any time: `host_offline` when the link is lost, replaced or removed (at once), `protocol_error` when the agent sends more than its window;
  - from the agent: `not_running`, `not_found`, `console_busy`, `agent_unavailable`, `no_shell`, `busy`, `incus_error`, ...
- Hub side: each app shell opens one agent stream (`incus.exec`, `incus.console`, `incus.screen` or `host.shell`, see [spec-agent](spec-agent.md))
  and relays bytes and resizes. It acknowledges output to the agent once the app's socket has taken it, so a slow client slows down only its own shell
  and the hub holds at most one window (256 KiB) of output per shell; small chunks are merged, so many of them don't cost more. Reading the link never waits for a shell.
- Stream frames to the agent have a queue of their own, so calls to the host don't become `busy`. At most 2 frames of input (32 KiB) per shell are in it: a big paste waits for its turn,
  and other shells' input, acknowledgements and every `stream_close` don't wait for the paste. At most 64 shells per link wait to be opened (`busy`).
  Acknowledgements that wait are added up, one frame per shell. The hub counts output as acknowledged when that frame's turn comes, so an agent that ignores its window is cut off also while the link is slow.
  Nothing goes on waiting for a link that is lost: its shells get `host_offline` at once.
- Input and output of the app's socket run side by side: while a send to the app is stuck, typing and resizes still go through.
- Exec command: `["sh","-c","command -v bash >/dev/null && exec bash -l || exec sh -l"]` with `TERM=xterm-256color`.
  For OCI containers (by the instance cache; an instance not in it yet counts as a normal one) without `-l`: a login shell reads `/etc/profile`, which replaces the `PATH` set by the image.
- A VM without `incus-agent` gives `agent_unavailable`, and the UI offers the console. It comes after the opening, see spec-agent.
- `console_busy`: the console is open elsewhere, or in a VM its screen: Incus allows one of them; `force=true` takes it over.
- A shell ends at once when its session is signed out or its API key loses its area, host, `host_shell` or is turned off/deleted (`1008` `session ended` / `access ended`), and within 5 s when the row is deleted or expires (including a key's 1-hour `host_shell` window), also when the client has stopped reading.
- The hub pings every 20 s, so idle proxies don't cut the socket. A client that is silent, pongs included, or doesn't read keeps its shell for 5 minutes (a phone without a network for a moment); one send may be stuck for as long.
  A closed socket ends it at once. There is no reattach (Harumi, 2026-12-22).
- Host shells need a fresh TOTP for a person (checked at the opening only and before the host is looked up) or `host_shell` on that host for an API key, and close after 1 hour without input from the app (`idle`).
  Freshness is read from the session's row after the upgrade, not taken from the request. A session that isn't fresh gets the same `reauth_required` for every host, known, online or not, and the agent isn't asked.
  Only binary messages count as input: output, resizes and pongs don't.
  Programs that make the terminal answer by itself, such as a repeated cursor position query, count as input.
- For a person, shells in privileged containers, or ones with a host path, ask for no code, although they can reach the host (Harumi, 2026-12-22). For an API key, they need `host_shell` on that host (fail closed with `key_forbidden` if reading the instance fails).
- The hub logs each open and close (kind, host, instance, session or key id, duration, exit or error code; for host shells the client IP too, see Auth), never the content.
  A host shell that is refused after the upgrade is logged as "shell refused" with the same fields, but the host's id as the client gave it instead of its name. One refused before it is in the access log, with IP and code.
  "shell opened" means that the hub has asked the agent. If the agent then refuses, before or after its `stream_opened`, the line "shell closed" follows with the agent's code. A refusal by the hub itself (`agent_too_old`, `busy`, ... too) is never an opening.
  Besides the codes above, `error` can be `client_closed`, `client_silent`, `session_ended`, `access_ended`, `too_large` (a message over 64 KiB) or `internal` (a panic). An instance shell refused before the agent is asked is only in the access log, as `101`.
  `RUST_LOG` can't turn on `tungstenite` at `trace`: it logs whole frames and handshakes.
- The flake's VM test opens these shells with the real `login` and Incus (`nix/tests/shells.py`): host shell, and exec and console of a container. Instances that are VMs aren't in it.

## OCI
- Only containers made by HaruIncus can be updated: they carry `user.incusui.image` (`docker.io/library/redis:7`), `user.incusui.digest` and
  `user.incusui.defaults` (JSON: the `oci.*` values Incus copied from the image, so a later update knows which ones were changed by hand).
- Registries: `docker.io` and `ghcr.io`, anonymous. `docker.io` is asked at `registry-1.docker.io`; a one-part name gets `library/`.
- Digest: `HEAD /v2/<repo>/manifests/<tag>` (index and manifest Accept types) → `Docker-Content-Digest`, with an anonymous token from the
  `WWW-Authenticate` realm. The hub asks, not the host. Images are always created from `repo:tag@digest`, so a tag push in between can't mix versions.
- References: `registry/repo:tag`. Repo: lowercase parts (`a-z0-9`, joined inside by `.`, `_`, `__` or dashes) joined by `/`, at most 255 characters.
  Tag: `[A-Za-z0-9_][A-Za-z0-9._-]{0,127}`.
- Registry calls: 10 s per request, a new connection each, no redirects, token reply at most 64 KiB, TLS roots from the system. The token realm must be on the
  registry's own origin, or `https` on port 443 of a public-looking name: no address, no `localhost`, `.local`, `.lan`, `.internal` and the like, so a registry can't send the hub into the network. The digest must be `sha256:` and 64 lowercase hex digits.
- Registry errors: `404 image_not_found` (`404`, or any `401`/`403` refusal: missing or private), `429 rate_limited`,
  `502 registry_error` (unreachable, or an unexpected reply).
- `GET /api/v1/registries` (signed in) → `[{name}]`, by name.
- Before a pull, cached images of the same repo at another digest are deleted on the host (only `cached: true` ones), see the decision below.
- `GET /api/v1/hosts/{host}/options` → `{pools: [name], volumes: [{pool, name, used_by: [instance]}], vms, no_vms_reason?, profiles: [name], networks: [name]}`,
  read live: custom filesystem volumes and managed networks only, `default` first among the profiles. For `vms` see [spec-create-linux](spec-create-linux.md).
- `POST /api/v1/hosts/{host}/instances` (signed in, normal CSRF rules) → `202 {job_id}`, body
  `{kind: "oci", name, registry, image, tag, env: [{key, value}], ports: [{protocol: tcp|udp, host, container}], volumes: [{kind: new|existing|path, pool?, source, path}], entrypoint?}`.
  All lists are required, may be empty. A refusal is `400 bad_request` naming the field. Order: body and names, fresh TOTP for a host path, unknown host, offline host, fresh TOTP for a `default` profile that opens the host ([rules](spec-create-linux.md#hub)).
  - `name`: 1–59 letters, digits, `-` (room for `-old`, `-new`), starts with a letter, no `-` at the end.
  - `env`: key `[A-Za-z_][A-Za-z0-9_.-]*`, no duplicates; value without control characters but tab. Values never reach a log line or job message:
    Incus quotes them in some errors, so they are replaced with `***` in its texts, and so are those of the profile `default`.
  - No control characters in `entrypoint` (tab is fine) or a volume's `source` and `path`: Incus writes them into the LXC config, read line by line,
    so a line break would add directives such as hooks that run as root on the host, without the fresh TOTP.
  - `ports`: not 0, no duplicate protocol + host port.
  - `volumes`: `source` is a volume name (`[A-Za-z0-9][A-Za-z0-9._-]{0,62}`, `pool` needed, same rule) or for `path` an absolute host path;
    `path` is absolute and not `/`; no `..` in either; no duplicate `path`.
  - `entrypoint`: as typed, into `oci.entrypoint`; blank counts as none.
- Create job (`instance.create`): digest → drop stale cached images → create stopped, with env, entrypoint and ports, profile `default`, source
  `{type: image, mode: pull, protocol: oci, server: <registries.url>, alias}` → write `defaults` → new volumes, owned by the image's `oci.uid`/`oci.gid`
  (`initial.uid`, `initial.gid`) → `PATCH` the volume devices in → start (`timeout: 30`, its own request). A failure before the start deletes the
  instance, then the volumes made here, and reports the first error; a failed create itself deletes nothing (the name may be taken by another).
  A failed start keeps everything: "created, but it didn't start: …". Every create reads the instance before its first start, and leaves it stopped if it reaches more of
  the host than the profiles that the request was checked against: Incus looks them up by name, later.
  A create cut off by a lost link can leave a stopped container of that name; the user deletes it.
  - Ports: proxy devices `port-<proto>-<host port>`, `tcp:0.0.0.0:H` → `tcp:127.0.0.1:C`. Volumes: disk devices `vol-<n>`; a host path gets `shift: "true"`.
  - Mounting a host path is as strong as a host shell, so it needs a fresh TOTP. So does a `default` profile that opens the host. The hub reads that profile before the job, once for this and for its env values.
  - Stale images: `cached`, type `oci`, same server and repo (short Docker names get `library/`), `id` not ending in the digest. A failure is ignored.
- Checked on Incus 7.0.2 (btrfs, a phone kernel): a volume without `initial.*` is root:root 0711, so uid 1000 gets "Permission denied";
  with `initial.uid`/`gid` it can write. A `shift: "true"` host path mounts and is writable; files keep the container's uid on the host.
  - A stopped container takes devices by `PATCH`, which merges `config` and `devices` by key; a config value `""` removes the key.
  - After a create the record has `oci.{entrypoint,cwd,uid,gid}` from the image, `image.type: oci` and `image.id`: the alias asked for (tag dropped with a digest).
- `GET .../{name}/oci/update-check` → `{image, running_digest, latest_digest, update_available}` (`Cache-Control: no-store`), asked live. `running_digest` is null
  if it isn't recorded. Without a `user.incusui.image` from a known registry: `409 not_updatable`; the same for an update.
- `POST .../{name}/oci/update` → `202 {job_id}`.
- Locks (`oci/lock.rs`), in memory, by host, project and name; a refusal is `409 conflict` and takes nothing (a rename, a copy and a pool move take them too, see [Rename](#rename), [Copy](#copy) and [Move to pool](#move-to-pool)):
  - An update or rollback of `<name>` has `<name>`, `<name>-old` and `<name>-new` until its job ends. Another one that needs any of them: "an update or rollback of it is running".
  - Other writes are refused with the same text on `<name>-old` and `<name>-new` from the start; on `<name>` from the start of a rollback, but in an update only once the download is done:
    it can take many minutes, and the container can be stopped meanwhile.
  - A write job that runs on a name the swap has to lock from the start refuses the swap: "something else is running on it; try again".
- Update (`instance.update`), a swap ([decision-oci-update-swap](../decisions/decision-oci-update-swap.md)):
  1. Refused with nothing changed: ephemeral, neither `Running` nor `Stopped`, a name over 59 characters, "already up to date", the kept or unfinished version of another
     (`previous_of`, `new_for`), one that carries such a mark for its own name: "its last update was cut short; roll back first",
     and `security.protection.delete` on in the expanded config: "delete protection is on; turn it off to update".
  2. `<name>-old` must be absent, or stopped with `user.incusui.previous_of = <name>`; `<name>-new` absent, or a stopped leftover with `user.incusui.new_for = <name>`
     (deleted). Else "… is in the way; rename or delete it first". So is a kept version whose `user.incusui.successor` isn't the `volatile.uuid` of `<name>`: it was kept for an earlier container of that name,
     and may be all that is left of it. One without that mark (kept before 1.0.4) must have the same `user.incusui.image`. The other marks are read again right before each of these deletes.
     A `<name>-old` with delete protection on refuses the update too, before anything is stopped.
  3. Create `<name>-new` from the new digest with the same own config, devices, profiles and description. Left out: `volatile.*`, `image.*`, `user.incusui.*`,
     and `oci.*` values equal to those in `defaults`, so the new image's apply; ones changed by hand stay. It is marked `new_for`, with `boot.autostart = false` and its own value in
     `user.incusui.autostart`: a leftover must not start at boot beside the old version, on the same volumes.
  4. Lock `<name>`, wait up to 2 min for the write jobs on it to end (else `<name>-new` is deleted: "something else is running on it; try again"), then up to 2 min for operations
     that still run on the three names. Then read `<name>` again, as the download may take minutes. It must pass 1 again and be the same instance (`volatile.uuid`), with that config, devices, profiles and description
     unchanged. Else `<name>-new` is deleted: "it was changed during the download; try again". Whether the new version is started goes by this read.
  5. Swap: mark `<name>` as the kept version → stop it (30 s, then force) → move the MACs and what else only one can have → delete the last `<name>-old` → rename `<name>` to `<name>-old` and
     `<name>-new` to `<name>` → start, if it was running → it must still run 5 s later ("the new version stopped right after it started") → unmark it, with its own
     `boot.autostart` back. After the unmark it is started again if a host reboot or a crash stopped it before, and must then run 5 s again; the undo starts the old version again too, without that check.
- A failed swap is undone step by step, last one first: "…; the previous version is back", and `<name>-new` is deleted. A last `<name>-old` that was already deleted stays gone.
  If the undo fails too: "…; going back failed: …. The old version is `<name>-old`" (or `<name>`, if it has its name),
  and `<name>-new` is kept for a repair as long as `<name>` is missing or still marked.
- Each step first reads from Incus whether it is already done. An unanswered request (`host_offline`, `timeout`, `busy`, `incus_unavailable`, or a `503` from Incus, which is starting up or shutting down) isn't a failure: the job waits
  up to 2 min for the host and for operations still running on these instances, reads again, and goes on or repeats the step. The undo does the same.
  A link lost while `<name>-new` is being created fails the job; the leftover goes with the next update.
- Incus cleans up after a crashed container (or one whose start failed) late, by the name it had when it started, and meanwhile reads it as `Running` (see the decision). So in all steps, the undo and a repair:
  - Before a rename, delete or start, the instance must be `Stopped` with a `volatile.last_state.power` other than `RUNNING`. That is waited for up to 15 s, as a power loss
    leaves the same state for good; then a rename or start is tried anyway, and so is a delete if the instance is `Stopped` (else it is "in the way").
    An instance that stayed like that isn't waited for again in this job, unless the job has started it since.
    One that is `Running` with `STOPPED` has a stop hook at work: that is waited for up to 2 min.
  - After a start that failed, or whose answer was lost, the job waits 5 s before it goes on, repeats it or ends: if the hooks came before the start had ended, they clean up without a lock then, and nothing shows it.
  - An instance counts as running if it is `Running`, that key isn't `STOPPED`, and both still hold after an empty `PATCH`, which Incus takes only when no stop hook has the instance locked.
  - A rename that Incus reports as failed is looked up first, and counts as done if the host shows the new name. 7.0 deletes the log directory of the old name and then renames it to itself, which fails with "file exists" if something read the instance in between; its database has the new name by then.
  - Incus's "Instance is busy running a …" is waited out like a lost link, up to 2 min; its locks aren't in `/1.0/operations`. The pauses between tries grow from 10 ms to 1 s. Each such wait is logged once.
- Only the instance that was checked is touched: config and start go by its `volatile.uuid`, stop and rename by the marks. Someone else's that took a name meanwhile is "in the way".
- The marks of the kept version, set in one `PATCH`: `user.incusui.previous_of = <name>`, `user.incusui.successor` (the `volatile.uuid` of the version that takes its place), `boot.autostart = false` (its own value in `user.incusui.autostart`; none there: it had none),
  `user.incusui.macs` (JSON object of its `volatile.<nic>.hwaddr` keys) and `user.incusui.running` (`true` if it ran). They are set first and removed last, so a repair finds all it needs on the host.
- The version coming in gets the same `macs` and `running` in the `PATCH` that gives it the MACs: in a rollback both versions are marked, and its own are from its last update.
  In both, `running` says whether the swap is to start the container. An undo doesn't go by it: it leaves a container that was stopped stopped.
- In a project with `limits.memory` or `limits.cpu`, versions that aren't in use are parked (`oci/parking.rs`): `limits.memory = 1` (a byte), `limits.cpu = 1`, and their own values in `user.incusui.limits`, a JSON object with `""` for one it hasn't.
  - An update creates `<name>-new` parked. A swap parks `<name>` in the `PATCH` that takes its MACs off, then gives the version coming in the limits that `<name>` had. An undo restores both.
  - A repair parks the others, then gives the version it brings back its own limits from the mark. A move into such a project parks `<name>-old` first.
  - Without a cap nothing is parked, and a version parked earlier gets its own limits back when it is swapped in.
- What only one instance can have, even if the other is stopped (`oci/exclusive.rs`): on its own network cards a fixed address, MAC, `host_name` or route, as [Copy](#copy) takes off too, and for a VM its own disks with a block volume without `security.shared`.
  A version that isn't in use goes without: the card loses those keys, the disk becomes `{type: none}`. Both as they were are in `user.incusui.exclusive`, a JSON object by device name. Devices of a profile aren't touched.
  - An update creates `<name>-new` like that. A swap takes them off `<name>` in the `PATCH` that takes its MACs off, then gives the version coming in its own ones from the mark, in the `PATCH` with its MACs. The unmark clears it. An undo restores both.
  - So each version has its own: an address changed after an update stays with the version that got it, and a rollback brings the earlier one back.
  - A repair takes them off the others, then gives the version it brings back its own ones.
- Rebuild (`oci/rebuild.rs`, [spec-instance-actions](spec-instance-actions.md)): `POST .../{name}/rebuild {alias, local}` → `202 {job_id}` (`rebuildInstance`, job `instance.rebuild`), for a Linux container or VM.
  The same swap as an update, with its locks and refusals, and a new system from any image. People only. What differs:
  - `alias` and `local` as in a create. `400` if there is no such image for the instance's type and the host's architecture. `409` for an OCI container ("it is an app container; use Update instead")
    and for dependent volumes. Snapshots are no obstacle: they stay with `<name>-old`.
  - A VM gets what its new image needs: `security.secureboot = false`, and the `agent:config` disk unless it has one.
  - The old system gets 60 s to shut down and is never forced, as its disk is what a rollback goes back to. Else `<name>-new` is deleted, and the job says "it didn't stop within 60 s; force stop it first".
    So it is stopped before it is marked: after such a timeout Incus 7.0 keeps the instance locked until it does stop ("Instance is busy running a "stop" operation"), and the marks couldn't be taken off.
    If the hub dies between the stop and the marks, `<name>` is left stopped beside a leftover `<name>-new`, which the next rebuild deletes.
  - There is no `user.incusui.image`, so only `successor` ties `<name>-old` to `<name>`. An unfinished `<name>-new` may not start while there is any `<name>`.
- `POST .../{name}/oci/rollback` → `202 {job_id}` (`rollbackInstance`), after an update or a rebuild. There may be no instance `<name>` when it is needed, so `404` is only for the host; the job says what is wrong with
  the instances. The job (`instance.rollback`) first waits up to 2 min for operations a dead hub left running on
  `<name>`, `<name>-old` and `<name>-new`, then reads all three.
- Rollback of an unmarked `<name>` whose `<name>-old` has `previous_of = <name>`: the same swap with `<name>-old`. What was `<name>` is the new `<name>-old`, so a second
  rollback goes forward again. It is started if `<name>` runs or the kept version's `user.incusui.running` is `true`: a new version that crashed is a main reason to roll back.
  Both must have the same `user.incusui.image`, as an update copies it, or `<name>` must be the `successor` of the kept one. Else `<name>` is someone else's, made after the container was deleted: "`<name>` is in the way; rename or delete it first".
  The mark on `<name>-old` alone doesn't prove that `<name>` is ours. State, name and delete protection are refused as in an update ("… turn it off to roll back"); so is a kept version that isn't stopped. A leftover `<name>-new` is deleted first, as in an update.
  A failed one is undone and deletes nothing.
- Repair, when `<name>` is missing or carries a mark for itself (the hub restarted in a swap or its undo, or an undo failed). The version to bring back is the first of `<name>`, `<name>-old`,
  `<name>-new` with `previous_of = <name>`; the others are the rest that carry a mark for `<name>`:
  1. Stop the others. Take the MACs in its `user.incusui.macs`, and what only one can have, off them, and give it its own. (If someone started it by hand meanwhile, it is stopped for this and the renames.)
  2. Rename another that has the name to `<name>-new`, then the version to `<name>`.
  3. From a rollback cut short, another with `previous_of` at `<name>-new` becomes `<name>-old`.
  4. Start it if `user.incusui.running` says so (or it was running), unmark it, start it again if a host reboot stopped it before the unmark, delete an unfinished `<name>-new` (a failure is only logged).
     If it doesn't start, all the same happens and the job fails: "the old version is back, but it didn't start: …", with "; roll back again to go to `<name>-old`" if there is a kept one.
     Still marked, every repair would pick it again.
  - Someone else's instance where a rename has to go is found first: "… is in the way; rename or delete it first", with nothing changed.
  - It has no undo. A failure before the unmark says "…; rolling back again continues it": every state in between is one it can start from.
  - It doesn't check that the version keeps running.
- `<name>` with `new_for = <name>` and no kept version (someone deleted it): the update is finished. Start it if its `user.incusui.running` is `true`, unmark it, and fail with
  "there is no kept version of `<name>`, so its update (or rebuild) was finished instead" (", but it didn't start: …").
- Else, with nothing to go back to: "there is no kept version of `<name>`".
- Data in the root disk stays behind in `<name>-old`; only volumes move on. The create form says so.
- Private images (if ever): needs a registry credential on each host (an agent op could set it). Out of v1 until Harumi needs it.

## See also
- [spec-agent](spec-agent.md), [spec-frontend](spec-frontend.md), [spec-create-linux](spec-create-linux.md), [decision-typed-backend-api](../decisions/decision-typed-backend-api.md)
