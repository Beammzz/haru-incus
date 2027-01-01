#!/usr/bin/env bash
# sign.sh IN OUT CERT: signs the APK IN as OUT, in place of the key that signed it before, and checks
# the result against the certificate's SHA-256 CERT. Used by .github/workflows/release.yml.
# KEYSTORE_BASE64 is release.p12 in base64, STORE_PASSWORD its password (both made by keygen.sh).
set -euo pipefail
set +x # a trace would print the key
umask 077

die() {
  echo "sign.sh: $*" >&2
  exit 1
}

[[ $# -eq 3 ]] || die "usage: sign.sh <in.apk> <out.apk> <certificate's SHA-256>"
[[ $3 =~ ^[0-9a-f]{64}$ ]] || die "not a SHA-256: $3"
[[ -n ${KEYSTORE_BASE64:-} && -n ${STORE_PASSWORD:-} ]] || die "no signing key: KEYSTORE_BASE64 and STORE_PASSWORD are empty"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
printf %s "$KEYSTORE_BASE64" | base64 --decode >"$tmp/release.p12" || die "KEYSTORE_BASE64 is not base64"

# The password goes through the environment, never into an argument. No v4 signature: it is a file of its own.
tools=$("$(dirname "$0")/build-tools.sh")
"$tools/apksigner" sign --ks "$tmp/release.p12" --ks-type PKCS12 --ks-key-alias incus-ui \
  --ks-pass env:STORE_PASSWORD --v4-signing-enabled false --out "$2" "$1"
chmod 644 "$2"
"$(dirname "$0")/check.sh" "$2" "$3"
