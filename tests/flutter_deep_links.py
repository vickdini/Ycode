"""Verify that Ycode delivers custom-scheme URLs and universal links to the app.

The test launches the deep links fixture twice. The first run launches it with
`ycode-deep-links://launch/1` and, after the first frame, opens
`ycode-deep-links://mid/2` and the universal link
`https://links.ycode.example/universal/3` through the `--launch-url` and
`--open-url` flags. The second run launches it with the universal link
`https://links.ycode.example/universal/launch` through `YCODE_LAUNCH_URL`.

Each time the app also opens its own scheme, fails to open its own universal
link with `UIApplicationOpenURLOptionUniversalLinksOnly`, and presents a stack of
view controllers. It shows a green panel once the native probe and Flutter's
router have seen every expected event, red for an unexpected one, and grey while
waiting. The test checks the panel and the delivery lines Ycode prints.
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES, read_frame
from flutter_swift_lifetimes import FAIL, LOADING, PASS, count_color

# Heartbeat frames keep coming, and every event has arrived by about frame 10.
DEFAULT_FRAMES = 14
SCHEME = "ycode-deep-links"
DOMAIN = "https://links.ycode.example"
SELF_LINES = [
    f"Guest opened URL: {SCHEME}://self",
    f"Guest could not open URL: {DOMAIN}/universal/self",
    "Guest UIKit warning: Attempt to present a view controller on a view controller "
    "that is already presenting another; UIKit ignores it.",
    f"Delivered URL to the app: {SCHEME}://self",
]
SCENARIOS = {
    "url": {
        "args": [
            "--launch-url",
            f"{SCHEME}://launch/1",
            "--open-url",
            f"{SCHEME}://mid/2",
            "--open-url",
            f"{DOMAIN}/universal/3",
        ],
        "env": {},
        "lines": [
            f"Launched the app with URL: {SCHEME}://launch/1",
            f"Delivered URL to the app: {SCHEME}://launch/1",
            f"Delivered URL to the app: {SCHEME}://mid/2",
            f"Delivered universal link to the app: {DOMAIN}/universal/3",
            *SELF_LINES,
        ],
    },
    "universal-link": {
        "args": [],
        "env": {"YCODE_LAUNCH_URL": f"{DOMAIN}/universal/launch"},
        "lines": [
            f"Launched the app with universal link: {DOMAIN}/universal/launch",
            f"Delivered universal link to the app: {DOMAIN}/universal/launch",
            *SELF_LINES,
        ],
    },
}
PREFIXES = (
    "Launched the app",
    "Delivered ",
    "Guest opened URL",
    "Guest could not open",
    "Guest UIKit warning",
    "The app doesn't claim",
    "The app delegate implements no",
)


def verify_panel(path, profile):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    panel = 240 * 120 * scale * scale
    counts = {
        name: count_color(pixels, color)
        for name, color in (("pass", PASS), ("fail", FAIL), ("loading", LOADING))
    }
    if counts["fail"] > panel // 2:
        raise ValueError(f"{path}: the app saw an unexpected event (red panel)")
    if counts["loading"] > panel // 2:
        raise ValueError(f"{path}: some expected events never arrived (grey panel)")
    if counts["pass"] < panel * 3 // 4:
        raise ValueError(
            f"{path}: expected the green panel, found {counts['pass']} green pixels of {panel}"
        )


def check_log(log, expected):
    reported = [line for line in log if line.startswith(PREFIXES)]
    # The launch comes first; the order of later events depends on when Dart asks.
    if not reported or reported[0] != expected[0] or sorted(reported) != sorted(expected):
        raise ValueError(
            "ycode reported unexpected link events:\n  "
            + "\n  ".join(reported)
            + "\nexpected, in any order after the first:\n  "
            + "\n  ".join(expected)
        )
    delivered = [line for line in reported if line.startswith("Delivered")]
    if delivered[0] != expected[1]:
        raise ValueError(f"the launch link was not delivered first: {delivered[0]}")


def run(args, name, scenario):
    final = args.frames.resolve() / f"deep-links-{name}.ppm"
    png = args.frames.resolve() / f"deep-links-{name}.png"
    for frame in (final, png):
        frame.unlink(missing_ok=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    env.update(
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TARGET_FRAMES=str(args.target_frames),
        YCODE_SCREENSHOT_PPM=str(final),
        **scenario["env"],
    )
    result = subprocess.run(
        [
            args.ycode.resolve(),
            "simulate",
            args.bundle.resolve(),
            "--screenshot",
            png,
            *scenario["args"],
        ],
        env=env,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )
    sys.stderr.write(result.stderr)
    if result.returncode != 0:
        raise SystemExit(f"ycode exited with status {result.returncode} ({name})")
    check_log(result.stderr.splitlines(), scenario["lines"])
    verify_panel(final, args.device_profile)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument(
        "--target-frames",
        type=int,
        default=DEFAULT_FRAMES,
        help="frame to capture; raise it if the events arrive later",
    )
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    for name, scenario in SCENARIOS.items():
        run(args, name, scenario)
    print(
        "The app received its launch URL, a URL and a universal link while running, "
        "a universal link at launch, its own URL, and presented a stack of view controllers."
    )


if __name__ == "__main__":
    main()
