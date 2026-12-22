"""Check on a made-up workspace that bundled npm packages are found."""

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "licenses", Path(__file__).with_name("third-party-licenses.py"))
licenses = importlib.util.module_from_spec(spec)
spec.loader.exec_module(licenses)


class NpmPackages(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        for name, value in (("ROOT", self.root), ("PACKAGES", ("harper-desktop", "packages/ours")),
                            ("BUNDLED_TOOLS", ("tool",))):
            patcher = patch.object(licenses, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

        npm = {"@sveltejs/kit": [], "tool": ["tool-only"], "tool-only": [], "listed": [],
               "from-code": ["nested"], "nested": [], "from-css": [], "on-demand": [],
               "type-only": [], "test-only": [], "unused": []}
        for name, dependencies in npm.items():
            self.write(self.store(name) / "package.json", {
                "name": name, "dependencies": dict.fromkeys(dependencies, "1")})
        for name, dependencies in npm.items():
            for dependency in dependencies:
                self.link(self.store(name).parent / dependency, self.store(dependency))
        self.package("harper-desktop", {"ours": "workspace:*"}, [*npm, "ours"])
        self.package("packages/ours", {"listed": "1"}, npm)
        source = self.root / "packages/ours/src"
        self.write(source / "main.ts", "import type { T } from 'type-only';\n"
                   "import {\n\ta,\n} from 'from-code/sub';\nawait import('on-demand');\n")
        self.write(source / "main.test.ts", "import 'test-only';\n")
        self.write(source / "style.css", '@import "from-css";\n')

    def store(self, name):
        return self.root / f"node_modules/.pnpm/{name.replace('/', '+')}@1/node_modules/{name}"

    def write(self, path, content):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content if isinstance(content, str) else json.dumps(content))

    def link(self, path, target):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to(target)

    def package(self, folder, dependencies, installed):
        self.write(self.root / folder / "package.json", {
            "name": folder, "dependencies": dependencies,
            "devDependencies": dict.fromkeys(installed, "1")})
        for name in installed:
            target = self.root / "packages/ours" if name == "ours" else self.store(name)
            self.link(self.root / folder / "node_modules" / name, target)

    def test_finds_what_the_web_pages_contain(self):
        found = {licenses.manifest(folder)["name"] for folder in licenses.npm_packages()}
        self.assertEqual(found, {"@sveltejs/kit", "tool", "listed", "from-code", "nested",
                                 "from-css", "on-demand"})

    def test_undeclared_import_stops(self):
        self.write(self.root / "packages/ours/src/more.ts", "import 'surprise';\n")
        with self.assertRaisesRegex(SystemExit, "surprise"):
            licenses.npm_packages()

    def test_unknown_license_stops(self):
        folder = self.store("listed")
        self.write(folder / "package.json", {"name": "listed", "version": "1", "license": "GPL-3.0"})
        with self.assertRaisesRegex(SystemExit, "listed: GPL-3.0"):
            licenses.npm_entry(folder)


if __name__ == "__main__":
    unittest.main()
