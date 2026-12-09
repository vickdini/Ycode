"""Check the accessibility tree that `ycode mcp` reads from a Flutter app.

The fixture (tests/fixtures/flutter_semantics.dart) shows a header, a "Taps: N"
text with the Semantics identifier `tap-count`, "Add one" and "Reset" buttons, a
"Name" text field, an "Accept terms" check box, a "Notifications" switch that
starts on, and a "Logo" image. Its background turns green after a tap.

This test starts it the way `flutter run -d ycode` does under the MCP server
(`ycode flutter device run --headless` with YCODE_CONTROL), connects as the
MCP server would, and over the control channel:

  - reads the tree with `ui_tree` and checks the roles, labels, values,
    identifier, and frames (inside the screen, and the button's centre on the
    button);
  - taps "Add one" with `tap_element` and checks that the tree says "Taps: 1"
    and that the screenshot turned green;
  - taps the check box by label and checks it is on;
  - checks the errors for a missing and an ambiguous element.
"""

import argparse
import base64
import json
import os
import secrets
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path

PROFILES = ["iphone", "iphone-se"]


class Control:
    """The simulator's control connection, as `ycode mcp` holds it."""

    def __init__(self, connection):
        self.reader = connection.makefile("r", encoding="utf-8")
        self.writer = connection.makefile("w", encoding="utf-8")

    def ask(self, request):
        self.writer.write(json.dumps(request) + "\n")
        self.writer.flush()
        line = self.reader.readline()
        if not line:
            raise RuntimeError("the simulator closed the control connection")
        return json.loads(line)


def elements(tree):
    def walk(items):
        for item in items:
            yield item
            yield from walk(item.get("children", []))
    return list(walk(tree["elements"]))


def find(tree, **wanted):
    found = [e for e in elements(tree) if all(e.get(k) == v for k, v in wanted.items())]
    if len(found) != 1:
        raise ValueError(f"expected one element with {wanted}, found {len(found)}:\n{tree.get('text', '')}")
    return found[0]


def inside(frame, screen):
    return (frame["x"] >= -0.5 and frame["y"] >= -0.5 and frame["width"] > 0 and frame["height"] > 0
            and frame["x"] + frame["width"] <= screen["width"] + 0.5
            and frame["y"] + frame["height"] <= screen["height"] + 0.5)


def wait_for(control, predicate, what, seconds=60):
    deadline = time.monotonic() + seconds
    while True:
        tree = control.ask({"cmd": "ui_tree", "text": True})
        if tree.get("ok") and predicate(tree):
            return tree
        if time.monotonic() > deadline:
            raise TimeoutError(f"{what}: {tree.get('error') or tree.get('text')}")
        time.sleep(0.5)


