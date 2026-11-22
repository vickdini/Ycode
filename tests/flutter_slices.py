"""Verify an iOS Simulator bundle built from fixtures/flutter_slices.dart."""

import argparse
from pathlib import Path

from flutter_bitmaps import render_frame
from flutter_counter import WIDTH


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frame", type=Path)
    args = parser.parse_args()
    pixels = render_frame(args.ycode, args.bundle, args.frame)
    red, green, blue = (255, 0, 0), (0, 255, 0), (0, 0, 255)
    yellow, cyan, white = (255, 255, 0), (0, 255, 255), (255, 255, 255)
    for label, x, y, expected in [
        ("top left corner", 25, 45, red),
        ("top edge", 65, 45, (255, 128, 0)),
        ("top right corner", 105, 45, green),
        ("stretched center", 65, 75, cyan),
        ("bottom left corner", 25, 95, blue),
        ("bottom right corner", 105, 95, yellow),
        ("shrunk top left", 145, 45, red),
        ("shrunk top right", 165, 45, green),
        ("shrunk bottom left", 145, 65, blue),
        ("shrunk bottom right", 165, 65, yellow),
        ("first sprite", 35, 165, red),
        ("rotated sprite", 100, 165, cyan),
        ("outside rotated sprite", 120, 165, white),
        ("tinted sprite", 165, 165, green),
    ]:
        offset = 3 * (3 * y * WIDTH + 3 * x)
        actual = tuple(pixels[offset : offset + 3])
        if actual != expected:
            raise ValueError(f"{label} at ({x}, {y}): expected {expected}, got {actual}")
    print("Flutter rendered stretched and shrunk nine-patches and transformed atlas sprites.")


if __name__ == "__main__":
    main()
