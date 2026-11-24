"""Check that a two-finger pinch reaches a Flutter app as two pointers.

The fixture (tests/fixtures/flutter_pinch.dart) draws a 100-point red square at
the screen's center that a ScaleGestureRecognizer scales. One finger only pans,
so the square triples in size only if both touches arrive. YCODE_PINCH moves
the first finger and mirrors the second around the screen's center, as
Option-dragging in the preview does.

Build the fixture like the counter: `flutter create --platforms=ios`, copy the
Dart file to lib/main.dart, and build for the simulator. With Xcode 26 or
later, run `flutter build ios --simulator --debug --config-only` and build with
xcodebuild for arm64 with IPHONEOS_DEPLOYMENT_TARGET=15.0,
ENABLE_DEBUG_DYLIB=NO, and `-Wl,-no_fixup_chains`, as the traits fixture does.
"""

import argparse
import os
from pathlib import Path
import subprocess

PROFILES = {"iphone": (390, 844, 3), "iphone-se": (375, 667, 2)}
RED = (244, 67, 54)
WHITE = (255, 255, 255)


def color_at(path, width, height, x, y):
    magic, dimensions, depth, pixels = path.read_bytes().split(b"\n", 3)
    if (magic, dimensions, depth) != (b"P6", f"{width} {height}".encode(), b"255"):
        raise ValueError(f"{path}: expected a {width}×{height} framebuffer")
    start = 3 * (y * width + x)
    return tuple(pixels[start : start + 3])


def require(path, size, samples):
    width, height, scale = size
    for x, y, wanted in samples:
        color = color_at(path, width * scale, height * scale, x * scale, y * scale)
        if any(abs(value - expected) > 8 for value, expected in zip(color, wanted)):
            raise ValueError(f"{path}: expected {wanted} at ({x}, {y}) points, got {color}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=PROFILES, default="iphone")
    args = parser.parse_args()
    size = PROFILES[args.device_profile]
    cx, cy = size[0] // 2, size[1] // 2
    args.frames.mkdir(parents=True, exist_ok=True)
    before = args.frames.resolve() / f"pinch-before-{args.device_profile}.ppm"
    after = args.frames.resolve() / f"pinch-after-{args.device_profile}.ppm"
    for path in (before, after):
        path.unlink(missing_ok=True)
    # The fingers start 2 × 20√2 points apart and end 2 × 60√2 apart: 3×.
    pinch = ";".join(f"{cx + d},{cy + d}" for d in (20, 30, 40, 50, 60))
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    env.update(
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_PINCH=pinch,
        YCODE_TARGET_FRAMES="2",
        YCODE_SCREENSHOT_FRAME1_PPM=str(before),
        YCODE_SCREENSHOT_PPM=str(after),
    )
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=600,
    )
    require(before, size, [(cx, cy, RED), (cx + 100, cy, WHITE), (cx, cy + 100, WHITE)])
    require(
        after,
        size,
        [(cx, cy, RED), (cx + 140, cy, RED), (cx, cy - 140, RED), (cx + 160, cy, WHITE)],
    )
    print("A two-finger pinch scaled the Flutter fixture's square three times.")


if __name__ == "__main__":
    main()
