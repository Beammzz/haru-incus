# backend (Rust)

Cargo workspace for the hub, per-host agent, and their shared wire protocol. Design:
[spec-backend](../docs/specs/spec-backend.md) and [spec-agent](../docs/specs/spec-agent.md).

Run inside the repo's dev shell: `nix develop`, then `cd backend`.

- Tests: `cargo test`. Lint: `cargo clippy --all-targets -- -D warnings`. Format: `cargo fmt --check`.
- OpenAPI spec: `cargo run -p server --bin incus-ui -- openapi > ../docs/reference/openapi.json` (checked by tests).

## Crates
- `crates/protocol`: hub↔agent WebSocket framing, message types, mTLS fingerprints, and enrollment tokens.
- `crates/server` (`incus-ui`): Axum hub serving the typed REST/WebSocket API, RD Gateway (`/remoteDesktopGateway/`), Prometheus `/metrics`, Flutter web build, SQLite state, and mTLS agent listener.
- `crates/agent` (`incus-ui-agent`): per-host agent dialing out to the hub over mTLS, talking to Incus over its local unix socket, serving host/instance shells, SPICE screen, SFTP files, TCP forwarding, auto-firewall, and NixOS flake updates.
