#!/usr/bin/env python3
"""Write the licenses of everything in the desktop app for one target into one text file."""

import json
from pathlib import Path
import subprocess
import sys

from generate import ROOT, bundled_assets, crates

MIT = """MIT License

Copyright (c) {}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""


def main(target, output):
    def cargo(*args):
        return subprocess.run(["cargo", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout

    tree = cargo("tree", "-p", "desktop", "-e", "normal,no-proc-macro", "--target", target, "--prefix", "none", "-f", "{p}")
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    packages = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", target))["packages"]
    manifests = {Path(p["manifest_path"]) for p in packages if (p["name"], "v" + p["version"]) in used}
    # C sources that are linked in, though Cargo only sees build dependencies.
    sources = {"sqlcipher-src"} if "apple" in target else {"sqlcipher-src", "openssl-src"}
    manifests |= {Path(p["manifest_path"]) for p in packages if p["name"] in sources}

    model = {"id": "asset:u2netp", "name": "U-2-Net (small model)", "version": "", "license": "Apache-2.0", "notices": [("Apache License", (ROOT / "tools/licenses/notices/Apache-2.0.txt").read_text())]}
    libraries = sorted([*crates(manifests, sqlcipher=True), next(bundled_assets()), model], key=lambda it: it["name"].casefold())
    # Some crates name the MIT license without packing its text.
    authors = {f"crate:{p['name']}:{p['version']}": p["authors"] or [f"the {p['name']} authors"] for p in packages}
    for it in libraries:
        if not it["notices"] and "MIT" in it["license"]:
            it["notices"] = [("MIT License", MIT.format(", ".join(authors[it["id"]])))]
    missing = [it["id"] for it in libraries if not it["notices"]]
    if missing:
        sys.exit("Missing license notices for:\n  " + "\n  ".join(missing))

    texts, lines = {}, ["Promtuz is built with the work below. Each entry names its license texts, which follow the list.", ""]
    for it in libraries:
        numbers = {texts.setdefault(text.strip(), len(texts) + 1) for _, text in it["notices"]}
        lines += [f"{' '.join(filter(None, [it['name'], it['version']]))}: {it['license'] or 'see text'} [{', '.join(map(str, sorted(numbers)))}]"]
    for text, number in texts.items():
        lines += ["", "=" * 80, f"[{number}]", "", text]
    Path(output).write_text("\n".join(lines) + "\n")
    print(f"{output}: {len(libraries)} libraries, {len(texts)} texts")


if __name__ == "__main__":
    main(*sys.argv[1:])
