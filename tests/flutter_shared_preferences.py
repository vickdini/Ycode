"""Verify the shared_preferences fixture stores, reads back, and persists preferences."""

import argparse
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES, read_frame, top_inset
from flutter_path_provider import ink_bands


# The raster thread can present the result in its first frame if the plugin
# finishes before that frame is submitted.
DEFAULT_FRAMES = 2

# What the fixture stores, as the plugin's NSUserDefaults domain holds it.
EXPECTED_PREFERENCES = {
    "flutter.name": "Ycode",
    "flutter.answer": 42,
    "flutter.enabled": True,
    "flutter.ratio": 2.5,
    "flutter.tags": ["a", "b", "c"],
}


def result_lines(path, profile):
    """Check the AppBar title and return the ink bands of the body's text lines."""
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    top = top_inset(profile)

    def dark_pixel(x, y):
        offset = 3 * (y * width + x)
        return max(pixels[offset : offset + 3]) < 120

    # "Shared preferences probe" is centered in the 56-point AppBar. Require ink on
    # both sides of the center so a stray mark cannot stand in for the title.
    center = width // 2
    for left, right in ((center - 85 * scale, center), (center, center + 85 * scale)):
        ink = sum(
            dark_pixel(x, y)
            for y in range(8 * scale + top, 48 * scale + top)
            for x in range(left, right)
        )
        if ink < 100 * scale * scale / 9:
            raise ValueError(f"{path}: missing AppBar title ink at x={left}–{right}")

    # Below the AppBar, the body contains only the centered result Text.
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
    return bands, summary


def verify_loading(path, profile="iphone"):
    bands, summary = result_lines(path, profile)
    if len(bands) != 1:
        raise ValueError(f"{path}: expected the single 'Loading' line: {summary}")


def verify_shared_preferences(path, profile="iphone"):
    bands, summary = result_lines(path, profile)
    # Success is four lines: "Prefs OK", the name, answer, and flag, the ratio,
    # tags, and removed key, and "Launches: N". "Loading" is a single line, and a
    # mismatch throws an error whose text starts with a nearly full-width line.
    if len(bands) != 4:
        raise ValueError(
            f"{path}: expected 4 result lines, found {len(bands)} "
            f"(still loading or failed?): {summary}"
        )
    widths = [right - left for _, _, left, right in bands]
    for index in (0, 3):
        if widths[index] > 0.65 * max(widths):
            raise ValueError(
                f"{path}: result line {index + 1} is too wide for "
                f"'Prefs OK' or 'Launches' (error text?): {summary}"
            )
    return bands


def verify_preferences_plist(container, bundle, launches, async_preferences=False):
    """Check the app's preferences file in the persisted app container."""
    with open(bundle / "Info.plist", "rb") as handle:
        identifier = plistlib.load(handle)["CFBundleIdentifier"]
    path = container / "Library" / "Preferences" / f"{identifier}.plist"
    with open(path, "rb") as handle:
        stored = plistlib.load(handle)
    expected = dict(EXPECTED_PREFERENCES, **{"flutter.launches": launches})
    if async_preferences:
        expected = {
            key.removeprefix("flutter."): value
            for key, value in expected.items()
            if key != "flutter.answer"
        }
    if stored != expected:
        raise ValueError(f"{path}: expected {expected}, found {stored}")
    return path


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
        "--async-preferences",
        action="store_true",
        help="verify the fixture that uses SharedPreferencesAsync",
    )
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    # A fresh persisted container shows that values survive a restart.
    container = frames / "shared-preferences-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    for launch in (1, 2):
        first = frames / f"shared-preferences-{launch}-frame1.ppm"
        final = frames / f"shared-preferences-{launch}.ppm"
        for frame in (first, final):
            frame.unlink(missing_ok=True)
        env = dict(
            os.environ,
            YCODE_APP_CONTAINER=str(container),
            YCODE_DEVICE_PROFILE=args.device_profile,
            YCODE_TARGET_FRAMES=str(args.target_frames),
            YCODE_SCREENSHOT_FRAME1_PPM=str(first),
            YCODE_SCREENSHOT_PPM=str(final),
        )
        for name in ("YCODE_MAX_STEPS", "YCODE_TAP", "YCODE_DRAG", "YCODE_TEXT"):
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
        if run.returncode != 0:
            if (
                args.target_frames == DEFAULT_FRAMES
                and first.is_file()
                and not final.exists()
                and "The app went idle without rendering frame 2" in run.stderr
            ):
                verify_shared_preferences(first, args.device_profile)
                print(f"Launch {launch} showed the result in frame 1.")
            else:
                sys.stderr.write(run.stderr)
                run.check_returncode()
        else:
            sys.stderr.write(run.stderr)
            verify_shared_preferences(final, args.device_profile)
            if args.target_frames > 1:
                try:
                    verify_loading(first, args.device_profile)
                except ValueError:
                    verify_shared_preferences(first, args.device_profile)
        plist = verify_preferences_plist(
            container, args.bundle.resolve(), launch, args.async_preferences
        )
    print(
        "shared_preferences stored, read back, and removed values, showed 4 result "
        f"lines, and kept them across a restart in {plist.name}."
    )


if __name__ == "__main__":
    main()
