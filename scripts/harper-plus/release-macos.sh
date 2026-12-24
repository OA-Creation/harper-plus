#!/bin/bash
# Run on the release commit. Use --dry-run to sign locally without submitting anything.
set +x
set -euo pipefail

repo=OA-Creation/harper-plus
identity='Developer ID Application: JIANWEI LI'
key="$HOME/.config/harper-plus/updater.key"
target=aarch64-apple-darwin
cd "$(dirname "$0")/../.."
root=$PWD

fail() { echo "$*" >&2; exit 1; }
[[ $# == 2 && ($1 == --dry-run || $1 == --publish) ]] || fail "Usage: $0 --dry-run|--publish MAJOR.MINOR.PATCH"
command -v minisign >/dev/null || fail "Install minisign to verify updater signatures"
command -v cargo-about >/dev/null || fail "cargo-about is not on PATH. Install it with: cargo install --locked cargo-about --features cli"
mode=$1
version=$2
[[ $version =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || fail "Expected a numeric release version"
tag="plus-v$version"
commit=$(git rev-parse HEAD)
[[ -f $key && ! -L $key && $(stat -f %Lp "$key") == 600 ]] || fail "Expected a private updater key with mode 600"
python3 - "$key.pub" "$version" <<'PY'
import json, pathlib, sys
config = json.loads(pathlib.Path('harper-desktop/src-tauri/tauri.conf.json').read_text())
if pathlib.Path(sys.argv[1]).read_text().strip() != config['plugins']['updater']['pubkey']:
    sys.exit("Updater public key mismatch")
if config['identifier'] != 'com.klaragraff.harper':
    sys.exit("Unexpected application identifier")
if tuple(map(int, sys.argv[2].split('.'))) <= tuple(map(int, config['version'].split('.'))):
    sys.exit("Release must advance the upstream version")
PY

download_release() {
    downloaded=$(mktemp -d)
    trap 'rm -rf "$downloaded"' EXIT
    mac-ci-turn --build gh release download "$tag" -R OA-Creation/harper-plus --dir "$downloaded"
    python3 scripts/harper-plus/verify-release.py "$downloaded" "$version"
}

if [[ $mode == --publish ]]; then
    # GitHub creates the tag when the draft goes public, even if the reply never reached us.
    released=$(git ls-remote --tags --refs origin "refs/tags/$tag" | cut -f1)
    if [[ -n $released ]]; then
        state=$(gh release view "$tag" -R OA-Creation/harper-plus --json isDraft,isPrerelease,targetCommitish \
            --jq '[.isDraft,.isPrerelease,.targetCommitish] | join(" ")')
        [[ $state == "false false $released" ]] || fail "$tag exists but is not a public release of $released"
        download_release
        echo "$version is already published from $released. Nothing to do."
        exit 0
    fi
    [[ -z $(git status --porcelain) ]] || fail "Publish only from a clean checkout"
    [[ $commit == "$(git ls-remote --exit-code origin refs/heads/master | cut -f1)" ]] || fail "Publish only from current master"
    next=$(python3 scripts/harper-plus/next-version.py)
    [[ $version == "$next" ]] || fail "Expected release version $next"
    upstream=$(git ls-remote --tags --refs upstream "refs/tags/v$version")
    [[ -z $upstream ]] || fail "Version already used by upstream"
    notes=(--generate-notes)
    if [[ -f docs/harper-plus/release-notes-$version.md ]]; then
        # Drop the front matter and the title, which GitHub shows itself.
        body=$(awk 'title; /^# / { title = 1 }' "docs/harper-plus/release-notes-$version.md")
        [[ -n $body ]] || fail "The release notes are empty"
        links=$(grep -Eo '\]\([^)]*' <<< "$body" | grep -Ev '^\]\(https?://' || true)
        [[ $body != *草稿* && -z $links ]] || fail "The release notes are a draft or have relative links"
        notes=(--notes "$body")
    fi
    scripts/harper-plus/require-checks.sh "$commit" master
fi

certificates=$(security find-identity -v -p codesigning | grep -F "\"$identity (" | awk '{print $2}' | sort -u || true)
[[ -n $certificates ]] || fail "No valid signing certificate: $identity"
[[ $(wc -l <<< "$certificates") -eq 1 ]] || fail "More than one signing certificate: $identity"
xcrun notarytool history --keychain-profile moments-notary >/dev/null ||
    fail "Cannot use the notarization profile moments-notary"

unset TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD TAURI_SIGNING_PRIVATE_KEY_PATH
export CARGO_TARGET_DIR="$root/harper-desktop/src-tauri/target"
out="$root/target/harper-plus/$tag"
mkdir -p "$out"
licenses="$out/THIRD_PARTY_LICENSES.txt"
# Create updater artifacts ourselves after signing and stapling the final .app.
mac-ci-turn --build bash -euc '
    export DISABLE_WASM_OPT=1
    just build-harperjs build-harper-editor
    cd harper-desktop
    pnpm install --frozen-lockfile
    python3 ../scripts/harper-plus/third-party-licenses.py "$2"
    pnpm exec tauri build --no-sign --target "$1" --bundles app --config "$3"
' _ "$target" "$licenses" "{\"version\":\"$version\",\"bundle\":{\"createUpdaterArtifacts\":false,
    \"resources\":{\"$licenses\":\"licenses/THIRD_PARTY_LICENSES.txt\"}}}"

app="$CARGO_TARGET_DIR/$target/release/bundle/macos/Harper Plus for Mac.app"
info="$app/Contents/Info.plist"
[[ $(plutil -extract CFBundleIdentifier raw "$info") == com.klaragraff.harper ]] || fail "Wrong bundle ID"
for name in CFBundleName CFBundleDisplayName; do
    [[ $(plutil -extract $name raw "$info") == "Harper Plus for Mac" ]] ||
        fail "A release must be named Harper Plus for Mac, without a test build suffix"
done
[[ $(plutil -extract CFBundleShortVersionString raw "$info") == "$version" ]] || fail "Wrong bundle version"
archive="$out/Harper.app.tar.gz"
codesign --force --options runtime --timestamp --sign "$identity" "$app"
codesign --verify --strict --deep "$app"
codesign -dv --verbose=4 "$app" 2>&1 | grep -E '^(Identifier|Authority|Timestamp|TeamIdentifier)=|^CodeDirectory '

if [[ $mode == --publish ]]; then
    ditto -c -k --keepParent "$app" "$out/Harper.zip"
    xcrun notarytool submit "$out/Harper.zip" --keychain-profile moments-notary --wait --output-format json |
        python3 -c 'import json,sys; result=json.load(sys.stdin); print(result["status"],result["id"]); sys.exit(result["status"] != "Accepted")'
    xcrun stapler staple "$app"
    xcrun stapler validate "$app"
    codesign --verify --strict --deep "$app"
    spctl --assess --type execute --verbose=4 "$app"
else
    spctl --assess --type execute --verbose=4 "$app" || echo "Dry run skips notarization. Gatekeeper may reject this build." >&2
fi

COPYFILE_DISABLE=1 tar -czf "$archive" -C "$(dirname "$app")" "$(basename "$app")"
(
    cd harper-desktop
    export TAURI_SIGNING_PRIVATE_KEY_PATH="$key" TAURI_SIGNING_PRIVATE_KEY_PASSWORD=''
    pnpm exec tauri signer sign "$archive" >/dev/null 2>&1
) || fail "Updater signing failed"
[[ -s $archive.sig ]] || fail "Missing updater signature"
python3 - "$archive" "$version" "$repo" <<'PY'
import datetime, json, pathlib, sys
archive, version, repo = sys.argv[1:]
manifest = {
    "version": version,
    "pub_date": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
    "platforms": {"darwin-aarch64": {
        "signature": pathlib.Path(archive + ".sig").read_text().strip(),
        "url": f"https://github.com/{repo}/releases/download/plus-v{version}/Harper.app.tar.gz"
    }}
}
pathlib.Path(archive).with_name("latest.json").write_text(json.dumps(manifest, indent=2) + "\n")
PY

python3 scripts/harper-plus/verify-release.py "$out" "$version"
echo "Signed release files in $out"
if [[ $mode == --publish ]]; then
    [[ $(git rev-parse HEAD) == "$commit" ]] && git diff --quiet HEAD || fail "Checkout changed during build"
    drafts=$(gh release list -R OA-Creation/harper-plus --limit 1000 --json tagName,isDraft \
        --jq '.[] | select(.isDraft) | .tagName')
    if grep -Fxq "$tag" <<< "$drafts"; then
        draft=$(gh release view "$tag" -R OA-Creation/harper-plus --json isDraft,databaseId \
            --jq 'select(.isDraft) | .databaseId')
        [[ -n $draft ]] || fail "Expected an unpublished draft"
        echo "Resuming draft $draft for $tag"
        changes=(--target "$commit")
        [[ ${notes[0]} == --generate-notes ]] || changes+=("${notes[@]}")
        gh release edit "$tag" -R OA-Creation/harper-plus "${changes[@]}"
    else
        gh release create "$tag" -R OA-Creation/harper-plus --target "$commit" --draft \
            --title "Harper Plus for Mac $version" "${notes[@]}"
    fi
    gh release upload "$tag" -R OA-Creation/harper-plus --clobber "$archive" "$archive.sig" "$out/latest.json"
    download_release
    for asset in Harper.app.tar.gz Harper.app.tar.gz.sig latest.json; do
        cmp "$out/$asset" "$downloaded/$asset" || fail "Draft asset mismatch: $asset"
    done
    state=$(gh release view "$tag" -R OA-Creation/harper-plus --json isDraft,targetCommitish,tagName \
        --jq 'select(.isDraft) | [.tagName,.targetCommitish] | join(" ")')
    [[ $state == "$tag $commit" ]] || fail "Draft changed during verification"
    gh release edit "$tag" -R OA-Creation/harper-plus --draft=false --latest
fi
