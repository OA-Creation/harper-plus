#!/bin/bash
# Run without arguments to prepare a PR. Resume with --after-merge PR after a merge commit.
set -euo pipefail
cd "$(dirname "$0")/../.."
fail() { echo "$*" >&2; exit 1; }
trap 'echo "Upstream sync failed at line $LINENO" >&2' ERR
[[ $# == 0 || ($# == 2 && $1 == --after-merge && $2 =~ ^[0-9]+$) ]] || fail "Usage: $0 [--after-merge PR]"
[[ -z $(git status --porcelain) ]] || fail "Use a clean checkout"
case $(git remote get-url --push origin) in
    https://github.com/OA-Creation/harper-plus.git|git@github.com:OA-Creation/harper-plus.git) ;;
    *) fail "Unexpected fork remote" ;;
esac
case $(git remote get-url upstream) in
    https://github.com/Automattic/harper.git|git@github.com:Automattic/harper.git) ;;
    *) fail "Unexpected upstream remote" ;;
esac
git fetch --no-tags origin master
git fetch --no-tags upstream 'refs/tags/v*:refs/harper-plus/upstream/v*'

if [[ $# == 2 ]]; then
    pr=$(gh pr view "$2" -R OA-Creation/harper-plus --json state,baseRefName,headRefName,mergeCommit \
        --jq '[.state,.baseRefName,.headRefName,.mergeCommit.oid] | @tsv')
    read -r state base branch commit <<< "$pr"
    [[ $state == MERGED && $base == master && $branch =~ ^sync/upstream-v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Expected a merged upstream sync PR"
    tag=${branch#sync/upstream-}
    git merge-base --is-ancestor "$commit" origin/master || fail "Merge not in master"
    git merge-base --is-ancestor "refs/harper-plus/upstream/$tag" "$commit" || fail "Upstream history missing. Use a merge commit, not squash."
    git switch --detach origin/master
    git fetch --no-tags origin "refs/tags/plus-v*:refs/harper-plus/releases/plus-v*"
    if [[ -n $(git for-each-ref --contains="$commit" --format="%(refname)" refs/harper-plus/releases) ]]; then
        echo "$tag already released"
        exit 0
    fi
    version=$(python3 scripts/harper-plus/next-version.py)
    mac-ci-turn --build just test-rust || fail "Post-merge tests failed"
    exec scripts/harper-plus/release-macos.sh --publish "$version"
fi

tag=$(git for-each-ref --sort=-version:refname --format='%(refname:strip=3)' refs/harper-plus/upstream |
    awk '/^v[0-9]+\.[0-9]+\.[0-9]+$/ && !found {print; found=1}')
[[ -n $tag ]] || fail "No upstream stable tag"
ref="refs/harper-plus/upstream/$tag"
if git merge-base --is-ancestor "$ref" origin/master; then
    echo "$tag already included"
    exit 0
fi

branch="sync/upstream-$tag"
existing=$(gh pr list -R OA-Creation/harper-plus --head "$branch" --base master --json url --jq '.[].url')
if [[ -n $existing ]]; then
    echo "Already open: $existing"
    exit 0
fi
git switch -c "$branch" origin/master
git merge --no-ff --no-edit "$ref" || fail "Resolve conflicts on $branch, finish the merge and rerun the tests before opening a PR"
mac-ci-turn --build just test-rust || fail "Rust tests failed on $branch"
git push -u origin "$branch"
gh pr create -R OA-Creation/harper-plus --head "$branch" --base master \
    --title "chore: merge upstream $tag" \
    --body "Prepared by an AI-assisted automation.

Merge Automattic/harper $tag. Local Rust tests passed. Use a merge commit to preserve the upstream tag history. After merge, run scripts/harper-plus/monthly-upstream.sh --after-merge PR_NUMBER."
