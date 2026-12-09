"""Verify the connectivity_plus fixture: NWPathMonitor paths on and off the network.

The app asks connectivity_plus 7.3.2 for the connection types with
checkConnectivity (NWPathMonitor.currentPath) and with the first event of
onConnectivityChanged (the monitor's pathUpdateHandler), and prints one
`ycode-probe:` line, which Ycode's app console (YCODE_APP_LOG) passes through.
With host networking the device is on Wi-Fi, as Apple's iOS 18.5 Simulator
reports on a Mac; with YCODE_NETWORK=off both report no connection.

Usage: flutter_connectivity.py <ycode> <Runner.app> <frames-dir>
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys

RUNS = {
    "online": ("", "Connectivity OK | check=wifi | stream=wifi"),
    "offline": ("off", "Connectivity OK | check=none | stream=none"),
}


def run_once(ycode, bundle, screenshot, network):
    env = dict(os.environ, YCODE_APP_LOG="1", YCODE_TARGET_FRAMES="2")
    for name in ("YCODE_MAX_STEPS", "YCODE_TAP", "YCODE_DRAG", "YCODE_TEXT", "YCODE_NETWORK"):
        env.pop(name, None)
    if network:
        env["YCODE_NETWORK"] = network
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
        raise SystemExit(f"connectivity run failed (exit {run.returncode}, probe lines {probe})")
    return probe[-1].split("ycode-probe:", 1)[1].strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    for name, (network, expected) in RUNS.items():
        result = run_once(args.ycode.resolve(), args.bundle.resolve(), frames / f"connectivity-{name}.png", network)
        if result != expected:
            raise SystemExit(f"{name}: expected {expected!r}, got {result!r}")
    print("connectivity_plus reported Wi-Fi online and no connection with YCODE_NETWORK=off.")


if __name__ == "__main__":
    main()
