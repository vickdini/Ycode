import base64
import json
from io import BytesIO
import os
import socket
from pathlib import Path
import subprocess
import time

scratch = Path(os.environ["RUNNER_TEMP"])
out = Path("diagnostics").resolve()
out.mkdir(exist_ok=True)
project = scratch / "illuminati"
flutter = Path(os.environ["FLUTTER_ROOT"]) / "bin/flutter.bat"
ycode = Path(os.environ["LOCALAPPDATA"]) / "Programs/Ycode/ycode.exe"
mode = os.environ["PROBE_MODE"]
verify_settings = os.environ.get("VERIFY_SETTINGS") == "1"
if verify_settings:
    from PIL import Image
env = dict(os.environ, YCODE_TRACE_WARM_UP="1", YCODE_TRACE_INPUT="1", RUST_BACKTRACE="1",
           FLUTTER_SUPPRESS_ANALYTICS="true", YCODE_APP_LOG="1")
if mode == "offline":
    env["YCODE_NETWORK"] = "off"

def run(label, command, timeout, screenshot=False):
    commands = scratch / f"{label}-commands.txt"
    frame = scratch / f"{label}.png"
    commands.write_text("", encoding="utf-8")
    launch_env = dict(env, YCODE_HEADLESS_COMMANDS=str(commands),
                      YCODE_APP_CONTAINER=str(scratch / f"container-{label}"))
    log_path = out / f"{label}.log"
    with log_path.open("wb") as log, socket.create_server(("127.0.0.1", 0)) as server:
        launch_env["YCODE_CONTROL"] = f"127.0.0.1:{server.getsockname()[1]}"
        proc = subprocess.Popen(command, cwd=project, env=launch_env, stdin=subprocess.PIPE,
                                stdout=log, stderr=subprocess.STDOUT)
        start = time.monotonic()
        status = None
        server.settimeout(1)
        while time.monotonic() - start < timeout and proc.poll() is None:
            try:
                control, _ = server.accept()
                break
            except TimeoutError:
                continue
        else:
            control = None
        if control is not None:
            with control, control.makefile("rwb") as channel:
                control.settimeout(12)
                channel.readline()
                def call(request):
                    channel.write(json.dumps(request).encode() + b"\n")
                    channel.flush()
                    return json.loads(channel.readline())
                until = start + timeout
                reply = {}
                while time.monotonic() < until and proc.poll() is None:
                    reply = call({"cmd": "screenshot"})
                    if reply.get("ok"):
                        break
                    time.sleep(0.25)
                if reply.get("ok"):
                    frame.write_bytes(base64.b64decode(reply["png"]))
                    for index, (x, y) in enumerate([(310, 75), (195, 85), (310, 75), (195, 85)]):
                        before = call({"cmd": "screenshot"})
                        tap_time = time.monotonic()
                        print(f"{label} tap {index+1} {x},{y}", flush=True)
                        call({"cmd": "tap", "x": x, "y": y})
                        while time.monotonic() - tap_time < 35:
                            after = call({"cmd": "screenshot"})
                            png = after.get("png")
                            if not png:
                                time.sleep(0.05)
                                continue
                            pixels = base64.b64decode(png)
                            if verify_settings:
                                with Image.open(BytesIO(pixels)) as image:
                                    r, g, b = image.convert("RGB").getpixel((8, 20))
                                changed = (max(r, g, b) < 180) == (index % 2 == 0)
                            else:
                                changed = png != before.get("png")
                            if changed:
                                print(f"{label} tap {index+1} first changed frame: {(time.monotonic()-tap_time)*1000:.0f} ms", flush=True)
                                (out / f"{label}-tap{index+1}.png").write_bytes(base64.b64decode(after["png"]))
                                break
                            time.sleep(0.05)
                        else:
                            if verify_settings:
                                raise RuntimeError(f"{label} tap {index+1} did not change the settings sheet")
                        time.sleep(1.0)
        status = proc.poll()
        was_running = status is None
        if was_running:
            commands.write_text("quit\n", encoding="utf-8")
            try:
                status = proc.wait(timeout=12)
            except subprocess.TimeoutExpired:
                proc.kill()
                status = proc.wait()
    summary = f"{label}: exit={status} ({status & 0xFFFFFFFF:#010x}), alive_at_deadline={was_running}, screenshot={frame.exists()}, elapsed={time.monotonic()-start:.1f}s"
    print(summary, flush=True)
    (out / f"{label}-status.txt").write_text(summary + "\n", encoding="utf-8")
    if frame.exists():
        (out / frame.name).write_bytes(frame.read_bytes())
    elif verify_settings:
        raise RuntimeError(f"{label} did not render Illuminati's first frame")
    lines = log_path.read_text(encoding="utf-8", errors="replace").splitlines()
    print("\n".join(line for line in lines if "No frame yet." not in line)[-14000:], flush=True)

run("flutter-device", [os.environ["COMSPEC"], "/d", "/c", str(flutter), "run", "-d", "ycode"], 240, True)
if (project / "build/ycode/Runner.app/Info.plist").exists():
    run("direct-device", [str(ycode), "flutter", "device", "run", "illuminati", "--headless"], 100, True)
else:
    print("Flutter did not assemble a simulator bundle.")
