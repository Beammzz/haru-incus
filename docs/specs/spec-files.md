---
id: spec-files
type: spec
status: active
tags: [files, agent, backend, frontend, incus-api, auth]
updated: 2026-12-26
summary: File explorer for instances and hosts: SFTP on the agent, typed hub endpoints, streamed up- and downloads, access.
---

# File explorer

## Context
- Harumi wants to look at, change, upload and download files from the browser and the phone, in instances and on the hosts.
- It has failed if a broken upload leaves half a file under the real name, or if a file in a container can run a script in the app's origin.
- Not goals: searching, sharing links, archives of whole folders, changing owners or modes, moving files between instances.

## Approaches
- **SFTP for both (picked by Claude).** Incus has `GET /1.0/instances/{name}/sftp`, for a host the agent runs OpenSSH's `sftp-server`. One client for both, with sizes, dates and streaming.
- Incus's `/files` endpoint: it lists names only, so each entry would need a request of its own, and hosts would need separate code.
- Commands such as `ls` through a shell: needs tools in the image, and names would have to be parsed.

## Agent
- A small SFTP version 3 client in `sftp.rs`. Each request opens its own SFTP session and ends it.
- Target: `{instance}` or, without it, the host. The host's needs `--sftp-server <path>`; the NixOS module passes OpenSSH's. Without it: `unsupported`.
- Paths are absolute, at most 4,096 bytes, without NUL, `.` or `..` segments (`bad_args`).
- Ops (no new protocol version: an older agent answers `unknown_op`, or `unknown_kind` for a stream):
  - With `instance` all of them take `project?` too, as the endpoints do (`?project=`); without it `default`.
  - `files.list {instance?, path}` → `{entries, truncated}`; an entry is `{name, kind, size, mode, uid, gid, modified, target?, target_kind?}`, at most 5,000. `kind` is `file`, `folder`, `link` or `other`.
  - `files.mkdir {path}`, `files.move {path, to}` (not over something that exists: on a host the rename itself makes sure, in an instance only a look beforehand does, so something made at that very moment is replaced), `files.remove {path, recursive}` (never follows a link; `/` is refused). SFTP only knows paths, so someone who can write in the folder could still swap a part of it for a link at the right moment.
- In a VM the guest's root decides what the file server answers, so all of it has a limit: names 1 KiB, link targets 4 KiB, a list 2 MiB of them (then `truncated`), the text of an error 300 characters (its end, where the reason is).
  Deleting a folder stops at a path over 4,096 bytes, and at 128 MiB of what is still to be deleted (the memory used can be 2 to 4 times that).
  An answer may take 35 s, putting an upload on the disk or deleting one file 100 s, an op as a whole 40 s and deleting 290 s: just under what the hub waits, so a server that hangs doesn't keep the host `busy`.
- Stream `files.read {path}`: the first line is JSON `{"size": n}`, then the file. Only regular files; a link is followed. Those that give no size, as in `/proc`, are refused. Those that give a wrong one, as in `/sys`, end with an error.
- Stream `files.write {path, size, overwrite}`: the hub sends `size` bytes. Input to an agent has no window, so the agent answers each piece with its length as a big-endian `u32`,
  and the hub keeps at most 512 KiB unanswered.
  - It writes to a hidden temporary file beside the target, then renames it. A stream that ends early removes it, over a new connection if the first one broke. The error waits at most 10 s for that, so that the hub still gets it. The file stays only if that fails too, for example because the instance stopped (`.incus-ui-….part`).
  - A replaced file keeps its mode and owner. A new one gets `0644` and its folder's owner. Through a link, the file it points to is replaced.
  - A file that is a mount of its own can't be replaced: `/etc/hosts`, `/etc/hostname` and `/etc/resolv.conf` in an OCI container. The error says so; a shell can change them.
  - The agent resolves links itself: Incus's server answers `REALPATH` with the link's own path. Mode and owner of a file are set on the open file, so a folder's owner can't direct them to another file.
    A new folder's owner is set by its path, as SFTP has no other way: in an instance, someone who can write around it could swap it for a link in between.
  - Hard links, ACLs and extended attributes of a replaced file are lost.
- Codes: `not_found`, `denied`, `exists`, `not_empty`, `not_a_file`, `not_a_folder`, `not_running`, `agent_unavailable` (a VM without `incus-agent`), `unsupported`, `files_failed`, `bad_args`, `incus_unavailable`, `incus_error`, `busy`.

## Hub
| Method | Path under `/hosts/{host}/instances/{name}` and `/hosts/{host}` | Does |
|---|---|---|
| GET | `/files?path=` | the folder's entries |
| DELETE | `/files?path=&recursive=` | delete |
| POST | `/files/folder` `{path}` | new folder |
| POST | `/files/move` `{path, to}` | rename or move |
| GET | `/files/content?path=` | download |
| PUT | `/files/content?path=&overwrite=` | upload; needs a `Content-Length` (else `411`) |

- Paths are in the query or the body, never in the URL's path: the access log and a key's activity leave both out.
- A download is always `application/octet-stream`, `attachment`, `nosniff`, `no-store`, with a CSP `sandbox`: a page from a container must not run in the app's origin.
- A download or upload ends when the session or key loses its access, and after 60 s without progress. After the last byte of an upload the hub waits up to 115 s, for a slow disk.
- Transfers share the 16 streams of a host with its shells, consoles and screens (`503 busy`).
- `409` for what the state forbids, `404` for no such file, `403 file_denied`, `408` for an upload that stopped, `502 files_failed`, `503 busy`, `504 timeout`.

## Access
- Instance: any signed-in session. Host: a TOTP code within 10 minutes on each request (`403 reauth_required`), like its shell.
- API keys: an instance's files need `shell`, a host's `host_shell`. Whoever has a shell has the files already, so no new area;
  the areas are now called "Container shell and files" and "Host shell and files".
  An instance that opens the host (`gives_host_access`) needs `host_shell` too, as for its shell.

## App
- A Files tab on an instance and on a host: path as breadcrumbs, folders first, name, size, date. The path is in the URL (`?path=`).
- Upload, new folder, rename, delete (a folder that isn't empty asks for its name), download.
- A UTF-8 text file up to 256 KiB opens in an editor (above that, a text field gets slow). Windows line ends and a byte order mark are kept; mixed line ends are refused.
- Saving reads the file again first and asks if it isn't what was opened. Between that and the write there is a moment in which a change is lost. Leaving with changes asks. A way out that can't ask, such as the browser's Back from one file to another, keeps them until the file is opened again (or the app is closed).
- An upload over an existing file asks first. A browser's upload needs no memory; its download is the browser's own.
- Android saves a download through the system's file dialog, in pieces, so its size doesn't matter. If it fails, half a file is deleted, but an older one is only touched once the hub has started to send.

## Decisions
- 2026-12-25 (Claude, overnight; for Harumi to confirm): host files too, behind a fresh code; keys reuse `shell` and `host_shell`.

## Open
- The Android file dialogs have not been tried on a phone.
- Names that aren't UTF-8 are listed with replacement characters and can't be opened.

## See also
- [spec-agent](spec-agent.md), [spec-backend](spec-backend.md), [spec-api-keys](spec-api-keys.md), [spec-frontend](spec-frontend.md)
