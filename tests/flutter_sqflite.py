"""Verify the sqflite fixture: real SQLite through the plugin, persisted across launches.

The app opens a database with a schema, inserts, queries, updates, rolls back a
transaction, commits a batch, stores a blob, and checks that a duplicate key
fails as a unique constraint error. It prints one `ycode-probe:` line, which
Ycode's app console (YCODE_APP_LOG) passes through. The test launches it twice
with the same container: the second launch counts two launches, read from the
database file the first one wrote.

Usage: flutter_sqflite.py <ycode> <Runner.app> <frames-dir>
"""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys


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
        raise SystemExit(f"sqflite run failed (exit {run.returncode}, probe lines {probe})")
    return probe[-1].split("ycode-probe:", 1)[1].strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    container = frames / "sqflite-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    for launch in (1, 2):
        result = run_once(
            args.ycode.resolve(), args.bundle.resolve(), container, frames / f"sqflite-{launch}.png"
        )
        expected = f"SQLite OK | sqlite 3.54.1, 5 rows, sum 7.0 | Launches: {launch}"
        if result != expected:
            raise SystemExit(f"Launch {launch}: expected {expected!r}, got {result!r}")
    databases = list(container.rglob("probe.db"))
    if not databases or databases[0].read_bytes()[:16] != b"SQLite format 3\0":
        raise SystemExit(f"No SQLite database file in {container}: {databases}")
    print(f"sqflite ran real SQLite and kept {databases[0].relative_to(container)} across a restart.")


if __name__ == "__main__":
    main()
