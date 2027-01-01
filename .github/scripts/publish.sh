#!/usr/bin/env bash
# publish.sh VERSION DIR: make the GitHub release of VERSION from the files in
# DIR, then move the branch `stable` to it. Run by release.yml on `main`.
#
# Hosts follow `stable`: the released commit plus `nix/release.json`, the hashes
# of the release's files. It moves last, so a run that stops early changes
# nothing for them, and running it again picks up where it stopped.
set -euo pipefail

version=$1
dir=$2
tag="v$version"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

shopt -s nullglob
files=("$dir"/*)
if [ "${#files[@]}" = 0 ]; then
  echo "no files in $dir" >&2
  exit 1
fi
base="${RELEASE_BASE_URL:-https://github.com/$GITHUB_REPOSITORY/releases/download}"

git fetch --quiet --tags origin
parents=()
if git rev-parse --quiet --verify origin/stable >/dev/null; then
  current=$(git show origin/stable:nix/release.json | jq -r .version)
  if [ "$current" = "$version" ]; then
    echo "stable is already at $version"
    exit 0
  fi
  if [ "$(printf '%s\n' "$current" "$version" | sort -V | tail -1)" != "$version" ]; then
    echo "stable is at $current, newer than $version: refusing to go back" >&2
    exit 1
  fi
  parents=(-p "$(git rev-parse origin/stable)")
fi

# A release that is out is never changed: its files may be in use. A draft is
# what an earlier run left.
if ! draft=$(gh release view "$tag" --json isDraft --jq .isDraft 2>"$tmp/error"); then
  if ! grep -qi "release not found" "$tmp/error"; then
    cat "$tmp/error" >&2
    exit 1
  fi
  draft=none
fi
if [ "$draft" != false ]; then
  [ "$draft" = none ] || gh release delete "$tag" --yes
  gh release create "$tag" --draft --target "$GITHUB_SHA" --title "$tag" --generate-notes "${files[@]}"
  gh release edit "$tag" --draft=false
  git fetch --quiet --tags origin
fi

# Hash what a host will download.
got=$tmp/got
mkdir "$got"
for file in "${files[@]}"; do
  name=$(basename "$file")
  curl --fail --silent --show-error --location --retry 5 --retry-all-errors \
    --output "$got/$name" "$base/$tag/$name"
done

# From the tag, not from what is checked out: the files belong to that commit.
source=$(git rev-parse "$tag^{commit}")
json=$("$(dirname "$0")/release-json.sh" "$version" "$got" | git hash-object -w --stdin)
GIT_INDEX_FILE=$tmp/index
export GIT_INDEX_FILE
git read-tree "$source"
git update-index --add --cacheinfo "100644,$json,nix/release.json"
commit=$(git commit-tree "$(git write-tree)" "${parents[@]}" -p "$source" -m "release: $version")
git push origin "$commit:refs/heads/stable"
