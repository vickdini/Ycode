#!/usr/bin/env python3
"""Run the Flutter fixture tests that the simulator workflow runs, on any host.

Each fixture is found as <fixtures>/<name>/Runner.app, where <name> is the
release asset name without the flutter- prefix and .zip suffix, such as
`counter` or `deep-links`. Pass --zips to extract missing fixtures from a
folder of release zips, and --bundle name=path to use another bundle, such as
a locally rebuilt one.

Examples:
    python tests/run_fixtures.py target/release/ycode
    python tests/run_fixtures.py target/release/ycode --only counter traits
    python tests/run_fixtures.py target/release/ycode.exe --zips fixtures-zips
    python tests/run_fixtures.py target/release/ycode --bundle channels=target/fixtures/channels-x27/Runner.app
    python tests/run_fixtures.py target/release/ycode --jobs 1

Runs go side by side, half the CPU cores at a time by default; each is its
own simulator process with its own app container and frames folder.
"""

import argparse
import concurrent.futures
import os
import subprocess
import sys
import threading
import time
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent

DEVICE_PROFILES = (
    "iphone iphone-se iphone-16 iphone-16-plus iphone-16e iphone-16-pro "
    "iphone-16-pro-max ipad-pro-11 ipad-air-11 ipad-air-13 ipad-mini ipad-9th-gen"
).split()
BOTH_PHONES = ("iphone", "iphone-se")

