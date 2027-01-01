---
id: spec-redesign
type: spec
status: active
tags: [frontend, flutter, backend, web, android, overview]
updated: 2027-01-01
summary: Redesign of the app in three parts; part 1 is every existing screen, a real sidebar and a Tasks bar with history.
---

# Redesign, part 1: the app

## Context
- For one person with a few hosts, often on a phone: see at a glance how all hosts are, and what ran on them. Calm, dense and plain, in the direction of Proxmox, Grafana and stock incus-ui.
- Look and tokens: [DESIGN.md](../../DESIGN.md). Layout: Harumi's mockup of 1.0.4 (private). Files, the VM screen and API keys came later: they keep their layout and get the look.
- Good: every screen follows DESIGN.md, and nothing that works today is lost or takes more steps, but for what is listed under "Different from today".
- It has failed if it shows invented or old numbers as current, or if a shell, an unsaved text or a warning gets lost in the new layout.

## The three parts
1. **The app** (this doc): all screens, sidebar, Tasks bar with full history in the hub.
2. **Small data:** host CPU %, and which IPv4 is the main one. See [spec-redesign-data](spec-redesign-data.md).
3. **Metrics:** history in the hub, Dashboard, Prometheus, CPU and memory per instance. See [spec-redesign-metrics](spec-redesign-metrics.md).

Parts 2 and 3 get a design of their own, and are built on the same branch after part 1. All three, with the design tokens, go out in one pull request and one release.
While part 1 is built, the places of the others are left out: no empty Dashboard, no CPU bar for hosts, no Metrics in Settings.

## Decisions
- 2026-12-25, Harumi: the hub keeps the full history of tasks. The sidebar has hosts with usage bars and pinned instances. Dashboard will be the fifth destination, in the centre. Minimal style.
- 2026-12-25, Harumi: one pull request for everything, so that there is only one wait for CI.
- 2026-12-25, Harumi: what API keys do isn't in the Tasks bar; it stays in Settings.
- Open, with today's default: accent (lavender), font (Roboto). Each is one line in `tokens.dart`, a new font also its files.
- Part 1 is approved (Harumi, 2026-12-25). So are parts 2 and 3, the same day.

## Approaches
- **A. Shared pieces and the frame first, then screen by screen (proposed).** The app works at each commit and is released once, with parts 2 and 3. The pull request is large, but its commits can be read one by one.
- B. A release per group of screens. Sooner on the hosts, but half the app looks old meanwhile, and each release costs a wait for CI and a roll-out. Ruled out by the single pull request.
- C. New screens beside the old ones behind a switch. Safe to compare, but every screen and its tests exist twice.

## Frame
Wide (from 840 px): a sidebar of 204 px, also below 1100 px, where it is a rail of icons today.

    HaruIncus
    [] Instances      9/12     running / all
    [] Hosts           2/3     online / all
    [] Updates          (2)
    ----------------------
    Hosts                v     folds; scrolls by itself
      o homelab  6 running
        Mem 66%   Disk 33%
      o sunstone 2 running
        Mem 88%!  Disk 66%     from 85% in the "offline" colour
      : a8plus     2 h ago     offline: no bars
    Pinned               v
      o photos        [>_]     opens its Terminal tab
    ----------------------
    [] Settings
    o Hub connected            or "Reconnecting…"

- With more than 4 hosts, each is one line with its highest value.
- Pin and Unpin are in the instance's menu, wide layout only. Pins are kept on the device, by server, host id and name. One whose instance is gone isn't shown, and is dropped once a fresh list of an online host lacks it and no update or roll back of it is under way.
- Phone: bottom bar with Instances, Hosts, Updates, Settings; above it one line for the newest task. No pins.
- A terminal with the whole screen has neither, as today.

## Tasks
A bar at the bottom of the wide layout; open, it is a list with time, what, on what, host, state and result or error. Folded or open is remembered on the device. "Show older" reads the next 50.

- **A task** is a job of the hub (create, start, stop, restart, delete, snapshots including edit/rename/bulk delete, image update and roll back, copy, move, cross-host migrate, reboot, shut down) or a run of a host update or roll back. A person started it, in this app or on another device.
- The app also shows local active and recent interactive sessions (`session.shell`, `session.host_shell`, `session.console`, `session.screen`, `session.rdp_short`, `session.rdp_long`) in the Tasks bar alongside hub tasks (`local_tasks_provider.dart`).
- What an API key starts is no task: it stays under Settings → API keys → Activity, as today. The instance or host itself still changes live.
- Not tasks either: checks, copying, sign-in, saved snippets, files, keys. They keep their snack bars. So does a failed task: the bar may be folded.
- An update opens its log on the host's Updates tab; any other task opens its instance, if it still exists.

