"""Verify webview_flutter on the host's web engine, inside the simulated screen.

The webview fixture (flutter_webview.dart, webview_flutter 4.13.1 with
webview_flutter_wkwebview 3.23.0) loads an inline page into a 240-point-tall
WebViewWidget below the AppBar: a green page with a yellow "Send" button.
Ycode backs the app's WKWebView with the host's engine (WebKit on macOS) and
composes its pixels into the frame. The test:

1. taps "Send": the page posts "clicked" to the "Ycode" JavaScript channel
   and then navigates to https://blocked.invalid/, which the app's
   navigation delegate prevents;
2. taps the Flutter "Run JS" button: Dart runs JavaScript that turns the
   page blue and writes "from dart", then reads the text back.

The app prints its state as `webview probe:` lines. The last one must show
the navigation callbacks, the page title Dart read with
runJavaScriptReturningResult, the message from the page, the blocked
navigation, and the text read back. The final screenshot must show the
blue page with the yellow button where the web view is, and the first one
the white frame before the page loaded. Ycode runs until the app is idle
(`YCODE_END_WHEN_IDLE`); scripted taps wait for the page to load and draw.
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES, read_frame, top_inset

GREEN = (26, 166, 75)
BLUE = (30, 80, 230)
YELLOW = (255, 212, 0)
# The web view's top, in points below the safe area: the 56-point AppBar.
WEB_TOP = 56
SEND = (120, WEB_TOP + 60)
RUN_JS = (70, WEB_TOP + 240 + 35)
EXPECTED = (
    "events: started finished | title: Ycode page | js: clicked | blocked: 1 | dart: from dart"
)


def close(actual, expected, tolerance=16):
    return all(abs(a - e) <= tolerance for a, e in zip(actual, expected))


def check_frame(path, profile):
    width, height, scale, _ = DEVICE_PROFILES[profile]
    pixels = read_frame(path, width, height)
    top = top_inset(profile)

    def pixel(x_points, y_points):
        offset = 3 * ((round(y_points * scale) + top) * width + round(x_points * scale))
        return tuple(pixels[offset : offset + 3])

    expectations = [
        ("the page's background", (300, WEB_TOP + 200), BLUE),
        ("the page's background left of the button", (10, WEB_TOP + 60), BLUE),
        ("the Send button", (60, WEB_TOP + 40), YELLOW),
        ("the Send button's right side", (210, WEB_TOP + 90), YELLOW),
        ("the frame below the web view", (300, WEB_TOP + 250), (255, 255, 255)),
    ]
    for label, (x, y), expected in expectations:
        actual = pixel(x, y)
        if not close(actual, expected):
            raise ValueError(f"{path}: {label} at ({x}, {y}) is {actual}, expected {expected}")
    # "from dart", white text on the page under the button.
    white = sum(
        1
        for y in range(WEB_TOP + 120, WEB_TOP + 150)
        for x in range(20, 140)
        if min(pixel(x, y)) > 200
    )
    if white < 40:
        raise ValueError(f"{path}: the page shows no text where 'from dart' goes")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    first = args.frames.resolve() / "webview-1.ppm"
    final = args.frames.resolve() / "webview.ppm"
    for frame in (first, final):
        frame.unlink(missing_ok=True)
    inset = top_inset(args.device_profile) // DEVICE_PROFILES[args.device_profile][2]
    taps = ";".join(f"{x},{y + inset}" for x, y in (SEND, RUN_JS))
    env = dict(
        os.environ,
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TAP=taps,
        YCODE_TARGET_FRAMES="100000",
        YCODE_END_WHEN_IDLE="1",
        YCODE_APP_LOG="1",
        YCODE_SCREENSHOT_FRAME1_PPM=str(first),
        YCODE_SCREENSHOT_PPM=str(final),
    )
    for name in ("YCODE_MAX_STEPS", "YCODE_DRAG", "YCODE_TEXT", "YCODE_NETWORK"):
        env.pop(name, None)
    run = subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
    )
    sys.stderr.write(run.stderr)
    if run.returncode != 0:
        raise SystemExit(f"ycode exited with status {run.returncode}")
    probes = [
        line.split("webview probe: ", 1)[1].strip()
        for line in (run.stdout + run.stderr).splitlines()
        if "webview probe: " in line
    ]
    if not probes or probes[-1] != EXPECTED:
        raise ValueError(
            "the app's last state isn't the expected one:\n  "
            + (probes[-1] if probes else "(no probe lines)")
            + f"\nexpected:\n  {EXPECTED}"
        )
    check_frame(final, args.device_profile)
    width, height, scale, _ = DEVICE_PROFILES[args.device_profile]
    pixels = read_frame(first, width, height)
    if len(set(pixels[i : i + 3] for i in range(0, len(pixels), 3 * 997))) < 2:
        raise ValueError(f"{first}: the first frame is blank")
    print("The web page composed into the app, and taps, JavaScript, and navigation went both ways.")


if __name__ == "__main__":
    main()
