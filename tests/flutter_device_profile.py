"""Check a device profile's screen, safe area, status bar, and traits in a real Flutter app.

The fixture (tests/fixtures/flutter_device_profile.dart and .m) paints the safe
area green on a dark background and encodes its MediaQuery values and native
traits as rows of grey cells. This test checks the frame size, the green box's
edges, and every encoded row, in portrait and optionally after rotating to
landscape.
"""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import read_frame

BACKGROUND = (0x10, 0x18, 0x20)
SAFE_AREA = (0x2E, 0x9B, 0x57)
CELL = 8
COLUMNS = 32

PHONE_CLASSES = (("compact", "regular"), ("compact", "compact"))
PAD_CLASSES = (("regular", "regular"), ("regular", "regular"))
NO_INSETS = (0, 0, 0, 0)
ISLAND_INSETS = ((62, 0, 34, 0), (0, 62, 21, 62))
NOTCH_INSETS = ((47, 0, 34, 0), (0, 47, 21, 47))
IPHONE_16_INSETS = ((59, 0, 34, 0), (0, 59, 21, 59))
PAD_INSETS = ((24, 0, 25, 0), (24, 0, 25, 0))

# Insets are UIEdgeInsets order (top, left, bottom, right), in points; the
# second entry of each pair is landscape. Sources are in src/simulator_device.rs.
PROFILES = {
    "iphone": dict(
        size=(390, 844), scale=3, insets=NOTCH_INSETS, status_bar=(47, 0),
        idiom="phone", classes=PHONE_CLASSES, model="iPhone",
        identifier="iPhone14,7", name="iPhone 14",
    ),
    "iphone-se": dict(
        size=(375, 667), scale=2, insets=((20, 0, 0, 0), NO_INSETS), status_bar=(20, 0),
        idiom="phone", classes=PHONE_CLASSES, model="iPhone",
        identifier="iPhone14,6", name="iPhone SE (3rd generation)",
    ),
    "iphone-16": dict(
        size=(393, 852), scale=3, insets=IPHONE_16_INSETS, status_bar=(54, 0),
        idiom="phone", classes=PHONE_CLASSES, model="iPhone",
        identifier="iPhone17,3", name="iPhone 16",
    ),
    "iphone-16-plus": dict(
        size=(430, 932), scale=3, insets=IPHONE_16_INSETS, status_bar=(54, 0),
        idiom="phone", classes=(("compact", "regular"), ("regular", "compact")),
        model="iPhone", identifier="iPhone17,4", name="iPhone 16 Plus",
    ),
    "iphone-16e": dict(
        size=(390, 844), scale=3, insets=NOTCH_INSETS, status_bar=(47, 0),
        idiom="phone", classes=PHONE_CLASSES, model="iPhone",
        identifier="iPhone17,5", name="iPhone 16e",
    ),
    "iphone-16-pro": dict(
        size=(402, 874), scale=3, insets=ISLAND_INSETS, status_bar=(54, 0),
        idiom="phone", classes=PHONE_CLASSES, model="iPhone",
        identifier="iPhone17,1", name="iPhone 16 Pro",
    ),
    "iphone-16-pro-max": dict(
        size=(440, 956), scale=3, insets=ISLAND_INSETS, status_bar=(54, 0),
        idiom="phone", classes=(("compact", "regular"), ("regular", "compact")),
        model="iPhone", identifier="iPhone17,2", name="iPhone 16 Pro Max",
    ),
    "ipad-pro-11": dict(
        size=(834, 1210), scale=2, insets=PAD_INSETS,
        status_bar=(24, 24), idiom="pad", classes=PAD_CLASSES, model="iPad",
        identifier="iPad16,3", name="iPad Pro 11-inch (M4)",
    ),
    "ipad-air-11": dict(
        size=(820, 1180), scale=2, insets=PAD_INSETS,
        status_bar=(24, 24), idiom="pad", classes=PAD_CLASSES, model="iPad",
        identifier="iPad15,3", name="iPad Air 11-inch (M3)",
    ),
    "ipad-air-13": dict(
        size=(1024, 1366), scale=2, insets=PAD_INSETS,
        status_bar=(24, 24), idiom="pad", classes=PAD_CLASSES, model="iPad",
        identifier="iPad15,5", name="iPad Air 13-inch (M3)",
    ),
    "ipad-mini": dict(
        size=(744, 1133), scale=2, insets=PAD_INSETS,
        status_bar=(24, 24), idiom="pad", classes=PAD_CLASSES, model="iPad",
        identifier="iPad16,1", name="iPad mini (A17 Pro)",
    ),
    "ipad-9th-gen": dict(
        size=(810, 1080), scale=2, insets=((20, 0, 0, 0), (20, 0, 0, 0)),
        status_bar=(20, 20), idiom="pad", classes=PAD_CLASSES, model="iPad",
        identifier="iPad12,1", name="iPad (9th generation)",
    ),
}


