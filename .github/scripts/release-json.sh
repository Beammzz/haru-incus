#!/usr/bin/env bash
# release-json.sh VERSION DIR: print the `nix/release.json` that makes the flake
# download the files in DIR from the GitHub release of VERSION.
set -euo pipefail

version=$1
dir=$2
assets='{}'
for name in incus-ui-{aarch64,x86_64}-linux incus-ui-agent-{aarch64,x86_64}-linux incus-ui-web.tar.gz; do
  hash="sha256-$(openssl dgst -sha256 -binary "$dir/$name" | base64)"
  assets=$(jq --arg name "$name" --arg hash "$hash" '.[$name] = $hash' <<<"$assets")
done
jq -n --arg version "$version" --argjson assets "$assets" '{version: $version, assets: $assets}'
