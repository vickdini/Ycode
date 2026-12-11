"""Verify web view progress, URL changes, and JavaScript dialogs.

The webview-more fixture (flutter_webview_more.dart, webview_flutter 4.13.1
with webview_flutter_wkwebview 3.23.0) loads an inline page with
https://ycode.test/page as its base URL into a 240-point-tall WebViewWidget
below the AppBar: a green page with a yellow "Ask" button. The test taps
"Ask": the page shows an alert, a confirm, and a prompt, which reach Dart
through the app's WKUIDelegate. Dart answers OK to the confirm and "Ann!"
to the prompt (its default text "Ann" with "!"), and the page posts what
confirm() and prompt() returned to the "Ycode" JavaScript channel, turns
blue, writes the answer, and moves to #done.

The app prints its state as `webview more probe:` lines. The last one must
show onProgress at 100 and onUrlChange at the #done URL, which reach Dart
through key-value observation of the WKWebView with real change
dictionaries, and the dialogs' messages and answers. The final screenshot
must show the blue page with the yellow button.
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES, read_frame, top_inset

BLUE = (30, 80, 230)
YELLOW = (255, 212, 0)
# The web view's top, in points below the safe area: the 56-point AppBar.
WEB_TOP = 56
ASK = (120, WEB_TOP + 60)
EXPECTED = (
    "progress: 100 | url: https://ycode.test/page#done | alert: hello | confirm: Continue?"
    " | answers: confirm=true prompt=Ann!"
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
        ("the Ask button", (60, WEB_TOP + 40), YELLOW),
        ("the frame below the web view", (300, WEB_TOP + 250), (255, 255, 255)),
    ]
    for label, (x, y), expected in expectations:
        actual = pixel(x, y)
        if not close(actual, expected):
            raise ValueError(f"{path}: {label} at ({x}, {y}) is {actual}, expected {expected}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    final = args.frames.resolve() / "webview-more.ppm"
    final.unlink(missing_ok=True)
    inset = top_inset(args.device_profile) // DEVICE_PROFILES[args.device_profile][2]
    env = dict(
        os.environ,
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TAP=f"{ASK[0]},{ASK[1] + inset}",
        YCODE_TARGET_FRAMES="100000",
        YCODE_END_WHEN_IDLE="1",
        YCODE_APP_LOG="1",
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
        line.split("webview more probe: ", 1)[1].strip()
        for line in (run.stdout + run.stderr).splitlines()
        if "webview more probe: " in line
    ]
    if not probes or probes[-1] != EXPECTED:
        raise ValueError(
            "the app's last state isn't the expected one:\n  "
            + (probes[-1] if probes else "(no probe lines)")
            + f"\nexpected:\n  {EXPECTED}"
        )
    check_frame(final, args.device_profile)
    print("Progress and URL changes reached Dart, and the page's dialogs got Dart's answers.")


if __name__ == "__main__":
    main()
