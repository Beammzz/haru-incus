# frontend (Flutter: web + Android)

The HaruIncus app. It talks only to the hub's typed API. Design: `docs/specs/spec-frontend.md`.

Run everything inside the repo's dev shell: `nix develop`, then `cd frontend`.

- Tests: `flutter test`. Lint: `flutter analyze`.
- Web build: `flutter build web --no-web-resources-cdn` (the hub serves `build/web` at `/`). The flag bundles CanvasKit and the
  fonts, so the page loads nothing from a CDN; the hub's CSP (`docs/specs/spec-backend.md`) would block a CDN anyway.
- Android: `flutter build apk` on a machine with the Android SDK (package `dev.harumi.haruincus`).

## Layout
- `lib/api/`: generated client. Don't edit. Regenerate after `docs/reference/openapi.json` changes:
  `dart run swagger_parser` (config in `swagger_parser.yaml`; `--check` tells whether it's current).
- `lib/core/`: hub connection (`api.dart`), session and auth mode (`session.dart`), event socket (`events.dart`), design tokens and theme
  (`tokens.dart`, `theme.dart`; the source is `DESIGN.md` at the root).
- `lib/features/<area>/{data,providers,widgets}`: `auth` (sign-in, settings), `cloud_init`, `create`, `dashboard`, `editor`, `files`, `hosts`, `images`, `instances`, `keys`, `networks`, `profiles`, `projects`, `rdp`, `screen`, `shell_layout`, `storage`, `tasks`, `terminal`, `transfers`, `updates`.
- `test/support/`: a fake hub (Dio interceptor) and a fake event socket.

## Web vs Android
- Web: cookie session, writes send `X-Incus-UI: 1`, the event socket uses the cookie.
- Android: the sign-in form asks for the server URL; the bearer token goes in `flutter_secure_storage`
  and on every request and the event socket's upgrade.
