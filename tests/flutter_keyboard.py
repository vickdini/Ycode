"""Check hardware keyboard input and the pasteboard in a real Flutter app.

The fixture (tests/fixtures/flutter_keyboard.dart) has a focused TextField and
draws, as rows of grey cells, the field's text and selection, the last key
down event with its modifiers, the number of key events, what
Clipboard.getData and Clipboard.hasStrings return, and how often a Control-K
shortcut fired. This test runs it:

  - with YCODE_PASTEBOARD and a YCODE_KEYS script that types, moves the
    insertion point with the arrow keys, extends the selection with Shift and
    replaces it by typing, selects all, copies, and pastes to double the text,
    deletes backward, moves by word with Option, and presses Control-K;
  - without YCODE_PASTEBOARD and with a script that types, moves left, and
    uses Forward Delete, then leaves the field with Shift-Tab, checking that
    the pasteboard starts empty.
"""

import argparse
import os
from pathlib import Path
import subprocess

from flutter_traits import PROFILES, decode_rows

SEED = "Seeded text"
EDITING = ";".join([
    "type:Hello", "left", "left", "shift+left", "shift+left", "type:J",
    "cmd+a", "cmd+c", "right", "cmd+v", "backspace", "alt+left", "ctrl+k",
])
# Before any key, the app has read the seeded pasteboard.
SEEDED_ROWS = ["t", None, "d-", "n0", f"c{SEED}", "h1", "x0,1"]
# "Hello" -> "Hel|lo" -> "H[el]lo" -> "HJ|lo" -> select all and copy "HJlo"
# -> "HJlo|" -> paste "HJloHJlo|" -> "HJloHJl|" -> Option-Left to the start.
# Control-K reads the pasteboard again. Every key goes down and up, and so
# does each modifier: 52 events.
EDITED_ROWS = ["tHJloHJl", "s0,0", "dK,C,", "n52", "cHJlo", "h1", "x1,1"]
DELETING = "type:abc;left;left;delete;shift+tab"
# Forward Delete removes the "b" after the insertion point, and Shift-Tab
# moves the focus out of the field, back through the focus traversal order.
DELETED_ROWS = ["tac", "s1,1", "dTab,S,", "n16", "c-", "h0", "x0,0"]


def run(args, extra, final, first=None):
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    env.update(YCODE_DEVICE_PROFILE=args.device_profile, YCODE_SCREENSHOT_PPM=str(final))
    env.update(extra)
    if first:
        env["YCODE_SCREENSHOT_FRAME1_PPM"] = str(first)
    for path in (first, final):
        if path:
            path.unlink(missing_ok=True)
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=900,
    )


def check(path, profile, expected, what):
    rows = decode_rows(path, profile, len(expected))
    for index, (actual, wanted) in enumerate(zip(rows, expected)):
        if wanted is not None and actual != wanted:
            raise ValueError(f"{what}: row {index} reads {actual!r}, expected {wanted!r} ({path})")
    print(f"{what}: {' | '.join(rows)}")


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

    seeded = out / f"keyboard-{profile}-seeded.ppm"
    edited = out / f"keyboard-{profile}-edited.ppm"
    run(args, dict(YCODE_PASTEBOARD=SEED, YCODE_KEYS=EDITING), edited, first=seeded)
    check(seeded, profile, SEEDED_ROWS, f"{profile} seeded pasteboard")
    check(edited, profile, EDITED_ROWS, f"{profile} after editing")

    deleted = out / f"keyboard-{profile}-deleted.ppm"
    run(args, dict(YCODE_KEYS=DELETING), deleted)
    check(deleted, profile, DELETED_ROWS, f"{profile} after Forward Delete")


if __name__ == "__main__":
    main()
