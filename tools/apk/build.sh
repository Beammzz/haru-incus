#!/usr/bin/env bash
# Builds the release APK from a source tar (`git archive`). Run as the user `build`, after setup.sh and,
# once, keygen.sh.
# Leaves app-release.apk and app-release.apk.sha256 in ~/out.
set -euo pipefail

die() {
  echo "build.sh: $*" >&2
  exit 1
}

[[ $(id -un) == build ]] || die "run as the user 'build'"
# First, so that no APK of an earlier build stays behind when this one fails, whatever fails.
rm -rf "$HOME/out"
[[ $# -eq 1 && -f $1 ]] || die "usage: build.sh <source.tar>"
# Gradle signs with the key that this file names (frontend/android/app/build.gradle.kts).
export INCUS_UI_KEY_PROPERTIES=$HOME/keys/key.properties
[[ -f $INCUS_UI_KEY_PROPERTIES ]] || die "no signing key: run keygen.sh first"

export JAVA_HOME=/usr/lib/jvm/java-21-openjdk-amd64
export ANDROID_HOME=$HOME/android-sdk
readonly src=$HOME/src out=$HOME/out
readonly apk=build/app/outputs/flutter-apk/app-arm64-v8a-release.apk

rm -rf "$src"
mkdir "$src" "$out"
tar -xf "$1" -C "$src"
# Checked before the build, which takes long. Anything but a SHA-256 is the placeholder.
release_cert=$(<"$src/tools/apk/release-cert.sha256")
[[ $release_cert =~ ^[0-9a-f]{64}$ ]] ||
  die "no release certificate yet: run keygen.sh and put the SHA-256 it prints into tools/apk/release-cert.sha256"
cd "$src/frontend"

"$HOME/flutter/bin/flutter" pub get --enforce-lockfile
# No Gradle daemon: one left over from earlier builds keeps growing until the 4 GiB run out.
# --split-per-abi leaves out the plugins' libraries for other ABIs, so a 32-bit phone refuses the APK
# instead of installing one that can't start. The -P keeps the version code of pubspec.yaml.
"$HOME/flutter/bin/flutter" build apk --no-pub --no-android-gradle-daemon --release --target-platform android-arm64 \
  --split-per-abi -P force-version-code-ignoring-abi=true

certs=$("$ANDROID_HOME/build-tools/36.0.0/apksigner" verify --print-certs "$apk")
echo "$certs"
# One line per signer, so a second signer fails this too.
signers=$(sed -n 's/^.*certificate SHA-256 digest: //p' <<<"$certs")
[[ $signers == "$release_cert" ]] || die "the APK is not signed with the release key of release-cert.sha256"

entries=$(unzip -Z1 "$apk")
if grep '^lib/' <<<"$entries" | grep -v '^lib/arm64-v8a/' >&2; then
  die "the APK holds native libraries for other ABIs than arm64-v8a"
fi
version_code=$(sed -n 's/^version:[^+]*+\([0-9][0-9]*\).*/\1/p' pubspec.yaml)
[[ -n $version_code ]] || die "no version code in pubspec.yaml"
badging=$("$ANDROID_HOME/build-tools/36.0.0/aapt2" dump badging "$apk")
[[ $badging == *" versionCode='$version_code' "* ]] || die "the APK's version code is not $version_code"

cp "$apk" "$out/app-release.apk"
cd "$out"
sha256sum app-release.apk | tee app-release.apk.sha256

echo BUILD_OK
