---
id: spec-storage-networks
type: spec
status: active
tags: [backend, frontend, agent, incus-api, network, storage]
updated: 2027-01-01
summary: Manage volumes, S3 buckets, ISOs and networks of every host in the app, and install a VM from an ISO.
---

# Storage and networks

## Context
- For these Harumi still needs `incus-ui-canonical` or a shell on the host (Claude's reading of the why, not confirmed).
- v1 left them out ([spec-v1-overview](spec-v1-overview.md), [spec-create-linux](spec-create-linux.md)). This is for v2.
- All three hosts run Incus 7.0.2 (read through the hub, 2026-12-25), which serves buckets itself, without MinIO.
  Facts about Incus here were read in its 7.0.2 source, not tried on a host, unless they say so.

## Goals
- See and manage volumes, buckets, ISOs and managed networks of every host, on the web and the phone.
- Install a VM from an ISO without a shell.

## Non-goals
- Creating, changing or deleting pools; volume snapshots, copies, backups and moves between pools or hosts.
- A file browser inside buckets. Buckets reachable from the internet (a job of its own).
- ACLs, forwards, peers, zones, OVN, and changing networks that Incus doesn't manage.
- API keys: every new endpoint refuses them (`403 key_forbidden`) until Harumi wants an area for it. So does `kind: iso` of the existing create.

## Anti-goals (fail even if it works)
- **Incus doesn't start any more because of a setting made here** (see S3).
- A network edit cuts instances off without having said which.
- A secret key in a log, a job, an event or a list. A broken upload that leaves half an ISO.

## Decisions
- 2026-12-25, Harumi: S3 is for containers on the same host by default; other devices on the LAN or NetBird can be allowed as an option.
- 2026-12-25, Harumi: this design is approved. How it is built: [plan-storage-networks](../plans/plan-storage-networks.md).

## Approaches
- **A. Typed hub endpoints and two new pages, on top of the redesign (chosen).** Fits [decision-typed-backend-api](../decisions/decision-typed-backend-api.md). Built after the redesign's merge.
- B. Passing raw Incus calls through: less code, but ruled out by that decision.
- C. The same from `main` now: starts sooner, but the screens would be made twice.

## Navigation
- Wide: Storage and Networks in the sidebar under Hosts, over all hosts, with a host filter. Storage has the tabs Volumes, ISOs and Buckets.
- Phone: the bottom bar is full with Dashboard, so a host's Overview has rows to both, filtered to that host.
- An offline host is named above the list as not shown. It never holds up the others.
- Look and words follow `DESIGN.md` of the redesign. What changes something is a job and shows in Tasks.

## Volumes
- Columns: name, host, project (once one isn't in `default`, see [spec-projects](spec-projects.md)), pool, kind (filesystem or block), size limit, used by. Above them each pool with used and total space.
- Only custom volumes. Those of instances and images aren't listed.
- Create: host, pool, name, kind, size (may be empty for a filesystem).
- Change size: a filesystem's limit up, down or away, a block volume only larger, an ISO never. Rename: off while a running instance uses it, as Incus refuses it.
- Attach: a filesystem to any instance at a path, a block volume only to a VM, and to one at a time. Detach asks first; a device that a profile gives can't be detached. Both take the instance's write lock, so they don't cross an image update.
- Delete: only when nothing uses it, and asks to type the name. Used by a profile counts too.
- Today's `GET /hosts/{host}/options` hides block and ISO volumes; it stays as it is for the OCI form.

## ISOs
- An ISO is a custom volume of the content type `iso`: read-only, for VMs only, usable by several at once.
- Add on a host that can run VMs (today only `homelab`), with a pool and a name:
  - **From a link:** the host downloads it (`http` or `https`), with an optional SHA-256. A wrong sum leaves nothing behind. Progress is shown; it goes on when the app is closed.
    The link may lead to any `http` or `https` address the host reaches, its own and the LAN's too, without a fresh code: only signed-in people can give one, it is a `GET` without headers of their choice, and nothing of the body is returned.
  - **Upload:** from the browser or phone, through the hub. At the proxy's measured 2.9 MB/s, 6 GB takes about 35 min, and the form says so. It has to stay open, and leaving or stopping it asks first.
- Incus first writes the file to `/var/lib/incus/isos`, then into the pool, so it needs the space twice for a moment. An upload is refused before the start if there is too little space; a download fails as soon as its size is known, or, when the server doesn't say it, once less than 1 GiB is free.
- **Create → Virtual machine → "From an ISO"** beside the image list: ISO, CPU, memory, disk (required), profile, network, Secure Boot (on by default). No cloud-init, as the installer ignores it.
  - "Windows" sets `image.os` and adds a TPM, which Windows 11 asks for. Windows has no drivers for Incus's disk: attach the virtio driver ISO as a second one, or use a repacked ISO. The form says so.
  - Windows Setup can't read Incus's default bus either, so a Windows VM gets every ISO with `io.bus: usb`: its own and one attached later.
  - The VM is made empty (`source.type: none`), with the ISO as a disk with `boot.priority: 10`, and started. Its screen opens for the installer.
- **Eject** on the instance's page and in the ISO's list takes the ISO out of the VM. If Incus refuses while it runs, the message says to stop it first.

## Buckets
- List: name, host, pool, size limit, number of keys, address. Create, change the limit, delete (with all in it; asks to type the name).
- Incus finds a bucket by its name alone, whatever its pool. So the hub refuses a name that another pool of the host has.
- Keys: name, role (`read-only` by default, or `admin`), access key. Creating one, and showing a secret, needs a fresh code and is `no-store`.
- **S3 on a host** (`core.storage_buckets_address`) has three states that can be set, shown above its buckets:

  | State | Address | Who can connect |
  |---|---|---|
  | Off (Incus's default) | empty | nobody; buckets can still be made |
  | This host's instances (default when turned on) | `<bridge IPv4>:8555` | instances on the bridge |
  | Also LAN and NetBird | `:8555` | whatever the firewall lets in; needs a fresh code |

- Set by hand, any address that means all of them counts as the third, and one that no managed bridge has as broken. An address without a port is at `9000`, Incus's default.
- **The hub changes the address over off, then `127.0.0.1:0` (any free port), then the new one.** Incus that can't open a new address goes back to the one before.
  When that was none, it listens on every address at port `9000` while its setting says off (seen with 7.0.2, 2026-12-25). From `127.0.0.1` it goes back there, and the hub turns S3 off.
- An address set by hand that Incus can't open can leave S3 open that way, while the app says off. "Off" through the hub closes it: from an empty setting it goes over `127.0.0.1:0` too. In the app, turn S3 on and off again.

- **Why the hub guards it:** when Incus can't open this address at its start, it stops with an error, and all of the host's instances can't be managed. So:
  - The bridge address is only taken from a managed bridge that has it right now. The hub never writes a LAN or NetBird address, which can change or come up late.
  - Changing or deleting that bridge here turns S3 off first and on again with the new address after. A failure in between leaves S3 off, and says so.
  - An address that no bridge has (broken) gets a red warning, with "Turn off".
- **Firewall:** NixOS closes the port, also towards the bridge unless that is trusted. The hub can't see or change this, so the page gives the line to copy for the host's flake, for the chosen state:
  `networking.firewall.interfaces.<bridge>.allowedTCPPorts = [ 8555 ];`, and one more per LAN or NetBird interface.
- **Certificate:** S3 is always HTTPS, with Incus's own certificate. Clients must trust it, in every state.
  The one Incus makes itself names only the host's name and `127.0.0.1`, not the bridge's address, so a client that checks names has to use the host's name, with a line in its `/etc/hosts`. The page has "Copy certificate" and that line.
- The hub makes the shown address itself: Incus's `s3_url` is unusable (`[::]`) when it listens everywhere.

## Networks
- List: name, host, type, IPv4, IPv6, managed or not, used by. Unmanaged ones, such as a LAN bridge, can only be looked at.
- Create and edit bridges: name (only when creating), description, IPv4 and IPv6 (automatic, own address, off), DHCP and its range, NAT. Other settings are listed, never changed or lost.
- Edit first shows which instances and profiles use it, and that they can lose their connection. One of them may be the way in from outside.
- Delete: only when nothing uses it, and asks to type the name.
- If the host's flake sets the same network in `virtualisation.incus.preseed`, NixOS writes its values back. The page can't see that; the guide says it.

## Hub and agent
- All endpoints are per host, under `/hosts/{host}`; the exact ones are in the plan. The app asks each online host by itself, so a slow one holds up only its own rows. Names are checked before they go into a path.
- Kept live: `storage-volume-*`, `storage-bucket-*` and `network-*` events of Incus make the app read the list again.
- Editing sends only what changed (`PATCH`). Detach and Eject need a full `PUT`, sent with the version that was read (`If-Match`), so a change in between is refused, not lost.
- The agent gets two streams, for an upload and for a download, that pass the ISO to Incus without keeping it, and `If-Match` for its requests. An older agent: `409`, "update HaruIncus on this host first".
- An ISO reaches Incus with an open end: only after the last byte and the right sum is it closed, so a broken one is never taken for whole.
- A transfer takes one of the host's 16 streams, as files do. A download of the agent stops when its link to the hub is lost; the job then fails.

## Order of work
The redesign has merged; one pull request and one release for all.
1. Volumes and the Storage page. 2. ISOs, with the agent, and VMs from an ISO. 3. Buckets and S3. 4. Networks, with the S3 guard. 5. Docs: this one, backend, agent, frontend, the v1 non-goals.

## Tests that matter
- S3: the address follows a bridge edit; each step failing leaves S3 off, never on an address that is gone; a LAN address is refused.
- ISO: a cut upload, a cut download and a wrong sum leave no volume.
- Detach during another change is refused. A size of a block volume can't go down.
- No secret in lists, logs, jobs or events. Keys get `403` on every new endpoint.
- Edit of a network keeps the settings that the form doesn't show.
- In the NixOS VM test: an object is put and read at the bridge's address, from the node, as the test's tiny container has no S3 client; Incus restarts with S3 on.
- By hand on `homelab`, with Harumi's go-ahead: a Linux install from an ISO.

## Left to the builder
- Names of widgets and ops, how progress travels, limits on names and sizes, wording.

## Open
- On the real hosts: whether S3 is already on, and each pool's driver (the docs say btrfs). The Storage page shows both; not read there yet.

## See also
- [spec-backend](spec-backend.md), [spec-agent](spec-agent.md), [spec-files](spec-files.md), [spec-screen](spec-screen.md), [reference-hosts](../reference/reference-hosts.md)
