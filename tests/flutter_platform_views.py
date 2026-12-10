"""Verify that a native UIView shows and takes touches in a Flutter UiKitView.

The platform view fixture (flutter_platform_views.dart with the native
factory in flutter_platform_views.m) shows a 200 x 150 point NativeBox, 40
points from the left and 40 below the AppBar: a green view with a 12-point
corner radius and a blue 60-point square subview, with a red Flutter square
drawn over its lower right corner. The test taps the box. The box turns
orange when its touchesEnded:withEvent: runs and tells Dart, which shows
"native taps: 1" instead of "native taps: 0".

The first frame must show the box where Flutter laid it out, its subview, its
rounded corner, and the red square above it (Flutter content in an overlay
composes over the native view); the final frame the orange box and a
changed tap count. The orange box shows in a frame of its own (Ycode draws
a platform view again when it changes between Flutter frames) before Flutter
draws the new count, so the run ends at frame 3.
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES, read_frame, top_inset

GREEN = (0, 153, 51)
ORANGE = (255, 140, 0)
BLUE = (26, 51, 230)
RED = (224, 0, 0)
WHITE = (255, 255, 255)
# The box's origin in points, below the 56-point AppBar and the padding.
BOX_LEFT = 40
BOX_TOP = 56 + 40
TAP = (BOX_LEFT + 100, BOX_TOP + 110)


def close(actual, expected, tolerance=12):
    return all(abs(a - e) <= tolerance for a, e in zip(actual, expected))


def check_frame(path, profile, box_color):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    top = top_inset(profile)

    def pixel(x_points, y_points):
        x = round(x_points * scale)
        y = round(y_points * scale) + top
        offset = 3 * (y * width + x)
        return tuple(pixels[offset : offset + 3])

    expectations = [
        ("the box", (BOX_LEFT + 150, BOX_TOP + 40), box_color),
        ("the box's lower left", (BOX_LEFT + 20, BOX_TOP + 130), box_color),
        ("the blue subview", (BOX_LEFT + 50, BOX_TOP + 50), BLUE),
        ("the rounded corner", (BOX_LEFT + 1, BOX_TOP + 1), WHITE),
        ("the red square over the box", (BOX_LEFT + 180, BOX_TOP + 130), RED),
        ("the red square beside the box", (BOX_LEFT + 230, BOX_TOP + 160), RED),
        ("the page beside the box", (BOX_LEFT + 230, BOX_TOP + 40), WHITE),
    ]
    for label, (x, y), expected in expectations:
        actual = pixel(x, y)
        if not close(actual, expected):
            raise ValueError(f"{path}: {label} at ({x}, {y}) is {actual}, expected {expected}")
    return pixels, width, scale, top


def text_ink(pixels, width, scale, top):
    """The dark pixels of the "native taps: N" line, as a set of positions."""
    rows = range(top + (BOX_TOP + 192) * scale, top + (BOX_TOP + 224) * scale)
    columns = range(BOX_LEFT * scale, (BOX_LEFT + 200) * scale)
    return {
        (x, y)
        for y in rows
        for x in columns
        if max(pixels[3 * (y * width + x) : 3 * (y * width + x) + 3]) < 100
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    first = args.frames.resolve() / "platform-views-1.ppm"
    final = args.frames.resolve() / "platform-views.ppm"
    for frame in (first, final):
        frame.unlink(missing_ok=True)
    env = dict(
        os.environ,
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TAP=f"{TAP[0]},{TAP[1] + top_inset(args.device_profile) // DEVICE_PROFILES[args.device_profile][2]}",
        YCODE_SCREENSHOT_FRAME1_PPM=str(first),
        YCODE_SCREENSHOT_PPM=str(final),
        YCODE_TARGET_FRAMES="3",
    )
    for name in ("YCODE_MAX_STEPS", "YCODE_DRAG", "YCODE_TEXT"):
        env.pop(name, None)
    run = subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )
    sys.stderr.write(run.stderr)
    if run.returncode != 0:
        raise SystemExit(f"ycode exited with status {run.returncode}")
    before = text_ink(*check_frame(first, args.device_profile, GREEN))
    after = text_ink(*check_frame(final, args.device_profile, ORANGE))
    if not before or not after:
        raise ValueError("missing the tap count text")
    if before == after:
        raise ValueError("the tap count didn't change after the tap")
    print("The native view composed under Flutter's overlay and took the tap.")


if __name__ == "__main__":
    main()
