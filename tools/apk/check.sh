#!/usr/bin/env bash
# check.sh APK CERT: fails unless APK is signed by the certificate with the SHA-256 CERT alone, holds
# only arm64 libraries and has the version code of pubspec.yaml. ANDROID_HOME has build-tools 36.0.0.
set -euo pipefail

die() {
  echo "check.sh: $*" >&2
  exit 1
}

[[ $# -eq 2 ]] || die "usage: check.sh <apk> <certificate's SHA-256>"
readonly apk=$1 cert=$2 tools=$ANDROID_HOME/build-tools/36.0.0

certs=$("$tools/apksigner" verify --print-certs "$apk")
echo "$certs"
# One line per signer, so a second signer fails this too.
signers=$(sed -n 's/^.*certificate SHA-256 digest: //p' <<<"$certs")
[[ $signers == "$cert" ]] || die "the APK is not signed with the key of $cert"

entries=$(unzip -Z1 "$apk")
if grep '^lib/' <<<"$entries" | grep -v '^lib/arm64-v8a/' >&2; then
  die "the APK holds native libraries for other ABIs than arm64-v8a"
fi

version_code=$(sed -n 's/^version:[^+]*+\([0-9][0-9]*\).*/\1/p' "$(dirname "$0")/../../frontend/pubspec.yaml")
[[ -n $version_code ]] || die "no version code in pubspec.yaml"
badging=$("$tools/aapt2" dump badging "$apk")
[[ $badging == *" versionCode='$version_code' "* ]] || die "the APK's version code is not $version_code"
echo "CHECK_OK version code $version_code"
