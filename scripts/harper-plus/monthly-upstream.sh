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
    echo "Merged PR $2 at $commit"
else
    tag=$(git for-each-ref --sort=-version:refname --format='%(refname:strip=3)' refs/harper-plus/upstream |
        awk '/^v[0-9]+\.[0-9]+\.[0-9]+$/ && !found {print; found=1}')
    [[ -n $tag ]] || fail "No upstream stable tag"
    branch="sync/upstream-$tag"
    commit="refs/harper-plus/upstream/$tag"
fi

ref="refs/harper-plus/upstream/$tag"
if git merge-base --is-ancestor "$ref" origin/master; then
    git switch --detach origin/master
    git fetch --prune --no-tags origin "refs/tags/plus-v*:refs/harper-plus/releases/plus-v*"
    releases=$(gh release list -R OA-Creation/harper-plus --limit 1000 --exclude-drafts --exclude-pre-releases \
        --json tagName --jq '.[].tagName')
    candidates=$(git for-each-ref --contains="$commit" --sort=-version:refname \
        --format='%(refname:strip=3)' refs/harper-plus/releases)
    for candidate in $candidates; do
        [[ $candidate =~ ^plus-v[0-9]+\.[0-9]+\.[0-9]+$ ]] || continue
        grep -Fxq "$candidate" <<< "$releases" || continue
        dir=$(mktemp -d)
        trap 'rm -rf "$dir"' EXIT
        if mac-ci-turn --build gh release download "$candidate" -R OA-Creation/harper-plus --dir "$dir" &&
            python3 scripts/harper-plus/verify-release.py "$dir" "${candidate#plus-v}"; then
            echo "$tag published and verified in $candidate"
            exit 0
        fi
        fail "Public release $candidate failed verification. Repair its assets before retrying."
    done
    version=$(python3 scripts/harper-plus/next-version.py)
    echo "$tag merged, pending release $version from $(git rev-parse HEAD)"
    mac-ci-turn --build just test-rust || fail "Post-merge tests failed"
    exec scripts/harper-plus/release-macos.sh --publish "$version"
fi

existing=$(gh pr list -R OA-Creation/harper-plus --head "$branch" --base master --json url --jq '.[].url')
if [[ -n $existing ]]; then
    echo "Already open: $existing"
    exit 0
fi
remote=$(git ls-remote --heads origin "refs/heads/$branch")
if [[ -n $remote ]]; then
    git fetch --no-tags origin "$branch"
fi
if git show-ref --verify --quiet "refs/heads/$branch"; then
    git switch "$branch"
    if [[ -n $remote ]]; then
        git merge --ff-only "origin/$branch" || fail "Diverged sync branch"
    fi
elif [[ -n $remote ]]; then
    git switch --track "origin/$branch"
else
    git switch -c "$branch" origin/master
fi
git merge --no-edit origin/master || fail "Resolve master conflicts on $branch"
git merge --no-ff --no-commit "$ref" || true
if git rev-parse --verify --quiet MERGE_HEAD >/dev/null; then
    # Upstream still changes files that this repository deleted, and adds new ones next to them.
    echo "Deleting again:"
    git rm -rf --ignore-unmatch --pathspec-from-file=scripts/harper-plus/removed-upstream-paths.txt
    echo "New files from upstream. Add what the Mac app doesn't need to removed-upstream-paths.txt:"
    git diff --cached --name-only --no-renames --diff-filter=A HEAD
    [[ -z $(git ls-files --unmerged) ]] || fail "Resolve conflicts on $branch, finish the merge and rerun the tests before opening a PR"
    git commit --no-edit
fi
git merge-base --is-ancestor "$ref" HEAD || fail "Could not merge $tag into $branch"
mac-ci-turn --build just test-rust || fail "Rust tests failed on $branch"
git push -u origin "$branch"
gh pr create -R OA-Creation/harper-plus --head "$branch" --base master \
    --title "chore: merge upstream $tag" \
    --body "Prepared by an AI-assisted automation.

Merge Automattic/harper $tag. Local Rust tests passed. Use a merge commit to preserve the upstream tag history. After merge, run scripts/harper-plus/monthly-upstream.sh --after-merge PR_NUMBER."
