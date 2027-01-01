---
id: guide-dependencies
type: guide
status: active
tags: [build, backend, frontend, android, nix]
updated: 2027-01-01
summary: How every external dependency is locked, how to check and update one, and what the 2027-01-01 check found.
---

# Dependencies

## Context
A new version of a dependency can carry a backdoor. So nothing external changes by itself: every version is exact and has a checksum in git, and builds fail on anything else.

## What locks what
| What | Versions | Checksums | Enforced by |
|---|---|---|---|
| Rust crates | `=x.y.z` in `Cargo.toml` (direct), `backend/Cargo.lock` (all) | `Cargo.lock` | `cargo --locked`, Nix |
| Dart packages | exact in `pubspec.yaml` (direct), `frontend/pubspec.lock` (all) | `pubspec.lock`, and its copy `pubspec.lock.json` for Nix | `flutter pub get --enforce-lockfile`, Nix |
| Gradle libraries and plugins | `settings.gradle.kts`, the plugins' own files | `frontend/android/gradle/verification-metadata.xml` | Gradle |
| Gradle itself | `gradle-wrapper.properties` | the same file | Gradle wrapper |
| Flutter and the Android command-line tools for the APK | `tools/apk/setup.sh` | the same file | `setup.sh` |
| Rust, Flutter and every tool of the dev shell | `flake.lock` | `flake.lock`, nixpkgs | Nix |
| GitHub Actions, Docker images | `.github/workflows/` | commit or digest | GitHub, Docker |
| Fonts | files in `frontend/` | git | git |

Only a version, no checksum of ours:
- Packages of Alpine and Debian in the release's build containers: the newest of that distribution release, signed by it.
- The Android SDK's packages (`platforms`, `build-tools`, `ndk`, `cmake`): exact versions. `sdkmanager` checks them against Google's list.
- Flutter's engine files, which the checked Flutter names by hash and downloads from Google.

## Update one
1. Wait until the version is at least 7 days old, unless it fixes a security hole that affects us. Most bad releases are found within days.
2. Read its changelog. For a small project (`xterm_plus`, `zmodem`, `hyperlocal`), read the whole diff of the published package, not of the repo.
3. Change one dependency at a time, and check in the diff of the lock file that nothing else moved.
   - Rust: change `=x.y.z` in each `Cargo.toml` that has it, then `cargo update -p <crate> --precise <version>`. Never a plain `cargo update`.
   - Dart: change `pubspec.yaml`, then `flutter pub get`, then write `pubspec.lock.json` ([guide-dev-setup](guide-dev-setup.md)). Never `flutter pub upgrade`.
   - Android: in the build container, in `frontend/android` of a tree that was built once (that makes `gradlew`):
     `./gradlew --no-daemon --write-verification-metadata sha256 -Ptarget-platform=android-arm64 :app:assembleRelease :app:assembleDebug`.
     It adds to the file and removes nothing. Look at each new line in the diff.
     Ask the same repositories in the same order as the build: a few files differ between them (the portal's own `*.gradle.plugin-*.pom`, Google's `transform-api`), and CI refuses the wrong one.
4. Run the tests.

## Check for known holes
Locked versions don't get security fixes either, so look now and then:
- Rust: `nix run nixpkgs#cargo-audit -- audit -f backend/Cargo.lock`
- All: compare the lock files with the lists of [OSV](https://osv.dev) (`crates.io`, `Pub`, `Maven`, `GitHub Actions`).

## Check of 2027-01-01
Checked: 346 crates, 97 Dart packages, 505 Gradle libraries, 5 Actions, 2 Docker images, Gradle, Flutter and the command-line tools.
- Every checksum is the one the publisher gives, for all but the Gradle libraries. Theirs are of what was downloaded that day, from Google and its mirror of Maven Central; CI compares them with Maven Central itself. All were also compared with Google's repository and the Gradle Plugin Portal.
- No crate, Dart package or Action has a known hole or malware (OSV). None is yanked, retracted or discontinued.
- The crates' build scripts and macros were searched for downloads, and for reading secrets: nothing found. The code of all packages was not read, only `xterm_plus` 4.1.0 to 4.2.0.
- Known holes in the Android Gradle Plugin's and Kotlin's own libraries (netty, Bouncy Castle, Guava, commons-compress and others). They run only while building and aren't in the app. They go away with a newer plugin, not by themselves.
- Left out because they were under 7 days old: `tokio` 1.55.1, `dio` 5.12.0, `reqwest` 0.13.6, `hyper-util` 0.1.23, `flate2` 1.2.0, `serde_json` 1.0.158, `anyhow` 1.0.106, `swagger_parser` 2.5.1.
  `dio` 5.12.0 is worth it later: 5.11.1 can time out a download while the app is still writing the last piece.
