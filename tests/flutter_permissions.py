"""Check privacy permissions and notifications in a real Flutter app.

The fixture (tests/fixtures/flutter_permissions.dart, .m, and .swift) asks for
notifications, the camera, the microphone, photos, location, contacts, and
calendars, schedules local notifications, registers for remote notifications,
and draws what iOS reports as rows of grey cells. This test runs it:

  - with the default policy, where the simulated user allows every prompt, and
    taps the notification that fires in the foreground;
  - again with the same container and a deny-everything policy, which must not
    matter because iOS remembers the earlier answers, and with an APNs payload;
  - with a fresh container and a deny-everything policy;
  - tapping the screen, which asks for reminders without a usage description, so
    iOS stops the app.
"""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from flutter_traits import decode_rows

KEYS = "b r a x c q w d t k n m".split()

ALLOWED = {
    # notifications, camera, microphone, photos, location, contacts, calendars
    "b": "b0000000",
    # granted flags, then the photos and location statuses
    "r": "r1113411",
    "a": "a2333433",
    # CLLocationManager and PHPhotoLibrary legacy statuses, record permission
    "x": "x43g",
    # The delegate hears the initial status, then while-in-use.
    "c": "c2,4",
    "q": "q2,1,soon",
    "w": "wsoon,1",
    "d": "d1,3",
    "t": "tsoon,D,v",
    "k": "k32",
    "n": "n-",
    "m": "m-",
}
RESTARTED = dict(
    ALLOWED,
    b="b2333433",
    # Asking again changes nothing, so only the initial callback arrives.
    c="c1,4",
    # The push arrives first, then the local notification.
    w="wsoon,2",
    d="d2,3",
    t="t-",
    n="nPushed,apns",
)
DENIED = dict(
    ALLOWED,
    r="r0002200",
    a="a1222222",
    x="x22d",
    c="c2,2",
    q="qe1",
    w="w-",
    d="d-",
    t="t-",
)
PUSH = {
    "Simulator Target Bundle": "com.example.ycodePermissionsFixture",
    "aps": {
        "alert": {"title": "Pushed", "body": "From the test"},
        "badge": 5,
        "content-available": 1,
    },
    "probe": "apns",
}
PROMPTS = 7


def run(args, frames, env, extra=(), check=True, screenshot=None):
    environment = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    environment.update(YCODE_DEVICE_PROFILE=args.device_profile, YCODE_TARGET_FRAMES=str(frames))
    environment.update(env)
    if screenshot:
        screenshot.unlink(missing_ok=True)
        environment["YCODE_SCREENSHOT_PPM"] = str(screenshot)
    result = subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve(), *extra],
        env=environment,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=900,
    )
    if check and result.returncode != 0:
        raise SystemExit(f"ycode failed ({result.returncode}):\n{result.stderr[-4000:]}")
    return result


def check_rows(path, profile, expected, what):
    rows = decode_rows(path, profile, len(KEYS))
    wanted = [expected[key] for key in KEYS]
    for key, actual, row in zip(KEYS, rows, wanted):
        if actual != row:
            raise SystemExit(f"{what}: row {key} reads {actual!r}, expected {row!r} ({path})")
    print(f"{what}: {' | '.join(rows)}")


