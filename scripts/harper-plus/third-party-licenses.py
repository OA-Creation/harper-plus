"""Write the licenses of every Rust and npm dependency in Harper Desktop to one file.

Usage: third-party-licenses.py OUTPUT. Needs `cargo about` and installed npm packages.
"""

from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RULE = "=" * 80
# The app itself, and the WebAssembly engine inside its web pages.
CRATES = (("harper-desktop/src-tauri", "aarch64-apple-darwin"),
          ("harper-wasm", "wasm32-unknown-unknown"))
PACKAGES = ("harper-desktop", "components", "harper-editor", "harper.js", "lint-framework")
# Build tools that also put their own code or styles into the web pages.
BUNDLED_TOOLS = ("@sveltejs/kit", "tailwindcss", "vite")
NPM_LICENSES = {"Apache-2.0", "Apache-2.0 OR MIT", "MIT OR Apache-2.0", "MIT",
                "(CC-BY-4.0 AND MIT)"}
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


def npm_packages():
    """Map each package folder to its license, as pnpm reads it."""
    filters = [f"--filter={name}" for name in PACKAGES]
    listed = json.loads(subprocess.run(
        ["pnpm", *filters, "licenses", "list", "--prod", "--json"],
        cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE).stdout)
    found = {Path(path): license_id for license_id, group in listed.items() for package in group
             for path in package["paths"]}
    for name in BUNDLED_TOOLS:
        folder = (ROOT / "harper-desktop/node_modules" / name).resolve(strict=True)
        found[folder] = json.loads((folder / "package.json").read_text())["license"]
    return found


def npm_entry(folder, license_id):
    package = json.loads((folder / "package.json").read_text())
    name = package["name"]
    if license_id not in NPM_LICENSES:
        sys.exit(f"Review the license of npm package {name}: {license_id}")
    texts = [path.read_text().strip() for path in sorted(folder.iterdir())
             if path.is_file() and path.name.lower().startswith(("license", "licence", "copying", "notice"))]
    if not texts:
        if license_id != "MIT":
            sys.exit(f"No license file in npm package {name}")
        author = package.get("author") or f"the {name} authors"
        texts = [f"Copyright (c) {author['name'] if isinstance(author, dict) else author}\n\n{MIT}"]
    return "\n\n".join([RULE, f"{name} {package['version']} ({license_id})\n"
                        f"https://www.npmjs.com/package/{name}", *texts])


def main(output):
    entries = sorted({npm_entry(*package) for package in npm_packages().items()})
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
