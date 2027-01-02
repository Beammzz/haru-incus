---
id: spec-agent
type: spec
status: active
tags: [agent, rust, incus-api, shell, protocol, enrollment]
updated: 2027-01-02
summary: Per-host agent: enrollment, outbound mTLS link to the hub, Incus over the unix socket, host shell, wire protocol.
---

# Agent (`incus-ui-agent`)

## Context
- Hub + agent, like Beszel. The hub is the backend on `phone-1`. Every managed host runs one agent, `phone-1` included.
- The agent is the only way the hub reaches a host: Incus calls, events, instance shells, the host shell,
  and v2 host features (Samba, files, stats).
- No Incus trust tokens and no `:8443` needed. The agent uses the local Incus unix socket.
- Without its agent a host shows as `offline`. That's accepted (Harumi, 2026-12-20).

## Runtime
- Rust, same Cargo workspace as the backend (`backend/crates/agent`), sharing `backend/crates/protocol`.
- systemd service as root: it needs `/var/lib/incus/unix.socket` and must open root shells. It must build for `x86_64` and `aarch64`.
- On NixOS it's a module (`services.incus-ui-agent = { enable; shellUser ? "root"; firewall.enable ? true; update = { enable; flake; target; incusUiInput; allowReboot; rebootNote; isHubHost; undoIfLost; undoAfterMinutes; }; }`, `nixosModules.agent` in the flake; update options in [spec-updates](spec-updates.md)): unit `incus-ui-agent`,
  `run --state-dir /var/lib/incus-ui-agent`, `StateDirectory` 0700, `Wants=`/`After=incus.service` (not `Requires=`: without Incus the host must still be updatable and rolled back from the app), `Restart=always`, `RestartSec=5`,
  and `ConditionPathExists=/var/lib/incus-ui-agent/hub.toml`, so it is skipped until enrolled. Enrolling is manual:
  `incus-ui-agent enroll - --state-dir /var/lib/incus-ui-agent` (token on stdin), then `systemctl start incus-ui-agent`
  ([guide-dev-setup](../guides/guide-dev-setup.md)). Tested by the flake's `checks.<system>.modules` VM test.
- The module also sets `PCIDB_PATH` of `incus.service` to the `pci.ids` of `hwdata` (`mkDefault`): Incus looks for it only in `/usr/share`, which NixOS doesn't have,
  and without it `/1.0/resources` has no names of graphics cards. Incus reads it once, so a changed path restarts `incus.service`; instances keep running unless
  `virtualisation.incus.softDaemonRestart` is off.
- State in `/var/lib/incus-ui-agent/` (0700, `--state-dir`): `agent.crt`, `agent.key` (0600), `hub.toml` (`hub_urls`, `hub_fingerprint`, `host_id`).
- CLI: `incus-ui-agent enroll <token|-> [--state-dir DIR] [--force]` and
  `incus-ui-agent run [--state-dir DIR] [--incus-socket /var/lib/incus/unix.socket] [--shell-user root] [--login-program login] [--sftp-server PATH] [--disable-auto-firewall] [--update-flake DIR] [--update-target HOST] [--update-incus-ui-input NAME] [--allow-reboot] [--reboot-note TEXT] [--is-hub-host] [--link-file PATH] [--undo-after MIN]`.
  `enroll -` reads the token from stdin (whitespace trimmed) and is the preferred form, since an argument shows in `/proc/<pid>/cmdline`;
  the token as an argument still works. `run` without a `hub.toml` logs "not enrolled; run `incus-ui-agent enroll <token>`" and exits 0, so systemd doesn't restart-loop on it (`RestartPreventExitStatus=0`).
  `--sftp-server` is OpenSSH's, for the files of the host itself; without it they are `unsupported`. The module passes it.
  `--shell-user` must match `[a-z_][a-z0-9_-]*` as a whole, else `run` exits 1 (enrolled or not): `login` could take it for an option. The module's `shellUser` has the same rule.
- Logs go to stderr (journald); `RUST_LOG` sets the level (default `info`). The token secret and keys are never logged.
  `tungstenite` never logs at `trace`, whatever `RUST_LOG` says: there it prints every frame (what is typed and shown in a shell) and the socket URLs with their secrets.
