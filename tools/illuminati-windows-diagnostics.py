import base64
import json
from io import BytesIO
import os
import re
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
compare_asserts = os.environ.get("COMPARE_ASSERTS") == "1"
tune_jit = os.environ.get("TUNE_JIT") == "1"
capture_profile = os.environ.get("CAPTURE_VM_PROFILE") == "1"
verify_settings = os.environ.get("VERIFY_SETTINGS") == "1"
if verify_settings:
    from PIL import Image
env = dict(os.environ, YCODE_TRACE_WARM_UP="1", YCODE_TRACE_INPUT="1", RUST_BACKTRACE="1",
           FLUTTER_SUPPRESS_ANALYTICS="true", YCODE_APP_LOG="1")
if mode == "offline":
    env["YCODE_NETWORK"] = "off"

def start_profile(log_path):
    text = log_path.read_text(encoding="utf-8", errors="replace")
    address = re.search(r"The Dart VM service is listening on (http://127\.0\.0\.1:\d+/[^\s]+/)", text)
    if not address:
        raise RuntimeError("Dart VM service did not report a local address")
    from websocket import create_connection
    url = address[1].replace("http://", "ws://", 1) + "ws"
    connection = create_connection(url, timeout=45, http_proxy_host=None)
    next_id = 0

    def rpc(method, **params):
        nonlocal next_id
        next_id += 1
        connection.send(json.dumps(dict(jsonrpc="2.0", id=next_id, method=method, params=params)))
        while True:
            result = json.loads(connection.recv())
            if result.get("id") != next_id:
                continue
            if "error" in result:
                raise RuntimeError(f"{method}: {result['error']}")
            return result["result"]

    flags = rpc("getVMTimelineFlags")
    streams = [s for s in ("Dart", "Compiler", "GC", "Embedder", "VM") if s in flags["availableStreams"]]
    rpc("setVMTimelineFlags", recordedStreams=streams)
    isolates = rpc("getVM")["isolates"]
    main = next(isolate["id"] for isolate in isolates if isolate["name"] == "main")
    return rpc, main, connection

def collect_profile(label, index, session, start):
    rpc, main, _ = session
    end = rpc("getVMTimelineMicros")["timestamp"]
    params = dict(timeOriginMicros=start, timeExtentMicros=end-start)
    for name, method, extra in [
        ("timeline", "getVMTimeline", {}),
        ("cpu", "getCpuSamples", {"isolateId": main}),
    ]:
        try:
            result = rpc(method, **params, **extra)
            (out / f"{label}-tap{index+1}-{name}.json").write_text(json.dumps(result), encoding="utf-8")
            print(f"{label} tap {index+1} {name}: {len(result.get('traceEvents', result.get('samples', [])))} records", flush=True)
        except Exception as error:
            print(f"{label} tap {index+1} {name}: {error}", flush=True)

def run(label, command, timeout, screenshot=False):
    commands = scratch / f"{label}-commands.txt"
    frame = scratch / f"{label}.png"
    commands.write_text("", encoding="utf-8")
    launch_env = dict(env, YCODE_HEADLESS_COMMANDS=str(commands),
                      YCODE_APP_CONTAINER=str(scratch / f"container-{label}"))
    log_path = out / f"{label}.log"
    failed_tap = None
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
                    profile = None
                    if capture_profile:
                        try:
                            profile = start_profile(log_path)
                        except Exception as error:
                            print(f"VM profile unavailable: {error}", flush=True)
                    taps = [(310, 75)] if (tune_jit or compare_asserts) else [(310, 75), (195, 85), (310, 75), (195, 85)]
                    for index, (x, y) in enumerate(taps):
                        before = call({"cmd": "screenshot"})
                        origin = profile[0]("getVMTimelineMicros")["timestamp"] if profile and index in (0, 2) else None
                        tap_time = time.monotonic()
                        print(f"{label} tap {index+1} {x},{y}", flush=True)
                        call({"cmd": "tap", "x": x, "y": y})
                        tap_timeout = 75 if tune_jit and mode == "online" else 35
                        while time.monotonic() - tap_time < tap_timeout:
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
                                failed_tap = f"{label} tap {index+1} did not change the settings sheet within {tap_timeout}s"
                                print(failed_tap, flush=True)
                                break
                        if origin is not None:
                            collect_profile(label, index, profile, origin)
                        time.sleep(1.0)
                    if profile:
                        profile[2].close()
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
    if failed_tap and not tune_jit:
        raise RuntimeError(failed_tap)

if capture_profile or tune_jit or compare_asserts:
    subprocess.run([os.environ["COMSPEC"], "/d", "/c", str(flutter), "build", "bundle", "--debug"],
                   cwd=project, env=env, check=True)
    subprocess.run([str(ycode), "flutter", "device", "install", "build/flutter_assets", "illuminati"],
                   cwd=project, env=env, check=True)
    command = [str(ycode), "flutter", "device", "run", "illuminati", "--headless"]
    if tune_jit:
        env["YCODE_JIT_STATS"] = "1"
        for index, threshold in enumerate((50, 128, 256, 256, 128, 50), 1):
            env["YCODE_JIT_THRESHOLD"] = str(threshold)
            run(f"jit-{threshold}-{index}", command, 150, True)
    elif compare_asserts:
        use_setting = os.environ.get("USE_PREVIEW_SETTING") == "1"
        for index, disabled in enumerate((False, True, True, False), 1):
            switches = []
            if use_setting:
                env["YCODE_FLUTTER_DISABLE_ASSERTS"] = "1" if disabled else "0"
            elif disabled:
                switches.append("--disable-dart-asserts")
            run(f"asserts-{'off' if disabled else 'on'}-{index}", command + switches, 150, True)
    else:
        run("profile", command + ["enable-dart-profiling=true", "trace-startup=true"], 125, True)
else:
    run("flutter-device", [os.environ["COMSPEC"], "/d", "/c", str(flutter), "run", "-d", "ycode"], 240, True)
    if (project / "build/ycode/Runner.app/Info.plist").exists():
        run("direct-device", [str(ycode), "flutter", "device", "run", "illuminati", "--headless"], 100, True)
    else:
        print("Flutter did not assemble a simulator bundle.")
