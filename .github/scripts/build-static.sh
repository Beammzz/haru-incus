#!/bin/sh
# Run by release.yml in the Rust Alpine image, with the repo at the working
# directory: test the backend against musl, then build the static binaries of
# this machine's arch into dist/ (`incus-ui-aarch64-linux` and so on).
set -eu

apk add --no-cache bash binutils cmake coreutils git linux-headers make musl-dev openssh-sftp-server perl procps util-linux

system="$(uname -m)-linux"
# For the agent's file tests.
export SFTP_SERVER=/usr/lib/ssh/sftp-server
cd backend
cargo test --locked --workspace --no-fail-fast
CARGO_PROFILE_RELEASE_STRIP=debuginfo cargo build --locked --release -p server -p agent
cd ..

mkdir -p dist
for bin in incus-ui incus-ui-agent; do
  file="dist/$bin-$system"
  cp "backend/target/release/$bin" "$file"
  # A binary that needs a loader or a library doesn't start on NixOS.
  if readelf -ld "$file" | grep -E 'INTERP|NEEDED'; then
    echo "$file isn't static" >&2
    exit 1
  fi
  "$file" --version
done