- Small: target < 20 MB RAM when idle.
- Watchdog (`pulse.rs`, `WatchdogSec=180`): the agent pings systemd only while the loop of its link moves. Waiting for a hub that is down counts as moving; 5 min without a step means that it hangs, and systemd starts it again.
- `--link-file`: a file that the agent touches (at most every 10 s) when it hears from the hub. An update uses it to find out whether the new system can still be reached ([spec-updates](spec-updates.md#a-host-that-loses-the-hub)).
- No core dumps of the agent itself (soft `LimitCORE=0`): they would have its key.

## Enrollment
1. In the UI: Hosts → Add host → name. The hub makes a one-time token (valid 1 h on the hub's clock), shown with an install command
   `incus-ui-agent enroll <token>` (or `incus-ui-agent enroll -` with the token on stdin) ([spec-backend](spec-backend.md) has the API).
   The token is base64url (no padding) JSON: `{hub_urls, hub_fingerprint, host_id, secret}`; no other fields.
   `enroll` drops all whitespace first, so a token wrapped by a terminal still works. `hub_fingerprint` is the lowercase hex SHA-256 of the hub's DER cert.
   - `hub_urls`: the hub config's `agent_urls` as written (base URLs such as `https://192.0.2.10:8485/`); the agent adds `/enroll` and `/agent`.
   - `host_id`: 16 random bytes, `secret`: 32 random bytes, both base64url without padding. The hub stores only the secret's SHA-256 (hex).
2. On the host: `incus-ui-agent enroll <token>`. The agent makes its key pair and self-signed cert (EC P-384, CN = hostname, valid 10 years)
   and connects to the first reachable `hub_urls` entry (5 s per URL for TCP + TLS), checking the hub cert against `hub_fingerprint`.
   - It refuses if the state dir already holds any enrollment file, unless `--force`.
   - Nothing is written until the hub answers `200`; then the key, cert and `hub.toml` (last) are each written to a 0600 temp file and renamed into place.
   - A `403` stops at once with "token invalid, expired or already used" (other URLs reach the same hub); `429` also stops.
     Exit code 0 on success, 1 on any failure.
3. Over that mTLS connection, with its own cert as the TLS client cert, it sends `POST /enroll {host_id, secret}` (no other fields).
   The hub compares the secret's hash in constant time, and in one transaction (conditional updates, so two racing enrolls can't both win)
   marks the token used and pins the client cert's SHA-256 fingerprint on that host. Reply: `200 {host_id}`.
   - Refused, always the same `403 {"error":{"code":"enroll_refused",...}}` whatever failed: malformed body, unknown host,
     wrong, used or expired secret, host already has a pinned cert, or that cert is already pinned on another host. A refusal doesn't use up the token.
   - Rate limit: 10 failed enrolls per peer IP (IPv6: per /64) per 15 min, then `429 rate_limited` before any check. In memory, apart from the login limits.
   - An old token can never re-pin an enrolled host. Enrolling a host again needs a new token from the hub (not built yet).
4. After that, every connection is mTLS with both sides pinned. A lost or changed key means enrolling again.
- Removing a host in the UI deletes its pinned cert, so the agent can't reconnect.

## Link (agent → hub)
- The agent dials out, so hosts need no inbound port and can sit behind NAT.
- `wss://<hub address>:8485/agent`: a separate hub listener, mTLS only, never exposed through the public proxy.
  - 128 connections at a time that aren't links yet, 16 for an address (IPv6 `/64`); a link takes no slot. Each is for one request (no keep-alive) and ends after 30 s.
- Agent listener TLS: TLS 1.3 only, `rustls` with the `aws-lc-rs` provider. The hub cert is self-signed EC P-384, valid 10 years,
  with SANs for the hosts in `agent_urls` plus `localhost`; it is made once and then only loaded (changing `agent_urls` later doesn't renew it).
- The listener requires a client cert but trusts no chain: it checks only that the peer signed the handshake with the cert's key.
  The routes decide by the cert's fingerprint. `GET /agent` is `403` before the upgrade unless the fingerprint is pinned on a host.
  Fingerprints are stored and compared as 64 lowercase hex chars.
- The agent tries `hub_urls` in order (for example, the hub's LAN IP first, then its NetBird IP).
  Home hosts reach it over the LAN. Remote hosts need to be NetBird peers.
  Note: on homelab the NetBird peer is a container, not the host, so it uses the LAN URL.
- One WebSocket per agent. On drop: retry with backoff 1 s, doubling to 30 s (1, 2, 4, 8, 16, 30, 30… s).
  A link that stayed up at least 60 s resets the backoff to 1 s.
- Ping every 15 s, and push `stats` (the `host.info` data, and `cpu_used`) every 15 s.
  `cpu_used` is the part (0 to 1) of all cores' time since the last push that was busy, from `/proc/stat`; waiting for the disk is idle. The first reading is taken when the link opens. It is left out if it can't be known.
  `net_rx` and `net_tx` are the bytes since boot of all hardware interfaces (`/sys/class/net/*/device`), left out if there are none, and once when the set of interfaces changes: one that comes back from an instance would look like traffic.
  `battery_percent` (0–100) and optional `battery_status` (`Charging`, `Discharging`, `Full`, ...) come from the first present system `Battery` under `/sys/class/power_supply` (skipping `scope == "Device"`), left out on hosts without one.
  The hub marks the host `offline` 30 s after the last message
  (checked every second; the silent link is then dropped) or at once when the link drops.
  The agent drops the link if nothing (not even a pong) came from the hub for 45 s, or if one send to the hub is stuck for 45 s.
- The hub pings every 15 s too, so a healthy link never trips the agent's 45 s limit; a send to the agent stuck for 30 s drops the link.
- One live link per host: a new link for the same host replaces the old one (the hub closes the old socket; the host stays `online`).
- Link limits: WebSocket messages and frames up to 16 MiB, in both directions (the agent sets the same limit; a request over it is `too_large` at the hub); at most 256 messages queued to one agent (a call when it's full is `busy`);
  at most 256 connections on the agent listener at once, upgraded `/agent` links included for as long as they live (more wait in the accept queue); a `POST /enroll` body (up to 4 KiB) must arrive within 10 s.
- An agent with an incompatible protocol version is closed. It sets the host's status to `error` only if no link is attached; a host with a compatible link keeps it.
- A Close frame from the hub followed by EOF (the hub sends no TLS close_notify) is a normal close, not an error.
- On connect the agent sends `hello {agent_version, protocol_version, hostname, arch, os, kernel, incus_version, system, booted_kernel, current_kernel, update_enabled, allow_reboot, reboot_note, is_hub_host, projects}`
  (`protocol_version` is a number, `update_enabled`/`allow_reboot`/`is_hub_host`/`projects` are booleans, `system`/`booted_kernel`/`current_kernel`/`reboot_note` may be null, the rest are strings).
  `system` is the target of `/run/current-system`; `booted_kernel` and `current_kernel` are `/run/{booted,current}-system/kernel` (falling back to `kernel-modules` when `kernel` is absent, or null);
  `incus_version` comes from `GET /1.0`. A field that can't be read is `unknown`.
  `hello` must be the first message, within 10 s of the upgrade, else the hub sends a Close and drops the link.
  The hub accepts its own `protocol_version` or one older. Anything else is refused: the host's status becomes `error` with a message naming
  both versions, the hub sends a Close (reason `unsupported protocol version`) and keeps the host.

## Wire protocol (`protocol` crate)
- Text frames: JSON `serde` enums with a `type` tag (`AgentMsg` agent → hub, `HubMsg` hub → agent). Binary frames: `[u32 stream_id, big-endian][bytes]`;
  a frame shorter than 4 bytes is an error, exactly 4 bytes is an empty payload.
- Request/response: `{type: "req", id, op, args}` → `{type: "res", id, ok, data | error}` (`error` is `{code, message}`; absent fields are omitted). Timeout 30 s by default.
  `id` is a `u64` from one hub-wide counter. Hub-side errors besides the agent's own: `host_offline` (no link, at once; or the link dropped
  while waiting, at once), `timeout` (a late `res` is ignored), `busy` (the link's queue is full), `too_large` (the request is over 16 MiB).
- Streams (phase 4, protocol version 2; a version 1 agent ignores them, so the hub refuses to open one there): from the hub `{type: "stream_open", stream_id, kind, args}`,
  `stream_resize {stream_id, cols, rows}`, `stream_ack {stream_id, bytes}`, `stream_close {stream_id}`; from the agent `stream_opened {stream_id}` and
  `stream_close {stream_id, code?, error?}` (`error` as in `res`). Data goes in binary frames of at most 16 KiB.
  - All streams share the one link, so each has a window: the agent sends at most 256 KiB that the hub hasn't acknowledged, then waits. The hub acknowledges what the app has taken.
  - Input isn't acknowledged. Over 1 MiB waiting for a program that doesn't read ends that stream (`input_overflow`). A resize overtakes input that waits. At most 16 streams per link (`busy`).
  - A lost link ends all its streams, and what runs in them.
  - Stream frames have a queue of their own (64), so output can't hold up replies or events, and the agent's `stream_close` always comes after the last data.
    The agent goes on reading from the hub while a send waits.
  - A `stream_close` from the hub gets no answer. Messages for an unknown stream are ignored, since it may just have ended. A `stream_id` is not used twice on a link.
  - A stream that can't start gets a `stream_close` with an `error`, also after `stream_opened` if the program fails late: `busy`, `unknown_kind`, `bad_args` and the kind's own codes.
    A bug in the agent that ends a stream is `internal`.
- Push from the agent: `{type: "event", data}` (Incus events), `{type: "stats", data}`.
- Ops in v1:
  - `incus.request {method, path, body, text?, if_match?}` → `{status, body, etag?}`. A plain forward to the unix socket (30 s timeout);
    `body` is the parsed JSON reply, or a string if it isn't JSON. The typed logic stays in the backend, so the agent rarely needs updating.
    `method` is one of GET, POST, PUT, PATCH, DELETE. In `path`, the part before `?` must be `/1.0` or start with `/1.0/`,
    with no empty, `.` or `..` segment (also after percent-decoding) and no `%2f`; the query is passed as is.
    The reply body is capped at 4 MiB (`MAX_BODY`); bigger or binary transfers will go through streams.
    `if_match` is sent as `If-Match`, and `etag` is Incus's `ETag` header when it sent one: Incus refuses a write (412) if the thing changed since that read.
    An agent without them gives no `etag`, which is how the hub knows it is too old for such a write.
    With `text: true` (optional), a reply with a status under 400 is always a string, never parsed, with invalid UTF-8 replaced (console logs).
    `GET /1.0/instances/{name}/console` with `text: true` (or `?project=…`) is answered from the end (512 KiB) of `/var/log/incus/{name}/console.log` (`{project}_{name}` outside of `default`) when the instance is a container:
    for a running container Incus hands its console buffer out once and empties it (seen on 7.0.2). VMs, and containers without that file, are still asked from Incus.
    Errors: `bad_path`, `bad_args` (malformed args or method), `too_large` (body over 4 MiB), `bad_body` (neither JSON nor UTF-8),
    `timeout`, `incus_unavailable`. Any reply that is over 16 MiB once serialised (JSON escaping can grow a 4 MiB body about 6 times) is answered `too_large` instead.
  - `host.info` → `{hostname, uptime_s, load1, mem_total, mem_used, disk_total, disk_used}` (bytes; `mem_used` = MemTotal − MemAvailable; disk of `/`).
  - Each request runs concurrently, at most 64 at once (`MAX_INFLIGHT`); one more is answered at once with `ok: false`, `error.code` `busy`.
    An unknown op is `ok: false` with `error.code` `unknown_op`.
  - `host.update.check`, `host.update.preview`, `host.update.start`, `host.update.status`, `host.rollback`, `host.reboot`, `host.shutdown`, `host.generations`, `host.cleanup`, `host.cleanup.info`: see [spec-updates](spec-updates.md).
  - `host.logs {unit: "hub"|"agent", lines?: u32}` → `{text, truncated}`: runs `journalctl -u <unit> -n <lines> -o short-iso --no-pager` (10 s timeout, killed on drop) for `incus-ui.service` or `incus-ui-agent.service` only, `lines` 1 to 1,000 (default 200), keeping the newest 256 KiB at a line boundary. Errors: `bad_args`, `no_such_unit` (`hub` on a host where `is_hub_host` is false), `logs_failed`.
  - `tcp.probe_rdp {project?, instance, port}` → `{ok: true}`: verifies a running instance's IPv4 TCP port is reachable and replies to an RDP X.224 Connection Request with an X.224 Connection Confirm (`0xD0`). Connects as `tcp.forward` does ([spec-rdp-gateway](spec-rdp-gateway.md)).
- Stream kinds in v1:
  - Those of an instance take `project?`; without it the instance is that of `default`. `hello.projects: true` says that the agent does so: the hub asks an older one
    nothing about an instance of another project (`409 agent_too_old`), as it would use the one of that name in `default`.
  - `incus.exec {instance, command, cols, rows}` and `incus.console {instance, cols, rows, force}`:
    the agent starts the Incus operation and relays its `0` and `control` websockets (see [Incus exec and console](#incus-exec-and-console)).
  - `incus.screen {instance, force}`: a VM's graphical console, as pictures (see [spec-screen](spec-screen.md)).
  - `files.read {instance?, path}` and `files.write {instance?, path, size, overwrite}`: contents of a file. Folders are the ops
    `files.list`, `files.mkdir`, `files.move` and `files.remove`. Without `instance` it is the host (see [spec-files](spec-files.md)).
  - `iso.upload {pool, name, size}` and `iso.download {pool, name, url, sha256?}`: an ISO for Incus (see [ISOs](#isos)).
  - `image.upload {project?, alias, vm, size, metadata_size?}` and `image.download {project?, fingerprint, part?}`:
    an image for Incus, and the files of one that it keeps (see [Images](#images)).
  - `backup.export {project?, name, snapshots}` and `backup.import {project?, name, pool, size?}`: an instance as one file; omitting `size` reads until an empty binary frame for hub-to-hub migration (see [Backups](#backups)).
  - `tcp.forward {project?, instance, port}`: raw TCP relay to a running instance's IPv4 address for the hub's RD Gateway, only over the instance's own network card and MAC, whatever address the guest reports ([spec-rdp-gateway](spec-rdp-gateway.md)).
  - `host.shell {cols, rows}`: `login -f <shell_user>` (default `root`) on a PTY (see [Host shell](#host-shell)).
- Events: the agent subscribes to the local `/1.0/events?type=lifecycle,operation&all-projects=true` and forwards each message as `event`.
  Connecting (socket + WebSocket handshake) times out after 10 s. It resubscribes with the same backoff if Incus restarts or the connect fails. Events only flow while the hub link is up: they are dropped, never buffered.

## Incus exec and console
Seen on Incus 7.0.2 in a VM (2026-12-22), except where it says otherwise.
- `POST /1.0/instances/{name}/exec` with `wait-for-websocket` and `interactive` gives an operation of class `websocket` with the secrets of two sockets, `0` (data) and `control`.
  Both must be connected within 10 s, else the operation fails.
- Data is binary frames. An empty text frame from Incus marks the end of the output; a text frame sent to `0` ends the shell's input, so never send one.
- Resize is a text message on `control`: `{"command":"window-resize","args":{"width":"77","height":"22"}}`, numbers as strings.
- The operation stays `Running`, without an exit code, until the client closes `0` after the end mark. Then `GET .../wait` has it in `metadata.return`. A finished operation is gone after 5 s.
- 126 and 127 make the operation a `Failure` ("Command not found"), but `metadata.return` is still set. The same comes for a program that isn't there, with no output at all, and for a shell whose last command wasn't found.
- Closing `control` kills the shell (`SIGKILL`, exit code 137) and what runs in its foreground; background processes live on. Closing only `0` doesn't end it. Stopping the instance gives 137 too.
- A stopped or frozen instance is refused at once (`400`). A VM without `incus-agent` isn't: the operation starts, then fails with "VM agent isn't currently running".
  An exec that can't start has `metadata.return` -1 beside its error, so with an error a negative code doesn't count (both from Incus's source).
- The agent closes `0` first, waits for the operation (`wait?timeout=5`), and only then drops `control`. When the hub closes the stream or the link is lost it drops both at once.
- `error.code` of the `stream_close`, with Incus's text as the message where there is one:

  | Incus | `code` |
  |---|---|
  | `400` "Instance is not running" or "Instance is frozen" | `not_running` |
  | `404` | `not_found` |
  | `500` with "Force is required to take it over" | `console_busy` |
  | operation error with "VM agent isn't currently running" or "Failed to connect to the agent" | `agent_unavailable` |
  | exit code 126 or 127 without any output | `no_shell` |
  | the socket can't be reached, or no reply within 30 s | `incus_unavailable` |
  | anything else, an exec without an exit code included | `incus_error` |

- The console (`POST .../console`, `type: "console"`) has the same two sockets and no exit code. A second one is a `500` "This console is already connected. Force is required to take it over."; `force: true` drops the first.
  Incus drops what is typed on a console right after `opened`, until its own side is ready: about 1 s in the VM test, on Incus 7.0.2.

## Backups
What Incus does was read in its 7.0.2 source, not tried on a host. Code: `backup.rs`, `tar_end.rs`.
- `backup.export` asks `POST /1.0/instances/{name}/backups?project=` with `Accept: application/octet-stream` and
  `{"instance_only": !snapshots, "optimized_storage": false, "compression_algorithm": "none"}`, so Incus keeps nothing.
  It sends the reply as gzip.
- Incus ends the reply of a failed export cleanly. So the tar is walked, and only if its end (a zero header between entries)
  came is the gzip stream finished and the stream ended without an error. Codes: `not_found`, `incus_error`, `incus_unavailable`.
- `backup.import` takes and answers pieces as `files.write` does, and passes them on (`import.rs`) as
  `POST /1.0/instances?project=` (`Content-Type: application/octet-stream`, `X-Incus-name`, `X-Incus-pool`, `X-Incus-copy: true`, `X-Incus-config: boot.autostart=false`, chunked).
  `X-Incus-copy: true` makes Incus generate a fresh `volatile.uuid` (Incus rejects overriding `volatile.uuid` in `X-Incus-config`).
  A body that is cut leaves nothing. The last line is `{"operation": …}`. `no_space` is looked for before the start, on the
  file system of `/var/lib/incus/backups`.

## ISOs
What Incus does was read in its 7.0.2 source. Code: `iso.rs`.
- Both streams pass the file on (`import.rs`) as `POST /1.0/storage-pools/{pool}/volumes/custom` (`Content-Type: application/octet-stream`, `X-Incus-type: iso`, `X-Incus-name`, chunked), on a connection of its own. Nothing is kept on the way:
  a slow Incus slows down the server or the hub.
- The body is ended only when all is there and right: the exact size where it is known, the SHA-256 if one was given, and `CD001` or `BEA01` at byte 32,769. Else the connection is cut.
  Incus takes that for an error, deletes its temporary file in `/var/lib/incus/isos`, and makes no volume.
- `iso.upload` takes and answers pieces as `files.write` does. `iso.download` sends lines `{"done": n, "total": n?}`, at most one a second.
- The last line of both is `{"operation": "/1.0/operations/…"}`: Incus has the file, and moves it into the pool in that operation. The hub waits for it.
- A download follows at most 10 redirects, and only to `http` and `https`. Any address is allowed, the host's own and the LAN's too: only signed-in people can ask, it is a `GET` without headers of their choice, and nothing of the body is given back.
  30 s to connect; it ends after 60 s without data, but has no limit as a whole.
  Without a size, and without the end mark of a chunked reply, it needs a SHA-256: a cut would look like the end.
  Without a size, the free space is read again at each progress line, and less than 1 GiB ends it with `no_space`.
- The URL can hold a token. It is in no log and no error, and goes to no other server as `Referer`.
- TLS roots are the host's (`/etc/ssl/certs`), read at run time, also by the static binary.
- Codes: `bad_args`, `no_space` (the file system of `/var/lib/incus` has less room than the size, or than 1 GiB if that isn't known), `not_iso`, `wrong_sum`, `download_failed`, `incus_unavailable`, and those of [Incus exec](#incus-exec-and-console).

## Images
What Incus does was read in its 7.0.2 source, not tried on a host. Code: `image.rs`.
- `image.download` asks `GET /1.0/images/{fingerprint}/export?project=` on a connection of its own. Nothing is kept: a slow hub slows down Incus.
  `fingerprint` is 12 to 64 hex digits and `part` one of `image`, `metadata`, `rootfs`, `rootfs.img`, else `bad_args`.
- Without `part` it sends one line `{"parts": [{"part": …, "file": …}, …]}`, `file` as Incus names it; with `part`, that file's bytes.
  A part the image doesn't have is `not_found`.
- An image of one file is the part `image`. Its reply needs a `Content-Length`, and all of it has to come.
- An image of two is one chunked `multipart/form-data` reply (split with `multer`): `metadata`, then `rootfs` (a container's) or
  `rootfs.img` (a VM's). The parts have no lengths, and the closing delimiter alone proves nothing: Incus closes the writer also
  when a file broke off, and appends its error after it. So `metadata` is whole only once the second part's head follows it, and the
  second only if the reply then ends, with its last chunk, in exactly the closing delimiter.
  The image record's `size` can't stand in for lengths: an OCI image's is that of its registry layers, not of its two files.
- The stream ends without an error only if the part was whole. Codes: `bad_args`, `not_found`, `incus_error`, `incus_unavailable`.
- `image.upload` takes and answers pieces as `files.write` does, and passes them on (`import.rs`, as for an ISO) as
  `POST /1.0/images?project=`, chunked, on a connection of its own. `size` bytes are one file, or with `metadata_size` two: the
  first that many are the metadata, the rest the root file system, or with `vm` the VM disk.
  - One file is `application/octet-stream`; two are `multipart/form-data` with a random boundary, parts `metadata` then `rootfs`
    or `rootfs.img`. `X-Incus-aliases: alias=…` is URL-encoded.
  - No `X-Incus-properties`: by the source, Incus panics, and its daemon ends, if it gets one for an image whose
    `metadata.yaml` has no `properties`. The hub writes the description once the image is there ([spec-backend](spec-backend.md#local-images)).
  - The body is ended (with the closing delimiter, for two) only when all `size` bytes came. Else the connection is cut, and
    Incus, which writes the whole body to its disk first, deletes what it has.
  - The last line is `{"operation": …}`, in which Incus makes the image of it. It only then finds that an image or a name is
    there already, or that the file is no image.
  - Incus reads a body that starts as a JSON object as a request of its own, whatever its type (such as to fetch an image from
    a link). So one file that starts with `{` or white space is `bad_args`; no image does.
  - Codes: `bad_args`, `no_space`, `incus_error`, `incus_unavailable`. `no_space` is looked for before the start, on the file
    system of `/var/lib/incus/images` (a link to another one with `storage.images_volume`; `/var/lib/incus` if there is no
    such folder). One file needs its size, as Incus writes it once and renames it; two need twice theirs, as the body stays
    while both files are taken out of it.

## Host shell
- `login -f` and not a shell started by the agent itself. Compared in a NixOS VM (2026-12-22):

  | Started with | Runs in | Login session | Exit code |
  |---|---|---|---|
  | `login -f <user>` | its own session scope in `user.slice` | yes (`loginctl`, `XDG_RUNTIME_DIR`, PAM log line) | always 0 |
  | `runuser -l <user>` | the agent's own unit | no | kept |
  | `systemd-run --scope ... runuser -l` | a scope in `user.slice` | no | kept |

  In the agent's unit everything started there, `tmux` too, dies when the agent restarts, so also on each update of the host. Hence `login -f`, and a host shell ends without an exit code.
- The module passes the path of `login` (`--login-program`, from `services.getty.loginProgram`); the unit's own `PATH` doesn't have it.
- The program leads a new session with the PTY as its controlling terminal. Its environment is only `TERM=xterm-256color`, its signals are at their defaults, and it has no other open file of the agent
  (`close_range`, so Linux 5.11 or newer; without it no shell opens).
- NixOS has shadow's `login`, other systems mostly util-linux's. That one lets go of the terminal at its start and opens it again, which looks like the end (`EIO`) from outside.
  So the agent keeps the shell's side open too, until `login` has exited.
- The stream ends when `login` exits, after the output still in the PTY. A process left in the background doesn't hold it open.
- When the hub closes the stream or the link is lost, the PTY is closed, which hangs up the shell. The two kinds of `login` differ (from their sources):
  - shadow's leads the terminal's session, so it gets the `SIGHUP` itself and ends at once; then the kernel sends one to what runs in the foreground, and the shell can't read any more. The shell may outlive it.
  - util-linux's waits for the shell, which leads the session and gets the `SIGHUP`.
- So the agent looks up the shell in `/proc` just before the hangup (`login`'s children in the terminal's session, and one started since) and waits for both. What is still there after 10 s it kills (`SIGKILL`), with a warning.
  If it can't watch the shell (out of file descriptors), it logs an error instead.
- Only `login` and the shell are killed. A `nohup` job lives on without a terminal, a `tmux` server too.
  A direct child of `login` that moved to a session of its own is neither killed nor logged.
- `su` in a host shell, on a system with shadow's (NixOS; seen with 4.20.3, over plain SSH too): it gives its shell a session of its own without a terminal ("no job control in this shell").
  So Ctrl-C doesn't stop what runs in it, and that lives on when the host shell ends, also at a sign-out. `sudo -iu <user>` has neither problem.
- When the agent itself stops or crashes, the kernel closes its PTYs: the same hangup, but nobody kills a shell that ignores it.
- `error.code`: `bad_args`, and `shell_failed` when `login` can't be started, or the PTY or the wait for `login` fails.

## Automatic firewall
- On by default (`services.incus-ui-agent.firewall.enable = true`; opt out with `false` or `--disable-auto-firewall`). Code: `firewall.rs`.
- Every 10 s the agent reads `GET /1.0/instances?recursion=1&all-projects=true` and collects `tcp`/`udp` host-bound `proxy` devices of `Running` instances (`bind` not `instance`/`guest`/`container`, non-loopback `listen` IP, port != 0). Lists and ranges of ports (`80,443,8000-8010`) too.
- At runtime it picks `nftables` (`inet nixos-fw`, dedicated chain `incus-ui-proxy` jumped from `input-allow` or `input`) or `iptables`/`ip6tables` (`nixos-fw` or `INPUT`, dedicated chain `INCUS_UI_PROXY`). Only rewrites rules when the port set changes or a jump rule is missing (e.g. after a firewall reload), that of `ip6tables` too where it was there.
- Rules are left in place if the agent restarts, and reconciled again on start.

## Security
- The agent is root, so the hub is effectively root on every host. Hub-side safeguards:
  a fresh TOTP (within 10 min) before opening a host shell, and login rate limits ([spec-backend](spec-backend.md)).
- The files of the host itself are as strong as its shell and need the same access ([spec-files](spec-files.md)). But the agent's journal doesn't name them, only its shells.
- The agent accepts no inbound connections and only talks to the pinned hub.
- The agent logs each `host.shell` open and close to the journal (`host shell <stream_id> opened for <user>`, `host shell <stream_id> closed after <n> s`), never what is typed or shown.
  An agent that is stopped logs no close. `login` adds its own PAM line.

## Later (v2 ideas, not designed)
- Samba shares, package/OS update status, richer stats. Each adds ops or stream kinds.

## See also
- [spec-backend](spec-backend.md), [spec-updates](spec-updates.md), [decision-host-agent](../decisions/decision-host-agent.md)
