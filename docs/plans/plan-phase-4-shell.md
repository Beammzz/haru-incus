---
id: plan-phase-4-shell
type: plan
status: done
tags: [plan, phase-4, shell, backend, agent, frontend, android, protocol]
updated: 2026-12-23
summary: Build plan for phase 4: instance and host shells on web and Android, with a session cut-off and an extra keys row.
---

# Phase 4 (Shell) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Open a shell in an instance or on a host, from the browser and from the Android app, with an extra keys row on the phone.

**Architecture:** The app opens one WebSocket per shell on the hub; the hub opens one stream on the host's existing agent link and relays bytes. The agent runs the Incus exec or console, or a `login` on a PTY.
Every app socket hangs on one session guard, so a sign-out ends open shells at once.

**Tech Stack:** As in phase 3. Agent: `libc` for the PTY and tokio's `process` feature, no new crate. App: `xterm_plus` pinned to `4.1.0`, `wakelock_plus`, the JetBrains Mono font as an asset.

**Spec:** [spec-backend](../specs/spec-backend.md) (Shells, Events), [spec-agent](../specs/spec-agent.md) (Wire protocol, Host shell), [spec-frontend](../specs/spec-frontend.md) (Terminal, Host page). Read them before each task.

**Not in this phase:** reattaching to a shell after a real disconnect, recording, file transfer, graphical consoles, a page to sign out other devices, the host page's Updates tab (phase 6), release signing (phase 5).

## Decided by Harumi (2026-12-22)
- A shell survives a phone that goes silent for up to 5 minutes (another app is open). A real disconnect ends it. No reattach.
- A host shell closes after 1 hour without typing.
- Only host shells need a fresh code. A shell in a privileged container, or one with a host path, doesn't, although it can reach the host too.
- The APK is built in a container on `homelab` with 2 cores and 4 GiB of RAM.