def check_lines(stderr, what, present=(), absent=(), prompts=None):
    lines = stderr.splitlines()
    for wanted in present:
        if not any(wanted in line for line in lines):
            raise SystemExit(f"{what}: missing {wanted!r} in:\n{stderr[-4000:]}")
    for unwanted in absent:
        if any(unwanted in line for line in lines):
            raise SystemExit(f"{what}: unexpected {unwanted!r} in:\n{stderr[-4000:]}")
    if prompts is not None:
        count = sum(line.startswith("Permission prompt:") for line in lines)
        if count != prompts:
            raise SystemExit(f"{what}: {count} permission prompts, expected {prompts}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=["iphone", "iphone-se"], default="iphone")
    parser.add_argument("--frames-per-run", type=int, default=30)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    out = args.frames.resolve()
    profile = args.device_profile
    work = Path(tempfile.mkdtemp(prefix="ycode-permissions-"))
    try:
        container = work / "container"
        container.mkdir()
        allowed = out / f"permissions-{profile}-allowed.ppm"
        result = run(
            args,
            args.frames_per_run,
            {"YCODE_APP_CONTAINER": str(container), "YCODE_TAP_NOTIFICATION": "soon"},
            screenshot=allowed,
        )
        check_rows(allowed, profile, ALLOWED, f"{profile} allowed")
        check_lines(
            result.stderr,
            "allowed",
            present=[
                "Permission prompt: “Ycode Permissions Fixture” Would Like to Access the Camera",
                "answered Allow (location: when-in-use)",
                "Registered for remote notifications (development) with device token",
                "Scheduled notification soon in 1 s",
                "Presented notification in the foreground: soon (banner, list, sound, badge)",
                "App icon badge: 3",
                "Tapped notification: soon",
            ],
            prompts=PROMPTS,
        )
        stored = (container / ".ycode" / "privacy.plist").read_text()
        for service in ["notifications", "camera", "microphone", "photos", "location", "contacts", "calendars"]:
            if f"<key>{service}</key>" not in stored:
                raise SystemExit(f"privacy.plist doesn't store {service}:\n{stored}")

        payload = work / "push.apns"
        payload.write_text(json.dumps(PUSH))
        restarted = out / f"permissions-{profile}-restarted.ppm"
        result = run(
            args,
            args.frames_per_run,
            {"YCODE_APP_CONTAINER": str(container), "YCODE_PERMISSIONS": "default=deny"},
            extra=["--push", str(payload)],
            screenshot=restarted,
        )
        check_rows(restarted, profile, RESTARTED, f"{profile} restarted with a push")
        check_lines(
            result.stderr,
            "restarted",
            present=[
                "Delivered remote notification:",
                "Presented notification in the foreground: ycode-push-1 (banner, list, sound, badge)",
                "The app finished handling the remote notification: new data",
            ],
            prompts=0,
        )

        fresh = work / "denied"
        fresh.mkdir()
        denied = out / f"permissions-{profile}-denied.ppm"
        result = run(
            args,
            args.frames_per_run,
            {"YCODE_APP_CONTAINER": str(fresh), "YCODE_PERMISSIONS": "default=deny"},
            screenshot=denied,
        )
        check_rows(denied, profile, DENIED, f"{profile} denied")
        check_lines(
            result.stderr,
            "denied",
            present=["answered Don't Allow (camera: denied)"],
            absent=["Scheduled notification", "Presented notification"],
            prompts=PROMPTS,
        )

        # Reset the stored answers: the app asks again, and the user allows.
        reset = out / f"permissions-{profile}-reset.ppm"
        result = run(
            args,
            args.frames_per_run,
            {"YCODE_APP_CONTAINER": str(fresh), "YCODE_TAP_NOTIFICATION": "soon"},
            extra=["--privacy", "reset all"],
            screenshot=reset,
        )
        check_rows(reset, profile, ALLOWED, f"{profile} after reset")
        check_lines(result.stderr, "reset", prompts=PROMPTS)

        # A tap asks for reminders, which the Info.plist doesn't describe.
        result = run(args, args.frames_per_run, {"YCODE_TAP": "200,600"}, check=False)
        message = (
            "This app has crashed because it attempted to access privacy-sensitive data without a "
            "usage description. The app's Info.plist must contain an "
            "NSRemindersFullAccessUsageDescription key"
        )
        if result.returncode == 0 or message not in result.stderr:
            raise SystemExit(
                f"missing usage description: exit {result.returncode}, stderr:\n{result.stderr[-4000:]}"
            )
        print(f"{profile} missing usage description: stopped with iOS's message")
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
