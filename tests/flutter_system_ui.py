"""Check the status bar style and hidden status bar of a real Flutter app.

The fixture (tests/fixtures/flutter_system_ui.dart) fills the safe area with a
tint and writes its size, padding, and view padding as rows of grey cells.
`GALLERY_SCENE` picks the status bar style (`light` or `dark` content through
an AnnotatedRegion), hides it (`hidden`, through
SystemChrome.setEnabledSystemUIMode), sets the background (`bg=RRGGBB`), and
asks for landscape.

Each case runs the app headless and checks the safe area the app reports and,
for the style cases, the colour of the status bar's time in Ycode's composed
screenshot. The expected insets were measured on Apple's Simulator (Xcode
27.2, iOS 18.5) with the same fixture: hiding the status bar frees its height
on devices without a notch or Dynamic Island.
"""

import argparse
import os
from pathlib import Path
import subprocess
import struct
import zlib

from flutter_counter import read_frame

CELL = 8
COLUMNS = 32

# (profile, scene, landscape, frames, padding, time ink).
CASES = [
    ("iphone-se", "", False, 1, "20,0,0,0", None),
    ("iphone-se", "hidden", False, 2, "0,0,0,0", None),
    ("ipad-pro-11", "hidden", False, 2, "0,0,25,0", None),
    ("ipad-pro-11", "landscape", True, 2, "24,0,25,0", None),
    ("ipad-9th-gen", "landscape", True, 2, "20,0,0,0", None),
    ("iphone-16", "light,bg=203040", False, 1, "59,0,34,0", "white"),
    ("iphone-16", "dark,bg=d0e0f0", False, 1, "59,0,34,0", "black"),
]
SIZES = {
    "iphone-se": ((375, 667), 2),
    "iphone-16": ((393, 852), 3),
    "ipad-pro-11": ((834, 1210), 2),
    "ipad-9th-gen": ((810, 1080), 2),
}
# Where the time's digits are, in points: x range and y range.
TIME_BOX = {"iphone-16": ((54, 87), (23, 36))}


def read_png(path):
    """Decodes an 8-bit RGB or RGBA PNG without interlacing to (width, height, rows of RGB)."""
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path} is not a PNG")
    offset, idat, header = 8, b"", None
    while offset < len(data):
        length, kind = struct.unpack(">I4s", data[offset:offset + 8])
        body = data[offset + 8:offset + 8 + length]
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat += body
        offset += 12 + length
    width, height, depth, colour, _, _, interlace = header
    if depth != 8 or colour not in (2, 6) or interlace:
        raise ValueError(f"{path}: unsupported PNG format {header}")
    channels = 4 if colour == 6 else 3
    raw = zlib.decompress(idat)
    stride = width * channels
    rows, previous = [], bytearray(stride)
    for y in range(height):
        kind = raw[y * (stride + 1)]
        line = bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for x in range(stride):
            left = line[x - channels] if x >= channels else 0
            up = previous[x]
            corner = previous[x - channels] if x >= channels else 0
            if kind == 1:
                line[x] = (line[x] + left) & 0xFF
            elif kind == 2:
                line[x] = (line[x] + up) & 0xFF
            elif kind == 3:
                line[x] = (line[x] + (left + up) // 2) & 0xFF
            elif kind == 4:
                estimate = left + up - corner
                pa, pb, pc = abs(estimate - left), abs(estimate - up), abs(estimate - corner)
                line[x] = (line[x] + (left if pa <= pb and pa <= pc else up if pb <= pc else corner)) & 0xFF
        rows.append(bytes(line[i] for x in range(width) for i in range(x * channels, x * channels + 3)))
        previous = line
    return width, height, rows


def safe_area_rows(path, width, height, scale):
    pixels = read_frame(path, width, height)

    def color(x, y):
        offset = 3 * (y * width + x)
        return tuple(pixels[offset:offset + 3])

    # The tint's top left corner: scan up a column right of the cells and
    # left along a row below them.
    probe_x, probe_y = width * 9 // 10, height * 3 // 4
    tint = color(probe_x, probe_y)
    top = probe_y
    while top > 0 and color(probe_x, top - 1) == tint:
        top -= 1
    left = probe_x
    while left > 0 and color(left - 1, probe_y) == tint:
        left -= 1
    rows = []
    for row in range(3):
        text = ""
        for column in range(COLUMNS):
            x = left + (CELL + column * CELL + CELL // 2) * scale
            y = top + (CELL + row * CELL + CELL // 2) * scale
            red, green, blue = color(x, y)
            if red == green == blue and red:
                text += chr(red)
        rows.append(text)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    out = args.frames.resolve() / "system-ui"
    out.mkdir(parents=True, exist_ok=True)
    base = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    for profile, scene, landscape, frames, padding, ink in CASES:
        name = f"{profile}-{scene.replace(',', '-').replace('=', '') or 'plain'}"
        ppm, png = out / f"{name}.ppm", out / f"{name}.png"
        for path in (ppm, png):
            path.unlink(missing_ok=True)
        env = dict(base)
        env.update(
            YCODE_DEVICE_PROFILE=profile,
            YCODE_TARGET_FRAMES=str(frames),
            YCODE_SCREENSHOT_PPM=str(ppm),
            YCODE_PREVIEW_BEZEL="off",
            YCODE_STATUS_BAR="time=9:41,batteryLevel=100",
            SIMCTL_CHILD_GALLERY_SCENE=scene,
        )
        if landscape:
            env.update(YCODE_ROTATE_AFTER_FIRST_FRAME="landscape")
        subprocess.run(
            [args.ycode.resolve(), "simulate", args.bundle.resolve(), "--screenshot-with-frame", png],
            env=env, check=True, timeout=600, stdout=subprocess.DEVNULL,
        )
        (width, height), scale = SIZES[profile]
        if landscape:
            width, height = height, width
        rows = safe_area_rows(ppm, width * scale, height * scale, scale)
        expected = [f"{width}x{height}@{scale}", f"p{padding}", f"v{padding}"]
        if rows != expected:
            raise ValueError(f"{profile} {scene!r}: the app reports {rows}, expected {expected}")
        if ink:
            _, _, pixels = read_png(png)
            (x0, x1), (y0, y1) = TIME_BOX[profile]
            lumas = [
                sum(pixels[y][3 * x:3 * x + 3]) // 3
                for y in range(y0 * scale, y1 * scale)
                for x in range(x0 * scale, x1 * scale)
            ]
            darkest, brightest = min(lumas), max(lumas)
            if ink == "white" and brightest < 230:
                raise ValueError(f"{profile} {scene!r}: the time isn't white (brightest {brightest})")
            if ink == "black" and darkest > 25:
                raise ValueError(f"{profile} {scene!r}: the time isn't black (darkest {darkest})")
        print(f"{profile} {scene or 'plain'}: {' | '.join(rows)}" + (f", {ink} time" if ink else ""))


if __name__ == "__main__":
    main()