## Checked before planning
- In a throwaway NixOS VM with Incus 7.0.2 (no host was touched): the exec and console sockets, resize, exit codes, a dropped client, a stopped instance, and four ways to start a host shell. The results are in the specs.
- In a browser, under the hub's CSP: `xterm_plus` 4.1.0 draws colours and box lines with the bundled font, takes typing, Enter, Tab, Esc, arrows, Ctrl-C and Alt-B, and a tapped Ctrl key works without losing the focus.
- Not checked: a VM guest without `incus-agent` (read from Incus's source), anything on Android, and a build with 4 GiB of RAM.

## Global Constraints
- Public repo: no real IPs, domains, host logins or secrets in tracked files, fixtures and commit messages included. Hosts are `homelab`, `phone-1`, `phone-2`.
- What is typed or shown in a shell never reaches a log line, an error message or the database.
- API prefix `/api/v1`. Refused before the WebSocket upgrade, as `{"error":{"code","message"}}`: not signed in (`401`), a bad or missing `Origin` with a cookie (`403 csrf`), not an upgrade or a bad query (`400 bad_request`).
  Everything else is refused after it, as a message: a browser hides the status and body of a failed upgrade.
- Sizes and times: window 256 KiB of unacknowledged output per stream, chunks of at most 16 KiB, client messages at most 64 KiB, 1 MiB of waiting input per stream, 16 streams per agent link,
  session check every 5 s, ping every 20 s, silent client 5 min, host shell idle 1 h.
- `PROTOCOL_VERSION` becomes `2`. The hub is deployed before the agents, and rolled back after them: a version 1 hub refuses a version 2 agent.
- Never edit `docs/INDEX.md`, `docs/reference/openapi.json` or `frontend/lib/api/` by hand. After a route change, in `backend/`:
  `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json`, then in `frontend/`: `dart run swagger_parser`. Commit both with the change.
- After `frontend/pubspec.lock` changes: `cd frontend && nix shell nixpkgs#yq -c yq . pubspec.lock > pubspec.lock.json`.
- Flutter imports `package:material_ui/material_ui.dart`, not `flutter/material.dart`. Wide layout is ≥ 840 px (`isWide`).
- Run everything inside `nix develop`. Backend gate: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`. App gate: `flutter analyze && flutter test`. One heavy build at a time.
- Each task updates its spec wherever the result differs from what the spec says, with the `updated:` date, in the same commit. Run `docs/index.sh` after doc changes.

## Review Focus
- Someone signs out while a root shell is open on a device that stopped reading: the shell must end at once, not when a stuck send gives up. Tests in Tasks 1 and 5.
- `cat` of a huge file on a slow phone: it slows down, but the host stays online, other shells and buttons work, and the hub's memory doesn't grow. Tests in Tasks 2 and 4.
- The phone is in another app for four minutes while a build prints: the shell is still there and no output is missing. Test in Task 4.
- Back or a menu item is tapped by accident with a shell open: the app asks first. Tests in Tasks 6 and 7.
- A container without a shell, a VM without `incus-agent`, a console that someone else has open: the page says what is wrong and offers the way on. Tests in Tasks 2 and 6.

---

## Backend

### Task 1: One session guard for every app socket

The event socket already closes when its session is gone (`session_live` in `events.rs`, four tests), but only at its next ping, up to 20 s later, and a stuck send can add 40 s. That is too slow for a root shell.

**Files:**
- Create: `backend/crates/server/src/auth/guard.rs`
- Modify: `backend/crates/server/src/{app.rs,events.rs,diag.rs,auth/mod.rs,auth/api.rs}`
- Test: `backend/crates/server/tests/events.rs`, unit tests in `guard.rs`

**Interfaces:**
- Produces:
  - `AppState.ended_sessions: broadcast::Sender<String>` (token hashes, capacity 64) and `AppState.session_check: Duration` (`guard::CHECK_EVERY` = 5 s; tests lower it).
  - `struct SessionGuard`: `fn new(state: &AppState, headers: &HeaderMap) -> Result<Self, ApiError>` (subscribes, so make it before the upgrade completes);
    `async fn ended(&mut self)`, cancel-safe: returns when its token hash is broadcast, or when `session::is_live` says no or fails. It asks at once on the first call and after `Lagged`, then every `session_check`.
  - `fn app_socket(headers: &HeaderMap, ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>) -> Result<WebSocketUpgrade, ApiError>`: the `Origin` and upgrade checks now in `events()`.
  - `async fn guarded<S>(socket: S, guard: SessionGuard, serve: impl AsyncFnOnce(&mut S))`: a biased `select!` of `guard.ended()` and `serve`. When the session ends, `serve` is dropped wherever it is,
    then Close `1008` `session ended` is sent with a 5 s limit.
- `logout` broadcasts the token hash after `session::delete`. `/events` and `/api/v1/diag/echo` use all three; the check at each ping goes.

- [x] **Step 1: Write failing tests:** `logout_closes_the_event_socket_at_once` (default `ping_every`, `session_check` 60 s: Close `1008` within 1 s), `logout_leaves_other_sessions_open`,
  `a_deleted_row_ends_the_socket_at_the_next_check` (`session_check` 50 ms), `logout_closes_the_echo_socket`, and in `guard.rs` `a_client_that_stopped_reading_is_cut` (the `Stuck` socket from `events.rs`, paused clock: `guarded` returns within 5 s of the broadcast).
- [x] **Step 2:** `cargo test -p server --test events` → FAIL. **Step 3:** Implement; `quick_hub` also lowers `session_check`, so the four old tests stay. **Step 4:** Backend gate PASS.
- [x] **Step 5:** Update spec-backend (Events). Commit `feat(server): end app sockets as soon as their session ends`.

### Task 2: Protocol 2 and Incus streams in the agent

**Files:**
- Create: `backend/crates/agent/src/{streams.rs,exec.rs}`, `backend/crates/agent/tests/streams.rs`
- Modify: `backend/crates/protocol/src/{lib.rs,msg.rs}`, `backend/crates/agent/src/{lib.rs,link.rs,incus.rs}`, `backend/crates/agent/tests/common/mod.rs`

**Interfaces:**
- Produces, in `protocol`:
  - `PROTOCOL_VERSION = 2`, `STREAM_WINDOW: usize = 256 << 10`, `STREAM_CHUNK: usize = 16 << 10`.
  - `AgentMsg::StreamOpened { stream_id: u32 }`, `AgentMsg::StreamClose { stream_id: u32, code: Option<i32>, error: Option<RpcError> }` (absent fields omitted), `HubMsg::StreamAck { stream_id: u32, bytes: u32 }`.
    `StreamOpen.args`: `{instance, command, cols, rows}` for `incus.exec`, `{instance, cols, rows, force}` for `incus.console`.
- Produces, in the agent:
  - `struct Streams` owned by `link::session`: `open(id, kind, args)`, `input(id, &[u8])`, `resize(id, cols, rows)`, `ack(id, bytes)`, `close(id)`. None of them waits. An unknown id is ignored (it may just have closed).
    Dropping it ends every stream.
  - `struct StreamIo { input: mpsc::Receiver<Input>, output: Output }`, which a kind's task gets: `enum Input { Data(Vec<u8>), Resize { cols: u16, rows: u16 } }`, `Output::opened()` and `Output::data(&[u8])`, which waits for the window.
    A kind returns `StreamEnd { code: Option<i32>, error: Option<RpcError> }`, sent as the `stream_close`. Task 3 adds a kind on the same types.
  - `Incus::websocket(&self, path: &str) -> anyhow::Result<WebSocketStream<UnixStream>>`, taken out of `events_once`.
- Rules:
  - Stream frames and their `stream_opened`/`stream_close` use one queue of their own (64), so output can't crowd out replies and the close comes after the last data. `session` selects over both queues.
  - Refusals: a 17th stream is `busy`, an unknown kind `unknown_kind`, over 1 MiB of waiting input ends the stream with `input_overflow` "the program isn't reading its input".
  - Exec: `POST /1.0/instances/{name}/exec` with `wait-for-websocket`, `interactive`, `width`, `height` and `environment: {"TERM": "xterm-256color"}`, then connect the `0` and `control` sockets together (Incus allows 10 s), then `opened`.
    Data goes in binary frames only: a text frame on `0` ends the shell's input.
  - End of an exec: an empty text frame, or the close of socket `0`. Close socket `0` first (until then the operation stays `Running`), then `GET .../wait?timeout=5` at once (Incus forgets it after 5 s) and read `metadata.return`.
  - `close(id)`, or losing the hub link, closes both sockets. Closing only `0` leaves the shell running.
  - A console is the same without an exit code; its `POST .../console` has `type: "console"` and `force`.
  - Errors, by what Incus answers:

    | Incus | `code` |
    |---|---|
    | `400` "Instance is not running" / "Instance is frozen" | `not_running` |
    | `404` | `not_found` |
    | `500` with "Force is required to take it over" | `console_busy` |
    | operation error with "VM agent isn't currently running" or "Failed to connect to the agent" | `agent_unavailable` |
    | `metadata.return` 126 or 127 and no output was seen | `no_shell` "there is no shell in this instance" |
    | the socket can't be reached | `incus_unavailable` |
    | anything else | `incus_error` with Incus's text |

- [x] **Step 1: Extend the agent's `FakeIncus`:** exec and console operations with their two sockets and a `wait` that reports `Running` until socket `0` is closed, scripted by the test (output, exit code, operation error).
- [x] **Step 2: Write failing tests.** `protocol`: `stream_close_omits_absent_fields`, `a_version_1_agent_is_still_accepted`. `tests/streams.rs`:
  - `exec_relays_both_ways` (the exact `POST` body, `stream_opened` before the data, bytes that aren't UTF-8 unchanged), `resize_goes_to_the_control_socket` (`{"command":"window-resize","args":{"width":"77","height":"22"}}`, strings);
  - `exit_code_comes_after_the_last_output` (3), `a_command_not_found_at_the_end_is_an_exit_code` (127 after output), `no_shell_is_its_own_error` (127, no output);
  - `every_refusal_has_its_code` (the table), `console_can_be_forced`;
  - `hub_close_closes_both_sockets`, `link_loss_closes_both_sockets`;
  - `output_waits_for_acks`: 1 MiB of output, no acks: exactly 256 KiB arrive, `host.info` still answers and a second stream works; after acks the rest arrives whole and in order;
  - `unread_input_ends_only_that_stream`, `the_17th_stream_is_busy`.
- [x] **Step 3:** `cargo test -p protocol -p agent` → FAIL. **Step 4:** Implement. **Step 5:** Backend gate PASS.
- [x] **Step 6:** Update spec-agent if needed. Commit `feat(agent): exec and console streams`.

### Task 3: The host shell in the agent

**Files:**
- Create: `backend/crates/agent/src/{pty.rs,host_shell.rs}`, `backend/crates/agent/tests/host_shell.rs`
- Modify: `backend/crates/agent/{Cargo.toml,src/main.rs,src/lib.rs,src/link.rs,src/streams.rs}`, `nix/modules/agent.nix`

**Interfaces:**
- Consumes: `StreamIo`, `StreamEnd` (Task 2).
- Produces:
  - Stream kind `host.shell {cols, rows}`.
  - `Ctx.host_shell: HostShell { program: PathBuf, args: Vec<String> }`; production is `<login> -f <shell_user>`, tests use `sh -c ...`.
  - CLI `run --login-program <path>` (default `login`), set by the module to `config.services.getty.loginProgram`. `--shell-user` must match `[a-z_][a-z0-9_-]*`, else `run` fails: it must not be read as an option.
  - `pty.rs`: `fn spawn(program: &Path, args: &[String], cols: u16, rows: u16) -> io::Result<(Pty, tokio::process::Child)>`: `libc::openpty`, child with `setsid`, `TIOCSCTTY`, the PTY as stdin, stdout and stderr, an empty environment but `TERM=xterm-256color`.
    `Pty` reads and writes without blocking (`AsyncFd`), has `resize(cols, rows)`, and treats `EIO` as the end.
- Rules:
  - `login -f` was chosen over `runuser` and a plain shell: it gives a real login session in `user.slice` (seen in `loginctl` and the journal), so `tmux` started there survives an agent restart or update. It always exits 0, so a host shell ends without a code.
  - On a close from the hub or a lost link: close the PTY (the shell gets `SIGHUP`), wait up to 10 s for `login`, then `SIGKILL` it with a warning. Always reap it.
  - Log `host shell <stream_id> opened for <user>` and `host shell <stream_id> closed after <n> s`.

- [x] **Step 1: Write failing tests** (program `sh`): `shell_has_a_terminal_of_the_right_size` (`tty; stty size` → `/dev/pts/`, `30 100`), `resize_reaches_the_shell`, `ctrl_c_interrupts` (`sleep 100`, `\x03`, the prompt is back),
  `environment_is_clean` (only `TERM` and what `sh` sets itself), `closing_hangs_up_and_reaps` (the child pid is gone, no zombie), `a_shell_that_ignores_hangup_is_killed` (paused clock or a short limit), `large_output_arrives_whole`, `a_missing_program_is_an_error` (`shell_failed`), `bad_shell_user_is_refused`.
- [x] **Step 2:** `cargo test -p agent --test host_shell` → FAIL. **Step 3:** Implement, set `--login-program` in the module. **Step 4:** Backend gate PASS; `nix build .#agent-x86_64 .#agent-aarch64` pass.
- [x] **Step 5:** Commit `feat(agent): host shell through login`.

### Task 4: Instance shells on the hub

**Files:**
- Create: `backend/crates/server/src/agents/streams.rs`, `backend/crates/server/src/shells/{mod.rs,relay.rs}`, `backend/crates/server/tests/shells.rs`
- Modify: `backend/crates/server/src/{app.rs,lib.rs,openapi.rs,agents/mod.rs,agents/registry.rs,agents/rpc.rs}`, `backend/crates/server/tests/common/hub.rs`

**Interfaces:**
- Consumes: `app_socket`, `SessionGuard`, `guarded` (Task 1); the messages of Task 2; `target::check`; `AppState.instances`.
- Produces:
  - `Registry::open_stream(&self, host_id: &str, kind: &str, args: Value) -> Result<AgentStream, RpcError>`: `host_offline`, `busy`, or `agent_too_old` "this host's agent is too old for shells; update it" when its `hello.protocol_version` is 1.
  - `struct AgentStream`: `async fn next(&mut self) -> StreamEvent` (`Opened`, `Data(Bytes)`, `Closed { code: Option<i32>, error: Option<RpcError> }`), `async fn input(&self, &[u8]) -> Result<(), RpcError>` (splits into `STREAM_CHUNK`, waits for room in the outbox),
    `async fn resize(&self, cols: u16, rows: u16)`, `async fn ack(&self, bytes: usize)`. Dropping it sends `stream_close` unless the agent closed it.
  - `GET /api/v1/hosts/{host}/instances/{name}/shell?kind=exec|console&force=false&cols=80&rows=24` (`instanceShell`), `cols` and `rows` 1 to 1000.
  - `shells::relay(socket: &mut WebSocket, stream: AgentStream, limits: Limits)` with `Limits { ping_every, silence, idle: Option<Duration> }`, and `AppState.shell_silence: Duration` (5 min; tests lower it). Task 5 uses both.
  - Messages to the app (text): `{"type":"opened"}` first, `{"type":"exit","code":3}` (`code` is `null` when there is none), `{"type":"error","code":"...","message":"..."}`; then Close `1000`. From the app: `{"type":"resize","cols":N,"rows":N}`; other text is ignored.
- Rules:
  - `run_link` never waits for a shell: stream events go into an unbounded channel per stream, and an agent that sends more than `STREAM_WINDOW` unacknowledged bytes has that stream closed with `protocol_error`.
  - An `AgentStream` holds a `WeakSender` of the link's outbox: a strong one would keep a replaced link's task alive. A lost, replaced or removed link closes its streams with `host_offline` at once.
  - Bytes are acknowledged after they were sent to the app, so a slow app slows down the program, and nothing else.
  - The relay reads and writes the app socket side by side, so a stuck send doesn't stop input or the ping clock. It ends when nothing, not even a pong, came from the app for `shell_silence`. A send may be stuck for just as long, not the 40 s of the event socket.
  - After the upgrade, in this order: name (`bad_request`), host (`not_found`), online (`host_offline`), then the agent's own refusal.
  - Command, by the instance's `Kind` in the cache: `["sh","-c","command -v bash >/dev/null && exec bash -l || exec sh -l"]`, and for `Oci` the same without `-l`: a login shell would replace the image's `PATH`.
  - Log at open and at close, with kind, host, instance, session id, duration and exit code or error code.

- [x] **Step 1: Write failing tests** (`TestAgent` plays the agent; add `TestAgent::{binary, next_binary}`):
  - `shell_relays_bytes_both_ways` (the exact `stream_open`, `opened`, binary both ways), `initial_size_and_resize`, `exit_code_is_sent_then_closed`, `oci_shell_is_not_a_login_shell`, `console_with_force`;
  - `refusals_are_messages`: a table: unknown host, offline host, bad name, version 1 agent, and each code from the agent passed on; `bad_query_is_400`, `shell_needs_a_session`, `cookie_without_origin_is_403`;
  - `logout_ends_the_shell`: the agent gets `stream_close` and the app Close `1008`, within 1 s; `session_expiry_ends_the_shell`;
  - `logout_ends_a_shell_whose_client_stopped_reading`;
  - `app_disconnect_closes_the_stream`, `link_loss_ends_the_shell` (`host_offline`), `a_replaced_link_is_not_kept_alive`;
  - `silent_client_is_kept_then_dropped` (`shell_silence` 1 s: output sent while the client is silent for 0.5 s arrives whole; after 1 s of silence the agent gets `stream_close`);
  - `slow_client_holds_only_its_own_shell`: a client that doesn't read; the agent got acks for less than it sent, `Registry::call` answers, a second shell works; `an_agent_over_the_window_is_cut_off`.
- [x] **Step 2:** `cargo test -p server --test shells` → FAIL. **Step 3:** Implement; regenerate `openapi.json` and the Dart client. **Step 4:** Backend gate PASS.
- [x] **Step 5:** Update spec-backend. Commit `feat(server): instance shells`.

### Task 5: Host shells on the hub

**Files:**
- Modify: `backend/crates/server/src/{app.rs,openapi.rs,shells/mod.rs}`, `backend/crates/server/tests/shells.rs`, `nix/tests/modules.nix`

**Interfaces:**
- Consumes: `relay`, `Limits`, `open_stream` (Task 4), `host.shell` (Task 3), `AuthUser.fresh`.
- Produces: `GET /api/v1/hosts/{host}/shell?cols=80&rows=24` (`hostShell`), and `AppState.host_shell_idle: Duration` (1 h; tests lower it).
- Rules:
  - After the upgrade: `reauth_required` if the session isn't fresh, before the host is looked up, then `not_found`, `host_offline`, the agent. Freshness counts only at the opening; a shell may outlive it.
  - `idle`: that long without a binary message from the app ends it with error `idle` "closed after 1 hour without typing". Output, resizes and pongs don't count.
  - The log lines also have the client's IP. Refused opens are logged too.

- [x] **Step 1: Write failing tests:** `host_shell_needs_a_fresh_code` (a stale session gets the message and nothing reaches the agent; after `/auth/reauth` it opens), `a_stale_session_cannot_probe_hosts` (`reauth_required` for an unknown host too),
  `host_shell_outlives_the_fresh_window`, `idle_host_shell_is_closed` (output and pongs go on, still closed), `typing_keeps_it_open`, `logout_ends_a_host_shell`, `shell_content_is_not_logged` (type and print a marker; it's in no log line).
- [x] **Step 2:** `cargo test -p server --test shells` → FAIL. **Step 3:** Implement; regenerate `openapi.json` and the Dart client. **Step 4:** Backend gate PASS.
- [x] **Step 5: Extend the VM test** with a small Python WebSocket client: the host shell of node1 answers `id -un; tty; cat /proc/self/cgroup` with `root`, `/dev/pts/` and `user.slice`; after the socket closes, `loginctl` shows no session on a `pts` within 15 s;
  a `tmux` started there is alive after `systemctl restart incus-ui-agent`; an open shell ends within 2 s of a logout. Run `nix build .#checks.<system>.modules -L` → PASS.
- [x] **Step 6:** Update spec-backend. Commit `feat(server): host shells behind a fresh code`.

## App

### Task 6: Terminal and the instance's Terminal tab

**Files:**
- Create: `frontend/lib/features/terminal/data/{shell_target.dart,shell_connection.dart}`, `frontend/lib/features/terminal/providers/open_shells.dart`, `frontend/lib/features/terminal/widgets/terminal_pane.dart`,
  `frontend/assets/fonts/{JetBrainsMono-Regular.ttf,JetBrainsMono-Bold.ttf,OFL.txt}` (from nixpkgs' `jetbrains-mono`)
- Rename: `frontend/lib/core/event_socket{,_io,_web}.dart` → `hub_socket{,_io,_web}.dart`
- Modify: `frontend/{pubspec.yaml,pubspec.lock,pubspec.lock.json}`, `flake.nix` (`./frontend/assets` in `mkWeb`'s fileset), `frontend/lib/{router.dart,core/api.dart,core/events.dart,features/instances/widgets/detail/instance_detail_page.dart}`, `frontend/test/support/{fake_events.dart,harness.dart}`
- Test: `frontend/test/features/terminal/{shell_connection_test.dart,terminal_pane_test.dart}`

**Interfaces:**
- Consumes: the messages of Task 4, `errorCode`, `errorMessage`, `confirm`.
- Produces:
  - `HubSocket { Stream<Object?> messages; void Function(Object) send; Future<void> Function() close; }` and `hubSocketConnectorProvider`, in place of the `EventSocket` names.
  - `class HubError implements Exception { final String code, message; }` in `core/api.dart`; `errorCode` and `errorMessage` know it, so `withFreshCode` works for sockets too.
  - `ShellTarget.instance(hostId, name, {bool console, bool force})` and `ShellTarget.host(hostId)`, with `Uri uri(int cols, int rows)`.
  - `ShellConnection.open(ref, target, cols, rows) -> Future<ShellConnection>`: completes at `opened`, throws `HubError` on an `error` before it; 20 s limit. `Stream<String> output` (one streaming UTF-8 decoder, `allowMalformed`),
    `void input(String)`, `void resize(int, int)`, `Future<void> close()`, `Future<ShellEnd> done` with `ShellEnd { int? code; HubError? error; bool lost; }`.
    A socket that fails to open asks `GET /auth/me`, as `events.dart` does, so an expired cookie reaches sign-in.
  - `TerminalPane({required ShellTarget target, required bool autoStart, Future<bool> Function(Future<void> Function())? guard, List<ShellAction> actions})`, with `ShellAction { String code; String label; VoidCallback onTap; }` for buttons shown with one error code.
  - `openShellsProvider`: how many shells are connected; `Future<bool> mayLeaveShell(BuildContext, WidgetRef)`: true with none open or when signed out, else asks "Close the shell? What runs in it is stopped."
- Rules:
  - `TerminalView` with font `JetBrainsMono` 14, `keyboardType: TextInputType.visiblePassword`, `enableSuggestions: false`, `deleteDetection: true` on Android, 5000 lines of scrollback, the dark terminal theme in both app themes.
  - A bar under the terminal shows the state: "Connecting…", nothing while open, "Shell ended (code 3)" or "Shell ended", "Connection lost", or the error's message; then Reconnect and the actions. The output stays, and Reconnect goes on below it.
  - Instance page: new tab Terminal after Snapshots, for a running instance of an online host; otherwise it says "Start the instance to open a shell." or that the host is offline. It has a choice of Shell (default) and Console.
    Console says: "This is the instance's own console. In an OCI container, Ctrl-C stops the app." `agent_unavailable` and `no_shell` offer "Open the console"; `console_busy` offers "Take over" (`force`).
  - The shell opens when the tab is first shown and lives as long as the page: other tabs keep it. Switching Shell/Console, like leaving the page (`onExit` of the route, which covers Back and the menu), asks first while one is open.
  - One paste or key sends at most 256 KiB; more is refused with a snack bar.

- [x] **Step 1: Write failing tests.** `shell_connection_test.dart`: `opens_after_opened`, `error_before_opened_throws`, `a_character_split_over_two_frames_is_whole` (`é` cut in the middle), `exit_then_close`, `drop_is_lost`.
  `terminal_pane_test.dart`: `typing_goes_to_the_shell`, `layout_change_resizes`, `exit_code_and_reconnect`, `reconnect_keeps_the_output`, `no_agent_offers_the_console`, `busy_console_offers_take_over`, `stopped_instance_opens_nothing`,
  `other_tabs_keep_the_shell`, `back_asks_with_an_open_shell`, `menu_asks_with_an_open_shell`, `expired_session_goes_to_sign_in_without_asking`, `huge_paste_is_refused`.
- [x] **Step 2:** `flutter test test/features/terminal` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS; `nix build .#web` passes.
- [x] **Step 5: Look at it in a browser** against a local hub and agent under the hub's CSP (in the VM of `nix/tests/modules.nix`, not on a host): box lines, bold, `vim`, `htop`, resize, copy and paste, Ctrl-C.
- [x] **Step 6:** Update spec-frontend. Commit `feat(app): instance terminal`.

### Task 7: Host page with a Shell tab

**Files:**
- Create: `frontend/lib/features/hosts/widgets/host_page.dart`
- Modify: `frontend/lib/router.dart`, `frontend/lib/features/hosts/widgets/hosts_page.dart`, `frontend/lib/features/shell_layout/widgets/shell_layout.dart` (Hosts stays highlighted)
- Test: `frontend/test/features/hosts/host_page_test.dart`

**Interfaces:**
- Consumes: `TerminalPane`, `ShellTarget.host`, `mayLeaveShell` (Task 6), `withFreshCode`, `hostsProvider`, `instancesProvider`.
- Produces: route `/hosts/:h?tab=overview|shell`, opened from the host's name in the table and from the whole card.
- Rules:
  - Header: name and status. Overview: the facts the Hosts page has, and the host's instances as links. No new endpoint. An unknown host says "This host no longer exists."
  - Shell: nothing opens by itself. A button "Open shell" with "A shell on <name> itself, as its shell user." The code dialog's reason: "A host shell gives full control of <name>." Cancel opens nothing. Reconnect goes through the same check.
  - `agent_too_old` shows the hub's message.

- [x] **Step 1: Write failing tests:** `host_opens_from_table_and_card`, `overview_lists_its_instances`, `shell_waits_for_the_button`, `stale_session_asks_for_a_code_then_opens`, `cancelled_code_opens_nothing`, `idle_close_says_why`, `offline_host_has_no_shell_button`, `leaving_asks_with_an_open_shell`, `fits_a_phone` (400 px).
- [x] **Step 2:** `flutter test test/features/hosts` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS.
- [x] **Step 5:** Update spec-frontend. Commit `feat(app): host page with a shell`.

### Task 8: The phone

**Files:**
- Create: `frontend/lib/features/terminal/widgets/{extra_keys.dart,pinch_font.dart}`, `frontend/lib/features/terminal/data/sticky_keys.dart`
- Modify: `frontend/{pubspec.yaml,pubspec.lock,pubspec.lock.json}`, `frontend/lib/features/terminal/widgets/terminal_pane.dart`, `frontend/lib/features/shell_layout/widgets/shell_layout.dart`, the instance and host pages
- Test: `frontend/test/features/terminal/extra_keys_test.dart`

**Interfaces:**
- Consumes: `TerminalPane` (Task 6).
- Produces: `class StickyKeys extends ChangeNotifier implements TerminalInputHandler` with `ctrl` and `alt` as `off | once | locked`, in front of `defaultInputHandler` in a `CascadeInputHandler`; `String applyToText(String)` for a character that arrives as text and not as a key.
- Rules:
  - Row: Esc, Tab, Ctrl, Alt, ←, ↑, ↓, →, `|`, `~`, `/`, `-`; it scrolls sideways when it doesn't fit. A tap on Ctrl or Alt counts for the next key, a double tap locks it, one more tap frees it. Arrows repeat while held. Keys are at least 44 px high.
  - The buttons sit in `ExcludeFocus`, so the soft keyboard stays open. Arrows go through `Terminal.keyInput`, so `vim` and `less` get the form they asked for.
  - The row shows below 840 px and on Android. Elsewhere a keyboard button in the pane's bar turns it on (a browser keeps Ctrl-W for itself).
  - Below 840 px an open Terminal or Shell tab takes the whole screen: no page header and no bottom navigation, just one slim bar with the name, a back arrow (to the page's first tab; the shell stays open) and the menu for Shell/Console.
  - Pinch changes the font size from 8 to 24, kept until the app closes. Landscape is allowed. The screen stays on while a shell is connected and visible (`wakelock_plus`), and no longer.

- [x] **Step 1: Write failing tests:** `ctrl_then_c_sends_etx` (`\x03`, and the next `c` is a plain `c`), `ctrl_works_for_text_input` (the soft keyboard's way), `double_tap_locks`, `alt_then_b` (`\x1bb`), `arrows_follow_the_application_mode` (`\x1b[A`, and `\x1bOA` after `\x1b[?1h`),
  `row_keeps_the_focus`, `held_arrow_repeats`, `row_is_hidden_on_wide_until_asked`, `phone_terminal_is_full_screen`, `back_arrow_keeps_the_shell`, `pinch_changes_the_size_within_limits`, `screen_stays_on_only_while_connected`, `landscape_fits` (800 × 360 with a 200 px keyboard).
- [x] **Step 2:** `flutter test test/features/terminal` → FAIL. **Step 3:** Implement. **Step 4:** App gate PASS; `nix build .#web` passes, and `wakelock_plus` logs no CSP error in the browser.
- [x] **Step 5:** Update spec-frontend. Commit `feat(app): extra keys and full screen terminal on phones`.

## Ship

### Task 9: Build the Android app on homelab

The container exists: `incus-ui-build` on `homelab` (Debian 13, x86_64, 2 cores, 4 GiB, delete protection on), empty. This task needs nothing from Tasks 1 to 8: do Steps 1 to 4 early, with the current app, so a build problem shows up before the end.

**Files:**
- Create: `tools/apk/{setup.sh,build.sh}`
- Modify: `docs/guides/guide-dev-setup.md`

**Interfaces:**
- Produces, both run inside the container as a normal user `build`: `setup.sh` (safe to run again) and `build.sh <source.tar>`, which leaves `app-release.apk` and its SHA-256 in `/home/build/out/`.

- [x] **Step 1: Ask Harumi** to accept the Android SDK licences, and for the downloads: OpenJDK 17, Flutter 3.50.3 for Linux x64, Google's command-line tools, then the platform, build tools and NDK that Flutter 3.50.3 asks for (several GB in all). No yes, no setup.
- [x] **Step 2: Write `setup.sh`:** the packages from Debian, Flutter and the command-line tools with their published SHA-256 checked, `sdkmanager` with exact versions. `~/.gradle/gradle.properties` holds
  `org.gradle.jvmargs=-Xmx2g -XX:MaxMetaspaceSize=768m`, `org.gradle.workers.max=2` and `kotlin.compiler.execution.strategy=in-process`; it wins over the project's `-Xmx8G`, which doesn't fit.
- [x] **Step 3: Write `build.sh`:** unpack into a clean folder, `flutter pub get --enforce-lockfile`, `flutter build apk --release --target-platform android-arm64`. The container's own debug keystore signs every build, so each APK installs over the last one.
- [x] **Step 4: Build the current `main`:** `git archive HEAD | incus file push - ...`, run both scripts, pull the APK. Expected: an APK, `apksigner verify` passes, and no `oom_kill` in the container's `memory.events`. If memory runs out, tell Harumi before raising the limit.
- [x] **Step 5:** Write the steps into the guide, without addresses. Commit `build: apk in a container`.
- [x] **Step 6: After Task 8,** build again and give Harumi the APK to install.

### Task 10: Roll out and check (with Harumi)

**Files:**
- Modify: the version (`0.4.0`) in `flake.nix`, `backend/Cargo.toml`, `backend/Cargo.lock`, `frontend/pubspec.yaml`, `frontend/lib/core/version.dart`; this plan (`status: done`); `docs/INDEX.md` (by `docs/index.sh`)

- [x] **Step 1:** Builds pass: `nix build .#hub .#web`, both agents, and `nix build .#checks.<system>.modules -L`.
- [x] **Step 2: Ask Harumi before each deploy.** `phone-1` first (hub and agent), only with Harumi at the phone; then the agents on `homelab` and `phone-2`. In between, the shell of a host with an old agent must say that it is too old, and everything else must work.
- [x] **Step 3: Phase 4 done check,** in the laptop's browser and in the Android app, through the public address. Harumi types the codes. Use a throwaway container; ask before touching `Test-VM`.
  - a shell in the container, in an OCI container and in a VM; the VM with `incus-agent` stopped offers the console;
  - a host shell on all three hosts: it asks for a code; `tmux` started there survives a restart of the agent;
  - on the phone: `vim` with the extra keys, Ctrl-C, pinch, landscape, a pasted line, the soft keyboard stays up;
  - the phone in another app for 4 minutes while `ping` runs: still there, nothing missing. Note how long it really lasts;
  - Wi-Fi off: the shell ends on the host within 5 minutes; Reconnect works;
  - `seq 1 2000000` on the phone: Ctrl-C works, and the host stays online meanwhile;
  - sign out on the laptop with a host shell open in a second tab: that shell ends at once, and its processes on the host are gone;
  - the journals of hub and agent show who opened what and when, and nothing that was typed.
- [x] **Step 4:** Delete the throwaway. Keep `incus-ui-build`. Write the results here, set this plan to `done`, run `docs/index.sh`, commit `docs: phase 4 done`.

**Result (2026-12-23, hub and agents 0.4.0, app 0.4.2, through the public address):**
- Shells opened in an Alpine container, an OCI container (nginx) and a VM. A VM with `incus-agent` stopped said "VM agent isn't currently running" and its console opened.
- Host shells opened on all three hosts, after a code. Before its update, a host with agent 0.2.1 was refused with `agent_too_old`, and everything else worked.
- `tmux` with a `ping`, started in a host shell on `phone-2`, ran on through a restart of the agent.
- Sign-out in a second tab: the hub closed the host shell in the same millisecond, the agent 10 ms later; the shell and its `sleep` were gone. The phone's own session and shell stayed.
- Harumi tried the Android app and reported that it works, without a separate note on each item (extra keys, pinch, landscape, `seq`).
- No network on the phone for 5:30: the hub closed the shell after 300 s of silence, its process was gone, and Reconnect opened a new one.
- That new shell looked like the old one, so a "New shell" line now marks where it starts (app 0.4.1).
- **In another app, a shell was lost almost at once.** The plan took for granted that the connection stays; Android 14 and newer freeze the app after some 10 s and end it.
  A foreground service with a notification fixes that (app 0.4.2): the same shell was there after 8 minutes, most of them behind another app.
- The journals of the hub and of the agents looked at (`phone-1`, `homelab`) show who opened what and when, and none of the commands typed.
- Found on the way: `su` in a host shell has no job control. It is shadow's `su`, also over plain SSH, see [spec-agent](../specs/spec-agent.md).

## See also
- [plan-phase-3-oci](plan-phase-3-oci.md), [spec-v1-overview](../specs/spec-v1-overview.md)
