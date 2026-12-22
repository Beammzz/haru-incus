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
readonly apk=build/app/outputs/flutter-apk/app-release.apk

rm -rf "$src"
mkdir "$src" "$out"
tar -xf "$1" -C "$src"
cd "$src/frontend"

"$HOME/flutter/bin/flutter" pub get --enforce-lockfile
# Signed with this user's ~/.android/debug.keystore, so each APK installs over the last one. Keep it.
"$HOME/flutter/bin/flutter" build apk --no-pub --release --target-platform android-arm64

"$ANDROID_HOME/build-tools/36.0.0/apksigner" verify --print-certs "$apk"
cp "$apk" "$out/"
cd "$out"
sha256sum app-release.apk | tee app-release.apk.sha256

echo BUILD_OK
