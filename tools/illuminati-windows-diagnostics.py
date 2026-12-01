import os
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
env = dict(os.environ, YCODE_TRACE_WARM_UP="1", RUST_BACKTRACE="1",
           FLUTTER_SUPPRESS_ANALYTICS="true", YCODE_APP_LOG="1")
if mode == "offline":
    env["YCODE_NETWORK"] = "off"

def run(label, command, timeout, screenshot=False):
    commands = scratch / f"{label}-commands.txt"
    frame = scratch / f"{label}.png"
    commands.write_text(f"screenshot {frame.as_posix()}\n" if screenshot else "", encoding="utf-8")
    launch_env = dict(env, YCODE_HEADLESS_COMMANDS=str(commands),
                      YCODE_APP_CONTAINER=str(scratch / f"container-{label}"))
    log_path = out / f"{label}.log"
    with log_path.open("wb") as log:
        proc = subprocess.Popen(command, cwd=project, env=launch_env, stdin=subprocess.PIPE,
                                stdout=log, stderr=subprocess.STDOUT)
        start = time.monotonic()
        status = None
        while time.monotonic() - start < timeout:
            status = proc.poll()
            if status is not None:
                break
            if screenshot and frame.exists() and frame.stat().st_size:
                commands.write_text("", encoding="utf-8")
            time.sleep(1)
        was_running = status is None
        if was_running:
            if screenshot:
                commands.write_text("quit\n", encoding="utf-8")
            else:
                proc.terminate()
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
    lines = log_path.read_text(encoding="utf-8", errors="replace").splitlines()
    print("\n".join(line for line in lines if "No frame yet." not in line)[-14000:], flush=True)

run("flutter-device", [os.environ["COMSPEC"], "/d", "/c", str(flutter), "run", "-d", "ycode"], 240, True)
if (project / "build/ycode/Runner.app/Info.plist").exists():
    run("direct-device", [str(ycode), "flutter", "device", "run", "illuminati", "--headless"], 100, True)
else:
    print("Flutter did not assemble a simulator bundle.")
