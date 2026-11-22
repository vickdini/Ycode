"""Verify a Flutter ListView moves in response to a simulated touch drag."""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import WIDTH, read_frame


COLORS = ((244, 67, 54), (76, 175, 80), (33, 150, 243), (255, 152, 0))
DRAG = "190,660;190,620;190,570;190,520;190,470;190,420;190,370;190,330"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    before = args.frames.resolve() / "scroll-before.ppm"
    after = args.frames.resolve() / "scroll-after.ppm"
    for frame in (before, after):
        frame.unlink(missing_ok=True)
    env = dict(
        os.environ,
        YCODE_DRAG=DRAG,
        YCODE_TARGET_FRAMES="2",
        YCODE_SCREENSHOT_FRAME1_PPM=str(before),
        YCODE_SCREENSHOT_PPM=str(after),
    )
    env.pop("YCODE_MAX_STEPS", None)
    env.pop("YCODE_TAP", None)
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=600,
    )
    verify_scroll(before, after)


def verify_scroll(before, after):
    def stripe_samples(frame):
        pixels = read_frame(frame)
        for y in (45, 145, 245, 345):
            offset = 3 * (3 * y * WIDTH + 3 * 190)
            yield tuple(pixels[offset : offset + 3])

    initial = tuple(stripe_samples(before))
    if initial != COLORS:
        raise ValueError(f"Unexpected initial list rows: {initial}")
    scrolled = tuple(stripe_samples(after))
    if scrolled != COLORS[-1:] + COLORS[:-1]:
        raise ValueError(f"List did not advance by three color bands: {scrolled}")
    print("Flutter ListView advanced by three color bands after a touch drag.")


if __name__ == "__main__":
    main()
