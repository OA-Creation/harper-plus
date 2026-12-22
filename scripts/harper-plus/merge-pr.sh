#!/bin/bash
# Merge a PR only if every check, including the local macOS one, passed on its latest commit.
set -euo pipefail
fail() { echo "$*" >&2; exit 1; }
[[ $# == 2 && $1 =~ ^[1-9][0-9]*$ && ($2 == squash || $2 == merge) ]] || fail "Usage: $0 PR_NUMBER squash|merge"

# Ask GitHub for the current name, so this keeps working when the repository is renamed.
repo=$(gh api repos/OA-Creation/harper-plus --jq .full_name)
pr=$(gh api "repos/$repo/pulls/$1" --jq '[.state, .draft, .base.ref, .head.sha] | @tsv')
read -r state draft target sha <<< "$pr"
[[ $state == open && $draft == false && $target == master ]] || fail "Expected an open, non-draft PR into master"

"$(dirname "$0")/require-checks.sh" "$sha" "$1"

# GitHub rejects the merge if the PR has moved past the commit checked above.
gh api -X PUT "repos/$repo/pulls/$1/merge" -f sha="$sha" -f merge_method="$2" --jq '.sha'
