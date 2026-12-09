"""Exercise the stock Flutter 3.32.8 counter through the Ycode CLI."""

import argparse
import os
from pathlib import Path
import struct
import subprocess


WIDTH, HEIGHT = 1170, 2532
# Frame size in pixels, scale, and the counter's floating action button in
# points. The button sits 16 points from the safe area's bottom-right corner.
DEVICE_PROFILES = {
    "iphone": (WIDTH, HEIGHT, 3, "346,766"),
    "iphone-se": (750, 1334, 2, "331,623"),
    "iphone-16": (1179, 2556, 3, "349,774"),
    "iphone-16-plus": (1290, 2796, 3, "386,854"),
    "iphone-16e": (WIDTH, HEIGHT, 3, "346,766"),
    "iphone-16-pro": (1206, 2622, 3, "358,796"),
    "iphone-16-pro-max": (1320, 2868, 3, "396,878"),
    "ipad-pro-11": (1668, 2420, 2, "790,1146"),
    "ipad-air-11": (1640, 2360, 2, "776,1116"),
    "ipad-air-13": (2048, 2732, 2, "980,1302"),
    "ipad-mini": (1488, 2266, 2, "700,1069"),
    "ipad-9th-gen": (1620, 2160, 2, "766,1036"),
}
# Portrait top safe-area insets in points; the AppBar starts below them.
TOP_INSETS = {
    "iphone": 47,
    "iphone-se": 20,
    "iphone-16": 59,
    "iphone-16-plus": 59,
    "iphone-16e": 47,
    "iphone-16-pro": 62,
    "iphone-16-pro-max": 62,
    "ipad-pro-11": 24,
    "ipad-air-11": 24,
    "ipad-air-13": 24,
    "ipad-mini": 24,
    "ipad-9th-gen": 20,
}


def top_inset(profile):
    """Return the profile's portrait top safe-area inset in pixels."""
    return TOP_INSETS.get(profile, 0) * DEVICE_PROFILES[profile][2]
# The counter's 0 and 1 as Ycode's system font substitute, Inter, draws them,
# sampled on the grid in verify_counter.
COUNTER_MASKS = (
    """
.....########....
...####....###...
...##.......###..
..###........##..
..##.........###.
..##.........###.
.###..........##.
.###..........##.
.###..........##.
..##.........###.
..##.........##..
..###........##..
...###......##...
....####..####...
.....#######.....
""",
    """
........####.....
......######.....
....###..###.....
....##...###.....
.........###.....
.........###.....
.........###.....
.........###.....
.........###.....
.........###.....
.........###.....
.........###.....
.........###.....
.........###.....
.........###.....
""",
)


def read_frame(path, width=WIDTH, height=HEIGHT):
    magic, size, levels, pixels = path.read_bytes().split(b"\n", 3)
    if (magic, size, levels) != (b"P6", f"{width} {height}".encode(), b"255"):
        raise ValueError(f"{path}: unexpected screenshot format or dimensions")
    if len(pixels) != width * height * 3:
        raise ValueError(f"{path}: unexpected pixel data length")
    return pixels


def verify_png(path, profile):
    width, height, _, _ = DEVICE_PROFILES[profile]
    with path.open("rb") as file:
        header = file.read(24)
    if (
        header[:16] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"
        or len(header) != 24
        or struct.unpack(">II", header[16:]) != (width, height)
    ):
        raise ValueError(f"{path}: unexpected PNG screenshot format or dimensions")


def verify_counter(path, digit, profile):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    ratio = scale / 3
    top = top_inset(profile)
    center_x = (width - WIDTH * ratio) / 2
    # The body sits below the AppBar, which moves down by the top inset.
    center_y = (height - HEIGHT * ratio + top) / 2

    def dark_pixel(x, y):
        offset = 3 * (y * width + x)
        return max(pixels[offset : offset + 3]) < 120

    # The title spans the center of the AppBar, left of the DEBUG ribbon.
    # Check several sections so a small artifact cannot stand in for the title.
    for left, right in ((185, 455), (455, 725), (725, 995)):
        left, right = (round(pos * ratio + center_x) for pos in (left, right))
        ink = sum(
            dark_pixel(x, y)
            for y in range(round(24 * ratio) + top, round(145 * ratio) + top)
            for x in range(left, right)
        )
        if ink < 100:
            raise ValueError(f"{path}: missing AppBar title ink at x={left}–{right}")

    # The counter is centered in the body. Scale and recenter the same sample
    # grid for each device profile. Allow a few edge pixels to vary, and allow
    # the grid to shift by a pixel, since centering on screens with an odd
    # width or inset rounds the glyph's position differently.
    def mask(dx, dy):
        rows = []
        for y in range(1352, 1410, 4):
            screen_y = round(y * ratio + center_y) + dy
            rows.append(
                "".join(
                    "#" if dark_pixel(round(x * ratio + center_x) + dx, screen_y) else "."
                    for x in range(560, 611, 3)
                )
            )
        return "\n".join(rows)

    def errors(candidate, wanted):
        return sum(a != b for a, b in zip(candidate, COUNTER_MASKS[wanted].strip()))

    error_count, actual = min(
        (errors(candidate, digit), candidate)
        for candidate in (mask(dx, dy) for dx in (-1, 0, 1) for dy in (-1, 0, 1))
    )
    # The two digits differ in about 90 cells. Glyph edges rasterize a little
    # differently at fractional positions, so allow up to 16 cells to differ as
    # long as the mask is still far from the other digit.
    if error_count > 16 or error_count * 3 > errors(actual, 1 - digit):
        raise ValueError(f"{path}: expected counter {digit}, got mask:\n{actual}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    first = args.frames / "frame-1.ppm"
    second = args.frames / "frame-2.ppm"
    png = args.frames / "frame-2.png"
    for screenshot in (first, second, png):
        screenshot.unlink(missing_ok=True)
    env = os.environ.copy()
    env.pop("YCODE_MAX_STEPS", None)
    env.pop("YCODE_DRAG", None)
    env.update(
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TAP=DEVICE_PROFILES[args.device_profile][3],
        YCODE_TARGET_FRAMES="2",
        YCODE_SCREENSHOT_FRAME1_PPM=str(first.resolve()),
        YCODE_SCREENSHOT_PPM=str(second.resolve()),
    )
    subprocess.run(
        [
            args.ycode.resolve(),
            "simulate",
            args.bundle.resolve(),
            "--screenshot",
            png.resolve(),
        ],
        env=env,
        check=True,
        timeout=600,
    )
    verify_counter(first, 0, args.device_profile)
    verify_counter(second, 1, args.device_profile)
    verify_png(png, args.device_profile)
    print("Flutter rendered the AppBar title and the counter changed from 0 to 1.")


if __name__ == "__main__":
    main()
