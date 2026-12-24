"""Run release-macos.sh and merge-pr.sh against fake Apple tools and a fake GitHub."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent
CONFIG = "harper-desktop/src-tauri/tauri.conf.json"
TOOLS = ("cargo-about", "codesign", "ditto", "gh", "mac-ci-turn", "minisign", "plutil", "pnpm",
         "security", "spctl", "stat", "xcrun")
# The script names the certificate without its team.
IDENTITY = re.search("^identity='(.+)'$", (SCRIPTS / "release-macos.sh").read_text(), re.M)[1]
IDENTITY += " (TEAMID0000)"
VERSION = "3.4.1000"
TAG = f"plus-v{VERSION}"
BUILD = "mac-ci-turn --build bash"


class Release(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.repo = self.root / "repo"
        for folder in ("bin", "assets"):
            (self.root / folder).mkdir()
        for tool in TOOLS:
            (self.root / "bin" / tool).symlink_to(SCRIPTS / "fake_release_tool.py")

        shutil.copytree(SCRIPTS, self.repo / "scripts/harper-plus")
        config = self.repo / CONFIG
        config.parent.mkdir(parents=True)
        settings = json.loads((SCRIPTS.parents[1] / CONFIG).read_text())
        settings["version"] = "3.4.0"
        config.write_text(json.dumps(settings))
        (self.repo / ".gitignore").write_text("target\n")
        key = self.root / "home/.config/harper-plus/updater.key"
        key.parent.mkdir(parents=True)
        key.write_text("not a real key")
        Path(f"{key}.pub").write_text(settings["plugins"]["updater"]["pubkey"])

        for remote in ("origin", "upstream"):
            self.git("init", "-q", "--bare", self.root / f"{remote}.git", cwd=self.root)
        self.git("init", "-q", "-b", "master")
        for remote in ("origin", "upstream"):
            self.git("remote", "add", remote, self.root / f"{remote}.git")
        self.git("add", ".")
        self.commit()

        gate = (SCRIPTS / "require-checks.sh").read_text()
        names = gate.split("required='")[1].split("'")[0].splitlines()
        self.set(sha=self.head(), macos="success", identities=[IDENTITY], releases={},
                 app_name="Harper Plus for Mac",
                 checks=[{"name": name, "status": "completed", "conclusion": "success"}
                         for name in names])

    def git(self, *args, cwd=None):
        return subprocess.run(["git", *args], cwd=cwd or self.repo, check=True, text=True,
                              capture_output=True).stdout.strip()

    def commit(self):
        self.git("-c", "user.name=test", "-c", "user.email=test@localhost",
                 "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "test")
        self.git("push", "-q", "origin", "master")

    def head(self):
        return self.git("rev-parse", "HEAD")

    def tags(self):
        return self.git("ls-remote", "--tags", "origin")

    def state(self):
        return json.loads((self.root / "state.json").read_text())

    def set(self, **values):
        path = self.root / "state.json"
        old = self.state() if path.exists() else {}
        path.write_text(json.dumps(old | values))

    def run_script(self, script, *args, **env):
        """Return the exit status, the output and the fake tool calls."""
        (self.root / "calls").write_text("")
        result = subprocess.run(
            ["/bin/bash", f"scripts/harper-plus/{script}", *args], cwd=self.repo, text=True,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            env={**os.environ, "HOME": str(self.root / "home"), "FAKE_ROOT": str(self.root),
                 "PATH": f"{self.root / 'bin'}:{os.environ['PATH']}", **env})
        return result.returncode, result.stdout, (self.root / "calls").read_text()

    def publish(self, **env):
        return self.run_script("release-macos.sh", "--publish", VERSION, **env)

    def assert_published(self, result):
        self.assertEqual(result[0], 0, result[1])
        self.assertEqual([(tag, release["isDraft"]) for tag, release
                          in self.state()["releases"].items()], [(TAG, False)])
        self.assertIn(TAG, self.tags())

    def assert_stopped_before_build(self, result, message):
        self.assertNotEqual(result[0], 0, result[1])
        self.assertIn(message, result[1])
        self.assertNotIn(BUILD, result[2])
        self.assertNotIn("gh release", result[2])

    def test_publish(self):
        self.assert_published(self.publish())

    def test_a_test_build_name_is_never_released(self):
        self.set(app_name=f"Harper Plus for Mac 测试版 {VERSION}")
        for mode in ("--dry-run", "--publish"):
            with self.subTest(mode):
                code, output, calls = self.run_script("release-macos.sh", mode, VERSION)
                self.assertNotEqual(code, 0, output)
                self.assertIn("must be named Harper Plus for Mac", output)
                self.assertNotIn("codesign --force", calls)
                self.assertNotIn("gh release", calls)

    def write_notes(self, text):
        path = self.repo / f"docs/harper-plus/release-notes-{VERSION}.md"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        self.git("add", ".")
        self.commit()
        self.set(sha=self.head())

    def test_release_notes_come_from_the_repository(self):
        name = f"docs/harper-plus/release-notes-{VERSION}.md"
        self.write_notes((SCRIPTS.parents[1] / name).read_text())
        self.assert_published(self.publish())
        body = self.state()["releases"][TAG]["body"]
        self.assertIn("## 使用前要知道", body)
        self.assertNotIn("description:", body)
        self.assertNotIn(f"# Harper Plus for Mac {VERSION}", body)

    def test_resumed_draft_gets_the_current_notes(self):
        self.write_notes("# Title\n\nold")
        self.assertNotEqual(self.publish(FAKE_FAIL="gh release upload")[0], 0)
        self.write_notes("# Title\n\nnew")
        self.assert_published(self.publish())
        self.assertEqual(self.state()["releases"][TAG]["body"].strip(), "new")

    def test_unfinished_release_notes_stop_before_build(self):
        for text, message in (("# 标题\n\n草稿", "draft"), ("# 标题\n\n[安装](./install.md)", "draft"),
                              ("# 标题\n\n[安装](install.md)", "draft"),
                              ("没有标题", "empty")):
            with self.subTest(text):
                self.write_notes(text)
                self.assert_stopped_before_build(self.publish(), message)

    def test_dry_run_stays_local(self):
        self.set(macos="pending")
        code, output, calls = self.run_script("release-macos.sh", "--dry-run", VERSION)
        self.assertEqual(code, 0, output)
        self.assertIn(BUILD, calls)
        self.assertNotIn("notarytool submit", calls)
        self.assertNotIn("gh ", calls)

    def test_unfinished_or_failed_checks_stop_before_build(self):
        checks = self.state()["checks"]
        first = checks[0]
        for changed, message in (
            ([{**first, "conclusion": "failure"}, *checks[1:]], "Not passed on"),
            ([{**first, "status": "queued", "conclusion": None}, *checks[1:]], "Not passed on"),
            (checks[1:], f"Required check has not passed on {self.head()}: {first['name']}"),
            ([], "Required check has not passed"),
        ):
            with self.subTest(message=message, checks=len(changed)):
                self.set(checks=changed)
                self.assert_stopped_before_build(self.publish(), message)

    def test_macos_check_must_pass_on_this_commit(self):
        for macos in ("pending", "failure"):
            with self.subTest(macos):
                self.set(macos=macos)
                self.assert_stopped_before_build(self.publish(), f"macOS (local) is {macos}")
        self.set(macos="success")
        self.commit()
        self.assert_stopped_before_build(self.publish(), "macOS (local) is missing")

    def test_signing_setup_is_checked_before_build(self):
        for identities, message in (
            ([], "No valid signing certificate"),
            (["Developer ID Application: SOMEONE ELSE (TEAMID0000)"], "No valid signing certificate"),
            ([IDENTITY, IDENTITY], "More than one signing certificate"),
        ):
            with self.subTest(identities):
                self.set(identities=identities)
                self.assert_stopped_before_build(self.publish(), message)
        self.set(identities=[IDENTITY])
        self.assert_stopped_before_build(self.publish(FAKE_FAIL="^security"), "No valid signing")
        self.assert_stopped_before_build(
            self.publish(FAKE_FAIL="notarytool history"), "notarization profile moments-notary")

    def test_failed_step_publishes_nothing_and_can_be_retried(self):
        for step in ("^mac-ci-turn --build bash", "^codesign --force", "notarytool submit",
                     "stapler staple", "gh release create", "gh release upload",
                     "^gh release download", "--draft=false"):
            with self.subTest(step):
                code, output, _ = self.publish(FAKE_FAIL=step)
                self.assertNotEqual(code, 0, output)
                self.assertEqual(self.tags(), "")
        self.assert_published(self.publish())

    def test_rerun_recognizes_a_release_whose_reply_was_lost(self):
        code, output, _ = self.publish(FAKE_LOST_REPLY="1")
        self.assertNotEqual(code, 0, output)
        released = self.head()
        self.commit()
        result = self.publish()
        self.assert_published(result)
        self.assertIn(f"{VERSION} is already published from {released}", result[1])
        self.assertNotIn("3.4.1001", result[1])
        self.assertNotIn(BUILD, result[2])

    def test_rerun_reports_a_damaged_release(self):
        self.assert_published(self.publish())
        (self.root / "assets/latest.json").write_text('{"version": "3.4.1", "platforms": {}}')
        self.assert_not_already_published("mismatch")

    def test_tag_that_does_not_match_a_public_release_stops(self):
        self.git("push", "-q", "origin", f"HEAD:refs/tags/{TAG}")
        public = {"isDraft": False, "isPrerelease": False, "targetCommitish": self.head()}
        for change in ({"isDraft": True}, {"isPrerelease": True}, {"targetCommitish": "0" * 40}):
            with self.subTest(change):
                self.set(releases={TAG: public | change})
                self.assert_not_already_published("is not a public release")

    def assert_not_already_published(self, message):
        code, output, calls = self.publish()
        self.assertNotEqual(code, 0, output)
        self.assertIn(message, output)
        self.assertNotIn(BUILD, calls)

    def test_merge_uses_the_same_checks(self):
        self.set(macos="pending")
        code, output, _ = self.run_script("merge-pr.sh", "7", "squash")
        self.assertNotEqual(code, 0, output)
        self.assertIn("Run scripts/harper-plus/macos-check.sh 7", output)
        self.assertNotIn("merged", self.state())
        self.set(macos="success")
        code, output, _ = self.run_script("merge-pr.sh", "7", "squash")
        self.assertEqual(code, 0, output)
        self.assertTrue(self.state()["merged"])


if __name__ == "__main__":
    unittest.main()
