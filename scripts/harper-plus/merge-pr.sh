#!/bin/bash
# Merge a PR only if every check, including the local macOS one, passed on its latest commit.
set -euo pipefail
repo=OA-Creation/harper-plus
context='macOS (local)'
# Every PR runs these. GitHub can skip a whole workflow without reporting it, so look for each by name.
required='just check-rust
just check-js
just test-rust
just test-harperjs
just test-vscode
just test-chrome-plugin
just test-firefox-plugin
just test-obsidian
just check-desktop
just build-desktop-windows
just test-desktop-release
chrome-plugin
wp-plugin'
fail() { echo "$*" >&2; exit 1; }
[[ $# == 2 && $1 =~ ^[1-9][0-9]*$ && ($2 == squash || $2 == merge) ]] || fail "Usage: $0 PR_NUMBER squash|merge"

pr=$(gh api "repos/$repo/pulls/$1" --jq '[.state, .draft, .base.ref, .head.sha] | @tsv')
read -r state draft target sha <<< "$pr"
[[ $state == open && $draft == false && $target == master ]] || fail "Expected an open, non-draft PR into master"

macos=$(gh api "repos/$repo/commits/$sha/status?per_page=100" \
    --jq ".statuses[] | select(.context == \"$context\") | .state")
[[ $macos == success ]] || fail "$context is ${macos:-missing} on $sha. Run scripts/harper-plus/macos-check.sh $1 on the Mac."

passed=
page=1
while :; do
    runs=$(gh api "repos/$repo/commits/$sha/check-runs?per_page=100&page=$page" \
        --jq '.check_runs[] | [.conclusion // .status, .name] | @tsv')
    [[ -n $runs ]] || break
    bad=$(grep -Ev '^(success|skipped|neutral)[[:space:]]' <<< "$runs" || true)
    [[ -z $bad ]] || fail "Not passed on $sha:
$bad"
    passed+="$runs"$'\n'
    page=$((page + 1))
done
while read -r name; do
    grep -Fxq "success"$'\t'"$name" <<< "$passed" || fail "Required check has not passed on $sha: $name"
done <<< "$required"

# GitHub rejects the merge if the PR has moved past the commit checked above.
gh api -X PUT "repos/$repo/pulls/$1/merge" -f sha="$sha" -f merge_method="$2" --jq '.sha'
