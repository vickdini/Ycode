"""Measure the text-compare fixture's rows in Apple's and Ycode's screenshots.

The text-compare fixture (tests/fixtures/flutter_text_compare.dart) draws
black "Handgloves" rows on white, each in a box 1.5 × its size high, from 60
points down and 16 points in. Given the apple.png and ycode.png that
compare_simulator.py writes, this prints, for each row, the ink's width
(leftmost to rightmost column with any pixel at least a quarter dark), its
height, and its ink (the sum of darkness, 1 - luma, in square points), with
Ycode's as a ratio of Apple's.

  python3 tests/text_compare_metrics.py target/compare/text --scene ''
"""

import argparse
import json
from pathlib import Path

import numpy as np
from PIL import Image

SIZES = [12, 14, 17, 20, 22, 28, 34, 48]
THEME = [("displayLarge", 57), ("displayMedium", 45), ("displaySmall", 36),
         ("headlineLarge", 32), ("headlineMedium", 28), ("headlineSmall", 24),
         ("titleLarge", 22), ("titleMedium", 16), ("titleSmall", 14), ("bodyLarge", 16),
         ("bodyMedium", 14), ("bodySmall", 12), ("labelLarge", 14), ("labelMedium", 12),
         ("labelSmall", 11)]


def rows(scene):
    if scene == "weights":
        return [(f"{size} w{weight}", size) for size in (17, 34) for weight in range(100, 1000, 100)]
    if scene == "opsz":
        return [(f"opsz {o} w{weight}", 24) for weight in (400, 700) for o in (10, 14, 17, 20, 24, 28, 32, 40, 60)]
    if scene == "theme":
        return [(f"{name} {size}", size) for name, size in THEME]
    return [(f"{size} w{weight}", size) for weight in (400, 700) for size in SIZES]


def measure(path, scene, scale):
    image = np.asarray(Image.open(path).convert("RGB"), dtype=np.float64)
    dark = 1.0 - (image @ [0.2126, 0.7152, 0.0722]) / 255.0
    out = []
    top = 60.0
    for label, size in rows(scene):
        band = dark[round(top * scale):round((top + size * 1.5) * scale), round(8 * scale):]
        cols = np.nonzero(band.max(axis=0) >= 0.25)[0]
        lines = np.nonzero(band.max(axis=1) >= 0.25)[0]
        width = (cols[-1] - cols[0] + 1) / scale if cols.size else 0.0
        height = (lines[-1] - lines[0] + 1) / scale if lines.size else 0.0
        out.append({"row": label, "size": size, "width": width, "height": height,
                    "ink": float(band.sum()) / scale ** 2, "left": (cols[0] / scale + 8) if cols.size else 0.0})
        top += size * 1.5
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path, help="compare_simulator.py's output folder")
    parser.add_argument("--scene", default="", help="the GALLERY_SCENE value, without any :alt")
    parser.add_argument("--scale", type=float, default=3.0)
    args = parser.parse_args()
    apple = measure(args.out / "apple.png", args.scene, args.scale)
    ycode = measure(args.out / "ycode.png", args.scene, args.scale)
    print(f"{'row':<22}{'width A':>9}{'Y':>8}{'Y/A':>7}{'height A':>10}{'Y':>7}{'ink A':>9}{'Y':>8}{'Y/A':>7}")
    for a, y in zip(apple, ycode):
        print(f"{a['row']:<22}{a['width']:9.2f}{y['width']:8.2f}{y['width'] / max(a['width'], 1e-9):7.3f}"
              f"{a['height']:10.2f}{y['height']:7.2f}{a['ink']:9.1f}{y['ink']:8.1f}{y['ink'] / max(a['ink'], 1e-9):7.3f}")
    (args.out / "text_metrics.json").write_text(json.dumps({"apple": apple, "ycode": ycode}, indent=1))


if __name__ == "__main__":
    main()
