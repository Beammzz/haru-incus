#!/usr/bin/env bash
# find-tested.test.sh: the cases of find-tested.sh, against a fake `gh`. Needs no
# network. Run by ci.yml.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/find-tested.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

commit=cccccccccccccccccccccccccccccccccccccccc
tree=1111111111111111111111111111111111111111
head=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
# Not as the API spells it: names of repos differ only in case there.
export GITHUB_REPOSITORY=owner/repo FIND_RETRY_SECONDS=0

# The fake answers from the files of the case in $CASE. It filters as GitHub does,
# so a script that leaves a filter out gets too much. Anything else it is asked
# goes to `unexpected`, which fails the case even if the script carries on.
mkdir "$tmp/bin"
cat > "$tmp/bin/gh" <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail

unexpected() {
  echo "$*" >> "$CASE/unexpected"
  exit 1
}

[ $# = 2 ] && [ "$1" = api ] || unexpected "$*"
path=${2%%\?*}
query=
[ "$path" = "$2" ] || query=${2#*\?}
IFS='&' read -ra params <<<"$query"
prefix="repos/$GITHUB_REPOSITORY"

case $path in
  "$prefix/commits/$COMMIT/pulls")
    [ -z "$query" ] || unexpected "$2"
    echo >> "$CASE/tries"
    file="$CASE/pulls.$(wc -l < "$CASE/tries").json"
    [ -e "$file" ] || file="$CASE/pulls.json"
    cat "$file"
    ;;
  "$prefix"/actions/workflows/*/runs)
    file=${path%/runs}
    file="$CASE/runs-${file##*/}.json"
    [ -e "$file" ] || unexpected "$2"
    filter=.
    seen=
    for param in "${params[@]}"; do
      case $param in
        "head_sha=$HEAD_SHA") seen+=h ;;
        event=pull_request) seen+=e ;;
        per_page=100) ;;
        status=success) filter='map(select(.conclusion == "success"))' ;;
        *) unexpected "$2" ;;
      esac
    done
    [[ $seen == *h* && $seen == *e* ]] || unexpected "$2"
    jq "{workflow_runs: ($filter)}" "$file"
    ;;
  "$prefix"/actions/runs/*/artifacts)
    id=${path%/artifacts}
    file="$CASE/artifacts-${id##*/}.json"
    [ -e "$file" ] || unexpected "$2"
    name=
    for param in "${params[@]}"; do
      case $param in
        name=*) name=${param#name=} ;;
        *) unexpected "$2" ;;
      esac
    done
    jq --arg name "$name" '{artifacts: map(select($name == "" or .name == $name))}' "$file"
    ;;
  "$prefix"/actions/runs/*)
    cat "$CASE/run-${path##*/}.json"
    ;;
  *) unexpected "$2" ;;
esac
FAKE
chmod +x "$tmp/bin/gh"

marker() { # run id, tree, expired
  printf '[{"name": "release-web", "expired": false}, {"name": "tested-tree-%s", "expired": %s}]\n' \
    "$2" "${3:-false}" > "$CASE/artifacts-$1.json"
}

runs() { # workflow file, then id:conclusion for each run, all a second attempt
  local file=$1
  shift
  printf '%s\n' "$@" |
    jq -R 'split(":") | {id: (.[0] | tonumber? // .), conclusion: .[1], run_attempt: 2}' |
    jq -s . > "$CASE/runs-$file.json"
}

edit() { # file of the case, jq filter
  jq "$2" "$CASE/$1" > "$tmp/edited"
  mv "$tmp/edited" "$CASE/$1"
}

# A case starts as a merge that can be reused: run 22 is the answer.
new_case() {
  export CASE="$tmp/$1"
  mkdir "$CASE"
  jq -n --arg commit "$commit" --arg head "$head" '[{
    merged_at: "2026-01-01T00:00:00Z", merge_commit_sha: $commit,
    base: {ref: "main"}, head: {sha: $head, repo: {full_name: "Owner/Repo"}}
  }]' > "$CASE/pulls.json"
  runs ci.yml 11:success
  runs release.yml 22:success
  marker 11 "$tree"
  marker 22 "$tree"
}

failed=0

