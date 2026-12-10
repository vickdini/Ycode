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
  - checks the errors for a missing and an ambiguous element;
  - performs VoiceOver's actions with `perform_action` and checks their
    effects: increment and decrement on the "Volume" slider (its value and
    the "Volume is N" text), activate on "Add one" (the engine's
    accessibilityActivate) and on a "Touch area" that only answers raw
    touches (the fallback tap), the "Save" button's SemanticsService.announce
    and live region (`announcements`), the "Archive" custom action, the
    escape action (dismisses the "Promotion banner"), and set_text on "Name";
  - scrolls the list down and up with `scroll`, taps "Row 45", which is
    built only once the list scrolls near it, and checks it is selected;
  - moves the screen reader focus with `focus` (first, next, previous, and
    to a named element).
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


def act(control, **request):
    reply = control.ask({"cmd": "perform_action", **request})
    assert reply.get("ok"), (request, reply)
    print(f"{request}: {reply['result']}")
    for change in reply["changes"]:
        print(f"    {change}")
    for item in reply["announcements"]:
        print(f"    announced {item}")
    return reply


def number_in(text):
    digits = "".join(c for c in text if c.isdigit())
    return int(digits) if digits else None


def check_actions(control):
    """VoiceOver's actions, scrolling, and focus on the fixture."""
    # The slider: adjustable, with its value; increment and decrement. Its
    # label is on a node around it, and the actions go to the slider inside.
    reply = act(control, label="Volume", action="increment")
    assert reply["element"]["role"] == "adjustable" and number_in(reply["element"]["value"]) == 50, reply
    assert number_in(reply["element_after"]["value"]) == 60, reply
    wait_for(control, lambda t: any(e.get("label") == "Volume is 60" for e in elements(t)), "the slider at 60")
    act(control, label="Volume", action="decrement")
    reply = act(control, label="Volume", action="decrement")
    assert number_in(reply["element_after"]["value"]) == 40, reply
    wait_for(control, lambda t: any(e.get("label") == "Volume is 40" for e in elements(t)), "the slider at 40")
    wrong = control.ask({"cmd": "perform_action", "label": "Reset", "action": "increment"})
    assert not wrong["ok"] and "adjustable" in wrong["error"], wrong

    # Activation: the engine's accessibilityActivate, then the fallback tap.
    reply = act(control, label="Add one", action="activate")
    assert "returned YES" in reply["result"], reply
    wait_for(control, lambda t: any(e.get("label") == "Taps: 2" for e in elements(t)), "the count after activate")
    reply = act(control, label="Touch area", action="activate")
    assert "tapped the activation point" in reply["result"], reply
    wait_for(control, lambda t: any("touched 1 times" in e.get("label", "") for e in elements(t)),
             "the touch area after the fallback tap")

    # Announcements: SemanticsService.announce, and the live region.
    control.ask({"cmd": "announcements", "new_only": True})
    reply = act(control, label="Save", action="activate")
    deadline = time.monotonic() + 30
    while True:
        posted = control.ask({"cmd": "announcements"})["notifications"]
        texts = [item.get("text") for item in posted if item["kind"] == "announcement"]
        if "Saved your changes" in texts and any("Status: saved" in (text or "") for text in texts):
            break
        assert time.monotonic() < deadline, posted
        time.sleep(0.5)
    print(f"Announcements: {texts}")

    # A custom action.
    tree = control.ask({"cmd": "ui_tree", "text": True})
    message = find(tree, label="Message from Ada")
    assert message.get("actions") == ["Archive"], message
    assert 'actions=["Archive"]' in tree["text"], tree["text"]
    reply = act(control, label="Message from Ada", action="custom", name="archive")
    wait_for(control, lambda t: any(e.get("label") == "Message from Ada, archived" for e in elements(t)),
             "the message after Archive")
    bad = control.ask({"cmd": "perform_action", "label": "Message from Ada", "action": "custom", "name": "Delete"})
    assert not bad["ok"] and "Archive" in bad["error"], bad

    # Escape, with no element named: the banner's dismiss action takes it.
    reply = act(control, action="escape")
    assert "Promotion banner" in reply["result"], reply
    wait_for(control, lambda t: any(e.get("label") == "Banner dismissed" for e in elements(t))
             and not any(e.get("label") == "Promotion banner" for e in elements(t)), "the banner after escape")

    # Scrolling: down a page and back to the top.
    top = control.ask({"cmd": "ui_tree"})
    add_y = find(top, label="Add one")["frame"]["y"]
    reply = control.ask({"cmd": "scroll", "direction": "down"})
    assert reply.get("ok"), reply
    print(f"scroll down: {reply['result']}; {reply['changes'][-3:]}")
    assert any("moved" in change or "appeared" in change for change in reply["changes"]), reply
    tree = control.ask({"cmd": "ui_tree"})
    moved = [e for e in elements(tree) if e.get("label") == "Add one"]
    assert not moved or moved[0]["frame"]["y"] < add_y - 100 or moved[0].get("offscreen"), moved
    for _ in range(10):
        reply = control.ask({"cmd": "scroll", "direction": "up"})
        if not reply.get("ok"):
            break
    tree = wait_for(control, lambda t: any(e.get("label") == "Add one" and "offscreen" not in e for e in elements(t)),
                    "the list back at the top")
    assert abs(find(tree, label="Add one")["frame"]["y"] - add_y) < 1, find(tree, label="Add one")

    # tap_element scrolls a row that isn't built yet into view, then taps it.
    assert not any(e.get("label") == "Row 45" for e in elements(tree)), "Row 45 shouldn't be built yet"
    tapped = control.ask({"cmd": "tap_element", "label": "Row 45"})
    assert tapped.get("ok") and tapped.get("scrolled", 0) > 0, tapped
    print(f"Tapped Row 45 after {tapped['scrolled']} scrolls at ({tapped['x']}, {tapped['y']})")
    wait_for(control, lambda t: any(e.get("label") == "Row 45" and "selected" in e.get("traits", []) for e in elements(t)),
             "Row 45 selected")

    # Screen reader focus: first, next, previous, and a named element.
    first = control.ask({"cmd": "focus", "move": "first"})
    assert first.get("ok") and first["position"].startswith("1 of ") and first["element"]["label"] == "Semantics fixture", first
    # Flutter keeps rows just outside the viewport as elements, and scrolls
    # one into view when VoiceOver focuses it, so positions shift as the
    # focus moves; the order holds.
    second = control.ask({"cmd": "focus", "move": "next"})
    third = control.ask({"cmd": "focus", "move": "next"})
    back = control.ask({"cmd": "focus", "move": "previous"})
    for reply in (second, third, back):
        assert reply.get("ok") and reply["element"].get("center"), reply
    assert second["element"]["label"].startswith("Row ") and third["element"]["label"] != second["element"]["label"], (second, third)
    assert back["element"]["label"] == second["element"]["label"], (second, back)
    print(f"Focus: {first['spoken']!r} -> {second['spoken']!r} -> {third['spoken']!r} -> {back['spoken']!r}")
    row = control.ask({"cmd": "focus", "label": "Row 50"})
    assert row.get("ok") and "Row 50" in row["spoken"], row
    tree = control.ask({"cmd": "ui_tree", "text": True})
    assert "Screen reader focus:" in tree["text"] and '"Row 50"' in tree["text"], tree["text"]

    # set_text: focus the field and replace its text.
    reply = act(control, label="Name", role="text field", action="set_text", text="Ada")
    wait_for(control, lambda t: any(e["role"] == "text field" and e.get("value") == "Ada" for e in elements(t)),
             "the name field after set_text")
    reply = act(control, label="Name", role="text field", action="set_text", text="Grace")
    assert reply["element_after"].get("value") == "Grace", reply
    wait_for(control, lambda t: any(e["role"] == "text field" and e.get("value") == "Grace" for e in elements(t)),
             "the name field after a second set_text")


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
        # The right margin, beside the list's rows.
        x, y = int(screen["width"]) - 6, int(screen["height"]) - 20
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
        check_actions(control)
        # A long press on a text field opens Flutter's edit menu through
        # UIEditMenuConfiguration (iOS 16); the app must keep running.
        field = find(control.ask({"cmd": "ui_tree"}), role="text field")
        x, y = field["center"]["x"], field["center"]["y"]
        assert control.ask({"cmd": "swipe", "x1": x, "y1": y, "x2": x, "y2": y, "ms": 1500})["ok"]
        time.sleep(2)
        assert control.ask({"cmd": "screenshot"}).get("ok") and simulator.poll() is None, "long press stopped the app"
        print(f"{args.device_profile}: the accessibility tree, tap_element, actions, scrolling, and focus work")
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