# (step, fixture, test script, runs); each run is the frames path followed by
# extra arguments, as in .github/workflows/flutter-simulator.yml.
STEPS = [
    ("counter", "counter", "counter", [["frames"], ["frames/iphone-se", "--device-profile", "iphone-se"]]),
    ("gradients", "gradients", "gradients", [["frames/gradients.ppm"]]),
    ("bitmaps", "bitmaps", "bitmaps", [["frames/bitmaps.ppm"]]),
    ("slices", "slices", "slices", [["frames/slices.ppm"]]),
    ("scroll", "scroll", "scroll", [["frames"]]),
    ("text", "text", "text", [["frames"]]),
    ("path_provider", "path-provider", "path_provider", [["frames"]]),
    ("url_launcher", "url-launcher", "url_launcher", [["frames"]]),
    ("url_launcher_inapp", "url-launcher-inapp", "url_launcher_inapp", [["frames"], ["frames", "--user-closes"]]),
    ("deep_links", "deep-links", "deep_links", [["frames"], ["frames/iphone-se", "--device-profile", "iphone-se"]]),
    ("channels", "channels", "channels", [["frames"]]),
    ("shared_preferences", "shared-preferences", "shared_preferences", [["frames"]]),
    ("shared_preferences_async", "shared-preferences-keys", "shared_preferences",
     [["frames/shared-preferences-async", "--async-preferences"]]),
    ("secure_storage", "secure-storage", "secure_storage", [["frames/secure-storage"]]),
    ("sqflite", "sqflite", "sqflite", [["frames/sqflite"]]),
    ("device_info", "device-info", "device_info",
     [["frames/device-info", "--device-profile", p] for p in BOTH_PHONES]),
    ("package_info", "package-info", "package_info", [["frames/package-info"]]),
    ("connectivity", "connectivity", "connectivity", [["frames/connectivity"]]),
    ("permission_handler", "permission-handler", "permission_handler",
     [["frames/permission-handler", "--device-profile", p] for p in BOTH_PHONES]),
    ("rotation", "rotation", "rotation", [["frames"]]),
    ("device_profile", "device-profile", "device_profile",
     [["frames/device-profile", "--device-profile", p, "--landscape"] for p in DEVICE_PROFILES]),
    ("traits", "traits", "traits", [["frames/traits", "--device-profile", p] for p in BOTH_PHONES]),
    ("permissions", "permissions", "permissions", [["frames/permissions", "--device-profile", p] for p in BOTH_PHONES]),
    ("location", "location", "location", [["frames/location", "--device-profile", p] for p in BOTH_PHONES]),
    ("pinch", "pinch", "pinch", [["frames/pinch", "--device-profile", p] for p in BOTH_PHONES]),
    ("lifecycle", "lifecycle", "lifecycle", [["frames/lifecycle", "--device-profile", p] for p in BOTH_PHONES]),
    # The app's own NSNotificationCenter posts, from Objective-C and Swift.
    ("app_notifications", "app-notifications", "app_notifications", [["frames/app-notifications"]]),
    ("keyboard", "keyboard", "keyboard", [["frames/keyboard", "--device-profile", p] for p in BOTH_PHONES]),
    # soft-keyboard-v2 adds block observers to the soft-keyboard fixture.
    ("soft_keyboard", "soft-keyboard-v2", "soft_keyboard",
     [["frames/soft-keyboard", "--device-profile", p] for p in BOTH_PHONES]),
    # Starts local HTTP and HTTPS servers; set YCODE_TEST_EXTERNAL_NETWORK=1
    # to also fetch https://example.com.
    ("network", "network", "network", [["frames/network", "--device-profile", p] for p in BOTH_PHONES]),
    ("photos", "photos", "photos", [["frames/photos", "--device-profile", p] for p in BOTH_PHONES]),
    ("semantics", "semantics", "semantics", [["frames/semantics", "--device-profile", p] for p in BOTH_PHONES]),
    # Animated GIF, WebP, and APNG through Flutter's MultiFrameCodec.
    ("animated_images", "animated-images", "animated_images",
     [["frames/animated-images", "--device-profile", p] for p in BOTH_PHONES]),
    # The status bar style and a hidden status bar's safe area.
    ("system_ui", "system-ui", "system_ui", [["frames/system-ui"]]),
    ("platform_views", "platform-views", "platform_views",
     [["frames/platform-views", "--device-profile", p] for p in BOTH_PHONES]),
    # Needs the host's web engine: WebKit on macOS, WebView2 on Windows,
    # WebKitGTK on Linux.
    ("webview", "webview", "webview", [["frames/webview", "--device-profile", p] for p in BOTH_PHONES]),
    # Progress and URL changes (key-value observing) and JavaScript dialogs.
    ("webview_more", "webview-more", "webview_more",
     [["frames/webview-more", "--device-profile", p] for p in BOTH_PHONES]),
    # Flutter 3.50.1, built by Xcode and by xcross (see build-fixtures.sh).
    ("counter_350", "counter-350", "counter", [["frames/counter-350"]]),
    ("counter_350_xcross", "counter-350-xcross", "counter", [["frames/counter-350-xcross"]]),
    ("shared_preferences_350", "shared-preferences-350", "shared_preferences", [["frames/prefs-350"]]),
    ("shared_preferences_350_xcross", "shared-preferences-350-xcross", "shared_preferences",
     [["frames/prefs-350-xcross"]]),
    ("bitmaps_350", "bitmaps-350", "bitmaps", [["frames/bitmaps-350.ppm"]]),
    ("bitmaps_350_xcross", "bitmaps-350-xcross", "bitmaps", [["frames/bitmaps-350-xcross.ppm"]]),
    ("semantics_350", "semantics-350", "semantics", [["frames/semantics-350"]]),
    ("semantics_350_xcross", "semantics-350-xcross", "semantics", [["frames/semantics-350-xcross"]]),
    ("soft_keyboard_350", "soft-keyboard-350", "soft_keyboard",
     [["frames/soft-keyboard-350", "--device-profile", p] for p in BOTH_PHONES]),
    ("webview_350", "webview-350", "webview", [["frames/webview-350"]]),
    ("webview_350_xcross", "webview-350-xcross", "webview", [["frames/webview-350-xcross"]]),
    ("webview_more_350", "webview-more-350", "webview_more", [["frames/webview-more-350"]]),
    ("webview_more_350_xcross", "webview-more-350-xcross", "webview_more", [["frames/webview-more-350-xcross"]]),
    ("firebase_core", "firebase-core", "firebase_core",
     [["frames/firebase-core", "--device-profile", p] for p in BOTH_PHONES]),
    ("firebase_remote_config", "firebase-remote-config", "firebase_remote_config",
     [["frames/firebase-remote-config", "--device-profile", p] for p in BOTH_PHONES]),
    # Built with optimized Objective-C and Swift, as in a Release build, for
    # iOS 15 (<name>-os) and iOS 17 (<name>-os17), which calls the runtime's
    # newer ARC entry points (see build-fixtures.sh).
    *[
        (f"{script}{suffix.replace('-', '_')}", f"{fixture}{suffix}", script, [[f"frames/{fixture}{suffix}"]])
        for suffix in ("-os", "-os17")
        for fixture, script in (
            ("location", "location"),
            ("sqflite", "sqflite"),
            ("permission-handler", "permission_handler"),
            ("photos", "photos"),
            ("device-info", "device_info"),
            ("package-info", "package_info"),
        )
    ],
]

