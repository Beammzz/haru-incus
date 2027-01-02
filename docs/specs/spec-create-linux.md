---
id: spec-create-linux
type: spec
status: active
tags: [backend, frontend, incus-api, cloud-init]
updated: 2027-01-02
summary: Create normal containers and VMs from the images: server, with limits, profile, network and cloud-init.
---

# Create Linux containers and VMs (phase 5)

## Context
- Before phase 5, `/create` made only OCI containers. For anything else Harumi needed `incus-ui-canonical` or a shell on the host.
- With this, HaruIncus covers all of Harumi's creating, from the browser and the phone, and the old UI can go.

## Goals
- A new Debian (or other) container or VM in under a minute on the phone, with nothing to look up.
- Cloud-init in three ways that work together: fields, a text box, and saved snippets.
- Never offer what can't work: a VM on a host without KVM, an image for another architecture, cloud-init on an image without it.

## Non-goals
- Own image servers, copying an instance. Creating from an image that a host keeps came later ([spec-images](spec-images.md)).
- Cloud-init for a VM from an ISO: the installer ignores it. The ISOs themselves are in [spec-storage-networks](spec-storage-networks.md).
- Editing profiles, networks or pools here. They are only picked. Profiles are edited on their own pages ([spec-profiles](spec-profiles.md)).
- Changing limits or cloud-init of an existing instance during create (added later on the instance's Config tab: [spec-projects](spec-projects.md), [spec-instance-editing](spec-instance-editing.md)). Cloud-init runs on the first start only.
- Update and roll back for these instances. They update themselves with their package manager.

## Anti-goals (fail even if it works)
- Text that Harumi typed is lost or changed unseen by switching between fields and text.
- Passwords or keys from cloud-init in a log line, an error or a job message.
- The OCI form gets slower or harder to use.

## What Harumi sees
- Since 1.4.8, `/create` is a step-by-step wizard (`Basics` → `Source` → `Resources` → `Profiles & network` → `Storage & devices` → `Cloud-init` / `Environment` → `Advanced` → `Review`; see [spec-frontend](spec-frontend.md#create-page)) supporting ordered multi-profile selection, extra devices (`volume`, `host_path`, `nic`, `port_forward`, `gpu`), boot/security toggles, and raw config keys across all three modes (`App image (OCI)`, `Linux container`, `Virtual machine`).
- Cloud-init step layout (wide screens show Fields and YAML side by side; phones show two tabs):
```
Cloud-init                 [on]   [Load snippet v] [Save as snippet]
  User name  [harumi         ]      | #cloud-config
  SSH keys   [ssh-ed25519 ...] +Add | user:
  Packages   [git ✓] [htpo ?]  +Add |   name: harumi
             htpo: not in Debian 13 |
  Timezone   [Asia/Bangkok   v]  x  | packages: [git, htpo]
  [+ Add setting v]                 | timezone: Asia/Bangkok
  1 more setting is in the YAML: apt| apt: ...
```
- Another host reads its images, profiles and networks again. A picked image or profile that the new host doesn't have is cleared; all else stays.
- The switch keeps host and name. OCI is first and works as before.
- "Virtual machine" is disabled on a host that can't run VMs; switching from Virtual machine to such a host switches to Linux container and notes why.
- Image: a large searchable picker with origin, distribution and cloud-init filters, one row per system and release, newest first inside a system, showing aliases, architecture/size/date and cloud-init/variant tags. Local cached images without aliases show their description as the title instead of the fingerprint hash. Special variants (desktop, `openrc`, `zfs`, `tinycloud`, ...) are rows of their own.
  The app takes the matching cloud variant (`cloud` for `default`, `cloud+zfs` for `default+zfs`) when Cloud-init is on. If the image has none, the switch is off with the reason, and the text is kept.
- Limits: a hint shows what empty means: the profile's limit, or without one what Incus gives a VM (1 CPU, 1 GiB of memory and a 10 GiB disk). A container then has no limit.
- After success the instance page opens. With cloud-init on, a snack bar says that setup goes on inside and that `cloud-init status --wait` in the Terminal shows when it is done.

## Cloud-init: one text, three ways in
- What is sent is always one text, the instance's `cloud-init.user-data`. Fields and YAML are two views of it. A snippet is a saved copy of it.
- Both update each other while typing (Harumi, 2026-12-23). Wide screens show them side by side; on phones they are two tabs, `Fields` and `YAML`.
  - Field to YAML: each change is written at once. An emptied field removes its key; a blank row isn't written.
    Typed in again right away, it gets its old place and comments back.
  - YAML to fields: the fields follow as soon as the text is valid. While it isn't, as in the middle of a line, they keep their last values, are locked, and say which line is wrong.
    So a half-typed line never empties a field, and a field never writes into a broken text.
- Fields read and write only the keys that have a field, and leave every other key, comment and the order as they are. Always shown:
  | Field | Key |
  |---|---|
  | User name | `user.name` (empty: the image's own default user) |
  | SSH keys | `ssh_authorized_keys` |
  | Packages | `packages` |
- **Add setting** (Harumi, 2026-12-23): a searchable list of cloud-init's settings, so nobody has to look up the YAML. Grouped: users and SSH, packages, files and commands, system, storage, network, other.
  Each has a plain name, its key and one line on what it does. Picking one does one of three things:
  | Setting | What picking it does |
  |---|---|
  | One value: on/off, a choice, text or a list of texts (`package_upgrade`, `timezone`, `locale`, `hostname`, `ssh_pwauth`, ...) | adds a field of that kind |
  | Often used, more than one value: `runcmd`, `bootcmd`, `write_files` | adds a form made for it (one command per line; path, content, permissions) |
  | The rest (`apt`, `mounts`, `ntp`, `wireguard`, ...) | puts a short working example with comments into the YAML and selects it |
  - A key that has a field and is in the YAML shows its field by itself. The x removes field and key, and asks first if there is more than one value. A setting that is already there can't be added twice.
  - Settings that cloud-init skips on the picked system are left out: no `apt` for an Alpine image, `wireguard` only for Ubuntu. Cloud-init only logs that it skips one, so the list follows
    what its modules say they run on and what the system's `cloud.cfg` lists. Systems made from another count as that one: Devuan and Kali as Debian, whose package has a `cloud.cfg` of its own (without `ansible`), Mint as Ubuntu.
    If the releases of a system differ, the setting counts as skipped. Without an image, as on the snippets page, all are listed, and say on which systems they work. So they do for a system that the app doesn't know.
  - A key that is already in the YAML shows its field on any system. If cloud-init skips it there, a line below says so ("Cloud-init skips this on Debian."). For a key without a field the line is above the YAML.
  - Left out of the list, but fine in the YAML: what is deprecated or has no use in an Incus instance (`disable_ec2_metadata`, `spacewalk`, `rpi`, `cloud_init_modules`, ...).
  - An unknown key at the top level gets a warning ("`pakages` isn't a cloud-init setting"), since cloud-init skips it. It doesn't stop Create.
  - The list is a file in the app (key, kind, group, systems, text, example), written by us. Checked on 2026-12-23 against cloud-init's own
    [schema](https://github.com/canonical/cloud-init/blob/main/cloudinit/config/schemas/schema-cloud-config-v1.json): 91 current settings, about 30 of them with one value.
    A script (`frontend/tool/check_cloud_init.py`) compares the list with the schema and the systems of the modules, and checks the examples also with the versions of Debian 12 and 13. Run it after a new cloud-init release.
- The images have no SSH server. When there is an SSH key and no such package, Fields offers "Add openssh-server"
  (`openssh` on Alpine, Arch and openSUSE). It only adds a line to Packages.
- If the text can't be shown as fields (not valid YAML, a script starting with `#!`, or a key with a field in another form than the field knows), that field, or the whole view if nothing can be read, says why and points to YAML. It never rewrites such a text.
- Values are read as cloud-init reads them (YAML 1.1): a bare `yes` is on. Text that would be read as something else (`yes`, `012`, `1:30`) is written in double quotes.
  Text with several lines becomes a `|` block, or stays one; in double quotes only where no block fits: inside `[ ]` or `{ }`, with control characters, or with a space at its start.
- Comments stay when a field removes its key or a row, except one in the removed line itself. An indented one is moved to the left if it would get into a `|` block above. Each result is checked for it: a change that would lose or alter any other comment is refused.
- A field changes a row of a list by its place, not by its value, so equal rows are told apart and all other rows stay as they are. Comment lines right above a row belong to it: a new row goes above them, behind the row before.
- A YAML with an alias (`*name`) is shown in the fields, but a change from a field is refused: it could change the other places too.
- A change from a field also puts a line break at the end of the text if there is none.
- Load snippet replaces the text, and asks first if that would lose something typed. The copy isn't linked: later changes to the snippet don't touch instances or the open form.
- Snippets work for all hosts. They are managed (new, edit, rename, delete) on a page opened from Settings, with the same editor.
- The page says that snippets are stored readable on the hub, so passwords don't belong in them.
- "Save as snippet" with a taken name offers to replace that snippet.
- A profile's own cloud-init still applies: Incus gives the profile's `vendor-data` to cloud-init beside this text.

## Package check
- Each package in `packages`, typed as a field or in the YAML, gets a mark for the picked image: found (with its version), not found, or can't check.
- It only warns and never stops Create. "Not found" can be wrong: a name that other packages provide (`awk` on Debian), or one from a source that the YAML itself adds.
- It asks when a package is added and when the image or host changes, not on every key: 800 ms after the names last changed, once for all that aren't known for the image. Without an image,
  as on the snippets page, there is no check. Until the host has told its architecture it is "can't check".
- "Can't check" is said once under the list. A name that the hub would refuse isn't asked for and has no mark.
- First Debian, Ubuntu and Alpine. Other systems say "can't check". So does a list that doesn't answer.
- The app asks the hub, `GET /packages?os=&release=&arch=&name=` (`name` may repeat, up to 50) → `[{name, state: found|missing|unknown, version?}]`. Only names go to the distro's server, never the text.
  | System | Source, tried on 2026-12-23 |
  |---|---|
  | Debian | `api.ftp-master.debian.org/madison`, JSON, several names at once, about 1 s |
  | Ubuntu | `people.canonical.com/~ubuntu-archive/madison.cgi`, text, several names at once, about 1 s. Release and `-updates` |
  | Alpine | no lookup, so the hub reads `APKINDEX.tar.gz` of `main` and `community` (2.6 MB, 26,000 packages) and keeps only names and versions |
- Debian and Ubuntu answer nothing for a release they don't know, so the hub asks for `apt` too; without it in the answer, a name that isn't there is "can't check".
- The hub keeps answers for 1 h and an Alpine index for 6 h. A name must look like a package name before it is sent.
- Later, one function each: Fedora 44 and newer (`mdapi.fedoraproject.org`, one name per request) and Arch on x86 (`archlinux.org/packages/search/json`).
  AlmaLinux, Rocky and CentOS have no lookup that was found.

## Hub
- **Image list:** the hub reads `https://images.linuxcontainers.org/streams/v1/images.json` (1.3 MB, 313 images on 2026-12-23), keeps it in memory for 6 h, and reads it on the first request, not at start.
  Requests during a read share it. An old list is answered at once while it is read again; a failed read keeps it and is tried again after 5 min.
  Without a list a request waits up to 20 s, under the app's own 30 s, then or on a failed read gets `502 registry_error`; the read goes on. At most 16 MiB, 30 s, no redirects.
- `GET /hosts/{host}/images` → the images for that host's architecture: `{alias, os, release, version?, variant, search, container, vm, cloud_alias?}`. `version` is `13` for `trixie`.
- `GET /hosts/{host}/options` also gets `vms: bool`, `no_vms_reason?`, `profiles: [name]`, `networks: [name]` (managed ones), and from `/1.0/resources` optional `gpus: [{pci, name}]` when present and `built_in_gpus: [{driver?, renders}]` (cards without a PCI address) when it could be read.
  - `vms` is true when Incus's `environment.driver` has `qemu`. Incus finds that out once, when it starts: `/dev/kvm`, `vhost_vsock`, `/dev/vsock` and a working QEMU.
  - The reason is the text of Incus's own warning "Instance type not operational" (`/1.0/warnings`, not the one about `lxc`), such as "KVM support is missing (no /dev/kvm)"; without one, or if that read fails, the hub gives "This host can't run VMs".
  - Read when the form picks a host, and again by the hub before it creates a VM. Not at enroll or connect, and on no timer.
- `POST /hosts/{host}/instances` also takes
  `{kind: "image", name, description?, type: container|vm, alias, cpus?, memory_mib?, disk_gib?, profile, profiles?, network?, user_data?, extra_devices?, config?}` (and `description?`, `profiles?`, `extra_devices?`, `config?` on `kind: "oci"` and `kind: "iso"` too).
  Same name rule and `202 {job_id}` as OCI. What needs the host or the image list is checked after the host is known to be online. Any profile (also one with a card on a `physical`/`sriov` network), `network` of those types, extra device (`host_path`, `gpu`, or a `nic` on such a network) or config key that opens the host requires a fresh TOTP; hidden keys (`volatile.*`, `image.*`, `user.incusui.*`) are refused and secret values are redacted from errors and logs.
  With `local: true` the image is one that the host keeps ([From an image of the host](#from-an-image-of-the-host)); the next two points and the job's image source are then as said there.
  - `alias` must be in the list for that host and type. `user_data` needs a cloud variant.
  - `user_data`: at most 64 KiB. Its first line (ignoring trailing spaces, tabs and CR) is `#cloud-config` (followed by a YAML mapping), starts with `#!` (a script) or is `## template: jinja` (not checked further). Anything else is refused, since cloud-init would mostly ignore it without a word.
    The error gives line and column, never the text. Also refused: a setting given twice (cloud-init would take the last one), more than one YAML document (it drops such a text), and more than 100 levels of nesting.
    So is a tab outside comments and quoted or block text, also after a value or alone on a line: cloud-init's parser (PyYAML) refuses the whole text for it, though most others don't.
  - Refusals are checked in this order: name, limits, `user_data`, unknown host, offline host, `alias`, `user_data` without a cloud variant, a VM on a host without VMs, unknown profile, `disk_gib` with a profile without a root disk, fresh code.
- **Job** (`instance.create`): create stopped from the alias (`protocol: simplestreams`), with VM requirements from the image list already in the create body → start.
  - VMs only: `requirements.secureboot: false` → `security.secureboot=false`. This holds for 41 of the 94 x86 VM images.
  - `requirements.cdrom_agent: true` → a disk device with `source: agent:config`. This holds for the RHEL family. Incus refuses the start without either.
  - `disk_gib`: the profile's root disk device with `size`, as a device of the instance, given at the create because a VM's disk can't shrink later. `network`: the profile's `eth0` NIC device (under its own device key, or `eth0` if none) on that network.
  - Failures as for OCI: a lost link during create notes that the instance may still have been created; a failed start keeps it: "created, but it didn't start: …".
  - Incus's own errors can quote the text. `***` takes the place of the text, of each of its lines and of the values in a line (with and without quotes, brackets and comment), if at least 4 characters long. Later actions on the instance do the same.
- A profile that can open the host needs a fresh code, as a host path does in the OCI form. OCI creates check the profile `default` the same way.
  - Devices: only `none`, a `nic` whose `nictype` isn't `physical` or `sriov`, a `disk` without a host path, and a `proxy` with `tcp:` or `udp:` at both ends
    that listens on the host (`bind` empty or `host`) need none. Any other type or form does, also one the hub doesn't know.
  - Config: `security.privileged` when it is on, and any `raw.*`, `security.syscalls.intercept.*`, `security.bpffs.delegate_*`, `linux.kernel_modules` or `security.idmap.base`
    (a base of 0 makes the container's root the host's).
  - The hub has to read the profile for this, so this check comes last, after the host is known to be online. If that read fails, so does the create, with its reason.

### From an image of the host
- `{kind: "image", ..., alias: <fingerprint>, local: true}`, for people only: an API key gets `403 key_forbidden`, before anything about the host's images is told.
- `alias` is 12 to 64 hex digits (else `400`, before it goes into any path) and names an image of the project the instance is made in,
  read with `GET /1.0/images/{fingerprint}` there. Incus answers with those of `default` for a project without images of its own.
- `400`, in this order: no such image, an app image (property `type: oci`; the OCI form makes those), a `type` that isn't the image's,
  an image for another architecture than the host's. Then, as above: a VM on a host without VMs, the profile, the disk, the fresh code.
- `user_data` is allowed whether or not the image says that it has cloud-init; the app warns.
- The job's `source` is `{type: "image", fingerprint}`, the full one. The image server isn't asked.
- The VM requirements are the image's properties `requirements.secureboot` and `requirements.cdrom_agent`, with the same effect,
  and read as Incus reads them (`false`, `0`, `no`, `off`; `true`, `1`, `yes`, `on`; any case).

### From an ISO
- `POST /hosts/{host}/instances` also takes
  `{kind: "iso", name, description?, pool, iso, cpus?, memory_mib?, disk_gib, profile, profiles?, network?, secure_boot, windows, extra_devices?, config?}`, a VM that installs from an ISO.
  - Name, limits, profile, network, job and failures as above. Not for API keys: `403 key_forbidden`, before anything about the host's ISOs is told.
  - The VM is made empty (`source.type: none`): the profile's root disk with `size`, and a disk device `iso` with `boot.priority: 10`. It is started.
  - `secure_boot: false` → `security.secureboot=false`. `windows` → `image.os=Windows`, a device `tpm` and `io.bus: usb` on `iso`, as Windows Setup has no virtio driver.
  - Refusals are checked in this order: key, name, limits, `pool` and `iso` given, unknown host, offline host, no such ISO (also a volume of another kind), a host without VMs, unknown profile,
    a profile without a root disk, a profile with a device that the VM's own would replace (`iso`; `tpm` for Windows, unless it is a TPM itself), fresh code.
- In the app: "Image | ISO" under Virtual machine, see [spec-frontend](spec-frontend.md#vm-from-an-iso). The driver ISO for Windows isn't part of the create: it is attached afterwards.

### Snippets
- **Snippets:** a table `cloud_init_snippets` (id, unique name, text, updated_at) and
  `GET, POST /cloud-init/snippets`, `GET, PUT, DELETE /cloud-init/snippets/{id}`. The list has no texts. Same checks as `user_data`.
  The name is trimmed, 1 to 60 characters without control characters; a taken one is `409 conflict` (case counts).
  The list is by name, ignoring case. An id is never used again.

## Constraints
- The app can't read the image server itself: the web app's CSP allows only the hub.
- Hub and app change; the agent and its protocol don't, so no agent deploy is needed.
- The agent caps Incus reply bodies at 4 MiB (`MAX_BODY`), and `GET /1.0/instances?recursion=2` includes each instance's `cloud-init.user-data` (up to 64 KiB each), so many instances with large cloud-init configs on one host can pass that cap; the hub then reads them one by one (see [spec-backend](spec-backend.md)).
- Hosts today: all pools are btrfs (disk sizes work). `homelab` has the profiles `default` and `lan` (its LAN bridge). Only `homelab` can run VMs.

## Approaches
- **Cloud-init in one box:** least to build; repeated setup would live in profiles, edited on each host.
- **Box and saved snippets:** nicest for repeated setups; needs storage and a page.
- **Fields that write the YAML:** easiest on a phone; anything unusual still needs the box.
- **A form for every setting, made from the schema:** no YAML at all, but the big ones (`apt`, `chef`, `wireguard`) would be long, poor forms. Examples cover them.
- **All three, chosen by Harumi (2026-12-23).** They share one text, so they can't disagree. The cost is that Fields has to edit YAML in place instead of writing it new.
- Image choice from a list and not a typed alias: a typed one fails only on the host, and says nothing about VMs, architecture or cloud-init.

## Left to the builder
- The YAML library in the hub, how the picker loads, texts and spacing. In the app: the Dart team's `yaml` for reading, and our own code for changing the text, which keeps comments and order; if an edit fails, the text stays as it was and Fields says so.
  Their `yaml_edit` was tried first: it drops comments and blank lines with a removed entry, sorts new keys in, moves comments inside `[ ]` to other entries and breaks maps in a text not indented by 2.

## Tests that matter
- Fields on a text with comments, unknown keys and other key order changes only its own keys.
- Live updates both ways: a field and the YAML agree after each change, a broken text locks the fields and loses nothing, and the cursor in the YAML stays where it is while typing.
- Each refusal above, and that no error, job message or log line contains cloud-init text.
- Every example and every field's result is valid by cloud-init's schema (the script checks it).
- Package check: found, missing, a provided name, a system without a lookup, and a server that is down. Create works in all of them.
- A VM from an image with each requirement, a failed start, the image server down with and without an old list.
- By hand on `homelab`: a Debian container and a VM with user, key and package; an AlmaLinux VM; an Alpine VM. On `phone-1`: a container.

## See also
- [spec-backend](spec-backend.md), [spec-frontend](spec-frontend.md), [spec-apk-signing](spec-apk-signing.md)
