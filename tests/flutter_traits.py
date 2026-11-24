"""Check appearance, text size, accessibility, locale, and time zone settings in a real Flutter app.

The fixture (tests/fixtures/flutter_traits.dart and .m) encodes what Flutter and
UIKit report as rows of grey cells. This test launches it with the default
settings and with configured ones, and changes the settings of a running app
with YCODE_SETTINGS_AFTER_FIRST_FRAME, checking every row each time.
"""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_counter import read_frame

CELL = 8
COLUMNS = 32

PROFILES = {
    # Logical size, scale, and the top safe area inset in points.
    "iphone": ((390, 844), 3, 47),
    "iphone-se": ((375, 667), 2, 20),
}

# The UTC instant the simulated clock starts at is 2025-10-09 08:53:20, so
# "now" falls in northern daylight saving time and January does not.
DEFAULT = dict(
    env={},
    rows=[
        "light", "t1000", "a00000", "en-US", "en_US", "UTC,0", "UTC,0",
        "s1,0,0", "L,L", "x000", "en_US,en,US", "UTC,0", "en-US", "n0,0,0,0",
    ],
)
CONFIGURED = dict(
    env=dict(
        YCODE_APPEARANCE="dark",
        YCODE_CONTENT_SIZE="xxl",
        YCODE_BOLD_TEXT="1",
        YCODE_REDUCE_MOTION="1",
        YCODE_INCREASE_CONTRAST="1",
        YCODE_LANGUAGES="fr-FR,en-US",
        YCODE_TIME_ZONE="Europe/Paris",
    ),
    # Body text is 21 points at XXL against 17 at the default size.
    rows=[
        "dark", "t1235", "a11110", "fr-FR,en-US", "fr_FR", "CEST,120", "CET,60",
        "s2,1,1", "XXL,XXL", "x111", "fr_FR,fr,FR", "Europe/Paris,120", "fr-FR,en-US",
        "n0,0,0,0",
    ],
)
# Applied to the configured app after its first frame. Each change notification
# reaches the native observer once: content size, locale, time zone, and the
# bold text and reduce motion accessibility notifications.
LIVE_CHANGE = "appearance=light;content-size=ax1;bold-text=0;reduce-motion=0;locale=ja_JP;time-zone=America/New_York"
LIVE_ROWS = [
    "light", "t1647", "a00110", "ja-JP", "ja_JP", "EDT,-240", "EST,-300",
    "s1,1,0", "AccessibilityM,AccessibilityM", "x001", "ja_JP,ja,JP",
    "America/New_York,-240", "ja-JP", "n1,1,1,2",
]


def decode_rows(path, profile, count):
    (width, height), scale, top = PROFILES[profile]
    width, height = width * scale, height * scale
    pixels = read_frame(path, width, height)
    rows = []
    for row in range(count):
        decoded = []
        for column in range(COLUMNS):
            x = (CELL + column * CELL + CELL // 2) * scale
            y = (top + CELL + row * CELL + CELL // 2) * scale
            offset = 3 * (y * width + x)
            red, green, blue = pixels[offset : offset + 3]
            if not red == green == blue:
                raise ValueError(f"{path}: row {row} cell {column} is not grey: {(red, green, blue)}")
            if red:
                decoded.append(chr(red))
        rows.append("".join(decoded))
    return rows


def check(path, profile, expected, what):
    rows = decode_rows(path, profile, len(expected))
    for index, (actual, wanted) in enumerate(zip(rows, expected)):
        if actual != wanted:
            raise ValueError(f"{what}: row {index} reads {actual!r}, expected {wanted!r} ({path})")
    print(f"{what}: {' | '.join(rows)}")


def run(args, extra, frames, first=None, final=None):
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    env.update(YCODE_DEVICE_PROFILE=args.device_profile, YCODE_TARGET_FRAMES=str(frames))
    env.update(extra)
    if first:
        env["YCODE_SCREENSHOT_FRAME1_PPM"] = str(first)
    env["YCODE_SCREENSHOT_PPM"] = str(final)
    for path in (first, final):
        if path:
            path.unlink(missing_ok=True)
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=600,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=PROFILES, default="iphone")
    parser.add_argument(
        "--live-frames",
        type=int,
        default=3,
        help="frames to render in the live change run before checking the last one",
    )
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    out = args.frames.resolve()
    profile = args.device_profile

    # The native rows arrive before the first frame.
    default = out / f"traits-{profile}-default.ppm"
    run(args, DEFAULT["env"], 1, final=default)
    check(default, profile, DEFAULT["rows"], f"{profile} default")

    configured = out / f"traits-{profile}-configured.ppm"
    changed = out / f"traits-{profile}-changed.ppm"
    run(
        args,
        dict(CONFIGURED["env"], YCODE_SETTINGS_AFTER_FIRST_FRAME=LIVE_CHANGE),
        args.live_frames,
        first=configured,
        final=changed,
    )
    check(configured, profile, CONFIGURED["rows"], f"{profile} configured")
    check(changed, profile, LIVE_ROWS, f"{profile} after a live change")


if __name__ == "__main__":
    main()
