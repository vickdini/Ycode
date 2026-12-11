"""Verify the firebase_core fixture: Firebase apps configured with no network.

The app initializes the default Firebase app from the bundle's
GoogleService-Info.plist (made-up project, see tests/fixtures/firebase) and a
second app from explicit FirebaseOptions, sets the second app's automatic data
collection, deletes it, and prints one `ycode-probe:` line. Ycode's app
console (YCODE_APP_LOG) passes the line through. Firebase configures apps
without the network, so the run uses YCODE_NETWORK=off: initialization must
not depend on reaching Google. The test launches twice with the same
container, so the second launch reads the heartbeat storage the first wrote.

Usage: flutter_firebase_core.py <ycode> <Runner.app> <frames-dir>
"""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

EXPECTED = [
    "Firebase OK",
    "app=[DEFAULT] project=ycode-fake-project appId=1:210987654321:ios:fedcba9876543210fedcba "
    "apiKey=AIzaSyYcodeFakeKeyForTests1111111111111 sender=210987654321 "
    "bucket=ycode-fake-project.appspot.com bundle=com.example.ycodeFirebaseCoreFixture collection=true",
    "app=secondary project=ycode-fake-secondary appId=1:123456789012:ios:0123456789abcdef012345 "
    "apiKey=AIzaSyYcodeFakeKeyForTests0000000000000 sender=123456789012 "
    "bucket=ycode-fake-secondary.appspot.com bundle=com.example.ycodeFirebaseCoreFixture collection=false",
    "apps=[DEFAULT],secondary after delete=[DEFAULT]",
]


def run_once(ycode, bundle, container, screenshot):
    env = dict(
        os.environ,
        YCODE_APP_CONTAINER=str(container),
        YCODE_APP_LOG="1",
        YCODE_TARGET_FRAMES="2",
        YCODE_NETWORK="off",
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
    settled_early = "went idle without rendering frame 2" in run.stderr
    if (run.returncode != 0 and not settled_early) or not probe:
        sys.stderr.write(run.stdout[-4000:] + run.stderr[-4000:])
        raise SystemExit(f"firebase_core run failed (exit {run.returncode}, probe lines {probe})")
    return probe[-1].split("ycode-probe:", 1)[1].strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    container = frames / "firebase-core-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    for launch in (1, 2):
        result = run_once(
            args.ycode.resolve(), args.bundle.resolve(), container,
            frames / f"firebase-core-{launch}.png",
        )
        fields = result.split(" | ")
        if fields != EXPECTED:
            raise SystemExit(f"Launch {launch}: expected {EXPECTED!r}, got {fields!r}")
    print("firebase_core configured the plist and explicit-options apps twice without the network.")


if __name__ == "__main__":
    main()
