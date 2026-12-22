"""Run monthly-upstream.sh against local repositories that stand in for GitHub."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent
REMOVED = "scripts/harper-plus/removed-upstream-paths.txt"
BRANCH = "sync/upstream-v3.5.0"
# The script only accepts the GitHub addresses of the two remotes.
FAKE_GIT = """#!/bin/bash
case "$*" in
    "remote get-url --push origin") echo https://github.com/OA-Creation/harper-plus.git ;;
    "remote get-url upstream") echo https://github.com/Automattic/harper.git ;;
    *) exec "$REAL_GIT" "$@" ;;
esac
"""
FAKE_TOOL = """#!/bin/bash
echo "$(basename "$0") $*" >> "$TOOL_LOG"
"""


class MonthlyUpstream(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.repo = self.root / "repo"
        self.log = self.root / "tools.log"
        self.log.touch()
        (self.root / "bin").mkdir()
        for name, text in (("git", FAKE_GIT), ("gh", FAKE_TOOL), ("mac-ci-turn", FAKE_TOOL)):
            tool = self.root / "bin" / name
            tool.write_text(text)
            tool.chmod(0o755)
        self.env = {**os.environ, "PATH": f"{self.root / 'bin'}:{os.environ['PATH']}",
                    "REAL_GIT": shutil.which("git"), "TOOL_LOG": str(self.log),
                    "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull,
                    "GIT_AUTHOR_NAME": "test", "GIT_AUTHOR_EMAIL": "test@example.com",
                    "GIT_COMMITTER_NAME": "test", "GIT_COMMITTER_EMAIL": "test@example.com"}

        self.repo.mkdir()
        self.git("init", "-q", "-b", "master")
        for remote in ("origin", "upstream"):
            self.git("init", "-q", "--bare", self.root / f"{remote}.git")
            self.git("remote", "add", remote, self.root / f"{remote}.git")
        self.commit({"core.rs": "one\n", "plugin/a.ts": "one\n", "plugin/b.ts": "one\n"})
        base = self.git("rev-parse", "HEAD")

        self.git("rm", "-rq", "plugin")
        self.commit({"scripts/harper-plus/monthly-upstream.sh": None, REMOVED: "plugin\n",
                     "ours.rs": "ours\n"})
        self.git("push", "-q", "origin", "master")
        self.git("switch", "-q", "--detach", base)

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True, text=True,
                              stdout=subprocess.PIPE).stdout.strip()

    def commit(self, files):
        for name, text in files.items():
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            if text is None:
                shutil.copy(SCRIPTS / path.name, path)
            else:
                path.write_text(text)
        self.git("add", ".")
        self.git("commit", "-qm", "test")

    def release_upstream(self, files):
        self.commit(files)
        self.git("push", "-q", "upstream", "HEAD:refs/tags/v3.5.0")
        self.git("switch", "-q", "master")

    def sync(self):
        return subprocess.run([self.repo / "scripts/harper-plus/monthly-upstream.sh"],
                              cwd=self.repo, env=self.env, text=True, capture_output=True)

    def test_keeps_deleted_paths_deleted(self):
        self.release_upstream({"core.rs": "two\n", "plugin/a.ts": "two\n", "plugin/new.ts": "new\n",
                               "other/new.ts": "new\n"})
        result = self.sync()
        self.assertEqual(result.returncode, 0, result.stderr)
        deleted, added = result.stdout.split("New files from upstream.")
        for name in ("plugin/a.ts", "plugin/new.ts"):
            self.assertIn(f"rm '{name}'", deleted)
            self.assertNotIn(name, added)
        self.assertIn("\nother/new.ts\n", added)
        files = self.git("ls-tree", "-r", "--name-only", f"origin/{BRANCH}").splitlines()
        self.assertFalse([name for name in files if name.startswith("plugin/")], files)
        self.assertIn("ours.rs", files)
        self.assertEqual(self.git("show", f"origin/{BRANCH}:core.rs"), "two")
        self.git("merge-base", "--is-ancestor", "refs/harper-plus/upstream/v3.5.0", f"origin/{BRANCH}")
        self.assertIn("gh pr create", self.log.read_text())

    def test_stops_on_other_conflicts_and_resumes(self):
        self.release_upstream({"core.rs": "two\n", "plugin/a.ts": "two\n"})
        self.commit({"core.rs": "ours\n"})
        self.git("push", "-q", "origin", "master")
        result = self.sync()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Resolve conflicts", result.stderr)
        self.assertEqual(self.git("diff", "--name-only", "--diff-filter=U"), "core.rs")
        self.assertNotIn("gh pr create", self.log.read_text())

        self.commit({"core.rs": "both\n"})
        result = self.sync()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.git("show", f"origin/{BRANCH}:core.rs"), "both")
        self.assertIn("gh pr create", self.log.read_text())

    def test_listed_paths_are_gone(self):
        root = SCRIPTS.parents[1]
        listed = (root / REMOVED).read_text().splitlines()
        self.assertTrue(all(listed))
        # Ask Git, because ignored files such as node_modules can outlive the deleted folders.
        tracked = subprocess.run(["git", "ls-files", "--", *listed], cwd=root, check=True, text=True,
                                 stdout=subprocess.PIPE).stdout
        self.assertEqual(tracked, "")


if __name__ == "__main__":
    unittest.main()
