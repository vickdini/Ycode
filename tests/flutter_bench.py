"""Measure launch-to-first-frame and scripted tap-to-frame latency.

Compare translator settings with --variant, such as
    python tests/flutter_bench.py ycode Runner.app --variant interpret:YCODE_JIT=0
        --variant single-pass:YCODE_JIT_REGALLOC=single_pass,YCODE_JIT_THREADS=4
"""

import argparse
import os
from pathlib import Path
import re
from statistics import median
import subprocess


FRAME = re.compile(r"^Ycode timing frame=(\d+) elapsed_ms=(\d+)$", re.MULTILINE)


def measure(ycode, bundle, tap, extra=None):
    env = {
        key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")
    }
    env.update(YCODE_TIMINGS="1", YCODE_TAP=tap, YCODE_TARGET_FRAMES="2")
    env.update(extra or {})
    run = subprocess.run(
        [ycode.resolve(), "simulate", bundle.resolve()],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )
    if run.returncode != 0:
        raise RuntimeError(run.stderr.strip() or "Ycode failed to run the fixture.")
    times = {int(frame): int(ms) for frame, ms in FRAME.findall(run.stdout)}
    if set(times) != {1, 2}:
        raise RuntimeError(f"Expected timing for two frames, got {run.stdout.strip()}")
    return times[1], times[2] - times[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--tap", default="346,766")
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--variant", action="append", default=[], metavar="LABEL:NAME=VALUE,...",
                        help="also run the current build with these environment variables")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be at least 1")

    candidates = [("current", args.ycode, {})]
    if args.baseline:
        candidates.insert(0, ("baseline", args.baseline, {}))
    for variant in args.variant:
        label, _, settings = variant.partition(":")
        env = dict(item.split("=", 1) for item in settings.split(",") if item)
        candidates.append((label, args.ycode, env))
    results = {label: [] for label, _, _ in candidates}
    for iteration in range(1, args.runs + 1):
        for label, executable, env in candidates:
            startup, tap = measure(executable, args.bundle, args.tap, env)
            results[label].append((startup, tap))
            print(f"{label} run {iteration}: first frame {startup} ms, tap {tap} ms", flush=True)

    for label, samples in results.items():
        startup, tap = (median(column) for column in zip(*samples))
        print(f"{label} median: first frame {startup:g} ms, tap {tap:g} ms")


if __name__ == "__main__":
    main()
