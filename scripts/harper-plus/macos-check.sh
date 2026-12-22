#!/bin/bash
# Run the macOS checks for a PR (merged into master) or for master, and record the result on GitHub.
set -euo pipefail
context='macOS (local)'
fail() { echo "$*" >&2; exit 1; }
[[ $# == 1 && ($1 == master || $1 =~ ^[1-9][0-9]*$) ]] || fail "Usage: $0 PR_NUMBER|master"
[[ $(uname -s) == Darwin ]] || fail "Run this on a Mac"
cd "$(dirname "$0")/../.."
# Ask GitHub for the current name, so this keeps working when the repository is renamed.
repo=$(gh api repos/OA-Creation/harper-plus --jq .full_name)
url="https://github.com/$repo.git"

work="${XDG_CACHE_HOME:-$HOME/.cache}/harper-plus-macos-check"
tree="$work/tree"
mkdir -p "$work"
mkdir "$work/lock" 2>/dev/null || fail "Another check is running. If not, remove $work/lock"
trap 'rm -rf "$work/lock"' EXIT

git fetch --no-tags "$url" master
base=$(git rev-parse FETCH_HEAD)
if [[ $1 == master ]]; then
    sha=$base
    label="master"
else
    # Never build code from a fork on this machine.
    pr=$(gh api "repos/$repo/pulls/$1" --jq '[.state, .base.ref, (.head.repo.full_name // "deleted" | ascii_downcase), .head.sha] | @tsv')
    read -r state target from sha <<< "$pr"
    [[ $state == open && $target == master ]] || fail "Expected an open PR into master"
    [[ $from == "$(tr '[:upper:]' '[:lower:]' <<< "$repo")" ]] || fail "Refusing to run code from $from"
    git fetch --no-tags "$url" "$sha"
    label="merged into ${base:0:8}"
fi

git worktree prune
[[ -e $tree/.git ]] || git worktree add --force --detach "$tree" "$base"
git -C "$tree" checkout --quiet --force --detach "$base"
git -C "$tree" clean -ffdxq -e target
if [[ $sha != "$base" ]]; then
    git -C "$tree" -c user.name=macos-check -c user.email=macos-check@localhost \
        merge --quiet --no-verify --no-gpg-sign --no-edit "$sha" || {
        git -C "$tree" merge --abort || true
        fail "Resolve the conflicts with master first"
    }
fi

cd "$tree/harper-desktop/src-tauri"
# GitHub's runners use the latest stable, whose Clippy may have new lints.
updates=$(rustup check) || [[ -n $updates ]] || fail "rustup check failed"
! grep -Eiq '^stable.*update available' <<< "$updates" || fail "Run rustup update stable first"
rust=$(rustc --version | cut -d' ' -f2)
key="$(git rev-parse 'HEAD^{tree}') $rust"

record() {
    gh api --silent "repos/$repo/statuses/$sha" -f state="$1" -f context="$context" \
        -f description="$label, Rust $rust: $2"
    echo "$sha $1: $2"
}

# A squash merge usually has the same files as the PR that was just checked.
if grep -Fxqs "$key" "$work/passed"; then
    record success "same files already passed"
    exit 0
fi

# Download outside mac-ci-turn, so a slow network doesn't hold a build slot.
cargo fetch
log="$work/$sha.log"
echo "Logging to $log"
# An empty home keeps the tests away from the real Harper settings.
mkdir "$work/lock/home"
# GitHub's setup-rust-toolchain action sets the same RUSTFLAGS.
if mac-ci-turn --build env HOME="$work/lock/home" RUSTFLAGS="-D warnings" \
    CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    just test-desktop-macos > "$log" 2>&1; then
    echo "$key" >> "$work/passed"
    record success "just test-desktop-macos passed"
else
    tail -n 40 "$log" >&2
    record failure "just test-desktop-macos failed"
    exit 1
fi
