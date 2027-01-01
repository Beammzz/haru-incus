#!/bin/sh
# Run by release.yml in the Rust Alpine image, with the repo at the working
# directory: build the static binaries of this machine's arch into dist/
# (`incus-ui-aarch64-linux` and so on). test-static.sh runs the tests.
set -eu

apk add --no-cache bash binutils cmake coreutils git linux-headers make musl-dev perl

system="$(uname -m)-linux"
cd backend
CARGO_PROFILE_RELEASE_STRIP=debuginfo cargo build --locked --release -p server -p agent
cd ..

mkdir -p dist
for bin in incus-ui incus-ui-agent; do
  file="dist/$bin-$system"
  cp "backend/target/release/$bin" "$file"
  # A binary that needs a loader or a library doesn't start on NixOS.
  # In two steps: of a pipeline, `sh` would miss that readelf failed.
  headers=$(readelf -ld "$file")
  if echo "$headers" | grep -E 'INTERP|NEEDED'; then
    echo "$file isn't static" >&2
    exit 1
  fi
  "$file" --version
done
