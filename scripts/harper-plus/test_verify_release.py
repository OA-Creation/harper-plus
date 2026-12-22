"""Offline release gate tests with synthetic public data and a verifier stub."""

import base64
import importlib.util
import io
import json
from pathlib import Path
import plistlib
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("verify", Path(__file__).with_name("verify-release.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


class Verify(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.archive = self.folder / "Harper.app.tar.gz"
        data = plistlib.dumps({"CFBundleIdentifier": "com.klaragraff.harper",
                               "CFBundleShortVersionString": "3.4.1000"})
        with tarfile.open(self.archive, "w:gz") as package:
            info = tarfile.TarInfo(f"{gate.APP}/Contents/Info.plist")
            info.size = len(data)
            package.addfile(info, io.BytesIO(data))
            for name in gate.LICENSES:
                package.addfile(tarfile.TarInfo(f"{gate.APP}/Contents/Resources/licenses/{name}"))
        signature = base64.b64encode(b"fixture").decode()
        (self.folder / "Harper.app.tar.gz.sig").write_text(signature)
        self.platform = {"signature": signature, "url": (
            "https://github.com/OA-Creation/harper-plus/releases/download/"
            "plus-v3.4.1000/Harper.app.tar.gz")}
        self.manifest = {"version": "3.4.1000", "platforms": {"darwin-aarch64": self.platform}}

    def verify(self):
        (self.folder / "latest.json").write_text(json.dumps(self.manifest))
        gate.verify(self.folder, "3.4.1000")

    def test_verifier_gets_manifest_signature_and_archive(self):
        def check_command(args, check):
            self.assertTrue(check)
            self.assertEqual(args[:3], ["minisign", "-V", "-p"])
            self.assertTrue(args[3].read_bytes().startswith(b"untrusted comment:"))
            self.assertEqual(args[5].read_bytes(), b"fixture")
            self.assertEqual(args[-1], self.archive)

        with patch.object(subprocess, "run", check_command):
            self.verify()

    def test_verifier_failure_stops_release(self):
        with patch.object(subprocess, "run", side_effect=subprocess.CalledProcessError(1, [])):
            with self.assertRaises(subprocess.CalledProcessError):
                self.verify()

    def test_missing_license_stops_release(self):
        with (patch.object(subprocess, "run"),
              patch.object(gate, "LICENSES", (*gate.LICENSES, "absent")),
              self.assertRaisesRegex(SystemExit, "absent")):
            self.verify()

    def test_scripts_use_the_packaged_app_name(self):
        scripts = Path(__file__).resolve().parent
        config = scripts.parents[1] / "harper-desktop/src-tauri/tauri.macos.conf.json"
        self.assertEqual(gate.APP, json.loads(config.read_text())["productName"] + ".app")
        # The fake build has its own copy of the name, so the release test alone can't notice a rename.
        for script in ("release-macos.sh", "fake_release_tool.py"):
            self.assertIn(f"/release/bundle/macos/{gate.APP}", (scripts / script).read_text())

    def test_licenses_are_bundled_from_existing_files(self):
        folder = Path(__file__).resolve().parents[2] / "harper-desktop/src-tauri"
        resources = json.loads((folder / "tauri.conf.json").read_text())["bundle"]["resources"]
        for source in resources:
            self.assertTrue((folder / source).is_file(), source)
        # release-macos.sh generates and adds the dependency licenses.
        self.assertCountEqual([*resources.values(), "licenses/THIRD_PARTY_LICENSES.txt"],
                              [f"licenses/{name}" for name in gate.LICENSES])

    def test_manifest_mismatch(self):
        for field in ("url", "signature"):
            with patch.dict(self.platform, {field: "changed"}), self.assertRaises(SystemExit):
                self.verify()
        for field in ("version", "platforms"):
            with patch.dict(self.manifest, {field: "changed"}), self.assertRaises(SystemExit):
                self.verify()


if __name__ == "__main__":
    unittest.main()
