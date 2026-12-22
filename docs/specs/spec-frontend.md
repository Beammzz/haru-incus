---
id: spec-frontend
type: spec
status: active
tags: [frontend, flutter, web, android, shell, oci]
updated: 2026-12-22
summary: Flutter app design for web and Android: screens, layout, live updates, terminal and OCI forms.
---

# Frontend (Flutter: web + Android)

## Context
- One codebase, two targets: web (served by the backend at `/`) and Android (Harumi's phone).
- Layout follows `incus-ui-canonical`, which Harumi likes: left sidebar, instance table, detail tabs.
  Copy the structure and calm look, not its logos or branding.
- Talks only to the backend's typed API ([spec-backend](spec-backend.md)), never to Incus.

## Stack
- `flutter_riverpod` (state), `go_router` (routes, deep links), `dio` (HTTP), `web_socket_channel`,
  `xterm` (terminal), `flutter_secure_storage` (Android token), `swagger_parser` (Dart client from `docs/reference/openapi.json`).
- Flutter isn't installed on the laptop. Add it to a Nix dev shell in the repo.
- Android package id: `dev.harumi.haruincus`.
- Builder: check that `xterm` renders and takes keyboard input in a Flutter web build before relying on it.

## Sign in
- Web: same origin, cookie session. Android: first launch asks for the server URL
  (default `https://incus.example.com`), then username, password, TOTP. The token goes in secure storage.
- Android's login request has `"bearer": true`, which makes the hub put the token in the response (and an Android sign-in with no token in the reply fails with an error). The web app leaves it out: it never sees the token, only the HttpOnly cookie.
- A `401` anywhere goes back to sign-in, except a wrong password or code (`bad_credentials`).
- Built: the server URL is a field on the Android sign-in form (https only: Android blocks cleartext); it and the token are stored after the first good sign-in.
  Every sign-in and sign-out starts a new session epoch: lists, filters and pending actions are read afresh, never carried over.
  While the stored session is checked (`GET /auth/me`) the app shows `/splash`; signed out, any route goes to `/login?from=<route>`.
- Web routes are hash URLs (`/#/instances`), so the hub only has to serve `index.html` at `/`.

## Screens
| Route | Screen |
|---|---|
| `/instances` | All instances. Columns: name, host, type (container / VM / OCI), status, IPv4, image. Filters: host, status, type. Search. |
| `/hosts` | Hosts with status, Incus version, agent version, arch, CPU load, memory, disk, instance count, last seen. "Add host" = name → token + install command to copy. |
| `/hosts/:h` | Host detail: info, stats, its instances, Shell tab, Updates tab (generations, update log, rollback). |
| `/updates` | Every host: running vs available version, Update / Update all, live log. Badge on the sidebar when updates exist. |
| `/hosts/:h/instances/:n?tab=` | Detail tabs: Overview, Snapshots, Log, Config (read-only in v1); Terminal comes with the shells. The tab is in the URL. |
| `/create` | New OCI container (see the create form below). "Linux image (container / VM)" comes with phase 5. |
| `/settings` | Registries, sessions (sign out), app info. |
- Overview: state, CPU/memory/disk, IPs, image, buttons (start, stop, restart, force stop, delete).
  An OCI container made here also has the Image card (see [OCI update and roll back](#oci-update-and-roll-back)).
- Instance page: opened from the name in the table or the whole card. The header (name, status, host, type, buttons) comes from the instance list, so it is there for an
  offline host too; the body then shows the last detail under "Out of date", or asks for the host to be online. A deleted instance shows "This instance no longer exists."
  - A swap (update, roll back) leaves the name missing for some seconds. After a read that found nothing, `instance.changed` makes one more, and the page comes back;
    after `instance.removed` it waits for the list's `instance.updated`, or reads again on a `resync`, which means that events were missed.
    A read that fails for another reason shows that error with Try again, not "no longer exists".
  - Overview shows CPU, memory and disks as bars (just the used amount when there is no known limit), then processes, uptime and facts. No history or graphs.
    Usage has no events, so it reads the detail every 5 s, only while the tab is on screen, the app in the foreground, the host online and the instance running.
  - Snapshots: create (name optional), restore and delete, both after asking. The list is read again on `instance.changed` and after every operation here.
  - Log: escape sequences stripped, opens at its end, Copy and Refresh. It loads when opened and on Refresh, never on events: reading a log can raise an event itself.
  - Config: values of `environment.*`, `cloud-init.*`, `user.user-data` and `user.vendor-data` are hidden until tapped, since they often hold passwords.
  - When a read fails, the old data stays under "Out of date" with the reason and Try again. Android's Back goes to the instance list.
  - Force stop is offered for every status but `Stopped`; a paused (`Frozen`) instance is force-stopped before a delete, like a running one.
  - Force stop asks first. Delete asks to type the name; a running instance is force-stopped first, and an ephemeral one is then already gone.
- One operation at a time per instance (`instanceActionsProvider`); jobs are followed in `lib/core/jobs.dart`.
  One confirmed while another runs isn't sent; a snack bar says so.
- Write buttons show a spinner until their job's `job.updated` arrives. Failures show the message.
- An offline host's rows are greyed out, show "last seen", and their actions are disabled. The rest works.

## OCI create form
- Route `/create`, opened by Create in the header of the Instances page. One scrolling column, at most 720 px wide.
- Host (online ones only; the only one is preselected), name, registry (`docker.io` preselected), image, tag (default `latest`),
  env vars, ports (host port → container port, TCP/UDP), volumes, optional entrypoint. Blank rows aren't sent.
- Pasting `ghcr.io/owner/app:1.2` or `docker.io/redis` into Image splits it into registry, image and tag. Create splits one that was typed, and the
  form shows the parts; if it has no tag, the tag field counts. A digest is refused.
- Volume: new (with a pool: `default`, else the first), existing (shows who uses it) or host path, each with a path in the container.
  Another host reads its pools and volumes again and clears the picked ones. A failed read offers a retry.
- Under Volumes, always: data outside a volume doesn't move to the new version on update.
- After the first Create the fields show their errors, by the hub's rules (`lib/features/create/data/create_form.dart`, [spec-backend](spec-backend.md#oci)).
- Env values, the entrypoint and a volume's source and path keep pasted line breaks, a trailing one too, so they are refused, never silently removed.
  Enter adds none: a single typed line break is dropped (`NoEnter` in `lib/features/create/widgets/rows.dart`).
- A host that goes offline stays picked, with everything typed; Create then shows the hub's error.
- A host path asks for a fresh 6-digit code first and says why (`lib/core/reauth.dart`); Cancel creates nothing. A wrong code clears the field and focuses it again.
- While the job runs, Create is disabled. "Downloading and creating…" shows once the hub has taken the create (`202`), only a bar before that. Success opens the instance; a failure shows its message and keeps the form.
  "created, but it didn't start" also offers to open the instance. Leaving the page doesn't stop the job; if it then fails, a snack bar says so.

## OCI update and roll back
- Image card, on Overview when the detail has `oci_image`: the reference, "Digest" with the first 12 characters of the running one, "Up to date", an "Update available" badge
  or why the check failed, "Check again", Update, and Roll back while the list has an instance on this host with `previous_of` equal to this name.
- Update asks first; with a kept version it also says that one is replaced. Roll back asks first.
- The registry limits how often it can be asked, so the update check is sent only: when Overview first shows the card while the page is open (opening the page again
  asks again), on "Check again", after an update or roll back started here, and once when `created_at` changes (replaced from another device).
  Never on other events, usage reads or tab switches.
- `new_for` = own name: the card says "An update is running, or was cut short.", with no check and no Update, and Roll back also without a kept version.
  `new_for` = another name: "Unfinished new version of <x>" under the name (list, cards, page); the card has no check and no buttons.
- A kept version shows "Previous version of <x>" under its name (list, cards, page). Its card has only "Restore as <x>", which rolls `<x>` back.
  What it asks follows what the hub's rollback does with `<x>` as it is (`lib/features/instances/data/version_question.dart`):
  - `<x>` without marks: as Roll back on `<x>`.
  - `<x>` has `new_for` = `<x>`: that unfinished new version is deleted, with its files outside a volume.
  - `<x>` is another instance with `previous_of` = `<x>`: finishes the rollback; `<x>` stays and this one is kept as `<x>-old`.
  - `<x>` is this instance: it stays `<x>`, and an unfinished new version is deleted.
  - `<x>` is missing: this version becomes `<x>` again. But for `<x>-new` while `<x>-old` has `previous_of` = `<x>`, `<x>-old` does, and this one is kept as `<x>-old`.
- While an update or rollback started here runs on `<x>`, the cards of `<x>` and its other version show only "Updating…" or "Rolling back…", since the marks change
  under way, and `<x>` itself gets no "Previous version of" line.
- The card's buttons are off, with the reason, while the host isn't online, the data is out of date or the instance list isn't loaded (without it, what gets
  deleted is unknown), and while another operation runs on the instance.
  A list whose last reload failed, or that is being reloaded after a `resync`, doesn't count as loaded; an event doesn't change that.

## Responsive layout
- Width ≥ 840 px: sidebar + table. Narrower: bottom navigation, instance cards instead of table rows.
- Detail tabs become a scrollable tab bar on phones.
- Create form, ports: when the form is narrower than 480 px, protocol and Remove are on one line and the two ports under it, so that their labels fit.

## Terminal
- One `xterm` terminal widget for instance shells and host shells (protocol in spec-backend). It sends `resize` on layout change.
- Host shell: if the server answers `reauth_required`, ask for a 6-digit code, then retry.
- Phone: an extra-keys row above the keyboard (Esc, Tab, Ctrl, Alt, ←↑↓→, `|`, `~`, `/`, `-`),
  pinch to change font size, screen stays on while the terminal is open, landscape allowed.
- A choice between exec shell (default) and text console. On exit it shows the code and a Reconnect button.

## Live updates
- An open instance page reads itself again on `instance.changed`, on `instance.updated` and when its host comes back online.
- One `/api/v1/events` socket per app session. Events refresh the matching Riverpod providers.
- On disconnect: a small "reconnecting" banner, retry with backoff (1 s doubling to 30 s), then refetch lists.
  The app turns a reconnect into a local `resync`; on `resync` it also asks `GET /jobs/{id}` about jobs it still waits for
  (a `404` there shows "finished, result unknown"). After every 3 failed upgrades in a row it asks `GET /auth/me`, so an
  expired cookie (the browser hides the upgrade's `401`) still reaches sign-in.
- Code: `lib/core/events.dart` (socket, bus), list providers in `lib/features/{hosts,instances}/providers/`.

## Theme
- Light and dark, following the system. Status colours: running green, stopped grey, error red, offline/stale amber.

## See also
- [spec-v1-overview](spec-v1-overview.md), [spec-backend](spec-backend.md), [spec-agent](spec-agent.md)
