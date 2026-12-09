"""Verify the permission_handler fixture: statuses, requests, and stored answers.

The fixture's Podfile compiles camera, microphone, photos, location, contacts,
calendar (full access), and notification support into permission_handler_apple
9.6.5 (permission_handler 13.0.2), and leaves out speech recognition. The app
reads each status, requests them all with one `request()` call, reads them
again with the location service status, and prints one `ycode-probe:` line,
which Ycode's app console (YCODE_APP_LOG) passes through.

The simulated user (YCODE_PERMISSIONS) allows everything but the camera and
gives limited photo access. Statuses follow the plugin's mapping of iOS's
answers: not determined is `denied`, a refusal `permanentlyDenied`, and a
permission the build leaves out `denied`, or `permanentlyDenied` when
requested. A second launch with the same container starts from the stored
answers and asks nothing.

Usage: flutter_permission_handler.py <ycode> <Runner.app> <frames-dir> [--device-profile P]
"""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

NAMES = ["camera", "microphone", "photos", "location", "contacts", "calendar", "notification", "speech"]
FRESH = dict.fromkeys(NAMES, "denied")
ANSWERED = dict(
    camera="permanentlyDenied", microphone="granted", photos="limited", location="granted",
    contacts="granted", calendar="granted", notification="granted", speech="permanentlyDenied",
)
STORED = dict(ANSWERED, speech="denied")


def line(statuses):
    return ",".join(f"{name}:{statuses[name]}" for name in NAMES)


def expected(before):
    return (
        f"Permissions OK | before={line(before)} | request={line(ANSWERED)}"
        f" | after={line(STORED)} | locationService=enabled"
    )


def run_once(ycode, bundle, container, screenshot, profile):
    env = dict(
        os.environ,
        YCODE_APP_CONTAINER=str(container),
        YCODE_APP_LOG="1",
        YCODE_TARGET_FRAMES="2",
        YCODE_DEVICE_PROFILE=profile,
        YCODE_PERMISSIONS="default=allow;camera=deny;photos=limited",
    )
    for name in ("YCODE_MAX_STEPS", "YCODE_TAP", "YCODE_DRAG", "YCODE_TEXT", "YCODE_PRIVACY"):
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
    prompts = [line for line in (run.stdout + run.stderr).splitlines() if line.startswith("Permission prompt:")]
    # The result may already be on screen in the first frame, and then the app
    # goes idle before a second one.
    settled_early = "went idle without rendering frame 2" in run.stderr
    if (run.returncode != 0 and not settled_early) or not probe:
        sys.stderr.write(run.stdout[-4000:] + run.stderr[-4000:])
        raise SystemExit(f"permission_handler run failed (exit {run.returncode}, probe lines {probe})")
    return probe[-1].split("ycode-probe:", 1)[1].strip(), prompts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    profile = args.device_profile
    container = frames / f"permission-handler-{profile}-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    for launch, before, prompt_count in ((1, FRESH, 7), (2, STORED, 0)):
        result, prompts = run_once(
            args.ycode.resolve(), args.bundle.resolve(), container,
            frames / f"permission-handler-{profile}-{launch}.png", profile,
        )
        if result != expected(before):
            raise SystemExit(f"Launch {launch}: expected {expected(before)!r}, got {result!r}")
        if len(prompts) != prompt_count:
            raise SystemExit(f"Launch {launch}: expected {prompt_count} permission prompts, got {prompts}")
    print(f"permission_handler asked once for seven permissions and kept the answers ({profile}).")


if __name__ == "__main__":
    main()
