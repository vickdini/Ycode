"""Check an iOS Simulator bundle built from fixtures/flutter_gradients.dart."""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import WIDTH, read_frame


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frame", type=Path)
    args = parser.parse_args()
    frame = args.frame.resolve()
    frame.parent.mkdir(parents=True, exist_ok=True)
    frame.unlink(missing_ok=True)
    env = dict(os.environ, YCODE_TARGET_FRAMES="1", YCODE_SCREENSHOT_PPM=str(frame))
    env.pop("YCODE_SCREENSHOT_FRAME1_PPM", None)
    env.pop("YCODE_MAX_STEPS", None)
    env.pop("YCODE_TAP", None)
    env.pop("YCODE_DRAG", None)
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=600,
    )
    pixels = read_frame(frame)
    samples = [
        ("linear", 100, 80, (191, 0, 64)),
        ("linear", 260, 80, (64, 0, 191)),
        ("radial", 220, 220, (128, 0, 128)),
        ("radial clamp", 300, 220, (0, 0, 255)),
        ("sweep", 180, 440, (191, 0, 64)),
        ("sweep", 180, 360, (64, 0, 191)),
        ("solid after shader", 180, 540, (0, 255, 0)),
    ]
    for label, x, y, expected in samples:
        offset = 3 * (3 * y * WIDTH + 3 * x)
        actual = tuple(pixels[offset : offset + 3])
        if any(abs(got - want) > 3 for got, want in zip(actual, expected)):
            raise ValueError(f"{label} at ({x}, {y}): expected {expected}, got {actual}")
    print("Flutter rendered linear, radial, sweep, and solid paint.")


if __name__ == "__main__":
    main()
