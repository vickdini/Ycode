"""Verify typing into a Flutter TextField updates widget state in the simulator."""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import WIDTH, read_frame


RED = (244, 67, 54)
GREEN = (76, 175, 80)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    before = args.frames.resolve() / "text-before.ppm"
    after = args.frames.resolve() / "text-after.ppm"
    for frame in (before, after):
        frame.unlink(missing_ok=True)
    env = dict(
        os.environ,
        YCODE_TAP="195,52",
        YCODE_TEXT="Ycode",
        YCODE_SCREENSHOT_FRAME1_PPM=str(before),
        YCODE_SCREENSHOT_PPM=str(after),
    )
    env.pop("YCODE_MAX_STEPS", None)
    env.pop("YCODE_DRAG", None)
    env.pop("YCODE_TARGET_FRAMES", None)
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=600,
    )
    verify_text(before, after)


def verify_text(before, after):
    def sample_box(frame):
        pixels = read_frame(frame)
        offset = 3 * (3 * 170 * WIDTH + 3 * 195)
        return tuple(pixels[offset : offset + 3])

    initial = sample_box(before)
    if initial != RED:
        raise ValueError(f"Expected red indicator before typing, got {initial}")
    typed = sample_box(after)
    if typed != GREEN:
        raise ValueError(f"Expected green indicator after typing 'Ycode', got {typed}")
    print("Flutter TextField accepted simulated text input ('Ycode') and updated state.")


if __name__ == "__main__":
    main()
