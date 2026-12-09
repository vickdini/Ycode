"""Verify the package_info_plus fixture: the app's Info.plist through the plugin.

The app reads PackageInfo through package_info_plus 9.0.1 and prints one
`ycode-probe:` line, which Ycode's app console (YCODE_APP_LOG) passes through.
The fixture's pubspec sets version 1.2.3+45. The name, identifier, version, and
build number are what Apple's iOS 18.5 Simulator reports for the same build.
The install time is the creation date of Documents, which Ycode's container
dates to the start of the guest clock (2025-10-09 08:53:20 UTC); the test
launches twice with the same container and expects it both times.

The installer store differs from Apple's Simulator, which reports
`com.apple.simulator`: the plugin looks for "CoreSimulator" in the App Store
receipt's path, and Ycode's app container is at /home/ycode, so it reports
`com.apple`.

An app that `ycode flutter run` assembles from a project without an iOS Xcode
project gets the identifier com.example.<name without underscores>, which
--package-name sets (see tests/flutter_shell_plugins.py).

Usage: flutter_package_info.py <ycode> <Runner.app> <frames-dir> [--package-name ID]
"""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

EXPECTED = (
    "Package info OK | appName=Ycode Package Info Fixture"
    " | packageName=com.example.ycodePackageInfoFixture | version=1.2.3 | buildNumber=45"
    " | buildSignature= | installerStore=com.apple | installTime=1760000000000"
)


def run_once(ycode, bundle, container, screenshot):
    env = dict(
        os.environ,
        YCODE_APP_CONTAINER=str(container),
        YCODE_APP_LOG="1",
        YCODE_TARGET_FRAMES="2",
    )
    for name in ("YCODE_MAX_STEPS", "YCODE_TAP", "YCODE_DRAG", "YCODE_TEXT"):
        env.pop(name, None)
    run = subprocess.run(
        [ycode, "simulate", bundle, "--screenshot", screenshot],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )
    probe = [line for line in run.stdout.splitlines() if "ycode-probe:" in line]
    # The result may already be on screen in the first frame, and then the app
    # goes idle before a second one.
    settled_early = "went idle without rendering frame 2" in run.stderr
    if (run.returncode != 0 and not settled_early) or not probe:
        sys.stderr.write(run.stdout[-4000:] + run.stderr[-4000:])
        raise SystemExit(f"package_info run failed (exit {run.returncode}, probe lines {probe})")
    return probe[-1].split("ycode-probe:", 1)[1].strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--package-name", default="com.example.ycodePackageInfoFixture",
                        help="the bundle identifier the app reports")
    args = parser.parse_args()
    expected = EXPECTED.replace("com.example.ycodePackageInfoFixture", args.package_name)
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    container = frames / "package-info-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    for launch in (1, 2):
        result = run_once(
            args.ycode.resolve(), args.bundle.resolve(), container, frames / f"package-info-{launch}.png"
        )
        if result != expected:
            raise SystemExit(f"Launch {launch}: expected {expected!r}, got {result!r}")
    print("package_info_plus read the app's Info.plist and kept its install time across a restart.")


if __name__ == "__main__":
    main()
