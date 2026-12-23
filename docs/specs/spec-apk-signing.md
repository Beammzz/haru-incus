---
id: spec-apk-signing
type: spec
status: active
tags: [android, apk, build]
updated: 2026-12-23
summary: The Android app gets its own signing key instead of the build container's debug key.
---

# Android signing key (phase 5)

## Context
- The APK is signed with the debug key of the build container. If the container is lost, so is the key, and debug keys have a well-known password.

## Design
- `tools/apk/keygen.sh`, run once in the build container, makes the key and a random password in `/home/build/keys/` (readable by `build` only). It refuses to replace an existing key and never prints the password.
- Gradle reads the key through a `key.properties` outside the repo. Without it, `flutter run --release` still uses the debug key.
- `build.sh` fails without the key, and checks the finished APK against the certificate's SHA-256, which is public and committed. So a wrong key can't slip through.
- Harumi backs up `/home/build/keys/` outside `homelab`. The guide says how. Nobody else, Claude included, sees the password.
- Once: uninstall the app on the phone, install the new APK and sign in again. Android refuses an update signed with another key.

## Non-goals
- Play Store, F-Droid or GitHub Releases. The APK is handed over as before.

## Approaches
- **Key in the build container with a backup (picked by Claude):** no change to how builds run.
- Key on the laptop: safer if `homelab` is broken into, but every build needs a second step there.
- Keep the debug key: no reinstall, but a lost container means one anyway, at a bad moment.

## See also
- [guide-dev-setup](../guides/guide-dev-setup.md), [spec-create-linux](spec-create-linux.md)