def decode_png(data):
    """Width, height, and RGBA rows of an 8-bit RGBA PNG, as Ycode writes."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    position, idat, header = 8, b"", None
    while position < len(data):
        length = struct.unpack(">I", data[position:position + 4])[0]
        kind = data[position + 4:position + 8]
        body = data[position + 8:position + 8 + length]
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat += body
        position += 12 + length
    width, height, depth, color = header[:4]
    assert depth == 8 and color == 6, header
    raw, stride, rows, previous = zlib.decompress(idat), width * 4, [], bytearray(width * 4)
    for y in range(height):
        kind, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            left = line[i - 4] if i >= 4 else 0
            up = previous[i]
            corner = previous[i - 4] if i >= 4 else 0
            if kind == 1:
                line[i] = (line[i] + left) & 255
            elif kind == 2:
                line[i] = (line[i] + up) & 255
            elif kind == 3:
                line[i] = (line[i] + (left + up) // 2) & 255
            elif kind == 4:
                p = left + up - corner
                pa, pb, pc = abs(p - left), abs(p - up), abs(p - corner)
                line[i] = (line[i] + (left if pa <= pb and pa <= pc else up if pb <= pc else corner)) & 255
        rows.append(line)
        previous = line
    return width, height, rows


def screenshot_pixel(control, x, y):
    shot = control.ask({"cmd": "screenshot"})
    _, _, rows = decode_png(base64.b64decode(shot["png"]))
    return tuple(rows[y][x * 4:x * 4 + 3])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)

    work = Path(tempfile.mkdtemp(prefix="ycode-semantics-"))
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    listener.settimeout(900)
    token = secrets.token_hex(16)
    # `flutter device run` falls back to ./build/ycode/Runner.app when no
    # app of that name is installed.
    app = work / "build" / "ycode" / "Runner.app"
    shutil.copytree(args.bundle.resolve(), app, symlinks=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith(("YCODE_JIT", "YCODE_TRACE"))}
    env.update(
        YCODE_CONTROL="127.0.0.1:%d" % listener.getsockname()[1],
        YCODE_CONTROL_TOKEN=token,
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_HEADLESS="1",
    )
    log = open(args.frames / f"semantics-{args.device_profile}.log", "w")
    simulator = subprocess.Popen(
        [str(args.ycode.resolve()), "flutter", "device", "run", f"ycode-semantics-test-{os.getpid()}", "--headless"],
        cwd=work, env=env, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT,
    )
    try:
        connection, _ = listener.accept()
        control = Control(connection)
        hello = json.loads(control.reader.readline())
        assert hello == {"hello": token}, hello
        deadline = time.monotonic() + 900
        while not control.ask({"cmd": "screenshot"}).get("ok"):
            if time.monotonic() > deadline or simulator.poll() is not None:
                raise TimeoutError("the app didn't draw")
            time.sleep(1)

        tree = wait_for(control, lambda t: "Add one" in t["text"] and "Logo" in t["text"], "the fixture's tree")
        print(tree["text"])
        (args.frames / f"semantics-{args.device_profile}.json").write_text(json.dumps(tree, indent=2))
        screen = tree["screen"]
        add = find(tree, label="Add one")
        assert add["role"] == "button" and "button" in add["traits"], add
        frame, center = add["frame"], add["center"]
        assert inside(frame, screen) and frame["width"] > 100 and 30 <= frame["height"] <= 60, add
        assert frame["x"] < center["x"] < frame["x"] + frame["width"], add
        assert frame["y"] < center["y"] < frame["y"] + frame["height"], add
        reset = find(tree, label="Reset")
        assert reset["role"] == "button" and reset["frame"]["y"] > frame["y"] + frame["height"] - 1, reset
        count = find(tree, identifier="tap-count")
        assert count["label"] == "Taps: 0" and count["role"] == "text", count
        assert count["frame"]["y"] + count["frame"]["height"] <= frame["y"] + 1, (count, add)
        # The AppBar title is `Semantics(header: true)`. Flutter 3.32's engine
        # gives that the header trait; from 3.50 the engine gives it only to
        # nodes with a heading level, so the title is static text there.
        title = find(tree, label="Semantics fixture")
        assert title["role"] in ("header", "text"), title
        name = find(tree, role="text field")
        assert "Name" in name["label"], name
        terms = find(tree, label="Accept terms")
        assert terms["role"] == "toggle" and terms["value"] == "0", terms
        notifications = find(tree, label="Notifications")
        assert notifications["role"] == "toggle" and notifications["value"] == "1", notifications
        logo = find(tree, label="Logo")
        assert logo["role"] == "image" and abs(logo["frame"]["height"] - 48) < 1, logo
        for element in (add, reset, count, title, name, terms, notifications, logo):
            assert inside(element["frame"], screen), element
        x, y = int(screen["width"] / 2), int(screen["height"]) - 20
        before = screenshot_pixel(control, x, y)
        assert min(before) > 200, f"the background starts white, not {before}"

        tapped = control.ask({"cmd": "tap_element", "label": "add one"})
        assert tapped.get("ok") and tapped["element"]["label"] == "Add one", tapped
        tree = wait_for(control, lambda t: any(e.get("label") == "Taps: 1" for e in elements(t)), "the count after a tap")
        after = screenshot_pixel(control, x, y)
        assert after[1] > after[0] + 40 and after[1] > after[2] + 40, f"the background should be green, not {after}"
        print(f"Tapped Add one at ({tapped['x']}, {tapped['y']}): Taps: 1, background {before} -> {after}")

        tapped = control.ask({"cmd": "tap_element", "label": "Accept terms", "role": "toggle"})
        assert tapped.get("ok"), tapped
        wait_for(control, lambda t: any(e.get("label") == "Accept terms" and e.get("value") == "1" for e in elements(t)),
                 "the check box after a tap")
        print("Tapped Accept terms: on")

        missing = control.ask({"cmd": "tap_element", "label": "Delete everything"})
        assert not missing["ok"] and "No element matches" in missing["error"] and "Add one" in missing["error"], missing
        ambiguous = control.ask({"cmd": "tap_element", "role": "button", "label": "e"})
        assert not ambiguous["ok"] and "matches" in ambiguous["error"] and "index" in ambiguous["error"], ambiguous
        print(f"{args.device_profile}: the accessibility tree and tap_element work")
    finally:
        try:
            simulator.stdin.write(b"quit\n")
            simulator.stdin.close()
            simulator.wait(timeout=30)
        except Exception:
            simulator.kill()
            simulator.wait()
        log.close()
        listener.close()
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
