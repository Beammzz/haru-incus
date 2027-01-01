#!/usr/bin/env bash
# Sets up a Debian 13 x86_64 container to build the Android app. Safe to run again.
# Run as root once (packages and the user `build`); it then carries on as `build`.
# See docs/guides/guide-dev-setup.md.
set -euo pipefail

readonly flutter_version=3.50.3
readonly flutter_archive=flutter_linux_${flutter_version}-stable.tar.xz
readonly flutter_url=https://storage.googleapis.com/flutter_infra_release/releases/stable/linux/$flutter_archive
readonly flutter_sha256=2e33e549e2dc61593bad95296ca55da2bae072c2d84e9c010d80a982037364ce

# Google publishes only a SHA-1 for the command-line tools (repository2-3.xml).
# Not newer: from 21 or later `sdkmanager` may hand over to the "Android CLI", which it downloads unchecked and which reports usage.
readonly cmdline_version=20.0
readonly cmdline_archive=commandlinetools-linux-14742923_latest.zip
readonly cmdline_url=https://dl.google.com/android/repository/$cmdline_archive
readonly cmdline_sha1=48833c34b761c10cb20bcd16582129395d121b27

# What Flutter 3.50.3 and its Android Gradle Plugin 9.3.1 ask for. android-35 is for the `jni` plugin.
readonly sdk_packages=(
  'platforms;android-36'
  'platforms;android-35'
  'build-tools;36.0.0'
  'ndk;28.2.13676358'
  'cmake;3.22.1'
)

readonly debian_packages=(ca-certificates curl git unzip zip xz-utils jq openjdk-21-jdk-headless)

die() {
  echo "setup.sh: $*" >&2
  exit 1
}

# Everything is in main, which bash reads whole before running it: the copy handed to `build` comes on stdin,
# and a command that read stdin would eat the rest of the script and leave bash to exit 0.
main() {
  if [[ $# -ne 1 || $1 != --accept-licenses ]]; then
    die "installing the Android SDK means accepting Google's licences (https://developer.android.com/studio/terms).
Read them, then run: setup.sh --accept-licenses"
  fi

  if [[ $(id -u) -eq 0 ]]; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -q
    apt-get install -y -q --no-install-recommends "${debian_packages[@]}"
    id build >/dev/null 2>&1 || useradd -m -s /bin/bash build
    # `build` may not be able to read this file where it is, so hand it over on stdin.
    exec su - build -c 'bash -s -- --accept-licenses' <"$0"
  fi

  [[ $(id -un) == build ]] || die "run as root or as the user 'build'"
  dpkg -s "${debian_packages[@]}" >/dev/null 2>&1 || die "packages are missing: run once as root"

  # fetch <url> <sha1sum|sha256sum> <checksum>: leaves the file in ~/dl, reusing a good one.
  fetch() {
    local file
    file=$HOME/dl/${1##*/}
    mkdir -p "$HOME/dl"
    if ! echo "$3  $file" | "$2" -c --status 2>/dev/null; then
      curl -fL -sS --retry 3 "$1" -o "$file.part"
      echo "$3  $file.part" | "$2" -c --quiet || die "wrong checksum: $file.part"
      mv "$file.part" "$file"
    fi
  }

  if [[ $(cat "$HOME/flutter/.installed" 2>/dev/null) != "$flutter_version" ]]; then
    fetch "$flutter_url" sha256sum "$flutter_sha256"
    rm -rf "$HOME/flutter" "$HOME/flutter.new"
    mkdir "$HOME/flutter.new"
    tar -xJf "$HOME/dl/$flutter_archive" -C "$HOME/flutter.new"
    echo "$flutter_version" >"$HOME/flutter.new/flutter/.installed"
    mv "$HOME/flutter.new/flutter" "$HOME/flutter"
    rmdir "$HOME/flutter.new"
  fi

  export JAVA_HOME=/usr/lib/jvm/java-21-openjdk-amd64
  export ANDROID_HOME=$HOME/android-sdk
  readonly sdkmanager=$ANDROID_HOME/cmdline-tools/$cmdline_version/bin/sdkmanager

  if [[ ! -x $sdkmanager ]]; then
    fetch "$cmdline_url" sha1sum "$cmdline_sha1"
    rm -rf "$ANDROID_HOME/cmdline-tools" "$ANDROID_HOME/new"
    mkdir -p "$ANDROID_HOME/cmdline-tools" "$ANDROID_HOME/new"
    unzip -q "$HOME/dl/$cmdline_archive" -d "$ANDROID_HOME/new"
    mv "$ANDROID_HOME/new/cmdline-tools" "$ANDROID_HOME/cmdline-tools/$cmdline_version"
    rmdir "$ANDROID_HOME/new"
  fi

  # sdkmanager writes package.xml last. A directory without it is half installed, and would make
  # sdkmanager install next to it, so it goes first.
  missing=()
  for package in "${sdk_packages[@]}"; do
    if [[ ! -f $ANDROID_HOME/${package//;//}/package.xml ]]; then
      rm -rf "${ANDROID_HOME:?}/${package//;//}"
      missing+=("$package")
    fi
  done
  if ((${#missing[@]})); then
    # Accepts the licences these packages need and no others. `yes` ends on a broken pipe,
    # so it stays out of the pipeline that pipefail checks.
    "$sdkmanager" --sdk_root="$ANDROID_HOME" "${missing[@]}" < <(yes)
  fi
  for package in "${sdk_packages[@]}"; do
    [[ -f $ANDROID_HOME/${package//;//}/package.xml ]] || die "not installed: $package"
  done

  # Wins over the project's gradle.properties, whose 8 GiB heap doesn't fit in 4 GiB.
  # No auto-download: a build never adds SDK packages that are not listed above.
  mkdir -p "$HOME/.gradle"
  cat >"$HOME/.gradle/gradle.properties" <<'PROPERTIES'
org.gradle.jvmargs=-Xmx2g -XX:MaxMetaspaceSize=768m
org.gradle.workers.max=2
kotlin.compiler.execution.strategy=in-process
android.builder.sdkDownload=false
PROPERTIES

  flutter=$HOME/flutter/bin/flutter
  "$flutter" config --no-analytics --android-sdk "$ANDROID_HOME" --jdk-dir "$JAVA_HOME" >/dev/null
  "$HOME/flutter/bin/dart" --disable-analytics >/dev/null
  "$flutter" precache --android

  echo SETUP_OK
}

main "$@"; exit
