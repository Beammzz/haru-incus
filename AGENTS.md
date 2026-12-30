# AGENTS.md

incus-ui: one dashboard over several independent Incus hosts. Hub + per-host agent in Rust (`backend/`), app in Flutter (`frontend/`, web + Android).

- Start with `docs/INDEX.md`, then open only the docs you need.
- Picking the next feature: see what is still missing against `incus-ui-canonical` and Incus in [docs/reference/reference-feature-gaps.md](docs/reference/reference-feature-gaps.md) (sorted by priority).
- Whenever you add a new feature or close a gap, update [docs/reference/reference-feature-gaps.md](docs/reference/reference-feature-gaps.md) and its `updated:` date in the same commit.
- Doc rules: `docs/README.md`. New doc: copy `docs/_TEMPLATE.md`, then run `docs/index.sh`.
- When you change behaviour, update the matching doc and its `updated:` date in the same commit.
- This repo is public. Never commit secrets (certs, keys, passwords, tokens, `.env`), real IPs,
  domains or how to log in to the hosts.
- Private host details (addresses, SSH, deploy commands, links to the phones' docs) are in `local/README.md`
  when present. It's gitignored. Read it when you need to reach a host. Never copy from it into tracked files.
- When `INCUS_UI_URL` and `INCUS_UI_KEY` are set, the hosts can be read (and acted on where allowed) through the hub API: see `docs/guides/guide-agent-api.md`.
