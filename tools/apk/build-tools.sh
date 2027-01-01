#!/usr/bin/env bash
# build-tools.sh: prints the directory of the newest build-tools in ANDROID_HOME. setup.sh installs one
# version, GitHub's runners have several and drop the old ones.
set -euo pipefail

dir=$ANDROID_HOME/build-tools
version=$(ls "$dir" | grep -E '^[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -n 1) || true
[[ -n $version ]] || { echo "build-tools.sh: none in $dir" >&2; exit 1; }
echo "$dir/$version"