check() { # expected stdout, expected tries at finding the pull request
  local name=${CASE##*/} out status=0 tries=0 wrong=
  out=$(COMMIT=$commit HEAD_SHA=$head PATH="$tmp/bin:$PATH" \
    "$script" "$commit" "$tree" 2> "$CASE/stderr") || status=$?
  [ ! -e "$CASE/tries" ] || tries=$(wc -l < "$CASE/tries")
  [ "$out" = "$1" ] || wrong+=" printed '$out', not '$1';"
  [ "$status" = 0 ] || wrong+=" exit code $status;"
  [ "$tries" = "$2" ] || wrong+=" $tries tries, not $2;"
  [ -s "$CASE/stderr" ] || wrong+=" no reason on stderr;"
  [ ! -e "$CASE/unexpected" ] || wrong+=" unexpected call: $(head -1 "$CASE/unexpected");"
  if [ -z "$wrong" ]; then
    echo "ok   $name"
  else
    echo "FAIL $name:$wrong"
    failed=1
  fi
}

new_case reuses_the_run_with_the_same_tree
check '22 2' 1

new_case another_tree
marker 11 2222222222222222222222222222222222222222
marker 22 2222222222222222222222222222222222222222
check '' 1

new_case expired_marker
marker 22 "$tree" true
check '' 1

new_case marker_in_only_one_workflow
echo '[]' > "$CASE/artifacts-11.json"
check '' 1

new_case ci_failed
runs ci.yml 11:failure
check '' 1

new_case release_still_running
runs release.yml 22:null
check '' 1

new_case fork
edit pulls.json '.[0].head.repo.full_name = "someone/repo"'
check '' 3

new_case deleted_fork
edit pulls.json '.[0].head.repo = null'
check '' 3

new_case other_base
edit pulls.json '.[0].base.ref = "stable"'
check '' 3

new_case not_merged
edit pulls.json '.[0].merged_at = null'
check '' 3

new_case no_pull_request
echo '[]' > "$CASE/pulls.json"
check '' 3

new_case not_its_merge_commit
edit pulls.json '.[0].merge_commit_sha = "dddddddddddddddddddddddddddddddddddddddd"'
check '' 3

new_case pull_request_known_on_the_third_try
echo '[]' > "$CASE/pulls.1.json"
echo 'Server Error' > "$CASE/pulls.2.json"
check '22 2' 3

new_case api_fails
rm "$CASE/pulls.json" # the fake's `cat` then fails
check '' 3

new_case api_fails_for_the_runs
echo 'Server Error' > "$CASE/runs-release.yml.json"
check '' 1

new_case api_fails_for_the_artifacts
echo 'Server Error' > "$CASE/artifacts-22.json"
check '' 1

new_case id_is_not_a_number
runs release.yml '*:success'
check '' 1

new_case two_runs_the_newer_failed
runs release.yml 33:failure 22:success
marker 33 "$tree"
check '22 2' 1

new_case two_runs_the_newer_without_the_marker
runs release.yml 33:success 22:success
echo '[]' > "$CASE/artifacts-33.json"
check '22 2' 1

new_case two_runs_with_the_marker
runs release.yml 22:success 33:success
marker 33 "$tree"
check '33 2' 1

# A failure that nothing handles: `sleep` rejects this.
new_case something_unforeseen_fails
echo '[]' > "$CASE/pulls.json"
FIND_RETRY_SECONDS=soon check '' 1

new_case attempt_is_not_a_number
edit runs-release.yml.json '.[0].run_attempt = null'
check '' 1

unchanged() { # status, conclusion, attempt now, expected exit code
  local status=0
  jq -n --arg s "$1" --arg c "$2" --argjson a "$3" \
    '{status: $s, conclusion: $c, run_attempt: $a}' > "$CASE/run-22.json"
  COMMIT=$commit HEAD_SHA=$head PATH="$tmp/bin:$PATH" \
    "$script" --unchanged 22 2 2>> "$CASE/stderr" || status=$?
  if [ "$status" = "$4" ]; then
    echo "ok   ${CASE##*/}"
  else
    echo "FAIL ${CASE##*/}: exit code $status, not $4"
    failed=1
  fi
}

new_case the_run_is_as_it_was
unchanged completed success 2 0

new_case the_run_is_running_again
unchanged in_progress null 3 1

new_case the_run_was_run_again
unchanged completed success 3 1

exit "$failed"
