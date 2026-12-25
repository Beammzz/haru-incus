#!/usr/bin/env bash
# find-tested.sh COMMIT TREE: print the id of the release.yml run whose files can
# be released for COMMIT, or nothing. Run by release.yml on `main`.
#
# That is a run of the pull request that COMMIT merged, which built and tested
# TREE (docs/specs/spec-ci-speed.md). Why there is none goes to stderr, and the
# exit code is always 0: any doubt means a full build, never a failed release.
set -euo pipefail
trap 'exit 0' EXIT

give_up() {
  echo "nothing to reuse: $1" >&2
  exit 0
}

[ $# = 2 ] && [ -n "${GITHUB_REPOSITORY:-}" ] ||
  give_up "usage: GITHUB_REPOSITORY=owner/name find-tested.sh COMMIT TREE"
commit=$1
tree=$2
repo=$GITHUB_REPOSITORY

# The last commit of the pull request into `main`, from this repo and not a fork,
# that COMMIT merged. Nothing if there is none.
pull_head() {
  gh api "repos/$repo/commits/$commit/pulls" |
    jq -r --arg commit "$commit" --arg repo "$repo" '
      [.[] | select(.merged_at != null and .merge_commit_sha == $commit and .base.ref == "main"
        and ((.head.repo.full_name // "") | ascii_downcase) == ($repo | ascii_downcase))]
      | .[0].head.sha // empty'
}

# Right after a merge, GitHub may not know the pull request yet.
for try in 1 2 3; do
  if ! head=$(pull_head); then
    why="API error looking for the pull request of $commit"
  elif [ -z "$head" ]; then
    why="no merged pull request into main from this repo has $commit as its merge commit"
  else
    break
  fi
  [ "$try" != 3 ] || give_up "$why"
  echo "$why; trying again" >&2
  sleep "${FIND_RETRY_SECONDS:-5}"
done

# Set `run` to the newest run of workflow $1 that succeeded for `head` and marked
# TREE as tested.
find_run() {
  local ids id marked
  ids=$(gh api "repos/$repo/actions/workflows/$1/runs?head_sha=$head&event=pull_request&status=success" |
    jq -r '.workflow_runs | sort_by(.id) | reverse | .[].id') ||
    give_up "API error listing the runs of $1"
  for id in $ids; do
    [[ $id =~ ^[0-9]+$ ]] || give_up "a run of $1 has no usable id"
    marked=$(gh api "repos/$repo/actions/runs/$id/artifacts?name=tested-tree-$tree" |
      jq '[.artifacts[] | select(.expired == false)] | length') ||
      give_up "API error listing the artifacts of run $id"
    if [[ $marked =~ ^[1-9][0-9]*$ ]]; then
      run=$id
      return
    fi
  done
  give_up "no successful run of $1 for $head has tested the tree $tree"
}

# Both workflows must have tested it. The files are release.yml's.
find_run ci.yml
find_run release.yml

echo "reusing run $run: it tested the tree $tree" >&2
echo "$run"