def expected_rows(profile, landscape):
    spec = PROFILES[profile]
    width, height = spec["size"]
    if landscape:
        width, height = height, width
    insets = ",".join(map(str, spec["insets"][landscape]))
    horizontal, vertical = spec["classes"][landscape]
    return [
        f"{width}x{height}@{spec['scale']}",
        f"p{insets}",
        f"v{insets}",
        spec["idiom"],
        spec["idiom"],
        horizontal,
        vertical,
        spec["model"],
        # UIDevice.name: the iOS Simulator reports the simulated device's name.
        spec["name"],
        "arm64",
        "arm64",
        spec["identifier"],
        spec["name"],
        str(spec["status_bar"][landscape]),
        # UIWindowScene.statusBarManager: frame height, isStatusBarHidden, and
        # statusBarStyle: default (0) before the first frame, then dark
        # content (3), which Flutter's Material app asks for through
        # SystemChrome once it draws.
        f"s{spec['status_bar'][landscape]},{int(not spec['status_bar'][landscape])},{3 if landscape else 0}",
    ]


def verify_frame(path, profile, landscape):
    spec = PROFILES[profile]
    scale = spec["scale"]
    width, height = (value * scale for value in spec["size"])
    if landscape:
        width, height = height, width
    pixels = read_frame(path, width, height)

    def color(x, y):
        offset = 3 * (y * width + x)
        return tuple(pixels[offset : offset + 3])

    def require(x, y, wanted, what):
        actual = color(x, y)
        if any(abs(a - b) > 8 for a, b in zip(actual, wanted)):
            raise ValueError(f"{path}: expected {what} {wanted} at ({x}, {y}), got {actual}")

    top, left, bottom, right = (inset * scale for inset in spec["insets"][landscape])
    inner = (left, top, width - right, height - bottom)
    # Sample each edge low in the safe area, clear of the cells and the text.
    probe_x = (inner[0] + inner[2]) * 3 // 4
    probe_y = inner[3] - (inner[3] - inner[1]) // 8
    # Check a pixel just inside each edge and the pixel just outside it.
    for x, y, outside in (
        (probe_x, inner[1] + 1, (probe_x, inner[1] - 1)),
        (probe_x, inner[3] - 2, (probe_x, inner[3])),
        (inner[0] + 1, probe_y, (inner[0] - 1, probe_y)),
        (inner[2] - 2, probe_y, (inner[2], probe_y)),
    ):
        require(x, y, SAFE_AREA, "the safe area")
        if 0 <= outside[0] < width and 0 <= outside[1] < height:
            require(*outside, BACKGROUND, "the inset background")

    rows = expected_rows(profile, landscape)
    for row, text in enumerate(rows):
        if len(text) > COLUMNS:
            raise ValueError(f"expected row {text!r} is longer than {COLUMNS} cells")
        decoded = []
        for column in range(COLUMNS):
            x = (left // scale + CELL + column * CELL + CELL // 2) * scale
            y = (top // scale + CELL + row * CELL + CELL // 2) * scale
            red, green, blue = color(x, y)
            if not red == green == blue:
                raise ValueError(f"{path}: row {row} cell {column} is not grey: {(red, green, blue)}")
            if red:
                decoded.append(chr(red))
        decoded = "".join(decoded)
        if decoded != text:
            raise ValueError(f"{path}: row {row} reads {decoded!r}, expected {text!r}")
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=PROFILES, default="iphone")
    parser.add_argument(
        "--landscape",
        action="store_true",
        help="also rotate after the first frame and check the landscape layout",
    )
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    profile = args.device_profile
    portrait = args.frames.resolve() / f"device-profile-{profile}-portrait.ppm"
    landscape = args.frames.resolve() / f"device-profile-{profile}-landscape.ppm"
    png = args.frames.resolve() / f"device-profile-{profile}.png"
    for path in (portrait, landscape, png):
        path.unlink(missing_ok=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    env.update(YCODE_DEVICE_PROFILE=profile)
    if args.landscape:
        # Frame 1 is portrait, frame 2 the landscape relayout, and frame 3 adds
        # the native traits the app asks for again after rotating.
        env.update(
            YCODE_ROTATE_AFTER_FIRST_FRAME="landscape",
            YCODE_TARGET_FRAMES="3",
            YCODE_SCREENSHOT_FRAME1_PPM=str(portrait),
            YCODE_SCREENSHOT_PPM=str(landscape),
        )
    else:
        # The native traits arrive before the first frame.
        env.update(YCODE_TARGET_FRAMES="1", YCODE_SCREENSHOT_PPM=str(portrait))
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve(), "--screenshot", png],
        env=env,
        check=True,
        timeout=600,
    )
    rows = verify_frame(portrait, profile, False)
    print(f"{profile} portrait: {' | '.join(rows)}")
    if args.landscape:
        rows = verify_frame(landscape, profile, True)
        print(f"{profile} landscape: {' | '.join(rows)}")


if __name__ == "__main__":
    main()
