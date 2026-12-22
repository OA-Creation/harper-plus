"""Write the licenses of every Rust and npm dependency in Harper Desktop to one file.

Usage: third-party-licenses.py OUTPUT. Needs `cargo about` and installed npm packages.
"""

from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RULE = "=" * 80
# The app itself, and the WebAssembly engine inside its web pages.
CRATES = (("harper-desktop/src-tauri", "aarch64-apple-darwin"),
          ("harper-wasm", "wasm32-unknown-unknown"))
PACKAGES = ("harper-desktop", "packages/components", "packages/harper-editor", "packages/harper.js",
            "packages/lint-framework")
# Build tools that put a little of their own code or styles into the web pages. Their dependencies
# only run during the build.
BUNDLED_TOOLS = ("tailwindcss", "vite")
# Imported by a test helper that sits among the sources.
TEST_ONLY = {"vitest"}
NPM_LICENSES = {"Apache-2.0", "Apache-2.0 OR MIT", "MIT OR Apache-2.0", "MIT",
                "BSD-3-Clause", "ISC", "(MIT OR CC0-1.0)", "(CC-BY-4.0 AND MIT)"}
TYPE_IMPORT = re.compile(r"\b(?:import|export)\s+type\b[^'\"]*?\bfrom\s*['\"][^'\"]+['\"]")
IMPORT = re.compile(r"""(?:\bfrom\s*|\bimport\s*\(?\s*|@plugin\s+)(?:url\()?['"]"""
                    r"""((?:@[\w.-]+/)?[a-zA-Z][\w.-]*)(?:[/?][^'"]*)?['"]""")
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense,
and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial
portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""


def rust(crate):
    folder, target = crate
    return subprocess.run(
        ["cargo", "about", "generate", "--locked", "--fail", "--target", target,
         "--config", HERE / "about.toml", "--manifest-path", ROOT / folder / "Cargo.toml",
         HERE / "about.hbs"],
        cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE).stdout


def manifest(folder):
    return json.loads((folder / "package.json").read_text())


def imported(package):
    """Name the packages that the sources import, even if they are only devDependencies."""
    names = set()
    for path in (package / "src").rglob("*"):
        if (path.suffix in (".ts", ".js", ".svelte", ".css") and path.is_file()
                and not re.search(r"\.(test|spec|bench|stories|d)\.", path.name)):
            names |= set(IMPORT.findall(TYPE_IMPORT.sub("", path.read_text())))
    return names


def npm_packages():
    """Follow every import and dependency of our own web packages to the npm packages."""
    ours = {ROOT / name for name in PACKAGES}
    # Its crates are listed with the Rust ones.
    skipped = {ROOT / "harper-wasm/pkg"}
    # SvelteKit adds its own runtime to the web pages, together with some of its dependencies.
    waiting = [ROOT / "harper-desktop/node_modules/@sveltejs/kit"]
    for package in ours:
        info = manifest(package)
        names = imported(package) - TEST_ONLY
        listed = {**info.get("devDependencies", {}), **info.get("peerDependencies", {}),
                  **info.get("dependencies", {})}
        if names - listed.keys():
            sys.exit(f"{package} imports undeclared packages: {names - listed.keys()}")
        names |= info.get("dependencies", {}).keys()
        waiting += [package / "node_modules" / name for name in names]
    found = {(ROOT / "harper-desktop/node_modules" / name).resolve(strict=True)
             for name in BUNDLED_TOOLS}
    while waiting:
        folder = waiting.pop().resolve()
        if folder in found | ours | skipped:
            continue
        if ".pnpm" not in folder.parts:
            sys.exit(f"Add our own package to PACKAGES: {folder}")
        found.add(folder)
        # pnpm puts the dependencies of a package next to it.
        modules = next(parent for parent in folder.parents if parent.name == "node_modules")
        waiting += [modules / name for name in manifest(folder).get("dependencies", {})]
    return found


def npm_entry(folder):
    package = manifest(folder)
    name = package["name"]
    old_style = [entry["type"] for entry in package.get("licenses", [])]
    license_id = package.get("license") or " OR ".join(old_style)
    if license_id not in NPM_LICENSES:
        sys.exit(f"Review the license of npm package {name}: {license_id}")
    texts = [path.read_text().strip() for path in sorted(folder.iterdir())
             if path.is_file() and path.name.lower().startswith(("license", "licence", "copying", "notice"))]
    if not texts:
        if license_id not in ("MIT", "(MIT OR CC0-1.0)"):
            sys.exit(f"No license file in npm package {name}")
        author = package.get("author") or f"the {name} authors"
        texts = [f"Copyright (c) {author['name'] if isinstance(author, dict) else author}\n\n{MIT}"]
    return "\n\n".join([RULE, f"{name} {package['version']} ({license_id})\n"
                        f"https://www.npmjs.com/package/{name}", *texts])


def main(output):
    entries = sorted({npm_entry(folder) for folder in npm_packages()})
    with ThreadPoolExecutor() as pool:
        crates = list(pool.map(rust, CRATES))
    if not all(RULE in text for text in crates):
        sys.exit("cargo about listed no licenses")
    output.write_text("\n\n".join([
        "Licenses of the third-party software in Harper Plus for macOS.",
        "RUST CRATES IN THE APP", crates[0], "RUST CRATES IN THE WEBASSEMBLY ENGINE", crates[1],
        "NPM PACKAGES", *entries]) + "\n")
    print(f"Wrote {output}")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
