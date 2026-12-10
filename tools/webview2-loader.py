#!/usr/bin/env python3
"""Copies Microsoft's WebView2Loader.dll next to ycode.exe for a Windows package.

Ycode loads WebView2Loader.dll at run time to make web views on Windows
(src/webview_host/windows.rs). The webview2-com-sys crate, which Cargo.lock
pins, carries the loader from Microsoft's WebView2 SDK (BSD-3-Clause; see
docs/third-party-notices.md). This finds the locked crate's copy for the
target's architecture, checks that it is the file Microsoft publishes in
the SDK the crate names, and copies it into <dest-dir>.

Usage: tools/webview2-loader.py <target-triple> <dest-dir>
Example: tools/webview2-loader.py x86_64-pc-windows-msvc dist
"""

import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
ARCHITECTURES = {"x86_64": "x64", "aarch64": "arm64", "i686": "x86"}
# SHA-256 of build/native/<arch>/WebView2Loader.dll in the Microsoft.Web.WebView2
# NuGet package each webview2-com-sys version copies its loader from.
KNOWN = {
    ("0.38.2", "x64"): ("1.0.3650.58", "8427b1fc58ec707813e5c0a51eb5d69397bb333250a7b891be4d3b123f1e0f1c"),
}


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__.strip())
    target, destination = sys.argv[1], Path(sys.argv[2])
    architecture = ARCHITECTURES.get(target.split("-")[0])
    if architecture is None or "windows" not in target:
        sys.exit(f"{target} is not a Windows target this script knows.")
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
            cwd=REPO,
        )
    )
    crates = [p for p in metadata["packages"] if p["name"] == "webview2-com-sys"]
    if len(crates) != 1:
        sys.exit(f"Expected one webview2-com-sys in Cargo.lock, found {len(crates)}.")
    crate = crates[0]
    known = KNOWN.get((crate["version"], architecture))
    if known is None:
        sys.exit(
            f"webview2-com-sys {crate['version']} ({architecture}) has no known loader hash. "
            "Check its WebView2Loader.dll against the SDK version its changelog names and add it to KNOWN."
        )
    sdk, expected = known
    source = Path(crate["manifest_path"]).parent / architecture / "WebView2Loader.dll"
    digest = hashlib.sha256(source.read_bytes()).hexdigest()
    if digest != expected:
        sys.exit(f"{source} has SHA-256 {digest}, not WebView2 SDK {sdk}'s {expected}.")
    destination.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, destination / "WebView2Loader.dll")
    print(f"Copied WebView2Loader.dll ({architecture}, WebView2 SDK {sdk}) to {destination}")


if __name__ == "__main__":
    main()
