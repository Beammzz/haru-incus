# incus-ui

A custom web UI for managing several independent Incus hosts from one place.
They are shown together like a cluster, but each host keeps its own Incus
daemon and no Incus clustering is used.

A hub (Rust) runs on one always-on host. A small agent runs on every Incus host and dials out to it.
The app (Flutter) works on the web and on Android. Design: `docs/INDEX.md`.

## Layout

- `docs/`: design notes and specs (`docs/specs/`)
- `backend/`: Rust workspace: hub, agent and their shared protocol
- `frontend/`: Flutter app (web first)

Status: skeleton only. The design isn't settled yet.
