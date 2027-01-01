#!/bin/sh
# Run by release.yml in the Rust Alpine image, with the repo at the working
# directory: test the backend against musl, as the static binaries are built
# (build-static.sh).
set -eu

apk add --no-cache bash binutils cmake coreutils git linux-headers make musl-dev openssh-sftp-server perl procps util-linux

# For the agent's file tests.
export SFTP_SERVER=/usr/lib/ssh/sftp-server
cd backend
# Enough for a backtrace, and quicker to build and link.
export CARGO_PROFILE_DEV_DEBUG=line-tables-only
cargo test --locked --workspace --no-fail-fast