# Rough relative run times, so the slowest runs start first.
SLOW = {"location_os": 6, "location_os17": 6, "photos_os": 4, "photos_os17": 4, "permissions": 6, "permission_handler": 2, "keyboard": 4, "soft_keyboard": 4, "soft_keyboard_350": 4, "location": 6, "lifecycle": 4, "network": 4, "photos": 4, "deep_links": 3,
        "shared_preferences": 2, "shared_preferences_async": 2, "secure_storage": 2, "traits": 2,
        "semantics": 3, "system_ui": 4, "animated_images": 2}


def default_jobs() -> int:
    return max(1, min(8, (os.cpu_count() or 2) // 2))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("ycode", type=Path, help="the ycode executable")
    parser.add_argument("--fixtures", type=Path, default=REPO / "target" / "fixtures",
                        help="folder with <name>/Runner.app bundles (default: target/fixtures)")
    parser.add_argument("--zips", type=Path, help="folder of flutter-<name>.zip release assets to extract missing fixtures from")
    parser.add_argument("--work", type=Path, default=REPO / "target" / "fixture-runs",
                        help="folder for frames and extracted fixtures (default: target/fixture-runs)")
    parser.add_argument("--bundle", action="append", default=[], metavar="NAME=PATH",
                        help="use PATH as the bundle for fixture NAME")
    parser.add_argument("--only", nargs="+", metavar="STEP", help="run only these steps, by step or fixture name")
    parser.add_argument("--jobs", type=int, default=default_jobs(), metavar="N",
                        help="how many runs to run side by side (default: half the CPU cores, at most 8)")
    args = parser.parse_args()

    ycode = args.ycode.resolve()
    work = args.work.resolve()
    overrides = {}
    for item in args.bundle:
        name, _, path = item.partition("=")
        overrides[name] = Path(path).resolve()
    known = {name for step in STEPS for name in step[:2]}
    for name in args.only or []:
        if name not in known:
            parser.error(f"unknown step or fixture: {name}")

    jobs = []
    results = []
    for step, fixture, script, runs in STEPS:
        if args.only and step not in args.only and fixture not in args.only:
            continue
        bundle = find_bundle(fixture, overrides, args.fixtures, args.zips, work)
        if bundle is None:
            print(f"SKIP {step}: no {fixture} fixture", flush=True)
            results.append("SKIP")
            continue
        for index, run in enumerate(runs):
            # Runs side by side each get their own frames folder, since some
            # runs of one step write the same file names.
            base = work / step / str(index) if args.jobs > 1 else work / step
            frames = base / run[0]
            (frames.parent if frames.suffix else frames).mkdir(parents=True, exist_ok=True)
            command = [sys.executable, str(REPO / "tests" / f"flutter_{script}.py"), str(ycode), str(bundle), str(frames), *run[1:]]
            jobs.append((" ".join([step, *run[1:]]), command, SLOW.get(step, 1)))

    # Start the slowest runs first so they don't finish last on their own.
    if args.jobs > 1:
        jobs.sort(key=lambda job: -job[2])
    lock = threading.Lock()

    def run_job(job):
        label, command, _ = job
        start = time.monotonic()
        proc = subprocess.run(command, cwd=REPO, capture_output=True, text=True, encoding="utf-8", errors="replace")
        output = (proc.stdout + proc.stderr).strip().splitlines()
        status = "PASS" if proc.returncode == 0 else "FAIL"
        summary = output[-1][:140] if output else ""
        with lock:
            print(f"{status} {label} ({time.monotonic() - start:.0f}s): {summary}", flush=True)
            if proc.returncode:
                print("\n".join("    " + line for line in output[-25:]), flush=True)
        return status

    started = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        results += list(pool.map(run_job, jobs))
    print(f"Ran {len(jobs)} runs in {time.monotonic() - started:.0f}s with {args.jobs} at a time.")
    print(f"{results.count('PASS')} passed, {results.count('FAIL')} failed, {results.count('SKIP')} skipped")
    return 1 if "FAIL" in results else 0


def find_bundle(fixture, overrides, fixtures, zips, work):
    if fixture in overrides:
        return overrides[fixture]
    bundle = fixtures / fixture / "Runner.app"
    if bundle.is_dir():
        return bundle.resolve()
    extracted = work / "fixtures" / fixture
    if (extracted / "Runner.app").is_dir():
        return extracted / "Runner.app"
    if zips is not None and (zips / f"flutter-{fixture}.zip").is_file():
        with zipfile.ZipFile(zips / f"flutter-{fixture}.zip") as archive:
            archive.extractall(extracted)
        return extracted / "Runner.app"
    return None


if __name__ == "__main__":
    sys.exit(main())
