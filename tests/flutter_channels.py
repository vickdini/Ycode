"""Verify Flutter event channels, native calls into Dart, and plugin registration.

The fixture's native code streams events from an NSTimer, a block-based Timer, and
DispatchQueue.main.asyncAfter while the app is idle, reports a stream error, counts a
cancelled stream, calls into Dart with invokeMethod, and answers method calls from an
Objective-C and a Swift plugin that GeneratedPluginRegistrant registers. Dart shows a
green panel once every result matches.
"""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import DEVICE_PROFILES, read_frame
from flutter_swift_lifetimes import FAIL, LOADING, PASS, count_color

# Native events arrive over about half a second of guest time, and each one
# triggers a Flutter frame; the verdict renders around frame 8. When the app has
# nothing to do, Ycode advances guest time straight to the next timer or dispatch
# deadline, so this costs no wall-clock time. After the verdict, Dart redraws a
# heartbeat every 250 ms of guest time, so frames keep coming and any later
# frame shows the final panel. Frame 20 leaves room for the events to batch into
# frames differently, while staying far below the 10 guest minutes after which a
# headless run that renders nothing stops with an error.
DEFAULT_FRAMES = 20


def panel_counts(path, profile):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    panel = 240 * 120 * scale * scale
    counts = {
        name: count_color(pixels, color)
        for name, color in (("pass", PASS), ("fail", FAIL), ("loading", LOADING))
    }
    return counts, panel


def verify_channels(first, final, profile="iphone"):
    # The first frame renders before any native event, so the result arrives in
    # frames that the events trigger later.
    counts, panel = panel_counts(first, profile)
    if counts["loading"] < panel * 3 // 4:
        raise ValueError(f"{first}: expected the grey waiting panel in the first frame")
    counts, panel = panel_counts(final, profile)
    if counts["fail"] > panel // 2:
        raise ValueError(f"{final}: a channel check failed (red panel)")
    if counts["loading"] > panel // 2:
        raise ValueError(f"{final}: the native events never completed (grey panel)")
    if counts["pass"] < panel * 3 // 4:
        raise ValueError(
            f"{final}: expected the green result panel, found {counts['pass']} "
            f"green pixels of {panel}"
        )
    return counts["pass"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument(
        "--target-frames",
        type=int,
        default=DEFAULT_FRAMES,
        help="frame to capture; any frame after the verdict shows the result",
    )
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    first = args.frames.resolve() / "channels-first.ppm"
    final = args.frames.resolve() / "channels.ppm"
    png = args.frames.resolve() / "channels.png"
    for frame in (first, final, png):
        frame.unlink(missing_ok=True)
    env = dict(
        os.environ,
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TARGET_FRAMES=str(args.target_frames),
        YCODE_SCREENSHOT_FRAME1_PPM=str(first),
        YCODE_SCREENSHOT_PPM=str(final),
    )
    for name in ("YCODE_MAX_STEPS", "YCODE_TAP", "YCODE_DRAG", "YCODE_TEXT"):
        env.pop(name, None)
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve(), "--screenshot", png],
        env=env,
        check=True,
        timeout=600,
    )
    verify_channels(first, final, args.device_profile)
    print("Event channels, native calls into Dart, and both plugins passed.")


if __name__ == "__main__":
    main()
