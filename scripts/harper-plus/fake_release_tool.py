#!/usr/bin/env python3
"""Stand-in for the Apple tools, GitHub CLI and build in test_release_macos.py. Never uses the network."""

import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys

name, args = Path(sys.argv[0]).name, sys.argv[1:]
call = " ".join([name, *args])
root = Path(os.environ["FAKE_ROOT"])
state = json.loads((root / "state.json").read_text())
releases = state["releases"]


def save():
    (root / "state.json").write_text(json.dumps(state))


def option(flag):
    return args[args.index(flag) + 1]


def show(value):
    """Apply the script's own jq filter, as `gh --jq` does."""
    subprocess.run(["jq", "-r", option("--jq")], input=json.dumps(value), text=True, check=True)


def build(config):
    app = Path(os.environ["CARGO_TARGET_DIR"],
               "aarch64-apple-darwin/release/bundle/macos/Harper Plus for Mac.app/Contents")
    config = json.loads(config)
    settings = json.loads(Path("harper-desktop/src-tauri/tauri.conf.json").read_text())
    resources = settings["bundle"]["resources"] | config["bundle"].get("resources", {})
    for target in resources.values():
        path = app / "Resources" / target
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("license")
    (app / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleName": state["app_name"], "CFBundleDisplayName": state["app_name"],
        "CFBundleIdentifier": "com.klaragraff.harper",
        "CFBundleShortVersionString": config["version"]}))


def github():
    if args[0] == "api":
        path = next(arg for arg in args if arg.startswith("repos/"))
        if path == "repos/OA-Creation/harper-plus":
            show({"full_name": "OA-Creation/harper-plus"})
        elif path.endswith("/merge"):
            state["merged"] = True
        elif "/pulls/" in path:
            show({"state": "open", "draft": False, "base": {"ref": "master"},
                  "head": {"sha": state["sha"]}})
        elif "/status" in path:
            known = state["sha"] in path
            show({"statuses": [{"context": "macOS (local)", "state": state["macos"]}] if known else []})
        else:
            known = state["sha"] in path and path.endswith("&page=1")
            show({"check_runs": state["checks"] if known else []})
        return
    command, tag, assets = args[1], args[2], root / "assets"
    if command == "list":
        show(list(releases.values()))
    elif command == "view":
        show(releases[tag])
    elif command == "create":
        assert tag not in releases
        releases[tag] = {"tagName": tag, "isDraft": True, "isPrerelease": False, "databaseId": 1,
                         "targetCommitish": option("--target"),
                         "body": option("--notes") if "--notes" in args else "generated"}
    elif command == "edit":
        if "--target" in args:
            releases[tag]["targetCommitish"] = option("--target")
        if "--notes" in args:
            releases[tag]["body"] = option("--notes")
        if "--draft=false" in args:
            releases[tag]["isDraft"] = False
            subprocess.run(["git", "--git-dir", root / "origin.git", "tag", tag,
                            releases[tag]["targetCommitish"]], check=True)
    elif command == "upload":
        for path in args[args.index("--clobber") + 1:]:
            shutil.copy(path, assets)
    elif command == "download":
        shutil.copytree(assets, option("--dir"), dirs_exist_ok=True)
    else:
        sys.exit(f"Unexpected call: {call}")


with (root / "calls").open("a") as calls:
    calls.write(call.replace("\n", " ") + "\n")
fail = os.environ.get("FAKE_FAIL")
if fail and re.search(fail, call):
    sys.exit(f"Simulated failure: {fail}")

if name == "gh":
    github()
    save()
elif name == "mac-ci-turn":
    if args[1] == "bash":
        build(args[-1])
    else:
        os.execvp(args[1], args[1:])
elif name == "security":
    for number, identity in enumerate(state["identities"], 1):
        print(f'  {number}) {number:040X} "{identity}"')
elif name == "xcrun" and args[:2] == ["notarytool", "submit"]:
    print('{"status": "Accepted", "id": "fake"}')
elif name == "stat":
    print(600)
elif name == "plutil":
    print(plistlib.loads(Path(args[3]).read_bytes())[args[1]])
elif name == "codesign" and args[0] == "-dv":
    print("Identifier=com.klaragraff.harper", file=sys.stderr)
elif name == "pnpm":
    Path(args[-1] + ".sig").write_text("ZmFrZQ==")

if os.environ.get("FAKE_LOST_REPLY") and "--draft=false" in args:
    sys.exit("Simulated lost reply")
