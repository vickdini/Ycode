"""Check the on-screen keyboard in a real Flutter app.

The fixture (tests/fixtures/flutter_soft_keyboard.dart and .m) draws, as rows
of grey cells, MediaQuery.viewInsets.bottom, the first field's text, how often
its return key submitted it and whether it has the focus, the UIKit keyboard
notifications it received (C, S, H for WillChangeFrame, WillShow, WillHide;
c, s, h for the Did ones) with the userInfo of the last Will and Did ones, and
the number field's text, and the notifications its block observers received
(addObserverForName:object:queue:usingBlock:; the DidShow block removes the
WillChangeFrame one). A green bar sits at the bottom of its Scaffold body.

With YCODE_SOFTWARE_KEYBOARD=on, this test:

  - taps the first field, then taps keys with YCODE_SOFT_KEYS (shift, h, i,
    x, delete, 123, 1): the keyboard shows, the inset is the measured
    keyboard height, the Scaffold's green bar sits on top of the keyboard,
    the keyboard's pixels are there, and the field reads "Hi1";
  - does the same and taps return (done): the field is submitted, loses the
    focus, the keyboard hides with the Hide notifications, and the inset is 0;
  - taps keys at the coordinates `ycode keyboard-layout` prints, through
    YCODE_TAP, into the number field, whose number pad has no QuickType bar;
  - taps the first field, then the number field: the keyboard changes height
    with two sets of Show notifications with a duration of 0, as Apple's
    Simulator sends them, and the block observers hear them too;
  - in dark mode, checks the keyboard's dark background;
  - without YCODE_SOFTWARE_KEYBOARD (a hardware keyboard connected), checks
    that focusing the field shows no keyboard and leaves the inset at 0.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess

from flutter_traits import PROFILES, decode_rows
from flutter_keyboard import check
from flutter_counter import read_frame

# Measured in Apple's Simulator (iOS 18.5): letters with the QuickType bar,
# and the number pad, in portrait.
HEIGHTS = {"iphone": (336, 291), "iphone-se": (260, 216)}
GREEN = (0, 192, 0)
LIGHT_BACKGROUND = (208, 211, 218)
DARK_BACKGROUND = (36, 36, 38)


def field_center(profile, index):
    (width, _), _, top = PROFILES[profile]
    # Eight rows of 8-point cells with 8 points around them, then 48-point fields.
    return width / 2, top + 8 + 8 * 8 + 8 + 48 * index + 24


def run(args, extra, final):
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    env.update(YCODE_DEVICE_PROFILE=args.device_profile, YCODE_SCREENSHOT_PPM=str(final))
    env.update(extra)
    final.unlink(missing_ok=True)
    subprocess.run([args.ycode.resolve(), "simulate", args.bundle.resolve()], env=env, check=True, timeout=900)


def pixel(path, profile, x, y):
    (width, height), scale, _ = PROFILES[profile]
    pixels = read_frame(path, width * scale, height * scale)
    offset = 3 * (int(y * scale) * width * scale + int(x * scale))
    return tuple(pixels[offset : offset + 3])


def clip(value):
    """The fixture keeps the last 31 characters of a row."""
    return value[-31:]


def expect_pixel(path, profile, x, y, wanted, what):
    actual = pixel(path, profile, x, y)
    if max(abs(a - b) for a, b in zip(actual, wanted)) > 3:
        raise ValueError(f"{what}: pixel ({x}, {y}) is {actual}, expected {wanted} ({path})")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    out = args.frames.resolve()
    profile = args.device_profile
    (width, height), _, _ = PROFILES[profile]
    letters, pad = HEIGHTS[profile]
    x, y = field_center(profile, 0)
    tap_field = {"YCODE_SOFTWARE_KEYBOARD": "on", "YCODE_TAP": f"{x},{y}"}
    keys = "shift;h;i;x;delete;123;1"

    typed = out / f"soft-keyboard-{profile}-typed.ppm"
    run(args, dict(tap_field, YCODE_SOFT_KEYS=keys), typed)
    will = f"S,{height},{width},0,0,{height - letters},{width},{letters},250,7,1"
    check(typed, profile, [f"i{letters}", "tHi1", "a0,1", "nCScs", clip(will), clip("s" + will[1:]), "k", "bCScs"],
          f"{profile} typed")
    # The Scaffold's green bar ends where the keyboard starts, and the
    # keyboard's background shows between its keys and along its bottom.
    expect_pixel(typed, profile, 4, height - letters - 6, GREEN, "bar above the keyboard")
    expect_pixel(typed, profile, width / 2, height - letters + 4, LIGHT_BACKGROUND, "keyboard background")
    expect_pixel(typed, profile, width / 2, height - 2, LIGHT_BACKGROUND, "keyboard bottom")

    submitted = out / f"soft-keyboard-{profile}-submitted.ppm"
    run(args, dict(tap_field, YCODE_SOFT_KEYS=keys + ";return"), submitted)
    hide = f"H,{height - letters},{width},{letters},0,{height},{width},{letters},250,7,1"
    # The WillChangeFrame block observer was removed after DidShow.
    check(submitted, profile, ["i0", "tHi1", "a1,0", "nCScsCHch", clip(hide), clip("h" + hide[1:]), "k", "bCScsHch"],
          f"{profile} submitted")
    expect_pixel(submitted, profile, 4, height - 6, GREEN, "bar at the bottom")

    # Tap the number pad's keys by their coordinates.
    layout = json.loads(subprocess.run(
        [args.ycode.resolve(), "keyboard-layout", "--device-profile", profile, "--keyboard-type", "4"],
        check=True, capture_output=True, text=True,
    ).stdout)
    centers = {key["label"]: key["center"] for key in layout["planes"]["letters"]}
    taps = [field_center(profile, 2)] + [centers[digit] for digit in "42"]
    number = out / f"soft-keyboard-{profile}-number.ppm"
    run(args, {
        "YCODE_SOFTWARE_KEYBOARD": "on",
        "YCODE_TAP": ";".join(f"{x},{y}" for x, y in taps),
        # The taps wait for the keyboard's notifications to finish.
        "YCODE_TARGET_FRAMES": "6",
    }, number)
    check(number, profile, [f"i{pad}", "t", "a0,0", "nCScs", None, None, "k42", "bCScs"], f"{profile} number pad")

    # Moving the focus to the number field: the change, then a second set
    # with the new frame, both with a duration of 0.
    switched = out / f"soft-keyboard-{profile}-switched.ppm"
    run(args, {
        "YCODE_SOFTWARE_KEYBOARD": "on",
        "YCODE_TAP": ";".join(f"{x},{y}" for x, y in [field_center(profile, 0), field_center(profile, 2)]),
        "YCODE_TARGET_FRAMES": "6",
    }, switched)
    top, rest = height - pad, f"{width},{pad},0,7,1"
    check(switched, profile, [
        f"i{pad}", "t", "a0,0", "nCScsCScsCScs", clip(f"S,{top},{width},{pad},0,{top},{rest}"),
        clip(f"s,{top},{width},{pad},0,{top},{rest}"), "k", "bCScsScsScs",
    ], f"{profile} switched")

    dark = out / f"soft-keyboard-{profile}-dark.ppm"
    run(args, dict(tap_field, YCODE_SOFT_KEYS="o;k", YCODE_APPEARANCE="dark"), dark)
    check(dark, profile, [f"i{letters}", "tok"], f"{profile} dark")
    expect_pixel(dark, profile, width / 2, height - 2, DARK_BACKGROUND, "dark keyboard")

    hardware = out / f"soft-keyboard-{profile}-hardware.ppm"
    run(args, {"YCODE_TAP": f"{x},{y}", "YCODE_TEXT": "ok"}, hardware)
    check(hardware, profile, ["i0", "tok", "a0,1", "n"], f"{profile} hardware keyboard")


if __name__ == "__main__":
    main()
