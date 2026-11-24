"""Check that the real Flutter app relayouts on rotation and accepts a landscape tap."""

import argparse
import os
from pathlib import Path
import subprocess


def require_colors(path, width, height, samples):
    magic, dimensions, depth, pixels = path.read_bytes().split(b"\n", 3)
    if (magic, dimensions, depth) != (b"P6", f"{width} {height}".encode(), b"255"):
        raise ValueError(f"{path}: expected a {width}×{height} framebuffer")
    if len(pixels) != width * height * 3:
        raise ValueError(f"{path}: incomplete framebuffer")
    for x, y, wanted in samples:
        start = 3 * (y * width + x)
        color = tuple(pixels[start : start + 3])
        if any(abs(value - expected) > 8 for value, expected in zip(color, wanted)):
            raise ValueError(f"{path}: expected {wanted} at ({x}, {y}), got {color}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    first = args.frames.resolve() / "rotation-portrait.ppm"
    final = args.frames.resolve() / "rotation-landscape-tapped.ppm"
    for path in (first, final):
        path.unlink(missing_ok=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    env.update(
        YCODE_DEVICE_PROFILE="iphone",
        YCODE_ROTATE_AFTER_FIRST_FRAME="landscape",
        YCODE_TAP="784,62",
        YCODE_SCREENSHOT_FRAME1_PPM=str(first),
        YCODE_SCREENSHOT_PPM=str(final),
    )
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=600,
    )
    require_colors(first, 1170, 2532, [(234, 780, (180, 49, 54))])
    require_colors(
        final,
        2532,
        1170,
        [(420, 210, (33, 74, 202)), (2352, 186, (242, 195, 44))],
    )
    print("Flutter relaid out in landscape and responded to a tap on a landscape-only control.")


if __name__ == "__main__":
    main()
