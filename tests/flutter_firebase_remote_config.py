"""Verify the firebase_remote_config fixture: in-app defaults with no network.

The app initializes Firebase from the bundle's made-up GoogleService-Info.plist
(see tests/fixtures/firebase), sets Remote Config's fetch settings and in-app
defaults, activates, reads the defaults back, and prints one `ycode-probe:`
line. It never fetches, so the run uses YCODE_NETWORK=off. The test launches
twice with the same container, so the second launch opens the Remote Config
database and settings the first wrote. After each launch the database (SQLite,
in Application Support) must hold the four defaults.

Usage: flutter_firebase_remote_config.py <ycode> <Runner.app> <frames-dir> [--device-profile P]
"""

import argparse
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys

EXPECTED = [
    "Remote Config OK",
    "welcome=Hello from defaults source=valueDefault",
    "feature_enabled=true max_items=42 ratio=0.75",
    'missing="" source=valueStatic',
    "keys=feature_enabled,max_items,ratio,welcome activated=false status=noFetchYet timeout=10 interval=3600",
]


DATABASE = "Library/Application Support/Google/RemoteConfig/RemoteConfig.sqlite3"
STORED_DEFAULTS = [
    ("feature_enabled", b"1"),
    ("max_items", b"42"),
    ("ratio", b"0.75"),
    ("welcome", b"Hello from defaults"),
]


def check_database(container, launch):
    path = container / DATABASE
    if not path.is_file():
        raise SystemExit(f"Launch {launch}: Remote Config wrote no database at {path}")
    with sqlite3.connect(f"file:{path}?mode=ro", uri=True) as db:
        rows = db.execute(
            "SELECT key, value FROM main_default WHERE namespace = 'firebase:__FIRAPP_DEFAULT' ORDER BY key"
        ).fetchall()
    stored = [(key, bytes(value) if isinstance(value, (bytes, memoryview)) else str(value).encode()) for key, value in rows]
    if stored != STORED_DEFAULTS:
        raise SystemExit(f"Launch {launch}: expected stored defaults {STORED_DEFAULTS!r}, got {stored!r}")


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
        raise SystemExit(f"firebase_remote_config run failed (exit {run.returncode}, probe lines {probe})")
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
    container = frames / f"firebase-remote-config-{profile}-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    for launch in (1, 2):
        result = run_once(
            args.ycode.resolve(), args.bundle.resolve(), container,
            frames / f"firebase-remote-config-{profile}-{launch}.png", profile,
        )
        fields = result.split(" | ")
        if fields != EXPECTED:
            raise SystemExit(f"Launch {launch}: expected {EXPECTED!r}, got {fields!r}")
        check_database(container, launch)
    print(f"firebase_remote_config read its in-app defaults twice on the {profile} profile without the network.")


if __name__ == "__main__":
    main()
