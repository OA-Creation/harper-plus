#!/bin/bash
# Fail unless every check, including the local macOS one, passed on a commit.
set -euo pipefail
repo=OA-Creation/harper-plus
context='macOS (local)'
# Every PR and every push to master runs these. GitHub can skip a whole workflow without reporting it, so look for each by name.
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
[[ $# == 2 && $1 =~ ^[0-9a-f]{40}$ ]] || fail "Usage: $0 COMMIT PR_NUMBER|master"

macos=$(gh api "repos/$repo/commits/$1/status?per_page=100" \
    --jq ".statuses[] | select(.context == \"$context\") | .state")
[[ $macos == success ]] || fail "$context is ${macos:-missing} on $1. Run scripts/harper-plus/macos-check.sh $2 on the Mac."

passed=
page=1
while :; do
    runs=$(gh api "repos/$repo/commits/$1/check-runs?per_page=100&page=$page" \
        --jq '.check_runs[] | [.conclusion // .status, .name] | @tsv')
    [[ -n $runs ]] || break
    bad=$(grep -Ev '^(success|skipped|neutral)[[:space:]]' <<< "$runs" || true)
    [[ -z $bad ]] || fail "Not passed on $1:
$bad"
    passed+="$runs"$'\n'
    page=$((page + 1))
done
while read -r name; do
    grep -Fxq "success"$'\t'"$name" <<< "$passed" || fail "Required check has not passed on $1: $name"
done <<< "$required"
