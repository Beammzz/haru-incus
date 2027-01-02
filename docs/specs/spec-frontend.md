---
id: spec-frontend
type: spec
status: active
tags: [frontend, flutter, web, android, shell, oci]
updated: 2027-01-02
summary: Flutter app design for web and Android: screens, layout, live updates, terminal and create forms.
---

# Frontend (Flutter: web + Android)

## Context
- One codebase, two targets: web (served by the backend at `/`) and Android (Harumi's phone).
- Layout follows `incus-ui-canonical`, which Harumi likes: left sidebar, instance table, detail tabs.
  Copy the structure and calm look, not its logos or branding.
- Talks only to the backend's typed API ([spec-backend](spec-backend.md)), never to Incus.

## Stack
- `flutter_riverpod` (state), `go_router` (routes, deep links), `dio` (HTTP), `web_socket_channel`,
  `xterm_plus` (terminal, phase 4), `wakelock_plus` (screen stays on), `flutter_secure_storage` (Android token), `yaml` (reads cloud-init text), `swagger_parser` (Dart client from `docs/reference/openapi.json`).
- Flutter comes from the repo's Nix dev shell. An APK can't be built on an ARM Linux machine: Flutter ships no Android build tools for it ([guide-dev-setup](../guides/guide-dev-setup.md)).
- Android package id: `dev.harumi.haruincus`.
- `xterm_plus` (a fork with few users, so read its diff before each update), and not `xterm` 4.0.0: that one is from early 2024, imports the old `flutter/material.dart`, sends upper case for Alt + letter and pastes escape codes unfiltered.
  Checked in a web build under the hub's CSP (2026-12-22): it draws colours and box lines and takes typing, Enter, Tab, Esc, arrows, Ctrl and Alt.
- `wakelock_plus` on the web adds one script to the page, on the first connected shell: its own asset `no_sleep.js`, from the hub. It uses `navigator.wakeLock`, which needs HTTPS or localhost;
  without that it tries to play a `data:` video, which the CSP blocks: the screen then just goes off as usual.
- The web build has no monospace font, and the CSP blocks Google's, so JetBrains Mono (Regular and Bold, OFL) is bundled for the terminal, with its licence as an asset that is also in Flutter's `LicenseRegistry`.
- Thai and Japanese on the web, in the terminal and everywhere else: Flutter's web engine loads a font when a text has characters that no loaded one has. `web/flutter_bootstrap.js` has it do so from the hub
  (`fontFallbackBaseUrl: 'fonts/'`), so the CSP stays as it is. Android uses the system's fonts.
  - `web/fonts/` has the files the engine asks for, unchanged from Google (WOFF2, OFL): Noto Sans Thai (one file, 21 kB) and Noto Sans JP (124 pieces of 23 kB on average, and the whole font, 2.2 MB, only for `Ⅲ` and the like).
    4.8 MB in the build; a short line of Japanese loaded 67 kB. They aren't in `assets/`, so the APK doesn't grow. Their licences are assets, and in `LicenseRegistry` on the web.
  - Their names are fixed in the engine: after a Flutter update run `dart run tool/fallback_fonts.dart`. `test/core/fallback_fonts_test.dart` fails until then.
  - The engine picks the font for Han characters by `navigator.language`, so the bootstrap sets that to `ja`; otherwise an English or Thai browser asks for the Chinese fonts, which the hub doesn't have. The app's locale comes from `navigator.languages`, which stays.
  - The engine gives up on fonts for good when ten have failed before one has worked, which a screen with emoji is enough for. So the app loads the Thai one at the start (`lib/core/fallback_fonts.dart`).
  - Not taken: one Japanese font as an asset (over 2 MB at every start, and in the APK), and pieces loaded by our own code (the engine does that already).
  - Emoji, braille, Korean and other scripts still show as boxes, and the hub answers `404` for their fonts. Another one is a line in `_families` of `tool/fallback_fonts.dart`, and its licence.

## Sign in
- Web: same origin, cookie session. Android: first launch asks for the server URL
  (default `https://incus.example.com`), then username, password, TOTP. The token goes in secure storage.
- Android's login request has `"bearer": true`, which makes the hub put the token in the response (and an Android sign-in with no token in the reply fails with an error). The web app leaves it out: it never sees the token, only the HttpOnly cookie.
- A `401` anywhere goes back to sign-in, except a wrong password or code (`bad_credentials`).
- Built: the server URL is a field on the Android sign-in form (https only: Android blocks cleartext); it and the token are stored after the first good sign-in.
  Every sign-in and sign-out starts a new session epoch: lists, filters and pending actions are read afresh, never carried over.
  While the stored session is checked (`GET /auth/me`) the app shows `/splash`; signed out, any route goes to `/login?from=<route>`.
  If the hub can't be reached or fails then, that is no sign-out: `/splash` says why, with "Try again", and on Android with a way to the sign-in form, where the server can be changed. The token is kept, but never sent to another server.
- "Sign out" on the web needs the hub, as only it can end the cookie: if it doesn't answer, the app says "Still signed in: …" and stays. Android forgets its token either way.
- Web routes are hash URLs (`/#/instances`), so the hub only has to serve `index.html` at `/`.

## Screens
| Route | Screen |
|---|---|
| `/instances` | All instances, with "n of m" when filtered. Columns: name, host, type (container / VM / OCI), status, IPv4, image (from 950 px). Filters: host, project, status, type. Search. |
| `/hosts` | Hosts with status (offline: "last seen …" below it), CPU, memory and disk as bars, instance count and, from 950 px, Incus version, agent version and arch. "—" for the CPU if the agent is older. Without numbers while offline. "Add host" = name → token + install command to copy; only Done closes that, as it is shown once. |
| `/hosts/:h?tab=` | Host detail: Overview (the host's instances; CPU, memory, disk and CPU load while it is online; the Hosts page's facts; Power card with Reboot and Shut down; and "Remove host", which asks to type the name and for a fresh code), Shell (with Pop out on web), [Files](#files) and Updates (status, last log, generations, roll back, [cleanup](spec-updates.md#cleanup)). |
| `/dashboard` | What needs attention, each leading to its page; CPU, memory, network and (where reported) battery of every host as graphs or a table, over 5 minutes to 90 days; the instances that use the most ([spec-redesign-metrics](spec-redesign-metrics.md#dashboard)). |
| `/updates` | Every host: available updates, Preview, Update, Reboot, live log; Check now and Update all. A badge in the navigation counts the hosts with updates ([spec-updates](spec-updates.md)). |
| `/hosts/:h/instances/:n?project=&tab=` | Detail tabs: Overview, Snapshots, Terminal, [Files](#files), Log, [Config](#editing-an-instance). The tab is in the URL; `tab=terminal&view=screen` starts on a VM's screen. Running instances offer an RDP button ([spec-rdp-gateway](spec-rdp-gateway.md)). |
| `/popout/hosts/:h/shell`, `/popout/hosts/:h/instances/:n` | Standalone chromeless pop-out window (web) for a host shell or an instance Shell / Console / VM Screen (`?project=&view=`). |
| `/hosts/:h/edit`, `/hosts/:h/instances/:n/edit` | The editor of a text file (`?tab=files&path=<folder>&file=<name>`), see [Files](#files). |
| `/hosts/:h/instances/:n/yaml?project=` | The instance as YAML ([Editing an instance](#editing-an-instance)). |
| `/storage?tab=&host=` | Volumes, ISOs and buckets of every host ([Storage and networks](#storage-and-networks)). |
| `/networks?host=` | The networks of every host. |
| `/profiles?host=` | The profiles of every host ([Profiles](#profiles)). |
| `/hosts/:h/profiles/:p?project=` | One profile; with `/yaml` behind the name, as YAML. |
| `/images?host=` | The images every host keeps ([Images](#images)). |
| `/projects?host=` | The Incus projects of every host ([Projects](#projects)). |
| `/create` | New OCI container, Linux container or VM (see the create forms below). |
| `/settings` | Account and sign out, how long the history of the Dashboard is kept and the export for Prometheus, app info. Leads to the [API keys](#api-keys) and [Snippets page](#snippets-page). |
| `/settings/keys` | API keys: name, on/off switch, hosts, end date, last use. "New key" creates one and shows its token once. |
| `/settings/keys/:id` | One API key: on/off, hosts, end date (Extend), permissions per area, New secret, Delete and recent activity. |
| `/settings/snippets` | Saved cloud-init snippets, by name. |
| `/settings/snippets/new`, `/settings/snippets/:id` | A new or a saved snippet in the editor. |
- Host page: opened from the name in the table or the whole card on a phone; Hosts stays highlighted, and Android's Back goes to the Hosts page.
  On a phone its Overview has rows to Storage, Networks, Profiles, Images and Projects, with this host picked.
  An unknown host, or one removed while its page is open, shows "This host no longer exists.", which closes its shell. A host's instances are links to their pages.
- Instances table: a press on a column's name sorts by it, a second one turns it round. Names, addresses and images are in the monospace font. The main IPv4 address shows (without one, the first that isn't internal), the rest as "+n" with a tooltip; internal ones aren't counted. A search for another address shows that one, with its interface.
  Phone rows have no buttons, so none is pressed while scrolling. When nothing matches, "Clear filters" resets the search and all filters.
- Several instances at once: checkboxes in the table, with one for all rows shown. On a phone a long press starts selecting, then a tap selects; Back ends it.
  A bar over the table (on a phone below the list, so that no row moves) has Start, Stop, Restart, Pause, Resume and Delete, each with the number of selected ones it fits; it is off at 0. Start leaves out kept and unfinished versions.
  One that a filter hides, whose host goes offline or that something runs on is no longer selected. What was asked about is looked at again before it is sent, so one that left the list meanwhile isn't touched.
  Stop and Restart ask once with the names. Delete also says which run and are force-stopped, and asks to type how many. Each instance is its own job through the same endpoints as by itself, all sent at once; one message at the end, "Stopped 2 of 3. db1: Instance is busy".
- The app says "Paused" for Incus's status `Frozen`.
- Overview: usage and image on the left, network and details on the right; one column on a phone. Network lists each address with its interface, the tag Main, NIC or VPN, and a button to copy it, the main one first.
  Internal addresses (`docker0`, `br-*` and `veth*`, see [spec-backend](spec-backend.md)) are folded as "n internal bridges": nothing outside the instance can reach them.
- Projects ([spec-projects](spec-projects.md)): an instance is its host, project and name (`InstanceRef`); `default` is never written, neither in the URL nor in a request or a pin.
  One of another project has that name as a label wherever it is listed. The filter, and the project of the create form, are there once an instance is in a second one.
- Buttons in the header: start; or resume and stop when paused; or stop, restart and RDP (for running instances; opens the Remote Desktop dialog from [spec-rdp-gateway](spec-rdp-gateway.md); a phone has restart in the menu). The "…" menu has the rest: pin to the sidebar (wide only), pause, force stop, [publish as image](#images), [rebuild](#rebuild), rename, copy, move to pool, migrate to host, export, delete.
  An OCI container made here also has the Image card (see [OCI update and roll back](#oci-update-and-roll-back)).
- Instance page: opened from the name in the table or the whole row. The header (name, status, host, type, buttons) comes from the instance list, so it is there for an
  offline host too; the body then shows the last detail under "Out of date", or asks for the host to be online. A deleted instance shows "This instance no longer exists."
  - A swap (update, roll back) leaves the name missing for some seconds. After a read that found nothing, `instance.changed` makes one more, and the page comes back;
    after `instance.removed` it waits for the list's `instance.updated`, or reads again on a `resync`, which means that events were missed.
    A read that fails for another reason shows that error with Try again, not "no longer exists".
  - Overview shows CPU, memory and disks as bars (just the used amount when there is no known limit), then processes, uptime and facts. No history or graphs.
    Usage has no events, so it reads the detail every 5 s, only while the tab is on screen, the app in the foreground, the host online and the instance running.
  - Snapshots: an Automatic snapshots schedule summary card (linking to Config → Snapshots), inline create with optional name and expiry (`Never`, `1 day`, `7 days`, `30 days`, `Custom`), multi-select checkboxes for bulk delete (`Delete N`), and per-snapshot actions for Restore, Edit (rename and expiry), Copy from snapshot, [Publish as image](#images) and Delete. The list is read again on `instance.changed` and after every operation here.
  - Log: escape sequences stripped, opens at its end, Copy and Refresh. It loads when opened and on Refresh, never on events: reading a log can raise an event itself.
  - Config: see [Editing an instance](#editing-an-instance).
  - When a read fails, the old data stays under "Out of date" with the reason and Try again. Android's Back goes to the instance list.
  - Force stop is offered for every status but `Stopped`; a paused (`Frozen`) instance is force-stopped before a delete, like a running one.
  - Force stop asks first. Delete asks to type the name; a running instance is force-stopped first, and an ephemeral one is then already gone.
- One operation at a time per instance (`instanceActionsProvider`); jobs are followed in `lib/core/jobs.dart`.
  One confirmed while another runs isn't sent; a snack bar says so.
- Write buttons show a spinner until their job's `job.updated` arrives. Failures show the message.
- An offline host's rows are greyed out, show "last seen", and their actions are disabled. The rest works.

## Editing an instance
Why and how: [spec-instance-editing](spec-instance-editing.md). `lib/features/editor/`. The Config tab is `EditorSections` over an `EditorTarget`, so the pages of profiles can use it.
- Sections: General, Devices (collapsible sub-filters: Disk, Network, GPU, Proxy, Other), Resources, Security, Boot, Snapshots (`snapshots.schedule`, `snapshots.schedule.stopped`, `snapshots.expiry`, `snapshots.pattern`), Environment, Cloud-init, "Other settings" (keys without a form) and "Edit as YAML".
  On wide screens a left section sidebar shows one section at a time (like `incus-ui-canonical`); on narrow screens horizontal chips switch sections.
  A value that only a profile gives says "from a profile". Values of `environment.*`, `cloud-init.*`, `systemd.credential*`, `smbios11.*`, `user.user-data` and `user.vendor-data`
  are hidden until tapped, since they often hold passwords; so are the variables in the Environment form.
- What is read for the editor, and the YAML, can hold passwords: it stays in memory, only while the tab or page is open, and is never logged or stored.
- Everything is off while the host is offline, and on a kept or unfinished version of an OCI update.
  While what can be edited couldn't be read (an offline host, an agent that is too old), the tab shows the config and devices of the instance's detail, read only, with the reason.
- A form sends only what was changed, with the version it started from, and follows its job like the storage dialogs; the code is asked for when the hub wants one.
  After every write, also the limits form and volume attach and detach, the instance is read again.
  Refused because it changed meanwhile, or a failed job: the message stays in the form, which reads again and keeps what was changed, so Save can be pressed again.
  A field that someone else changed too is named under the form with what it is now (profiles: the whole list; a variable or cloud-init: the name only), as Save replaces it.
  A field put back to what it was counts as unchanged and takes the newer value.
- The Environment form checks only the names that are added or renamed, so one made outside the app doesn't block it.
  A GPU that is picked by vendor, product or ID has nothing picked in its form; Save (or Override) is off until "All GPUs" or one is picked.
- Devices: one row each with the profile it is from. Own: Edit, Remove (a volume: Detach, an ISO: Eject). Of a profile: "Override" and "Remove from this instance".
  Taken away, it can be restored. A type without a form is listed with its properties; so is a proxy that listens inside the instance.
  The root disk is changed under Resources, and can't be taken away. Add refuses a name that any device has.
  The forms of a GPU, here and in `/create`, tell every GPU of the host: those on PCI to pick; a single built-in one (a phone's) in place of "All GPUs", as `Built-in GPU (<driver>)`;
  other built-in ones in a note. A card that doesn't render (`simple-framebuffer`) is no GPU. With none that the instance can use (a VM can't have a built-in one) a note says so and it can't be added.
  They aren't picked by Incus's `id`, as the number of a card can change when the host starts. An older hub doesn't tell built-in ones: `/create` then asks for a PCI address if it has no cards.
  A network card's form lists the networks of the instance's project. A disk without a path and a GPU that is only a part of a card have no form.
  A switch whose value is neither on nor off is shown as it is (`last-state` as "Last state", which Autostart also offers).
- YAML page: the field is what the hub gave, Save is there for a changed text. A refusal shows above the text, which is kept.
  After "changed meanwhile", "Keep my text" takes the new version and shows it read only beside the field (under it below 720 px), so that
  the next Save replaces it; "Read again" replaces the typed text, after asking. Refused as changed again, what stood beside the field goes, to be asked for anew.
  Leaving with changes asks, on the web also a close or reload of the page.

## Profiles
Why and how: [spec-profiles](spec-profiles.md). `lib/features/profiles/`.
- List: as that of networks, read per host (`profilesProvider`), again on `profiles.changed` and when a `profile.*` job of the host ends.
  Name, host, project (once one isn't `default`), description, devices, used by. The name, or the card on a phone, opens the profile.
- "Create profile": host, project, name, description. A project is offered if the list has a profile of it, as one with profiles of its own has its `default`.
  Then the new profile's page. A name the hub refuses is said in the dialog.
- A profile's page: "Used by" with the instances of every project, each leading to its page, then the [editor](#editing-an-instance) over a `ProfileTarget`.
  Off the editor's rules for an instance: no profiles under General; Resources has an Edit for memory and CPU limit (free text) instead of "Change limits" and "Change disk size";
  volumes and the root disk have no buttons (YAML); settings of containers and VMs are both there; a `none` device "takes away one of an earlier profile".
- Before any save of a profile that instances have (form, device, removal, YAML) who has it is read again, they are listed and it is asked. Cancel sends nothing and keeps what was typed; if they can't be read, nothing is sent.
  The save carries the `used_by_digest` of that very read (also after a code is asked for). Refused because other instances have it
  by then, what was typed stays, "Used by" is read again, and the next save lists them and asks.
- A job that fails with "profile change still saved" (Incus saved the profile, some instances couldn't take it) or "may not have the
  change yet" (cut off after 30 s) is never told as not saved. One cut off may also not be saved, so nothing typed is dropped for
  it: the YAML page keeps the text, shows what it is now beside it and takes that version (if it can't be read, the text stays
  unsaved), and every form stays, that of a new device too.
  After "profile change still saved" a form stays with the message and nothing left to save; that of a new device closes and the message is said
  below the pages. The YAML page reads the YAML again, as after a save, and shows the message. A removal shows either message as it is. On the YAML page and below the pages a long message is at most a fifth of the screen high and scrolls.
- Left while who has it is read (a cancelled form, another page), nothing is sent or asked.
- Menu: Copy (a new name), and, but for `default`, Rename and Delete. Delete is off while an instance has it, and asks to type the name. The code is asked for when the hub wants one.
  After a copy or rename the page of the new name opens, after a delete the list; not if another page is open by then.
- Offline host: everything is off, what was read stays. One that was deleted or renamed elsewhere says "This profile no longer exists."
- The sidebar has Profiles under Networks. A phone reaches it from a host's Overview, and marks Hosts in the bottom bar; Back leads to the list.

## Images
Why and how: [spec-images](spec-images.md). `lib/features/images/`.
- List: read per host (`imagesProvider`), again on `local_images.changed` and when an `image.*` job of the host ends, a failed one too: Incus sends no event for a delete
  of an image that another project has as well, or for a publish whose name failed. Name (the aliases, else 12 characters of the fingerprint), host, project (once one
  isn't `default`), description, type (OCI, VM or Container, "· cached"), architecture, size, created. A hub from before images says to update it.
- Menu: Create instance (not for OCI; off for another architecture, with the reason), Edit (names and description), Download, Delete (asks first).
- A new name is 1 to 63 of letters, digits, `-`, `_`, `.`, `:` and `/`, from a letter or digit to one, without an empty, `.` or `..` part between slashes.
- "Upload image": host, project, one file or two (the metadata, then the root file system or VM disk, and which of both it is), name, description. A project is offered if it
  has images or things of its own. A taken name is refused before anything is sent. The dialog says how long it takes and that it has to stay open; leaving asks.
  - The code is asked for before sending (`fresh` of `GET /auth/me`): a browser that is still sending may not hear why the hub refused.
  - The files go as one body, read in pieces (`DeviceFiles.sendParts`). Once the hub has it, "The host is making the image" and the dialog can be closed.
- Download: the code, then the image's files, one or two, each with its own Download (`DeviceFiles.save`).
  - Web: the app first asks for the file as far as the status, so that a refusal is said and not saved as the file; then the browser downloads it, and shows a cut one as failed.
  - Android: the app writes the file. A refusal and a cut are said, and no half file is left (unless the system kills the app during the download, in which case the partial file stays under its chosen name).
- "Publish as image" (the instance's "…" menu, or a snapshot's row): from "As it is now" (only a stopped instance) or a snapshot, a name and a description. It says that the image holds
  all files, passwords too. What the hub refuses meanwhile is shown as any other refusal.

## Rename, copy, move, migrate, export and import
- An instance's "…" menu: Rename, Copy, Move to pool (only with two or more pools), Migrate to host (when another online host exists) and Export. Rename and Move are off while it
  runs, and for a kept or unfinished version, with the reason. Pins follow a rename: the job doesn't say the new name, so the app keeps it.
- "Copy": name, project, pool, with or without snapshots (or from a specific snapshot when opened from a snapshot's row), and each own device that the copy would share (volume, host path, port,
  host hardware, a card on a physical network), none ticked. It says that what profiles give comes along, and that a copied
  snapshot brings left-out devices back. What the hub refuses (snapshots too) stays in the form.
- "Migrate to host": target host (another online host), destination name, project, pool, with or without snapshots, and an optional "Delete source after transfer (move)" toggle (requires the source to be stopped and without sibling OCI update versions). Asks for a fresh 6-digit code and notes that attached custom volumes are not included.
- "Export": says that attached volumes aren't in the file. A fresh code is asked first (`ensureFresh`), then `DeviceFiles.save`:
  the browser downloads it; Android shows the bytes so far.
- "Import" (on Instances): file, host, project, name, pool, with the upload time. It says that volumes and host ports named in
  the file are shared with whatever uses them. The file is streamed (`sendParts`); leaving asks; then the job can be left to Tasks.

## Projects
Why and how: [spec-projects](spec-projects.md). `lib/features/projects/`. The list works as those of Storage and networks: read per host (`projectsProvider`), again on `projects.changed`, and when a `project.*` or `instance.move` job of the host ends.
- Columns: name, host, description, separate, instances, memory, CPUs, disk. The last three say how much is given out ("2.0 GiB of 3.0 GiB", or "2.0 GiB, no limit"), with a bar when there is a limit.
- Create: host, name, description, "Keep separate". Edit: the description. Delete asks to type the name; it is off, with the reason, for `default` and while something is in it.
- An instance's Overview has its project and "Move to project", off while it runs. A move that gives it more access to the host asks for the code, then is sent again. After the move the page goes to the new address, unless another page is open by then. A kept or unfinished version says that it moves with its instance.
- Limits (menu; `LimitsDialog`, `data/limits_form.dart`): memory, CPUs and disk of the project, then those of each instance. Below each limit of the project is what is given out as one types; Save is off, with the reason there,
  while an instance has none or the sum is over. Only what was changed is sent, so a limit set by hand outside of the hub's ranges stays.
- An instance's Overview has a Limits card (memory, CPUs, as in its config). "Change limits" is the same form for that one, with what its project gives out. Not on a kept or unfinished version.
- `404` on the list means a hub from before projects: the page says to update it. From such a hub instances have no project, and Overview has no Project card.
- The create page offers the empty projects too, once they are read. Below a picked project with limits it says what each instance in it needs.

## Storage and networks
What they are for and what comes next: [spec-storage-networks](spec-storage-networks.md). `lib/features/storage/`, `lib/features/networks/`. No new provider outlives a page.
- Columns. Volumes: name, host, pool, kind, size limit ("No limit"), used by. ISOs: name, host, pool, size ("—" if Incus says none), used by. Buckets: name, host, pool, size limit, keys, address ("—" while S3 gives none).
  Networks: name, host, type, IPv4, IPv6, managed, used by. The addresses of an unmanaged network are "—": Incus doesn't say how it is set up.
- Over the volumes, each pool with its driver, a bar and "used of total"; "—" and no bar when Incus can't say.
- Tab and host filter are in the URL. A table from 840 px, else a card per row (`shell_layout/widgets/host_list_page.dart`, for both pages).
- Each online host is read by itself (`storageProvider`, `networksProvider`): a slow or failing one never holds up the others. A failed one says "Couldn't load <host>: …" with "Try again" over the rows.
  Hosts that aren't online aren't asked and are named: "Not shown: phone-2 is offline". "No volumes yet." only once every host asked has answered.
- A host is read again on `storage.changed` or `networks.changed`, on `resync`, when it comes online, and when one of its instances changes or goes
  (`instance.changed`, `instance.removed`: who uses what; not on `instance.updated` or `host.stats`).
- One read per host at a time; events during it make one more. The rows stay meanwhile, and after a failed one (`lib/core/host_read.dart`).
  Networks also when a `network.*` job of the host ends, in case the event is lost.
  Storage also when a job `s3.set`, `network.update`, `network.delete`, `volume.attach` or `volume.detach` of the host ends, as these raise no `storage.changed`,
  and when an `iso.download` or `iso.import` ends, in case the event is lost.
- "Create volume" (Volumes tab): host, pool (`default`, else the first), name, Filesystem or Block, size in MiB or GiB. A block volume needs a size; a filesystem's empty one is no limit.
  Offered only once an online host has answered with a pool.
- Each volume has a menu. What can't work is off and says why:
  - Attach: a filesystem to any instance of the host at a path, a block volume only to a VM and only while nothing uses it.
  - Change size: a filesystem's limit up, down or away, a block volume only up. Saved unchanged, nothing is sent.
    Sizes go over 2^31 bytes: no bit shifts on them, the web cuts those to 32 bits.
  - Rename: off while a running instance uses it.
  - Of a separate Incus project it goes only to the instances there; one of `default` to those of every project that isn't separate. An instance outside of `default` is `media/web` in "used by".
    A Project column shows, here, for ISOs and for buckets, once one is outside of `default`.
  - Delete: off while an instance or profile uses it; asks to type the name.
- An instance's Overview has a card Volumes (only if it has any): name, pool and path (or the kind), and Detach (for an ISO: Eject), which asks. One that a profile has says "from profile <name>" instead.
  Which it is comes from the device's `profile` in the hub's detail. Detach is off on an offline host; if the device changed while the question was open, nothing is sent.
- Create, change and attach dialogs stay open, with what was typed and the fields off, until their job succeeds. Once the hub has taken it they can be closed; a failure then shows in a snack bar, as one of Delete and Detach does.
- "Add ISO" (ISOs tab): From a link or Upload, then host, pool and name. Only online hosts that can run VMs are offered (`vms` of the host's options).
  - From a link: an `http` or `https` address and an optional SHA-256 (64 hex digits). The dialog stays as the others do.
  - Upload: the file gives the name (without `.iso`, made a valid volume name), which can be changed. "About 35 min for 6 GB from outside your network" follows the file's size, at 2.9 MB/s.
    A file larger than the pool's free space, and a name the pool has, are refused in the form.
- An upload shows the transfer dialog of Files. Cancel, Back and closing or reloading the browser's tab ask first (`askBeforeUploadLostProvider`), and the screen stays on.
  A cut one says "The upload stopped. Nothing was kept." If it broke after the whole file was sent, it says to look in the list instead, as the host may have it. With all of it sent, the question says that the host may still keep it, and Stop says to look in the list too.
  The hub's own refusals are shown as they are. No time limit while sending; after the last byte, Android waits 5 minutes for the answer.
- Over the ISOs, "Being added": the running `iso.download` and `iso.import` tasks with their progress, so also after closing the dialog or a reload.
  A success goes; a failure seen there says why until dismissed, also after leaving the tab, but not past the session.
- An ISO's menu: Attach (to a VM that doesn't have it), Rename, Delete, and "Eject from <VM>" for each that has it, under the device's own name.
  One that a profile gives can't be ejected, and says so. If Incus refuses while the VM runs, its message is shown, then "Stop <VM> first." (the Overview card too); not when the hub is why the job failed, as with a lost link.
  "Eject from" is off while its job runs. If a profile gives the VM the ISO as well, a snack bar says that it still has it.
- A job's failure said in a snack bar stays until closed, as the hub's message can end with S3 being off. A failure clears at once whatever message is showing, a later snack bar takes the failure's place, and a sign-out or a new session clears it (`core/app_messenger.dart`);
  a failure that comes after the session ended isn't said at all. A failed `s3.set` or `network.*` task is not cut to one line on a phone.
- Buckets (Buckets tab): "Create bucket" (host, a pool that can have buckets, name, size limit). Menu: Keys, Copy address (off while S3 gives none), Change limit (saved unchanged, nothing is sent), Delete (asks to type the name).
- Keys dialog: the list is read when it opens, then only what is done there changes it. Each key has its role and access key, with Copy, "Show secret" and Delete (asks).
  - While a create or delete is under way the dialog can't be closed (Close, Back, a tap beside it). A create or delete that got no clear refusal reads the list again, as it may have been done.
  - Creating a key and showing a secret ask for a code if the hub wants one. A new key's secret is shown at once. A failed create keeps the typed name.
  - A secret is only in the dialog's state: gone when it closes or the session ends. An answer that can't be read is never quoted in the error.
- Over the buckets, a card "S3 on <host>" for each host that answered (`storage/widgets/s3_card.dart`): its state, "Turn on", "Change" or "Turn off".
  - After the question, Turn off and Change are off until the job ends. With LAN and NetBird, the card says so while the networks for the bridges' lines are being read or couldn't be.
  - A broken address is said in the error colour, "Incus may not start again with this address", with only "Turn off". Turn off asks; if S3 changed meanwhile, nothing is sent.
  - The dialog offers "This host's instances" (default when turning on) and "Also LAN and NetBird" (asks for a code). With no managed bridge with an IPv4 the first isn't offered, and it says why; with several the bridge is picked.
  - The host's flake line for the firewall, with the port of the address there is: for the bridge; for LAN and NetBird one per bridge and a commented one for the other interfaces. A name that is no plain Nix identifier is quoted.
  - "Copy certificate" (the PEM as it is) and the `/etc/hosts` line: the bridge's address and the host's name, or `<the host's address>` for LAN and NetBird.
- Networks: "Create network", and Edit and Delete in the menu of a managed one (Edit only for a bridge). An unmanaged one says "Not managed by Incus" instead.
  - IPv4 and IPv6 are each "Automatic (a new subnet)", "Own address" or "Off", with NAT, DHCP and its ranges. An edit starts from "Own address" with what the bridge has, as `auto` makes Incus take a new subnet.
  - Only what was changed is sent: the description, and a family as a whole; nothing changed sends nothing. If that changed on the host while the form was open, it says so and sends nothing.
  - The form checks only plain mistakes in what was typed; the hub decides.
  - Before Save it names the instances and profiles that use the bridge and that they can lose their connection, and lists the other settings, which it doesn't change.
  - With S3 on this bridge, a new address says "S3 moves to the new address"; none, or an IPv6 one without a host part, says that S3 is turned off. Another prefix alone says nothing. While S3's state isn't read, it says that.
  - Delete is off while an instance or profile uses it; asks to type the name, and says if S3 is on it, or that S3's state couldn't be read.
- On a phone both mark Hosts in the bottom bar. Back, and the arrow, lead to the picked host's page, or to the Hosts page.

## Create page
- Route `/create`, opened by Create in the header of the Instances page. Guided step-by-step wizard showing one section at a time (`Basics`, `Source`, `Resources`, `Profiles & network`, `Storage & devices`, `Environment` or `Cloud-init` — omitted for VMs from an ISO, `Advanced`, `Review`).
  - Wide layouts (`>= 720 px`) show a left vertical step rail (`WizardStepRail`) with live per-step summaries, completion checkmarks and error marks beside the scrolling step body (at most 720 px, or 1080 px when Cloud-init is on); narrow layouts show a compact top progress bar and clickable horizontal step chips (`WizardStepBar`).
  - `Cancel`, `Back`, `Next` and `Create`, plus the progress bar and any errors, stay in a pinned bar at the bottom (wrapping cleanly on phones and scrolling with the form below 320 px height). `Create` becomes available early once required fields are filled so optional steps can be skipped, and is the primary filled button on `Review`. Submitting with errors highlights errored steps and jumps to the first step with an error.
  - All three modes share optional `description`, ordered multiple `profiles` (add, reorder, remove), `extra_devices` (existing volumes, host folders, extra network cards, port forwards, GPUs via `ExtraDeviceDialog`), boot & security settings (`boot.autostart*`, `security.nesting`, `security.privileged`, `security.protection.delete`, `security.secureboot`), and arbitrary raw `config` keys (refusing hidden `volatile.*`, `image.*`, `user.incusui.*`).
  - `Review` summarises every section with `Edit` jump links and shows a host-access notice when a fresh 6-digit code will be asked for.
- Mode cards on Step 1 (`Basics`): App image (OCI), Linux container and Virtual machine. The page keeps host, name, description, extras, mode and step; each kind keeps what was typed in its own fields.
- "Virtual machine" is off on a host that can't run VMs, with the reason. If it was picked and the host changes to such a one, the mode becomes Linux container and a line says why.

### OCI form
- CPUs and memory are optional, as in the Linux form (`ComputeFields`, `ComputeLimits`); empty is the profile's limit.
- Host (online ones only; the only one is preselected), project (`default`; another one can have other volumes, networks and profiles, so those are read and picked again), name, registry (`docker.io` preselected), image, tag (default `latest`),
  env vars, ports (host port → container port, TCP/UDP), volumes, optional entrypoint. Blank rows aren't sent.
- Pasting `ghcr.io/owner/app:1.2` or `docker.io/redis` into Image splits it into registry, image and tag. Create splits one that was typed, and the
  form shows the parts; if it has no tag, the tag field counts. A digest is refused.
- Volume: new (with a pool: `default`, else the first), existing (shows who uses it) or host path, each with a path in the container.
  Another host reads its pools and volumes again and clears the picked ones. A failed read offers a retry.
- Under Volumes, always: data outside a volume doesn't move to the new version on update.
- After the first Create the fields show their errors, by the hub's rules (`lib/features/create/data/create_form.dart`, [spec-backend](spec-backend.md#oci)).
- Env values, the entrypoint and a volume's source and path keep pasted line breaks, a trailing one too, so they are refused, never silently removed.
  Enter adds none: a single typed line break is dropped (`NoEnter` in `lib/core/form_fields.dart`).
- A host that goes offline stays picked, with everything typed; Create then shows the hub's error.
- A host path asks for a fresh 6-digit code first and says why (`lib/core/reauth.dart`); Cancel creates nothing. A wrong code clears the field and focuses it again.
- While the job runs, Create is disabled. "Downloading and creating…" shows once the hub has taken the create (`202`), only a bar before that. Success opens the instance; a failure shows its message and keeps the form.
  "created, but it didn't start" also offers to open the instance. Leaving the page doesn't stop the job; if it then fails, a snack bar says so.

### VM from an ISO
- Under Virtual machine, "Image | ISO" (Image first). ISO shows, in place of the image list and cloud-init: the host's ISOs, Secure Boot (on) and Windows (off).
  Limits, profile and network are the Linux form's and stay; a request has only the fields of its own kind (`create/data/iso_form.dart`).
- An ISO and a disk size are required. Another host keeps the picked ISO only if it has one of that name in that pool. Create waits for the ISOs and the host's options.
- Windows says that it has no driver for the VM's disk, and offers "Add the driver ISO" (the Add ISO dialog, name `virtio-win`); it is attached to the VM afterwards, under Storage, ISOs.
  A host without an ISO offers "Add an ISO".
- Success opens the VM's screen (Terminal tab), where the installer is.

### Linux form
- What it is for and how it goes on: [spec-create-linux](spec-create-linux.md).
- The image list is read only when a Linux mode is picked, so the OCI form never waits for it. A failed read offers a retry. Create is off until the list and the host's options are there.
- "On this host" comes above the image server's list: the host's [images](#images) for the mode and its architecture (`arm` is `armv7l`), without OCI ones. A project has its own if it has any;
  else none if it has things of its own, else those of `default`. One can be picked while the image server doesn't answer, and goes out as its fingerprint with `local`.
  Cloud-init can be switched on for it; picking one that doesn't say it has cloud-init switches it off, and switching it on then warns.
- The picker lists only images for the mode ("Debian 13 (trixie)"; the variant behind when it isn't `default`). All words of the search must be in the title or an alias. On phones it fills the screen.
- Another host or mode keeps the picked image if it is there and fits, else clears it. A profile or network that the host lacks goes back to `default` and "As in the profile".
- Limits are whole numbers and only sent when given; memory goes out in MiB. A hint says what empty means.
- Cloud-init is a switch, off at first; it can be turned on only for an image with `cloud_alias`, which is then sent as `alias`. Picking one without it turns it off and says why; without
  an image it stays as it was. The text is kept in both cases. While it is on, the page is at most 1080 px wide.
- The editor (`lib/features/cloud_init/`) shows one text as fields and as YAML: side by side when it is at least 720 px wide, else as two tabs.
  - The side that is typed in is never rewritten. A field's edit moves the cursor of the YAML along with the text; a field changes only when the text has another value than it shows.
  - One line above both says what is wrong: a refused change, else what Create found, else why the YAML can't be read. While it can't, the fields keep their last values and are off; a text that
    never could be read has no fields.
  - A field that was emptied and is typed in again gets its key back where it was, with its comments, as long as nothing else was edited in between.
  - A key in another form turns off only its own field. A refused change puts the field back and says why.
  - "Add setting" opens a searchable list, `settings` in `data/settings.dart`. A setting with a field shows it while its key is in the text, or while it was added or emptied and is still blank.
    On/off starts as on and a choice as its first value, both written at once; the others are written when something is typed. An example goes to the end of the text, is selected, and on a phone the YAML tab opens.
    `CloudConfig.insert` refuses it where it would change or break the text.
  - The x of such a field removes its key and asks first if it has more than one value.
  - A command that is a list in the YAML is locked. A command pasted with several lines stays one command. In a file, each field changes only its own key, an encoded content is locked, and empty permissions aren't written (cloud-init takes `0644`).
  - `Setting.limit` says on which systems a setting works: a line under its field, or above the YAML for a key without one, and in the list without an image or with a system that isn't in `imageSystems`. Else the list leaves out those that don't work there.
  - Above the YAML a line names the keys that aren't in `knownKeys`.
  - After a change of the list, or a new cloud-init release: `tool/check_cloud_init.py` compares it with cloud-init's schema and modules (how to run it is in the file).
  - Several lines pasted into a row of SSH keys or packages become a row each. Spaces around a value aren't written, except in a file's content.
  - In the YAML, Tab puts in two spaces, or indents the selected lines. Shift + Tab leaves the box.
  - Package marks (`providers/package_check_provider.dart`): under each package's row, or for a list that the fields can't show, under the YAML with the names. When marks come in above the field
    that has the focus, the page is scrolled by as much, so the field stays under the cursor.
- While Cloud-init is on, "Load snippet" and "Save as snippet" are above the editor (`lib/features/cloud_init/widgets/snippet_menu.dart`).
  - Load asks "Replace what you typed?" when the text is neither the empty `#cloud-config` nor the snippet loaded or saved last from this menu,
    also for what was typed while the snippet was read. A failed read keeps the text and says why.
  - Save as snippet asks for a name; the hub checks name and text, and its refusal shows in the dialog. A taken name offers to replace that snippet.
- Create checks the text by the hub's rules (`userDataError` in `lib/features/cloud_init/data/user_data.dart`). The header alone isn't sent. After success a snack bar says that setup goes on.
- A profile with access to the host asks for a fresh code, as a host path does. Host, errors after the first Create, progress and failures are as in the OCI form.

## Snippets page
- Settings → Snippets: `/settings/snippets`, `/settings/snippets/new`, `/settings/snippets/:id`. Settings stays highlighted; Back goes one level up.
  The list and a snippet's page say that snippets are stored readable on the hub.
- A snippet's page has the name, Save, Delete and the editor, without an image. Save checks nothing itself: the hub's refusal shows above the button, and the text stays.
- A rename to a taken name offers to replace that snippet, which then has this text; the one edited is deleted after that.
- Leaving with unsaved changes asks, on the web also a close or reload of the page. Delete asks. A second tap while one runs does nothing.
- A session that ends leaves to sign-in without asking. What wasn't saved is kept in memory, never on disk, and is back, still unsaved, when the same user
  signs in to the same server and opens that page again. It is dropped once saved or left on purpose; closing or reloading the app loses it.
- A rename whose old snippet can't be deleted says that the text was saved. A snippet deleted elsewhere says so on Save, and the next Save makes a new one; Delete then counts as done.
- A leave question that is still open when a running save succeeds closes and goes on.

## API keys
- Settings → API keys: `/settings/keys`, `/settings/keys/:id`. Settings stays highlighted; Back goes one level up.
- The list shows name, on/off switch, hosts, end date, last use, and "Off"/"Expired" badges. "New key" asks for name, hosts, end date (7, 30 or 90 days; 30 by default) and permissions (all None/Off at first), asks for a fresh code, and shows the token once; only Done closes that. A create whose reply is lost reloads the list so the key still shows up.
- A key's page (`/settings/keys/:id`) shows its name and on/off switch, hosts (editable), end date with Extend (7, 30 or 90 days), last use and IP, all ten permission areas, New secret, Delete and Activity. An unknown id shows "This key no longer exists."
- Each switch saves immediately with a minimal `PATCH` of only the changed area and shows the new value at once; on error it reverts and shows the error in a snack bar.
- Areas marked `(!)` open a short warning before turning on, and widening a `(!)` area, hosts, end date or turning a key back on asks for a fresh code (`withFreshCode`); turning off or narrowing asks nothing. Container settings, both logs and snippets show their notes from [spec-api-keys](spec-api-keys.md).
- Host shell shows "On until HH:MM" and switches itself back to Off when that hour ends.
- New secret and Delete ask first; New secret asks for a fresh code and shows the new token once; Delete returns to `/settings/keys`.
- Activity lists recent writes, shells and refusals (newest first) with time, method, path, "refused" for 401/403/404 and `×N` for consecutive identical entries.

## Rebuild
- "Rebuild" in the "…" menu of a Linux container or VM ([spec-instance-actions](spec-instance-actions.md)). Not there for an OCI container, which has Update, or a kept or unfinished version; off with "Resume it first" while paused.
- The dialog has the image picker of the create form, with the image server's and the host's own images. The one with the instance's `image.os`, `image.release` and `image.variant` is picked already; without it one has to be picked.
  Of an image server's image it takes the cloud-init version if there is one and the instance has cloud-init settings or was made from such a version. If the picked image has none but the settings are there, it says that they won't run.
- It says what stays, that the old system becomes `<name>-old`, and that an older `<name>-old` is deleted. The name has to be typed.
- "Previous system" on Overview (`previous_card.dart`) is the way back, as the Image card is for an OCI container, with the same questions: "Roll back" while there is a kept version, "Restore as <x>" on that version,
  and "A rebuild is running, or was cut short." with Roll back when `new_for` is its own name. Without any of these it isn't there.

## OCI update and roll back
- Image card, on Overview when the detail has `oci_image`: the reference, "Digest" with the first 12 characters of the running one, "Up to date", "Update available"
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
- Width ≥ 840 px: sidebar + table. Narrower: bottom navigation with Dashboard in the centre, rows of two lines instead of tables.
- Sidebar (204 px): the pages (Storage, Networks, Profiles, Images and Projects under Hosts, not in the bottom bar) with counts ("9/12" instances run, "2/3" hosts are online), then every host, then the pinned instances. Each list folds, and that is kept on the device.
  - A host shows how many instances run and its CPU (the last 15 s), memory and disk, from `host_info` and live from `host.stats`; from 85% the bar is amber. Offline: the last contact and no bars. With five hosts or more each is one line with its highest value.
  - Pins are kept on the device (web `localStorage`, Android's app storage) for each server, by host id, project and name. A pin goes when its instance is removed, or when a list read from the hub (not one built from events) no longer has it on an online host; it stays while the host is offline or sends no instances yet, and while an update or roll back has the instance under another name.
- Tasks: a bar below every page with what people did, from `GET /tasks` and live from `job.updated` and `update.run` ([spec-redesign](spec-redesign.md#tasks)). What an API key started isn't there.
  - Open, a wide screen lists time, what, on what, host, state and result; folded, the latest one. That choice is kept on the device. On a phone it is a line with the latest, which opens to a list; none while there are no tasks.
  - A row opens the instance, the host, or the host's Updates tab; a volume, ISO, bucket, S3, network, profile or image task opens its list with the host picked (attach and detach: the instance). None if it is gone.
  - A running task of a job with `progress` shows it: "2.1 of 5.8 GiB". An ended task never goes back to running because of a list read earlier. After a gap longer than the first page, the list starts afresh.
  - Not shown: beside a full-screen terminal, on a wide screen lower than 480 px, and with a hub that has no `/tasks`.
- Detail tabs become a scrollable tab bar on phones.
- An open Terminal or Shell tab has the whole screen on phones, also on their side: see [Terminal](#terminal).
- Create form, ports: when the form is narrower than 480 px, protocol and Remove are on one line and the two ports under it, so that their labels fit.

## Files
`lib/features/files/`; what it does: [spec-files](spec-files.md#app).
- The folder is in the URL (`path`), so the browser's Back works. Android's Back goes up one folder, and from `/` to the list.
- The editor is a page of its own above the instance's or host's page, which stays below with its shell. Leaving with changes asks, and the browser asks too.
  When the session ends, the text is kept in memory for after the next sign-in.
- Transfers are the platform's own (`device_files_web.dart`, `device_files_io.dart` with `DocumentsChannel.kt`): the browser never has a file in memory, Android sends it in pieces of 256 KiB.
  ISO uploads use the same (`DeviceFiles.send`, [Storage and networks](#storage-and-networks)), and so do [images](#images) (`sendParts`, `save`).
  A dialog shows how far it is and can cancel.

## Screen
`lib/features/screen/`; the messages: [spec-screen](spec-screen.md).
- The picture is a grid of 64 px cells, each showing the newest piece over it, so a change copies nothing.
- A frame is answered once it is drawn. Behind another tab, or in a window that can't be seen, nothing is answered, and the agent soon stops sending.
- The keyboard gives scan codes by place. All keys go up when the focus leaves. A hidden text field brings up a phone's keyboard.
- Ctrl, Alt and Win in the row stay down until the next key or click. The browser keeps some keys for itself (Ctrl+W, on most systems Win).
- A toolbar toggle (`Add agent drive` / `Remove agent drive`, `AgentDriveButton`) attaches or removes Incus's `agent:config` CD-ROM device on VMs from the Terminal/Screen view and web pop-out window.

## Terminal
- One terminal widget for instance shells and host shells (`lib/features/terminal/`, protocol in [spec-backend](spec-backend.md#shells)). It sends `resize` on layout change.
  JetBrains Mono 14, 5000 lines of scrollback, dark in both themes of the app.
- A bar under it shows the state: "Connecting…", nothing while open, then "Shell ended (code 3)", "Shell ended" (no code), "Console closed", "Connection lost" or the error's message.
  The bar is always there, so opening a shell doesn't change the terminal's size. With the whole screen it isn't there while a shell is open:
  before that it covers the terminal's last lines, and after it, it goes below them.
- Instance page: a choice between Shell (default), Console and, for a VM, [Screen](#screen). It opens when the tab is first shown with the instance running. `agent_unavailable` and `no_shell` offer the console (and VMs offer the `Add agent drive` button to mount `agent:config`); `console_busy` offers to take it over,
  for that one time: a later Reconnect takes it from nobody. In an OCI container the console is the app itself, so Ctrl-C stops it: the page says so.
  - Before the first shell, a stopped instance or an offline host is said instead. After it, the tab keeps the output and the bar, also when the instance stops.
- Host shell (the Shell tab): opens only from a button, "Open shell", also after a reload of `?tab=shell`. The hub's `reauth_required` comes as a message on the socket;
  then the app asks for a 6-digit code and tries again. Cancel opens nothing. Reconnect goes through the same check.
  - A host that isn't online says "The host is offline." with no button. After a shell has opened, the tab keeps the output and the bar, also when the host goes offline.
- Reconnect opens a new shell under the old output, below a dim line "── New shell ──": nothing of the old one runs on in it. A console gets no such line, as it is the same one.
  It first leaves the full screen mode and the keyboard and paste modes that a cut off program had set, and undoes its colours (OSC 4, 10, 11, 12).
- A shell lives as long as its page: other tabs keep it. Leaving the page (Back, the menu) or switching Shell/Console/Screen asks first while one is connected; signed out, nothing is asked.
  For a shell: "Close the shell?", what runs in it is stopped. For a console: "Close the console?", what runs in the instance goes on.
  One that is still connecting is dropped without a question: its socket is closed at once, or as soon as it connects.
  - On the web, the browser asks too before the page is closed or loaded again (Ctrl-W, F5) while a shell or console is connected and the app is signed in (`lib/core/unload.dart`). The text is the browser's own.
  - Exception: an OCI update or roll back takes the name away for some seconds, and the page then says that the instance is gone. That ends the tab with its output;
    when the instance is back and Terminal is selected, a new shell opens by itself.
- The terminal takes the focus when a shell opens, unless it is behind another tab or a dialog. On a phone (Android, iOS) that brings up the keyboard, as a new shell is there to type in.
  Coming back to the tab gives the focus back, but not on a phone: there one mostly comes back to read, and a tap brings up the keyboard.
- When the shell ends or is refused while the terminal has the focus, the focus goes to the bar's first button (Reconnect), and the next Tab to the one after it. Not on a phone, and never out of a dialog. After Reconnect the terminal has it again.
  - If the window isn't in front at that moment, it happens when it is again. While something is selected the focus stays, so that it can be copied; Tab then leads to the button.
  - Someone may still be typing, so keys on the bar do nothing until none was pressed for 0.7 s, and a key that is held down never presses a button.
  - Tab and Shift-Tab leave a terminal without a shell. An open one gets every key.
- For a screen reader the terminal is one thing, "Terminal, web1", and on Android activating it brings up the keyboard (the web: see the known limits). What is on the screen isn't read out.
- Opening gives up after 20 s. A failed upgrade and a lost connection ask `GET /auth/me`, so an expired session goes to sign-in.
- One paste or key sends at most 256 KiB, in messages of at most 64 KiB; a larger one is refused whole, with a snack bar.
  On the web, paste shortcuts are left to the browser so its own `paste` event gives the text directly (`browser_paste_web.dart`), and `web_binding.dart` answers `Clipboard.hasStrings` without calling `navigator.clipboard.readText()` (which otherwise makes Firefox and Safari show a "Paste" popup when opening a terminal or pasting).
  A paste for which the browser doesn't give out the clipboard says so in a snack bar too.
- On the web, Shell, Console, VM Screen and Host shell offer a "Pop out" button (`popout_web.dart`, `/popout/hosts/:h/...`) that opens the session in a standalone chromeless browser window.
- Active and recent Shells, Consoles, VM Screens and Short/Long RDP connections are also shown in the bottom Tasks bar (`local_tasks_provider.dart`).
- Whole screen: below 840 px, and on a phone on its side even if that is wider (Android or iOS, shortest side under 600 px: no height to spare), the Terminal or Shell tab has no page header, tabs or navigation.
  One slim bar has the name, what it is (in an OCI container's console also that Ctrl-C stops the app), a menu for Shell/Console, and a back arrow.
  - The arrow goes to the page's first tab and the shell stays open. Android's Back does the same there; from the other tabs it leaves the page, which asks.
  - Rotating, or any other change between this and the normal layout, keeps the shell and its output. Landscape is allowed.
- Extra keys, a row right above the keyboard: Esc, Tab, Ctrl, Alt, ←, ↑, ↓, →, `|`, `~`, `/`, `-`. It scrolls sideways when it doesn't fit. Arrows repeat while a finger holds them. Tapping them leaves the keyboard open. Like typing, a key scrolls to the end of the output.
  - Ctrl and Alt count for the next key, a double tap locks them, one more tap frees them. A paste or a whole word isn't a key. Nor is scrolling in a full-screen program (`vim`, `less`), though it is sent as arrows. A new shell starts without them.
  - The row is always there with the whole screen and on Android. Elsewhere a keyboard button in the bar shows it, since a browser keeps keys such as Ctrl-W for itself.
- Two fingers change the font size from 8 to 24, in whole steps, for all terminals until the app closes. They do nothing else: `xterm_plus`'s own pinch (7 to 17) and its two-finger scrolling are off.
- The screen stays on while a connected shell is on screen, and no longer (`lib/features/terminal/providers/screen_awake.dart`). A browser forgets that when its page is hidden, so it is asked again after.
- Android, another app in front: while a shell or console is open, a notification ("Shell open: web1") keeps the app running (`shell_notification.dart`, `ShellService.kt`), and tapping it leads back.
  Without it, Android 14 and newer freeze the app after some 10 s and end its connections ([cached apps freezer](https://source.android.com/docs/core/perf/cached-apps-freezer)); the shell then ends after the hub's 5 minutes.
  - A foreground service of type `specialUse`: `dataSync` may run only 6 hours a day. Swiping the app away ends it, and the shell.
  - The first shell asks once for the right to show notifications. When that is refused the service still runs, unseen.
- Known limits:
  - Android can still end a shell in the background: with the screen off for long (Doze), or by a maker's own battery saving. `tmux` survives that.
  - A network that dies without closing the connection is noticed only when the operating system notices. Until then the shell looks open.
  - A real Ctrl-V pastes, so vim's block mode needs the Ctrl of the extra keys.
  - What is typed in the first second of a console may be lost.
  - `xterm_plus` draws every cell by itself, at its column. So columns stay aligned (CJK two cells, Thai marks none; checked in Chromium, 2026-12-23), but on the web, where the Thai font isn't monospaced:
    wide letters (`ญ`, `ณ`, `ฒ`) run a little into the next cell, and in `น้ำ` the tone mark touches the ring of `ำ`, which has a cell of its own.
    Characters of ambiguous width (`Ⅲ`, `①`, `※`) get one cell, as in most terminals, but are drawn two wide: what follows covers their right half, so `Ⅲ` can look like `Ⅱ`.
  - With a screen reader on the web, what is typed probably doesn't reach the shell: Flutter then takes text only from semantic text fields, and the terminal isn't one. Not tried.

## Live updates
- An open instance page reads itself again on `instance.changed`, on `instance.updated` and when its host comes back online.
- One `/api/v1/events` socket per app session, with `all_projects=true` as the lists. Events refresh the matching Riverpod providers.
- On disconnect: a small "reconnecting" banner (on a wide screen the sidebar's last line), retry with backoff (1 s doubling to 30 s), then refetch lists.
  The app turns a reconnect, and a first connect after failed ones, into a local `resync`; on `resync` it also asks `GET /jobs/{id}` about jobs it still waits for, with the same backoff until the hub has answered
  (a `404` there shows "finished, result unknown"). When a host comes online, the host list is read again: its agent may be another version. After every 3 failed upgrades in a row it asks `GET /auth/me`, so an
  expired cookie (the browser hides the upgrade's `401`) still reaches sign-in.
- The Dashboard's history has no events: it is read again every 15 s (Live) to 5 min, only while the page is seen.
- Code: `lib/core/events.dart` (socket, bus), list providers in `lib/features/{hosts,instances}/providers/`.

## Theme
- Light and dark, following the system. Status colours: running green, stopped grey, error red, offline/stale amber.
- The design and its tokens are in [DESIGN.md](../../DESIGN.md). `lib/core/tokens.dart` has the same values, and `test/core/design_md_test.dart` compares the two. `lib/core/theme.dart` makes the themes from them.
- From 840 px wide and not on Android or iOS (`isDense`), controls, rows and text are smaller. `app.dart` puts that theme over all pages and dialogs.
- Screens still have raw colours, gaps, corners and text styles. `test/core/raw_values_test.dart` holds how many: a new one fails it, and a screen that moves to the tokens lowers the number.
  A line that needs one says why: `// raw: <reason>`.
- Dropdowns are `Dropdown` (`lib/core/dropdown.dart`), or `Choice` for a compact one without a label. Flutter's own lays its list over the field, so the same test keeps it out.
  - The list opens below the field. It opens above only when fewer than four rows (or all, if there are fewer) fit below and there is more room above. A long one scrolls, from the picked row.
  - It shows the `value` it is given: the form must keep what is picked. A long label is cut in the field and whole in the list.

## See also
- [spec-v1-overview](spec-v1-overview.md), [spec-backend](spec-backend.md), [spec-agent](spec-agent.md), [spec-api-keys](spec-api-keys.md)
