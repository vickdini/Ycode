"""Verify the url_launcher in-app browser fixture presents SFSafariViewController.

By default the page loads and the app closes the browser itself, so the fixture
shows `in-app: true`, `closed`, and `again: true`. With `--user-closes`, Ycode runs
with `YCODE_IN_APP_BROWSER=close`: the simulated user taps Done before each page
loads, so both launches report `false`.
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES, read_frame, top_inset
from flutter_path_provider import ink_bands


# The plugin calls finish before Ycode's first frame, so the FutureBuilder already
# shows the result.
DEFAULT_FRAMES = 1
URLS = ("https://example.com/in-app", "https://example.com/in-app-2")


def verify_in_app_frame(path, profile="iphone", user_closes=False):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    top = top_inset(profile)

    def dark_pixel(x, y):
        offset = 3 * (y * width + x)
        return max(pixels[offset : offset + 3]) < 120

    # "In-app browser probe" is centered in the 56-point AppBar below the top
    # safe-area inset.
    center = width // 2
    for left, right in ((center - 85 * scale, center), (center, center + 85 * scale)):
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
    # "in-app: …", "closed", and "again: …". "Loading" and a short error are a
    # single line.
    if len(bands) != 3:
        raise ValueError(
            f"{path}: expected 3 result lines, found {len(bands)} "
            f"(still loading or failed?): {summary}"
        )
    # "closed" is the shortest line, and "in-app: …" is longer than "again: …".
    # Measured in "closed" widths, the other two lines add up to about 3.56 when
    # they end in "true" and 3.78 when they end in "false", on both profiles.
    widths = [right - left for _, _, left, right in bands]
    if not widths[1] < widths[2] < widths[0]:
        raise ValueError(f"{path}: result line widths don't match the expected text: {summary}")
    ratio = (widths[0] + widths[2]) / widths[1]
    expected = (3.67, 3.95) if user_closes else (3.4, 3.67)
    if not expected[0] <= ratio < expected[1]:
        result = "false" if user_closes else "true"
        raise ValueError(
            f"{path}: the launches didn't both return {result} "
            f"(width ratio {ratio:.2f}): {summary}"
        )
    return bands


def check_log(log, user_closes):
    expected = []
    for url in URLS:
        expected.append(f"Guest opened URL in app: {url}")
        if user_closes:
            expected.append(f"User closed in-app browser: {url}")
        expected.append(f"Guest closed in-app browser: {url}")
    if not user_closes:
        # The app leaves the second page open.
        expected.pop()
    reported = [
        line
        for line in log
        if line.startswith(
            ("Guest opened URL", "Guest closed in-app", "User closed in-app", "Guest could not open")
        )
    ]
    if reported != expected:
        raise ValueError(
            "ycode reported unexpected in-app browser events:\n  "
            + "\n  ".join(reported)
            + "\nexpected:\n  "
            + "\n  ".join(expected)
        )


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
    parser.add_argument(
        "--user-closes",
        action="store_true",
        help="have the simulated user close each browser before its page loads",
    )
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    stem = "url-launcher-inapp-closed" if args.user_closes else "url-launcher-inapp"
    first = args.frames.resolve() / f"{stem}-1.ppm"
    final = args.frames.resolve() / f"{stem}.ppm"
    for frame in (first, final):
        frame.unlink(missing_ok=True)
    env = dict(
        os.environ,
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TARGET_FRAMES=str(args.target_frames),
        YCODE_SCREENSHOT_FRAME1_PPM=str(first),
        YCODE_SCREENSHOT_PPM=str(final),
    )
    for name in (
        "YCODE_MAX_STEPS",
        "YCODE_TAP",
        "YCODE_DRAG",
        "YCODE_TEXT",
        "YCODE_OPEN_URLS",
        "YCODE_IN_APP_BROWSER",
    ):
        env.pop(name, None)
    if args.user_closes:
        env["YCODE_IN_APP_BROWSER"] = "close"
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
    check_log(run.stderr.splitlines(), args.user_closes)
    bands = verify_in_app_frame(final, args.device_profile, args.user_closes)
    outcome = "closed by the user" if args.user_closes else "loaded and closed by the app"
    print(f"url_launcher showed {len(bands)} result lines; in-app browsers {outcome}.")


if __name__ == "__main__":
    main()
