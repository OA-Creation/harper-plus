"""Verify the exact Tauri payload and manifest before advertising an update."""

import base64
import json
from pathlib import Path
import plistlib
import subprocess
import sys
import tarfile
import tempfile

APP = "Harper Plus for Mac.app"
LICENSES = ("LICENSE", "NOTICE", "harper-ai-client/LICENSE-Lantern",
            "harper-context-ranker/data/NOTICE", "harper-llm/THIRD_PARTY_NOTICES.md",
            "AtkinsonHyperlegible-OFL.txt", "THIRD_PARTY_LICENSES.txt")


def verify(folder, version):
    config = json.loads((Path(__file__).resolve().parents[2]
                         / "harper-desktop/src-tauri/tauri.conf.json").read_text())
    manifest = json.loads((folder / "latest.json").read_text())
    archive = folder / "Harper.app.tar.gz"
    url = ("https://github.com/OA-Creation/harper-plus/releases/download/"
           f"plus-v{version}/{archive.name}")
    signature = (folder / (archive.name + ".sig")).read_text().strip()
    if manifest["version"] != version or manifest["platforms"] != {
        "darwin-aarch64": {"url": url, "signature": signature}
    }:
        sys.exit("Updater version, platform, URL or signature mismatch")

    with tempfile.TemporaryDirectory() as tmp:
        key = Path(tmp) / "trusted.pub"
        sig = Path(tmp) / "manifest.minisig"
        key.write_bytes(base64.b64decode(config["plugins"]["updater"]["pubkey"], validate=True))
        sig.write_bytes(base64.b64decode(signature, validate=True))
        subprocess.run(["minisign", "-V", "-p", key, "-x", sig, "-m", archive], check=True)

    with tarfile.open(archive, "r:gz") as package:
        info = plistlib.load(package.extractfile(f"{APP}/Contents/Info.plist"))
        if (info["CFBundleIdentifier"] != config["identifier"]
                or info["CFBundleShortVersionString"] != version):
            sys.exit("Unexpected app identity or version in signed archive")
        names = package.getnames()
        for name in LICENSES:
            if f"{APP}/Contents/Resources/licenses/{name}" not in names:
                sys.exit(f"License file missing from signed archive: {name}")


if __name__ == "__main__":
    verify(Path(sys.argv[1]), sys.argv[2])
