#!/usr/bin/env bash
# Builds the release APK from a source tar (`git archive`). Run as the user `build`, after setup.sh.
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

export JAVA_HOME=/usr/lib/jvm/java-21-openjdk-amd64
export ANDROID_HOME=$HOME/android-sdk
readonly src=$HOME/src out=$HOME/out
readonly apk=build/app/outputs/flutter-apk/app-arm64-v8a-release.apk

rm -rf "$src"
mkdir "$src" "$out"
tar -xf "$1" -C "$src"
cd "$src/frontend"

"$HOME/flutter/bin/flutter" pub get --enforce-lockfile
# Signed with this user's ~/.android/debug.keystore, so each APK installs over the last one. Keep it.
# No Gradle daemon: one left over from earlier builds keeps growing until the 4 GiB run out.
# --split-per-abi leaves out the plugins' libraries for other ABIs, so a 32-bit phone refuses the APK
# instead of installing one that can't start. The -P keeps the version code of pubspec.yaml.
"$HOME/flutter/bin/flutter" build apk --no-pub --no-android-gradle-daemon --release --target-platform android-arm64 \
  --split-per-abi -P force-version-code-ignoring-abi=true

"$ANDROID_HOME/build-tools/36.0.0/apksigner" verify --print-certs "$apk"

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
