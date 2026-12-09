"""Verify the device_info_plus fixture: IosDeviceInfo for the simulated device.

The app reads IosDeviceInfo through device_info_plus 12.4.0 and prints one
`ycode-probe:` line with the device-dependent fields, after checking that
memory, disk, the kernel version, and the vendor identifier are plausible.
Ycode's app console (YCODE_APP_LOG) passes the line through. The expected
values are what Apple's iOS 18.5 Simulator reports for the same device; the
plugin reads the model identifier from SIMULATOR_MODEL_IDENTIFIER and names
it from its own table. The test launches twice with the same container: the
vendor identifier must stay the same.

Usage: flutter_device_info.py <ycode> <Runner.app> <frames-dir> [--device-profile P]
"""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

# name (the simulated device's name), model, the model identifier, and the
# plugin's name for that identifier.
PROFILES = {
    "iphone": ("iPhone 14", "iPhone", "iPhone14,7", "iPhone 14"),
    "iphone-se": ("iPhone SE (3rd generation)", "iPhone", "iPhone14,6", "iPhone SE 3"),
    "iphone-16": ("iPhone 16", "iPhone", "iPhone17,3", "iPhone 16"),
}


def run_once(ycode, bundle, container, screenshot, profile):
    env = dict(
        os.environ,
        YCODE_APP_CONTAINER=str(container),
        YCODE_APP_LOG="1",
        YCODE_TARGET_FRAMES="2",
        YCODE_DEVICE_PROFILE=profile,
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
        raise SystemExit(f"device_info run failed (exit {run.returncode}, probe lines {probe})")
    return probe[-1].split("ycode-probe:", 1)[1].strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=PROFILES, default="iphone")
    args = parser.parse_args()
    profile = args.device_profile
    name, model, machine, model_name = PROFILES[profile]
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    container = frames / f"device-info-{profile}-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    vendors = []
    for launch in (1, 2):
        result = run_once(
            args.ycode.resolve(), args.bundle.resolve(), container,
            frames / f"device-info-{profile}-{launch}.png", profile,
        )
        fields = result.split(" | ")
        vendor = fields.pop()
        if not vendor.startswith("vendor="):
            raise SystemExit(f"Launch {launch}: no vendor identifier in {result!r}")
        vendors.append(vendor)
        expected = [
            "Device info OK",
            f"name={name}",
            "systemName=iOS",
            "systemVersion=18.5",
            f"model={model}",
            f"localizedModel={model}",
            f"modelName={model_name}",
            f"machine={machine}",
            "sysname=Darwin",
            "physical=false",
            "onMac=false",
            "onVision=false",
        ]
        if fields != expected:
            raise SystemExit(f"Launch {launch}: expected {expected!r}, got {fields!r}")
    if vendors[0] != vendors[1]:
        raise SystemExit(f"identifierForVendor changed across launches: {vendors}")
    print(f"device_info_plus reported the {profile} profile; {vendors[0]} lasted across a restart.")


if __name__ == "__main__":
    main()