Hub:
- New table `jobs`: `id, kind, action, host_id, host_name, target, state, message, started_at, finished_at`. `action` is start, stop or restart, `target` the instance. No foreign key to `hosts`: the history outlives a removed host.
- **What is kept:** all of it, up to the newest 10,000 (some MB). Never a body, an env value or a cloud-init text.
- A job that was running when the hub stopped becomes `interrupted` at the next start ("the hub restarted; how it ended is unknown"). It may have worked.
- `GET /tasks?before=<cursor>&limit=` → newest first, 50 by default, at most 200, made from `jobs` and the existing `host_update_runs`.
- Live: `job.updated`, with the new fields as optional ones, and `update.run`. After a `resync` the first page is read again.
- `GET /jobs/{id}` and its hour stay as they are, so following a job doesn't change.
- A key's job is known as such from its start, isn't written to `jobs`, and its `job.updated` says `by_key`, so that the app leaves it out. `host_update_runs` gets the same mark; runs from before it have none, so they are shown.
- API keys can't read `GET /tasks`: it is for people only, like every endpoint that isn't opened for keys. They follow their jobs with `GET /jobs/{id}` as today.
- Starting a job never waits for the database, and never fails because of it: a failed write is logged. Writes of one job stay in order.
- History starts with this version, but past host updates are there at once.

## Host usage
- `GET /hosts` gets the latest `host_info` as an optional field, so bars are there at once; then `host.stats` every 15 s. The agent stays as it is.
- An offline host has no bars, and "—" in the table.

## Screens
| Screen | Wide | Phone |
|---|---|---|
| Instances | Table, 36 px a row, sortable headers. Up to two IPv4, then "+n" with the rest as a tooltip (until part 2). Below 950 px without Image. | Rows in one card: name, status, host, type, IPv4 |
| Instance, Overview | Usage and Image left; Network and Details right | One column |
| Instance, Snapshots | Name field and Create on the page, then a table | The same, then rows |
| Hosts | Table with Memory and Disk bars and the number of instances. Below 950 px without Agent and Arch. | A card each, with bars |
| Host, Overview | Instances left; Usage, Details and Remove host right | One column |
| Create | Host and Name on a line; Cancel and Create in a bar that stays at the bottom; 720 px, with cloud-init 1080 px | The same bar, fields in one column |
| Updates | A compact card per host: inputs fold out, the log is folded | The same; Preview becomes an icon |
| Settings, Snippets | 720 px | Full width |
| Sign-in, hub not reachable | The look only | The same |
| Files, VM screen, API keys | The look only. "Expired" becomes a readable red tag. Tokens in JetBrains Mono, as the web has no `monospace`. | The same |

- Status is a shape, a colour and a word: dot running, square stopped, two bars frozen, dashed ring offline, triangle error. An offline host's instance keeps its status word, with "last seen 2 h ago" under it.
- Dialogs are sheets at the bottom on a phone. One that must not be closed by accident (a token or command shown once) can't be swiped away either.
- Network lists each address with its interface and a copy button; `docker0`, `br-*` and `veth*` are folded. No "Main" mark before part 2.

## Different from today
- On a phone, start, stop and restart are only on the instance's page, not in the list: no mistaken tap while scrolling.
- The snapshot's name is typed on the page, not in a dialog.
- Hosts: "last seen" stands under Offline instead of in a column.
- Everything else stays: routes, wording, questions, fresh codes, live updates, focus and shell rules of [spec-frontend](spec-frontend.md).

## Build order
1. Hub: `jobs` table, `GET /tasks`, the new fields, `host_info` in the list; then the Dart client.
2. Shared pieces: status shapes, usage bar, tag, box, table, dialog or sheet.
3. Sidebar, bottom bar, Tasks.
4. Instances, Instance, Hosts, Host.
5. Create, Updates, Settings, Snippets, sign-in.
6. Files, VM screen, API keys.
7. `raw_values_test.dart` at 0, but for lines that say why; specs updated; this doc `active`.

## Tests
- Hub: order and paging over both tables, the limit of 10,000, interrupted jobs, a job and an update started by a key (not listed, and marked in the event), `403` for a key, a removed host, a database that can't be written.
- App: sidebar with 1, 4 and 5 hosts, offline and from 85%; pins; Tasks live, after `resync` and with older pages; each screen at 400, 840, 950 and 1600 px, light and dark, dense and not, without overflow.
- Existing tests change only where "Different from today" or a new layout says so. None is dropped.
- Screenshots of each screen beside the mockup, for Harumi to look at before the merge.

## Left to the builder
- Names of widgets and files, how pins are stored on each platform, how the hub queues its writes.

## See also
- [spec-frontend](spec-frontend.md), [spec-backend](spec-backend.md), [spec-api-keys](spec-api-keys.md), [spec-updates](spec-updates.md)
