#!/usr/bin/env bash
# check.sh APK CERT: fails unless APK is signed by the certificate with the SHA-256 CERT alone, holds
# only arm64 libraries and has the version of pubspec.yaml. ANDROID_HOME has build-tools.
set -euo pipefail

die() {
  echo "check.sh: $*" >&2
  exit 1
}

[[ $# -eq 2 ]] || die "usage: check.sh <apk> <certificate's SHA-256>"
readonly apk=$1 cert=$2
tools=$("$(dirname "$0")/build-tools.sh")

certs=$("$tools/apksigner" verify --print-certs "$apk")
echo "$certs"
# One line per signer, so a second signer fails this too.
signers=$(sed -n 's/^.*certificate SHA-256 digest: //p' <<<"$certs")
[[ $signers == "$cert" ]] || die "the APK is not signed with the key of $cert"

entries=$(unzip -Z1 "$apk")
if grep '^lib/' <<<"$entries" | grep -v '^lib/arm64-v8a/' >&2; then
  die "the APK holds native libraries for other ABIs than arm64-v8a"
fi

version=$(sed -n 's/^version: *//p' "$(dirname "$0")/../../frontend/pubspec.yaml")
[[ $version =~ ^([0-9.]+)\+([0-9]+)$ ]] || die "no version with a version code in pubspec.yaml"
version_name=${BASH_REMATCH[1]} version_code=${BASH_REMATCH[2]}
badging=$("$tools/aapt2" dump badging "$apk")
[[ $badging == *" versionCode='$version_code' "* ]] || die "the APK's version code is not $version_code"
[[ $badging == *" versionName='$version_name'"* ]] || die "the APK's version is not $version_name"
echo "CHECK_OK version $version_name, version code $version_code"
