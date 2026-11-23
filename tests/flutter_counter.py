"""Exercise the stock Flutter 3.32.8 counter through the Ycode CLI."""

import argparse
import os
from pathlib import Path
import struct
import subprocess


WIDTH, HEIGHT = 1170, 2532
COUNTER_MASKS = (
    """
......#####......
.....##...###....
....##......##...
...##.......##...
...##........#...
...##........##..
...#.........##..
..##.........##..
...#.........##..
...##........##..
...##........##..
...##.......##...
....##......##...
....###....##....
......######.....
""",
    """
.........##......
........###......
......#####......
....###..##......
.........##......
.........##......
.........##......
.........##......
.........##......
.........##......
.........##......
.........##......
.........##......
.........##......
.........##......
""",
)


def read_frame(path):
    magic, size, levels, pixels = path.read_bytes().split(b"\n", 3)
    if (magic, size, levels) != (b"P6", f"{WIDTH} {HEIGHT}".encode(), b"255"):
        raise ValueError(f"{path}: unexpected screenshot format or dimensions")
    if len(pixels) != WIDTH * HEIGHT * 3:
        raise ValueError(f"{path}: unexpected pixel data length")
    return pixels


def verify_png(path):
    with path.open("rb") as file:
        header = file.read(24)
    if (
        header[:16] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"
        or len(header) != 24
        or struct.unpack(">II", header[16:]) != (WIDTH, HEIGHT)
    ):
        raise ValueError(f"{path}: unexpected PNG screenshot format or dimensions")


def verify_counter(path, digit):
    pixels = read_frame(path)
    # The title spans the center of the AppBar, left of the DEBUG ribbon.
    # Check several sections so a small artifact cannot stand in for the title.
    for left, right in ((185, 455), (455, 725), (725, 995)):
        ink = 0
        for y in range(24, 145):
            for x in range(left, right):
                offset = 3 * (y * WIDTH + x)
                ink += max(pixels[offset : offset + 3]) < 120
        if ink < 100:
            raise ValueError(f"{path}: missing AppBar title ink at x={left}–{right}")

    # Sample the counter glyph rather than matching the entire frame. Allow a
    # few edge pixels to vary with rasterization across host platforms.
    rows = []
    for y in range(1352, 1410, 4):
        row = []
        for x in range(560, 611, 3):
            offset = 3 * (y * WIDTH + x)
            row.append("#" if max(pixels[offset : offset + 3]) < 120 else ".")
        rows.append("".join(row))
    actual = "\n".join(rows)
    expected = COUNTER_MASKS[digit].strip()
    errors = sum(a != b for a, b in zip(actual, expected))
    if errors > 8:
        raise ValueError(f"{path}: expected counter {digit}, got mask:\n{actual}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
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
        YCODE_TAP="346,800",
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
    verify_counter(first, 0)
    verify_counter(second, 1)
    verify_png(png)
    print("Flutter rendered the AppBar title and the counter changed from 0 to 1.")


if __name__ == "__main__":
    main()
