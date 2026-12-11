"""Verify the firebase_core fixture: Firebase apps configured with no network.

The app initializes the default Firebase app from the bundle's
GoogleService-Info.plist (made-up project, see tests/fixtures/firebase) and a
second app from explicit FirebaseOptions, sets the second app's automatic data
collection, deletes it, and prints one `ycode-probe:` line. Ycode's app
console (YCODE_APP_LOG) passes the line through. Firebase configures apps
without the network, so the run uses YCODE_NETWORK=off: initialization must
not depend on reaching Google. The test launches twice with the same
container, so the second launch reads the heartbeat storage the first wrote.
After each launch the default app's heartbeat file must hold exactly one
daily heartbeat: the first launch logs it and the second, on the same guest
day, finds it already stored.

Usage: flutter_firebase_core.py <ycode> <Runner.app> <frames-dir> [--device-profile P]
"""

import argparse
import json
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


HEARTBEATS = "Library/Application Support/google-heartbeat-storage/heartbeats-1_210987654321_ios_fedcba9876543210fedcba"


def check_heartbeats(container, launch):
    path = container / HEARTBEATS
    if not path.is_file():
        raise SystemExit(f"Launch {launch}: Firebase wrote no heartbeat storage at {path}")
    bundle = json.loads(path.read_text())
    stored = [beat for beat in bundle["buffer"]["circularQueue"] if beat]
    if len(stored) != 1 or stored[0]["timePeriods"] != [1] or "fire-ios/" not in stored[0]["agent"]:
        raise SystemExit(f"Launch {launch}: expected one daily heartbeat, got {stored!r}")
    if bundle["lastAddedHeartbeatDates"] != [1, stored[0]["date"]] or stored[0]["date"] <= 0:
        raise SystemExit(f"Launch {launch}: heartbeat dates are inconsistent: {bundle!r}")


def run_once(ycode, bundle, container, screenshot, profile):
    env = dict(
        os.environ,
        YCODE_DEVICE_PROFILE=profile,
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
    parser.add_argument("--device-profile", choices=("iphone", "iphone-se"), default="iphone")
    args = parser.parse_args()
    profile = args.device_profile
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    container = frames / f"firebase-core-{profile}-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    for launch in (1, 2):
        result = run_once(
            args.ycode.resolve(), args.bundle.resolve(), container,
            frames / f"firebase-core-{profile}-{launch}.png", profile,
        )
        fields = result.split(" | ")
        if fields != EXPECTED:
            raise SystemExit(f"Launch {launch}: expected {EXPECTED!r}, got {fields!r}")
        check_heartbeats(container, launch)
    print(f"firebase_core configured the plist and explicit-options apps twice on the {profile} profile without the network, logging one heartbeat.")


if __name__ == "__main__":
    main()
