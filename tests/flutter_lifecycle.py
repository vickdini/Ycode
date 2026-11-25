"""Verify the app lifecycle: Home, the home screen, opening the app, and locking.

The test runs the lifecycle fixture with
`YCODE_LIFECYCLE_AFTER_FIRST_FRAME`: right after the first frame it presses
Home, opens the app from the home screen 2 seconds later, locks the device at
4 seconds, and unlocks it at 6. The fixture's native probe keeps a log of the
application delegate callbacks and notifications, each with the
applicationState the app saw, the AppLifecycleState changes Flutter reported,
and its CADisplayLink and NSTimer counts on entering the background and on
returning. Ycode keeps the log in the app container's NSUserDefaults
property list, which the test reads.

It checks the iOS callback order, that Flutter saw inactive, hidden, and paused
on each trip and hidden, inactive, and resumed on each return, that display
link ticks stopped while timers kept firing in the background, that the app
drew again afterwards (a green panel in the final frame), and that the home
screen PNG shows the bundle's icon.
"""

import argparse
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import zlib

from flutter_counter import DEVICE_PROFILES, read_frame
from flutter_swift_lifetimes import FAIL, LOADING, PASS, count_color

# Frames keep coming at 10 a second while the app is in front, so 60 frames
# end well after the last return.
DEFAULT_FRAMES = 60
SCRIPT = "home;2s:open;4s:lock;6s:unlock"
DOMAIN = "com.example.ycodeLifecycleFixture"

LAUNCH = [
    "d:didFinishLaunching s=1",
    "d:applicationDidBecomeActive s=0",
    "n:DidBecomeActive s=0",
]
TRIP = [
    "d:applicationWillResignActive s=0",
    "n:WillResignActive s=0",
    "d:applicationDidEnterBackground s=2",
    "n:DidEnterBackground s=2",
    "d:applicationWillEnterForeground s=2",
    "n:WillEnterForeground s=2",
    "d:applicationDidBecomeActive s=0",
    "n:DidBecomeActive s=0",
]
FLUTTER_TRIP = ["inactive", "hidden", "paused", "hidden", "inactive", "resumed"]
LIFECYCLE_LINES = [
    "Lifecycle: the app is in the background; the home screen is showing.",
    "Lifecycle: the app is in front and active.",
    "Lifecycle: the device is locked.",
    "Lifecycle: the app is in front and active.",
]
# The Flutter logo's light blue and the icon's white background.
LOGO_BLUE = (0x54, 0xC5, 0xF8)
WHITE = (0xFF, 0xFF, 0xFF)


