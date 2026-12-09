#!/usr/bin/env python3
"""Writes the license notices for everything Ycode's release binary contains.

Ycode is GPL-3.0-or-later. Its binary also contains Rust crates under their
own licenses, which ask that their notices travel with it, plus the code in
docs/third-party-notices.md. This collects, for each crate the build for
<target> compiles in (normal and build dependencies, not dev-dependencies),
its license files, or the standard text of its SPDX license from
tools/licenses when the crate ships none, and appends
docs/third-party-notices.md.

Usage: tools/third-party-licenses.py <target-triple> <out.txt>
Example: tools/third-party-licenses.py x86_64-pc-windows-msvc dist/THIRD-PARTY-LICENSES.txt
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
TEXTS = REPO / "tools" / "licenses"
LICENSE_NAME = re.compile(r"^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE|OFL|UFL)", re.I)
# The license to show for a crate without files, in order of preference
# among the ones its expression offers.
PREFERENCE = ["MIT", "Apache-2.0", "Zlib", "BSL-1.0", "CC0-1.0", "BSD-3-Clause", "BSD-2-Clause", "ISC"]


def shipped_packages(target):
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
            cwd=REPO,
        )
    )
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    root = metadata["resolve"]["root"]
    seen, stack = set(), [root]
    while stack:
        current = stack.pop()
        if current in seen:
            continue
        seen.add(current)
        for dependency in nodes[current]["deps"]:
            if any(kind["kind"] in (None, "build") for kind in dependency["dep_kinds"]):
                stack.append(dependency["pkg"])
    seen.discard(root)
    return sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"]))


def license_files(package):
    root = Path(package["manifest_path"]).parent
    found = []
    for directory, subdirectories, files in os.walk(root):
        depth = len(Path(directory).relative_to(root).parts)
        subdirectories[:] = [d for d in subdirectories if depth < 1 and d not in ("target", "tests", "benches", "examples")]
        found += [Path(directory) / name for name in files if LICENSE_NAME.match(name)]
    if package.get("license_file"):
        found.append(root / package["license_file"])
    return sorted(set(found))


def standard_texts(expression):
    expression = (expression or "").replace("/", " OR ")
    ids = set(re.findall(r"[A-Za-z0-9.\-]+", expression)) - {"OR", "AND", "WITH"}
    texts = []
    # For "A AND B" every part applies; for alternatives, pick one.
    for part in re.split(r"\bAND\b", expression):
        part_ids = [i for i in re.findall(r"[A-Za-z0-9.\-]+", part) if i in ids and i not in ("OR", "WITH")]
        choice = next((p for p in PREFERENCE if p in part_ids), part_ids[0] if part_ids else None)
        if choice and (TEXTS / f"{choice}.txt").is_file():
            texts.append(choice)
        if "LLVM-exception" in part_ids and choice == "Apache-2.0":
            texts.append("LLVM-exception")
    return texts


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    target, out = sys.argv[1], Path(sys.argv[2])
    sections = [
        "Ycode is free software under the GNU General Public License, version 3 or\n"
        "later; see LICENSE. It contains the third-party components below, each under\n"
        "its own license.\n"
    ]
    missing = []
    # Identical texts, such as the Apache license most crates ship, print once.
    first_seen = {}

    def text_block(name, text, owner):
        text = text.strip()
        if text in first_seen:
            return f"--- {name}: the same text as under {first_seen[text]} above."
        first_seen[text] = owner
        return f"--- {name}\n{text}"

    for package in shipped_packages(target):
        header = f"{package['name']} {package['version']}  ({package.get('license') or 'no license declared'})"
        authors = ", ".join(package.get("authors") or [])
        body = []
        for path in license_files(package):
            body.append(text_block(path.name, path.read_text(encoding="utf-8", errors="replace"), package["name"]))
        if not body:
            texts = standard_texts(package.get("license"))
            if not texts:
                missing.append(header)
            if authors:
                body.append(f"Copyright the {package['name']} authors: {authors}")
            body += [text_block(name, (TEXTS / f"{name}.txt").read_text(encoding="utf-8"), package["name"]) for name in texts]
        repository = package.get("repository") or ""
        sections.append("=" * 79 + f"\n{header}\n{repository}\n\n" + "\n\n".join(body) + "\n")
    sections.append("=" * 79 + "\n" + (REPO / "docs" / "third-party-notices.md").read_text(encoding="utf-8"))
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(sections), encoding="utf-8")
    print(f"{out}: {len(sections) - 2} crates")
    if missing:
        sys.exit("No license text for:\n  " + "\n  ".join(missing))


if __name__ == "__main__":
    main()
