"""Verify the Swift lifetimes fixture reports deinit, weak, and unowned success."""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import DEVICE_PROFILES, read_frame


# The AppDelegate runs the checks during launch and Dart reads the result over a
# method channel before Ycode's first frame.
DEFAULT_FRAMES = 1

# The result panel is 240×120 points: green for OK, red for a failure, and grey
# while the result is loading.
PASS = (0x00, 0xC8, 0x53)
FAIL = (0xD5, 0x00, 0x00)
LOADING = (0x9E, 0x9E, 0x9E)


def count_color(pixels, color, tolerance=24):
    count = 0
    for offset in range(0, len(pixels), 3):
        if all(abs(pixels[offset + i] - color[i]) <= tolerance for i in range(3)):
            count += 1
    return count


def verify_swift_lifetimes(path, profile="iphone"):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    # Most of the panel is solid color; the label covers a small part of it.
    panel = 240 * 120 * scale * scale
    counts = {
        name: count_color(pixels, color)
        for name, color in (("pass", PASS), ("fail", FAIL), ("loading", LOADING))
    }
    if counts["fail"] > panel // 2:
        raise ValueError(f"{path}: the Swift lifetime checks failed (red panel)")
    if counts["loading"] > panel // 2:
        raise ValueError(f"{path}: the result never arrived (grey panel)")
    if counts["pass"] < panel * 3 // 4:
        raise ValueError(
            f"{path}: expected the green result panel, found {counts['pass']} "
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
        help="frame to capture; raise it if the result arrives later",
    )
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    final = args.frames.resolve() / "swift-lifetimes.ppm"
    png = args.frames.resolve() / "swift-lifetimes.png"
    for frame in (final, png):
        frame.unlink(missing_ok=True)
    env = dict(
        os.environ,
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TARGET_FRAMES=str(args.target_frames),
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
    verify_swift_lifetimes(final, args.device_profile)
    print("Swift deinit, weak, and unowned checks passed and Flutter showed the result.")


if __name__ == "__main__":
    main()