def read_png(path):
    """Decodes an 8-bit RGB or RGBA, non-interlaced PNG into RGB bytes."""
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path}: not a PNG")
    offset, chunks, header = 8, [], None
    while offset < len(data):
        length = int.from_bytes(data[offset : offset + 4], "big")
        kind = data[offset + 4 : offset + 8]
        body = data[offset + 8 : offset + 8 + length]
        if kind == b"IHDR":
            header = body
        elif kind == b"IDAT":
            chunks.append(body)
        offset += 12 + length
    width, height = int.from_bytes(header[:4], "big"), int.from_bytes(header[4:8], "big")
    depth, color, interlace = header[8], header[9], header[12]
    if depth != 8 or color not in (2, 6) or interlace:
        raise ValueError(f"{path}: unsupported PNG format")
    channels = 4 if color == 6 else 3
    raw = zlib.decompress(b"".join(chunks))
    stride = width * channels
    rows, previous = [], bytearray(stride)
    for y in range(height):
        kind = raw[y * (stride + 1)]
        line = bytearray(raw[y * (stride + 1) + 1 : (y + 1) * (stride + 1)])
        for x in range(stride):
            left = line[x - channels] if x >= channels else 0
            up = previous[x]
            corner = previous[x - channels] if x >= channels else 0
            if kind == 1:
                line[x] = (line[x] + left) & 0xFF
            elif kind == 2:
                line[x] = (line[x] + up) & 0xFF
            elif kind == 3:
                line[x] = (line[x] + (left + up) // 2) & 0xFF
            elif kind == 4:
                estimate = left + up - corner
                pa, pb, pc = abs(estimate - left), abs(estimate - up), abs(estimate - corner)
                predictor = left if pa <= pb and pa <= pc else up if pb <= pc else corner
                line[x] = (line[x] + predictor) & 0xFF
        rows.append(bytes(line))
        previous = line
    pixels = b"".join(rows)
    if channels == 4:
        pixels = bytes(pixels[i] for i in range(len(pixels)) if i % 4 != 3)
    return width, height, pixels


def check_log(log):
    native = [entry for entry in log if entry.startswith(("d:", "n:"))]
    expected = LAUNCH + TRIP + TRIP
    if native != expected:
        raise ValueError(
            "unexpected lifecycle callbacks:\n  "
            + "\n  ".join(native)
            + "\nexpected:\n  "
            + "\n  ".join(expected)
        )
    flutter = [entry[2:] for entry in log if entry.startswith("f:")]
    if flutter[:1] == ["resumed"]:
        flutter = flutter[1:]
    if flutter != FLUTTER_TRIP * 2:
        raise ValueError(f"unexpected Flutter lifecycle states: {flutter}")
    counts = [entry for entry in log if entry.startswith(("bg ", "fg "))]
    if len(counts) != 4:
        raise ValueError(f"expected two trips' display link and timer counts: {counts}")
    fields = [dict(part.split("=") for part in entry.split()[1:]) for entry in counts]
    # Display links tick again between returning and the second trip.
    if int(fields[2]["dl"]) <= int(fields[1]["dl"]):
        raise ValueError(f"display links didn't resume after returning: {counts}")
    for away, back in zip(fields[::2], fields[1::2]):
        if away["dl"] != back["dl"]:
            raise ValueError(f"display links ticked in the background: {away} then {back}")
        if int(back["t"]) - int(away["t"]) < 5:
            raise ValueError(f"timers stopped in the background: {away} then {back}")
    return counts


def verify_panel(path, profile):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    panel = 240 * 120 * scale * scale
    counts = {
        name: count_color(pixels, color)
        for name, color in (("pass", PASS), ("fail", FAIL), ("loading", LOADING))
    }
    if counts["fail"] > panel // 2:
        raise ValueError(f"{path}: Flutter saw an unexpected lifecycle state (red panel)")
    if counts["pass"] < panel * 3 // 4:
        raise ValueError(
            f"{path}: expected the green panel, found {counts['pass']} green pixels of {panel}"
        )


def verify_home(path, profile):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    png_width, png_height, pixels = read_png(path)
    if (png_width, png_height) != (width, height):
        raise ValueError(f"{path}: expected {width}x{height}, found {png_width}x{png_height}")
    # The 60-point icon is 60 * scale pixels square: its white background
    # and the logo's light blue each cover a good part of it.
    icon = (60 * scale) ** 2
    blue = count_color(pixels, LOGO_BLUE, tolerance=12)
    white = count_color(pixels, WHITE, tolerance=6)
    if blue < icon // 20 or white < icon // 4:
        raise ValueError(
            f"{path}: the app icon is missing ({blue} logo pixels, {white} white pixels)"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--target-frames", type=int, default=DEFAULT_FRAMES)
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    final = args.frames.resolve() / f"lifecycle-{args.device_profile}.ppm"
    home = args.frames.resolve() / f"lifecycle-home-{args.device_profile}.png"
    for path in (final, home):
        path.unlink(missing_ok=True)
    container = Path(tempfile.mkdtemp(prefix="ycode-lifecycle-"))
    try:
        env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_")}
        env.update(
            YCODE_DEVICE_PROFILE=args.device_profile,
            YCODE_TARGET_FRAMES=str(args.target_frames),
            YCODE_SCREENSHOT_PPM=str(final),
            YCODE_APP_CONTAINER=str(container),
            YCODE_LIFECYCLE_AFTER_FIRST_FRAME=SCRIPT,
            # The home screen alone, with the status bar, at the screen's size.
            YCODE_PREVIEW_BEZEL="off",
        )
        result = subprocess.run(
            [args.ycode.resolve(), "simulate", args.bundle.resolve(), "--home-screenshot", home],
            env=env,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=900,
        )
        sys.stderr.write(result.stderr)
        if result.returncode != 0:
            raise SystemExit(f"ycode exited with status {result.returncode}")
        lines = [line for line in result.stderr.splitlines() if line.startswith("Lifecycle: ")]
        if lines != LIFECYCLE_LINES:
            raise ValueError(f"unexpected lifecycle lines: {lines}")
        preferences = container / "Library" / "Preferences" / f"{DOMAIN}.plist"
        log = plistlib.loads(preferences.read_bytes()).get("ycodeLifecycleLog", [])
        counts = check_log(log)
    finally:
        shutil.rmtree(container, ignore_errors=True)
    verify_panel(final, args.device_profile)
    verify_home(home, args.device_profile)
    print(
        "Home, open, lock, and unlock delivered the iOS callbacks in order; Flutter saw "
        f"each AppLifecycleState; display links stopped in the background ({', '.join(counts)}); "
        "the app drew again, and the home screen showed its icon."
    )


if __name__ == "__main__":
    main()
