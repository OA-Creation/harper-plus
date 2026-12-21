"""Print the next numeric Harper Plus version for the current upstream base."""

import json
import pathlib
import re
import subprocess
import sys


def next_version(base, tags):
    major, minor, patch = map(int, base.split("."))
    first = 1000 + 100 * patch
    previous = max(
        (tuple(map(int, match.groups())) for match in re.finditer(
            r"refs/tags/plus-v(\d+)\.(\d+)\.(\d+)$", tags, re.MULTILINE
        )),
        default=(0, 0, 0),
    )
    if previous >= (major, minor, first + 99):
        sys.exit("Upstream base went backwards or the 100 release slots are full")
    number = max(first, previous[2] + 1) if previous[:2] == (major, minor) else first
    return f"{major}.{minor}.{number}"


if __name__ == "__main__":
    root = pathlib.Path(__file__).resolve().parents[2]
    config = json.loads((root / "harper-desktop/src-tauri/tauri.conf.json").read_text())
    tags = subprocess.check_output(
        ["git", "ls-remote", "--tags", "--refs", "origin", "refs/tags/plus-v*"],
        cwd=root, text=True,
    )
    print(next_version(config["version"], tags))
