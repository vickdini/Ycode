"""Verify the url_launcher fixture queries and opens URLs through UIApplication."""

import argparse
import os
from pathlib import Path
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES, read_frame, top_inset
from flutter_path_provider import ink_bands


# The plugin calls usually finish before Ycode's first frame, so the FutureBuilder
# already shows the result. When they finish after it, the result arrives in frame
# 2; when they finish before it, the app goes idle after frame 1.
DEFAULT_FRAMES = 2
OPENED_URL = "https://example.com/ycode"


def verify_url_launcher(path, profile="iphone"):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    top = top_inset(profile)

    def dark_pixel(x, y):
        offset = 3 * (y * width + x)
        return max(pixels[offset : offset + 3]) < 120

    # "URL launcher probe" is centered in the 56-point AppBar.
    center = width // 2
    for left, right in ((center - 80 * scale, center), (center, center + 80 * scale)):
        ink = sum(
            dark_pixel(x, y)
            for y in range(8 * scale + top, 48 * scale + top)
            for x in range(left, right)
        )
        if ink < 100 * scale * scale / 9:
            raise ValueError(f"{path}: missing AppBar title ink at x={left}–{right}")

    bands = ink_bands(
        pixels,
        width,
        scale,
        range(66 * scale + top, height - 10 * scale),
        range(10 * scale, width - 10 * scale),
    )
    summary = ", ".join(
        f"y={top}–{bottom} x={left}–{right}" for top, bottom, left, right in bands
    )
    # "https: true", "tel: true", "custom: false", and "opened: true". "Loading"
    # and a short error are a single line.
    if len(bands) != 4:
        raise ValueError(
            f"{path}: expected 4 result lines, found {len(bands)} "
            f"(still loading or failed?): {summary}"
        )
    # The lines share a left edge. "custom: false" is the longest and "tel: true"
    # the shortest; a different result changes these widths by a few characters.
    widths = [right - left for _, _, left, right in bands]
    if widths[1] >= min(widths[0], widths[3]) or widths[2] <= max(widths[0], widths[3]):
        raise ValueError(f"{path}: result line widths don't match the expected text: {summary}")
    return bands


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
    first = args.frames.resolve() / "url-launcher-1.ppm"
    final = args.frames.resolve() / "url-launcher.ppm"
    for frame in (first, final):
        frame.unlink(missing_ok=True)
    env = dict(
        os.environ,
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TARGET_FRAMES=str(args.target_frames),
        YCODE_SCREENSHOT_FRAME1_PPM=str(first),
        YCODE_SCREENSHOT_PPM=str(final),
    )
    for name in ("YCODE_MAX_STEPS", "YCODE_TAP", "YCODE_DRAG", "YCODE_TEXT", "YCODE_OPEN_URLS"):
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
        if not (
            args.target_frames == DEFAULT_FRAMES
            and first.is_file()
            and not final.exists()
            and "The app went idle without rendering frame 2" in run.stderr
        ):
            raise SystemExit(f"ycode exited with status {run.returncode}")
        final = first
    log = run.stderr.splitlines()
    if f"Guest opened URL: {OPENED_URL}" not in log:
        raise ValueError(f"ycode did not report opening {OPENED_URL}")
    if any(line.startswith("Guest opened URL:") and OPENED_URL not in line for line in log):
        raise ValueError("ycode reported opening an unexpected URL")
    bands = verify_url_launcher(final, args.device_profile)
    print(
        f"url_launcher showed {len(bands)} result lines and opened {OPENED_URL}."
    )


if __name__ == "__main__":
    main()
