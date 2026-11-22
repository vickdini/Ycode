"""Verify an iOS Simulator bundle built from fixtures/flutter_bitmaps.dart."""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import WIDTH, read_frame


def render_frame(ycode, bundle, frame):
    frame = frame.resolve()
    frame.parent.mkdir(parents=True, exist_ok=True)
    frame.unlink(missing_ok=True)
    env = dict(os.environ, YCODE_TARGET_FRAMES="1", YCODE_SCREENSHOT_PPM=str(frame))
    for key in ("YCODE_SCREENSHOT_FRAME1_PPM", "YCODE_MAX_STEPS", "YCODE_TAP", "YCODE_DRAG"):
        env.pop(key, None)
    subprocess.run(
        [ycode.resolve(), "simulate", bundle.resolve()],
        env=env,
        check=True,
        timeout=600,
    )
    return read_frame(frame)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frame", type=Path)
    args = parser.parse_args()
    pixels = render_frame(args.ycode, args.bundle, args.frame)
    for x, y, expected in [
        (40, 60, (255, 0, 0)),
        (80, 60, (0, 255, 0)),
        (40, 100, (0, 0, 255)),
        (80, 100, (255, 255, 0)),
        (160, 60, (0, 255, 0)),
        (200, 60, (0, 255, 0)),
        (160, 100, (255, 255, 0)),
        (120, 60, (255, 255, 255)),
    ]:
        offset = 3 * (3 * y * WIDTH + 3 * x)
        actual = tuple(pixels[offset : offset + 3])
        if actual != expected:
            raise ValueError(f"({x}, {y}): expected {expected}, got {actual}")
    print("Flutter rendered transformed raw pixels and a cropped PNG.")


if __name__ == "__main__":
    main()
