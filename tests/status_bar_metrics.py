"""Measure a status bar's items in a screenshot: where its ink is.

Finds the ink in the status bar strip (pixels that differ from the strip's
background), groups it into items separated by horizontal gaps, and prints
each item's box in points with its ink colour, for comparing Ycode's status
bar with Apple's:

    target/compare-venv/bin/python tests/status_bar_metrics.py apple.png ycode.png \\
        --scale 3 --height 54

The items are, left to right, the time and then the signal, Wi-Fi, and battery
icons (on an iPad, the time and date, then Wi-Fi and battery). With two
screenshots it also prints the differences, Ycode minus Apple. Pixels under
a sensor housing are ignored with --ignore X0,X1 (in points).
"""

import argparse
import sys

try:
    import numpy as np
    from PIL import Image
except ImportError:
    sys.exit("status_bar_metrics.py needs Pillow and NumPy; see compare_simulator.py.")


def items(path, scale, height, gap, ignore, threshold=40):
    rgba = np.asarray(Image.open(path).convert("RGBA"), dtype=np.int16)
    strip = rgba[: int(height * scale), :, :3]
    # Pixels outside the screen's rounded corners are transparent in Ycode's
    # composed screenshots (and masked black in Apple's): leave them out.
    opaque = rgba[: int(height * scale), :, 3] == 255
    # The background: the strip's most common colour.
    flat = strip.reshape(-1, 3)
    values, counts = np.unique(flat, axis=0, return_counts=True)
    background = values[counts.argmax()]
    ink = (np.abs(strip - background).max(axis=2) > threshold) & opaque
    for x0, x1 in ignore:
        ink[:, int(x0 * scale): int(x1 * scale)] = False
    columns = np.flatnonzero(ink.any(axis=0))
    groups = []
    for x in columns:
        if groups and x - groups[-1][-1] <= gap * scale:
            groups[-1].append(x)
        else:
            groups.append([x])
    found = []
    for group in groups:
        x0, x1 = group[0], group[-1] + 1
        rows = np.flatnonzero(ink[:, x0:x1].any(axis=1))
        y0, y1 = rows[0], rows[-1] + 1
        if (x1 - x0) < 2 * scale and (y1 - y0) < 2 * scale:
            continue  # a stray corner pixel
        mask = ink[y0:y1, x0:x1]
        colour = strip[y0:y1, x0:x1][mask].mean(axis=0)
        found.append(dict(
            x=x0 / scale, y=y0 / scale, w=(x1 - x0) / scale, h=(y1 - y0) / scale,
            ink=float(mask.mean()), colour=[int(c) for c in colour],
        ))
    return found, [int(c) for c in background]


def show(label, found, background):
    print(f"{label}: background {background}")
    for item in found:
        print(f"  x {item['x']:7.2f} y {item['y']:6.2f} w {item['w']:6.2f} h {item['h']:6.2f}"
              f"  ink {item['ink']:.2f} colour {item['colour']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("images", nargs="+")
    parser.add_argument("--scale", type=float, default=3)
    parser.add_argument("--height", type=float, default=54, help="status bar height in points")
    parser.add_argument("--gap", type=float, default=4, help="largest gap within an item, in points")
    parser.add_argument("--ignore", action="append", default=[], metavar="X0,X1")
    args = parser.parse_args()
    ignore = [tuple(float(v) for v in span.split(",")) for span in args.ignore]
    results = []
    for path in args.images:
        found, background = items(path, args.scale, args.height, args.gap, ignore)
        show(path, found, background)
        results.append(found)
    if len(results) == 2 and len(results[0]) == len(results[1]):
        print("Ycode - Apple:")
        for a, b in zip(*results):
            print("  " + "  ".join(f"{k} {b[k] - a[k]:+6.2f}" for k in ("x", "y", "w", "h")))


if __name__ == "__main__":
    main()
