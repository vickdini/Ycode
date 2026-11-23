"""Verify the path_provider fixture writes, reads, and shows its app directories."""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import DEVICE_PROFILES, read_frame, top_inset


# The plugin call and file round trip finish before Ycode's first frame, so the
# FutureBuilder already shows the result. The app is idle afterwards and never
# produces a second frame.
DEFAULT_FRAMES = 1


def ink_bands(pixels, width, scale, rows, columns):
    """Return (top, bottom, left, right) for each run of rows with dark ink."""

    def dark_pixel(x, y):
        offset = 3 * (y * width + x)
        return max(pixels[offset : offset + 3]) < 120

    bands = []
    for y in rows:
        ink = [x for x in columns if dark_pixel(x, y)]
        if not ink:
            continue
        # Bridge gaps up to 3 points, such as between an i and its dot. Lines
        # of 14-point text are about 6 points apart.
        if bands and y - bands[-1][1] <= 3 * scale:
            top, _, left, right = bands[-1]
            bands[-1] = (top, y, min(left, ink[0]), max(right, ink[-1]))
        else:
            bands.append((y, y, ink[0], ink[-1]))
    # Ignore specks shorter than 1.5 points.
    return [band for band in bands if band[1] - band[0] >= 1.5 * scale]


def verify_path_provider(path, profile="iphone"):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    top = top_inset(profile)

    def dark_pixel(x, y):
        offset = 3 * (y * width + x)
        return max(pixels[offset : offset + 3]) < 120

    # "Path provider probe" is centered in the 56-point AppBar. Require ink on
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
    # Success has at least three lines: "Read/write OK", "Documents: ...", and
    # "Cache: ...". Long paths may wrap onto extra lines. "Loading" and a short
    # error are a single line.
    if len(bands) < 3:
        raise ValueError(
            f"{path}: expected at least 3 result lines, found {len(bands)} "
            f"(still loading or failed?): {summary}"
        )
    # "Read/write OK" is much shorter than the directory lines. A wrapped error
    # message instead starts with a nearly full-width line.
    widths = [right - left for _, _, left, right in bands]
    if widths[0] > 0.65 * max(widths):
        raise ValueError(
            f"{path}: first result line is too wide for 'Read/write OK' "
            f"(error text?): {summary}"
        )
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
    first = args.frames.resolve() / "path-provider-1.ppm"
    final = args.frames.resolve() / "path-provider.ppm"
    for frame in (first, final):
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
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=600,
    )
    bands = verify_path_provider(final, args.device_profile)
    print(
        f"path_provider wrote and read a file and showed {len(bands)} result lines "
        "with the Documents and Cache directories."
    )


if __name__ == "__main__":
    main()
