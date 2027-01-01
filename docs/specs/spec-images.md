---
id: spec-images
type: spec
status: active
tags: [backend, frontend, agent, incus-api, storage]
updated: 2027-01-01
summary: The images kept on every host: list, delete, create from, publish from an instance, upload and download.
---

# Images

## Context
- HaruIncus only reads the list of the public image server for Create. What a host keeps is invisible.
- Facts about Incus here were read in its 7.0.2 source. The VM test (`nix/tests/modules.nix`) tries on a real Incus
  publishing, names and descriptions, delete, download and upload of one and two files, and create from them; a
  virtual machine's image is only stored and given back, and no VM is made of it.

## Goals
- See the images of every host, delete them, name them, make an instance from one.
- Publish an instance or a snapshot as an image. Upload and download image files.

## Non-goals
- Serving images to others (`public`), image registries, auto-update settings, building images.
- Copying straight to another host (download, then upload). Import from a link.
- API keys: every new endpoint refuses them.

## Anti-goals (fail even if it works)
- A broken upload leaves half an image. A cut download looks like a whole one.

## Approaches
- **A. A page and hub endpoints; files stream through the hub as ISOs do (builder's call).** Nothing is kept on the way.
- B. Without files (list, delete, publish only): much less work, but Harumi picked upload and download.

## What Harumi sees
- Wide: "Images" in the sidebar under Profiles, over all hosts with a host filter. Phone: a row on a host's Overview.
- List: name (alias), description, container or VM, architecture, size, created, and whether it is only a cached download.
- Actions: Create instance, Edit (names and description), Download, Delete. Above the list: Upload.
- On an instance's page and on a snapshot: "Publish as image" (name, description).

## Rules
- Delete asks first. Instances made from the image are not touched. A cached one is downloaded again when needed.
- Create instance opens Create with the image picked; the Linux form lists "On this host" beside the image server.
  Cached app images (OCI) aren't offered: the OCI form makes those. For an image that doesn't say it has cloud-init,
  Cloud-init stays off unless switched on, with a warning (builder's call; [spec-create-linux](spec-create-linux.md) never offers it).
- Publishing needs a stopped instance, or a snapshot. The image holds all files of the disk, passwords too; the form says so.
  The form picks a source once. If that goes (the snapshot is deleted, the instance starts), none is picked until Harumi picks.
- While a stopped instance is published, the hub refuses a start, delete, restore and every other change made to the instance.
  A profile save is not held back (a profile's root disk size can change the volume being read), nor can the hub stop the
  Incus CLI or autostart, and it doesn't hold back the Files page (builder's call). A snapshot's publish holds nothing back.
- A lost link to the host is waited out and the instance stays held, for the hour below. A restart of the hub loses the hold.
- Publishing an OCI application container keeps its OCI spec (`config.json`), so an instance made from the image still runs
  as an app. The image isn't marked as an app image, though: it is listed and offered as an ordinary container image, and
  the app form's environment, entrypoint and volumes aren't in it (by the 7.0.2 source, not tried).
- Incus publishes one image at a time on a host. The hub follows a job for about an hour, waiting for earlier publishes included.
- Upload: one file (metadata and disk together), or two (metadata, and the root file system or VM disk).
  Progress; the app stays open; leaving asks. Through the proxy about 2.9 MB/s, and the form says how long that is.
  Refused before the start when the host has too little space: the size for one file, twice the size for two, as Incus
  needs them twice for a moment. A browser can lose such a refusal while it is still sending, so the app's "upload stopped"
  names too little room and an old agent.
- The description is written after the image is made, as Incus 7.0.2 (by its source) can crash on one sent with the upload.
  If that write fails, the job says that the image was stored without it.
- If the person's connection or session ends after the last byte has been sent, the image may still be stored and no job
  records it, nor is its description written (the ISO upload is the same, builder's call).
- Uploading asks for a TOTP code from the last 10 minutes (`403 reauth_required`). By the Incus 7.0.2 source, a container
  image's metadata can carry a `config.json` that Incus treats as an OCI spec and whose mount entries are not escaped, so a
  crafted image looks able to reach the host; the hub cannot inspect image content.
- Download: one file, or two for an image kept as two. Incus sends both in one reply; the agent passes on the one asked for.
  Both the list of an image's files and each download ask for a TOTP code from the last 10 minutes
  (`403 reauth_required`), as a published image is a whole disk, passwords too. No size is known beforehand; a download
  that can't be sent whole fails, so it doesn't look complete.
- A transfer takes one of the host's 16 streams, as files do. Publish, upload and delete are jobs.
- Incus removes a cached image some time after its last use, named or not (by its source); Edit says so for a cached one.
- Projects with images of their own are listed with them. Lifecycle events `image-*` make the app read again.

## Order of work
1. List, delete, names, create from. 2. Publish. 3. Upload and download. One plan.

## Tests that matter
- A cut upload, a cut download and too little space leave nothing that looks whole.
- A split image downloads as two files that upload again to the same fingerprint.
- Keys get `403` on every new endpoint.

## Left to the builder
- Endpoints, stream names, widgets, wording.

## Open
- On the real hosts: how much cached images take up, and whether two-file upload from the phone's file picker is usable.

## See also
- [plan-images](../plans/plan-images.md), [spec-agent](spec-agent.md) (ISOs), [spec-storage-networks](spec-storage-networks.md), [spec-backend](spec-backend.md)
