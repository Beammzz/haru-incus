#!/usr/bin/env bash
# Makes the key that signs the Android app, in ~/keys/. Run once, as the user `build`, after setup.sh.
# Prints only the certificate's SHA-256, which goes into tools/apk/release-cert.sha256.
# See docs/guides/guide-dev-setup.md.
set -euo pipefail
set +x # a trace would print the password
umask 077

die() {
  echo "keygen.sh: $*" >&2
  exit 1
}

[[ $(id -un) == build ]] || die "run as the user 'build'"
[[ $# -eq 0 ]] || die "usage: keygen.sh"
readonly keys=$HOME/keys alias=incus-ui
[[ ! -e $keys && ! -L $keys ]] || die "$keys exists: not replacing a key"

# Made next to ~/keys and renamed once complete, so a run that fails leaves no ~/keys behind.
new=$(mktemp -d "$keys.new.XXXXXX")
trap 'rm -rf "$new"' EXIT

# The password goes only into key.properties and keytool's environment, never into an argument.
password=$(od -An -v -tx1 -N32 /dev/urandom | tr -d ' \n')
[[ ${#password} -eq 64 ]] || die "could not make a password"

# keytool reports progress and errors alike; show it only when it fails.
if ! log=$(STORE_PASSWORD=$password keytool -genkeypair -storetype PKCS12 -keystore "$new/release.p12" \
  -storepass:env STORE_PASSWORD -alias "$alias" -keyalg RSA -keysize 4096 -validity 10000 -dname CN=incus-ui \
  2>&1 </dev/null); then
  die "keytool could not make the key: $log"
fi

printf 'storeFile=%s\nstorePassword=%s\nkeyAlias=%s\nkeyPassword=%s\n' \
  "$keys/release.p12" "$password" "$alias" "$password" >"$new/key.properties"

# The SHA-256 of the certificate itself, written as `apksigner verify --print-certs` writes it.
sha256=$(STORE_PASSWORD=$password keytool -exportcert -keystore "$new/release.p12" \
  -storepass:env STORE_PASSWORD -alias "$alias" </dev/null | sha256sum) || die "keytool could not read the key back"

mv -T "$new" "$keys"
trap - EXIT
echo "${sha256%% *}"
