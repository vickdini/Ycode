#!/usr/bin/env python3
"""Run the native plugin fixtures through `ycode flutter run`, without Xcode.

For each case this creates a Flutter project with only an Android folder, as a
Windows user has, adds the plugin at the version the Ycode plugins shells
carry, copies the fixture's probe (tests/fixtures/flutter_<name>.dart) to
lib/main.dart, and writes the usage descriptions the probe needs to
ios/Runner/Info.plist. `ycode flutter run . --screenshot` builds the bundle,
assembles build/ycode/Runner.app from a plugins shell, and runs it; then the
fixture's own test checks that app as it checks the Xcode-built fixture. The
`combined` case adds every plugin but geolocator, which can't be resolved
together with connectivity_plus at these versions, to one project and runs
each probe in it.

Needs Flutter (3.32.8 for the classic shells, 3.50.1 for the scene shells) and
the shells from tools/build-flutter-shells.sh next to Ycode, in
target/flutter-shells for a development build, or in YCODE_FLUTTER_SHELLS.

Examples:
    python3 tests/flutter_shell_plugins.py target/release/ycode
    python3 tests/flutter_shell_plugins.py target/release/ycode --only sqflite combined
    python3 tests/flutter_shell_plugins.py target/release/ycode --flutter ~/Developer/flutter-3.50/flutter/bin
"""

import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys

REPO = Path(__file__).resolve().parent.parent
TESTS = REPO / "tests"

PERMISSION_KEYS = {
    "NSCameraUsageDescription": "Ycode checks camera access.",
    "NSMicrophoneUsageDescription": "Ycode checks microphone access.",
    "NSPhotoLibraryUsageDescription": "Ycode checks photo library access.",
    "NSLocationWhenInUseUsageDescription": "Ycode checks location access.",
    "NSContactsUsageDescription": "Ycode checks contacts access.",
    "NSCalendarsUsageDescription": "Ycode checks calendar access.",
    "NSCalendarsFullAccessUsageDescription": "Ycode checks calendar access.",
}

# webview_flutter_wkwebview is what `flutter pub add webview_flutter` resolves
# with each shell's Flutter: webview_flutter 4.13.1 needs Flutter 3.32,
# 4.14.1 Flutter 3.38, and webview_flutter_wkwebview 3.27 Flutter 3.47.
WEBVIEW_PACKAGES = {
    "classic": ["webview_flutter:4.13.1", "webview_flutter_wkwebview:3.23.0"],
    "scene": ["webview_flutter:4.14.1", "webview_flutter_wkwebview:3.27.2"],
}

# name: packages to add (a list, or one per shell kind), the probe, its test
# and arguments, and Info.plist keys.
CASES = {
    "shared-preferences": dict(
        packages=["shared_preferences:2.5.3", "shared_preferences_foundation:2.5.4"],
        probe="flutter_shared_preferences.dart",
        test=["flutter_shared_preferences.py"],
    ),
    "secure-storage": dict(
        # It depends on path_provider, whose newest iOS implementation needs
        # native build hooks.
        packages=["flutter_secure_storage:10.3.4", "flutter_secure_storage_darwin:0.3.2",
                  "path_provider_foundation:2.4.2"],
        probe="flutter_secure_storage.dart",
        # The shells embed no entitlements, so the keychain's default access
        # group is the bundle identifier rather than FAKETEAMID.<identifier>.
        test=["flutter_secure_storage.py", "--no-entitlements"],
    ),
    "sqflite": dict(
        packages=["sqflite:2.4.2", "sqflite_darwin:2.4.2", "path:1.9.1"],
        probe="flutter_sqflite.dart",
        test=["flutter_sqflite.py"],
    ),
    "device-info": dict(
        packages=["device_info_plus:12.4.0"],
        probe="flutter_device_info.dart",
        test=["flutter_device_info.py"],
    ),
    # The test checks the name, identifier, and version the app reports.
    # Without an Xcode project, Ycode makes the identifier from the pubspec's
    # name, where Flutter's iOS template camel-cases it.
    "package-info": dict(
        packages=["package_info_plus:9.0.1"],
        probe="flutter_package_info.dart",
        test=["flutter_package_info.py", "--package-name", "com.example.ycodepackageinfofixture"],
    ),
    "connectivity": dict(
        packages=["connectivity_plus:7.3.2"],
        probe="flutter_connectivity.dart",
        test=["flutter_connectivity.py"],
    ),
    "permission-handler": dict(
        packages=["permission_handler:13.0.2", "permission_handler_apple:9.6.5"],
        probe="flutter_permission_handler.dart",
        test=["flutter_permission_handler.py"],
        info=PERMISSION_KEYS,
    ),
    "location": dict(
        # geolocator_linux depends on package_info_plus, which resolves to a
        # newer version than the shells' with Flutter 3.50.
        packages=["geolocator:14.0.2", "geolocator_apple:2.4.3", "package_info_plus:9.0.1"],
        probe="flutter_location.dart",
        test=["flutter_location.py", "--geolocator-only"],
        info={"NSLocationWhenInUseUsageDescription": "Shows where you are."},
    ),
    "photos": dict(
        packages=["image_picker:1.2.1", "image_picker_ios:0.8.13"],
        probe="flutter_photos.dart",
        test=["flutter_photos.py"],
        info={
            "NSPhotoLibraryUsageDescription": "Shows the photos you pick.",
            "NSCameraUsageDescription": "Takes photos to show.",
        },
    ),
    # The page posts to a JavaScript channel, Dart runs JavaScript and reads
    # its result, and the navigation delegate blocks a navigation.
    "webview": dict(
        packages=WEBVIEW_PACKAGES,
        probe="flutter_webview.dart",
        test=["flutter_webview.py"],
    ),
    # Progress and URL changes through key-value observation, and JavaScript
    # dialogs through the UI delegate.
    "webview-more": dict(
        packages=WEBVIEW_PACKAGES,
        probe="flutter_webview_more.dart",
        test=["flutter_webview_more.py"],
    ),
    # The shells' first two plugins, as docs/testing.md describes.
    "native-plugins": dict(
        packages=[
            "path_provider:2.1.5",
            "path_provider_foundation:2.4.2",
            "url_launcher:6.3.2",
            "url_launcher_ios:6.3.4",
        ],
        probe="flutter_native_plugins.dart",
        output="YCODE_NATIVE_PLUGINS_OK",
    ),
}
# geolocator 14.0.2 and connectivity_plus 7.3.2 can't be resolved together
# (their Linux implementations need different dbus versions), so the combined
# project leaves out geolocator.
PROBES = [case for case in CASES if case != "location"]


def packages(case, kind):
    """The case's packages for a shell kind, classic or scene."""
    return case["packages"][kind] if isinstance(case["packages"], dict) else case["packages"]


# A project without native plugins, which runs in the plain shell.
CASES["counter"] = dict(packages=[], probe=None)
CASES["combined"] = dict(
    packages={
        kind: sorted({package for case in PROBES for package in packages(CASES[case], kind)})
        for kind in ("classic", "scene")
    },
    info={key: value for case in PROBES for key, value in CASES[case].get("info", {}).items()},
)


def run(command, cwd, env=None, timeout=1800, check=True):
    result = subprocess.run(
        command, cwd=cwd, env=env, capture_output=True, text=True, encoding="utf-8",
        errors="replace", timeout=timeout,
    )
    if check and result.returncode != 0:
        sys.stderr.write(result.stdout[-4000:] + result.stderr[-4000:])
        raise SystemExit(f"{' '.join(map(str, command))} failed ({result.returncode}) in {cwd}")
    return result


def create(flutter, work, name, case, kind):
    # The package_info test checks the app name and version, so every project
    # is named after its fixture.
    project = work / name
    shutil.rmtree(project, ignore_errors=True)
    run([flutter, "create", "--platforms=android", "--project-name", "ycode_package_info_fixture", name], work)
    pubspec = project / "pubspec.yaml"
    text = pubspec.read_text()
    text = "\n".join(
        "version: 1.2.3+45" if line.startswith("version:") else line for line in text.splitlines()
    )
    pubspec.write_text(text + "\n")
    if packages(case, kind):
        run([flutter, "pub", "add", *packages(case, kind)], project)
    if case.get("info"):
        info = project / "ios" / "Runner" / "Info.plist"
        info.parent.mkdir(parents=True, exist_ok=True)
        info.write_bytes(plistlib.dumps(case["info"]))
    return project


def run_probe(ycode, project, frames, probe, expected_kind):
    """Builds and runs the project with `probe` as lib/main.dart, then its test."""
    case = CASES[probe] if probe else CASES["counter"]
    if case.get("probe"):
        shutil.copy(TESTS / "fixtures" / case["probe"], project / "lib" / "main.dart")
    label = probe or "counter"
    out = frames / label
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key in (
        "YCODE_FLUTTER_SHELLS", "YCODE_CACHE_DIR")}
    env.update(YCODE_APP_LOG="1", YCODE_TARGET_FRAMES="2", YCODE_APP_CONTAINER=str(out / "container"))
    result = run([ycode, "flutter", "run", ".", "--screenshot", out / "flutter-run.png"], project, env, check=False)
    settled_early = "went idle without rendering frame 2" in result.stderr
    if (result.returncode != 0 and not settled_early) or f"{expected_kind} shell)" not in result.stderr:
        sys.stderr.write(result.stdout[-4000:] + result.stderr[-4000:])
        raise SystemExit(f"{label}: `ycode flutter run` failed ({result.returncode}) or didn't use the {expected_kind} shell")
    probe_lines = [line for line in result.stdout.splitlines() if "ycode-probe:" in line]
    if probe_lines:
        print(f"  {probe_lines[-1].strip()}")
    if case.get("output") and case["output"] not in result.stdout:
        sys.stderr.write(result.stdout[-4000:] + result.stderr[-4000:])
        raise SystemExit(f"{label}: no {case['output']} in the app's output")
    if case.get("test"):
        script, *arguments = case["test"]
        app = project / "build" / "ycode" / "Runner.app"
        test = run([sys.executable, TESTS / script, ycode, app, out, *arguments], TESTS, check=False, timeout=3600)
        if test.returncode != 0:
            sys.stderr.write(test.stdout[-4000:] + test.stderr[-4000:])
            raise SystemExit(f"{label}: {script} failed")
        print(f"  {test.stdout.strip().splitlines()[-1] if test.stdout.strip() else 'passed'}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("ycode", type=Path, help="the ycode executable")
    parser.add_argument("--flutter", type=Path, help="Flutter's bin folder (default: flutter on PATH)")
    parser.add_argument("--work", type=Path, default=REPO / "target" / "shell-plugins",
                        help="folder for the projects and frames (default: target/shell-plugins)")
    parser.add_argument("--only", nargs="+", choices=list(CASES), metavar="CASE",
                        help=f"run only these cases: {', '.join(CASES)}")
    args = parser.parse_args()

    if args.flutter:
        os.environ["PATH"] = str(args.flutter.resolve()) + os.pathsep + os.environ["PATH"]
        os.environ["FLUTTER_ROOT"] = str(args.flutter.resolve().parent)
    # On Windows, Flutter's bin folder also holds its extensionless Unix script,
    # which shutil.which can return but Windows can't run.
    flutter = shutil.which("flutter.bat" if os.name == "nt" else "flutter")
    if not flutter:
        parser.error("Flutter was not found; add its bin folder to PATH or pass --flutter")
    version = json.loads(run([flutter, "--version", "--machine"], REPO).stdout)["frameworkVersion"]
    # Flutter 3.38 and later use UIKit scenes.
    kind = "scene" if tuple(map(int, version.split(".")[:2])) >= (3, 38) else "classic"
    ycode = args.ycode.resolve()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    frames = work / "frames"

    for name in args.only or list(CASES):
        case = CASES[name]
        print(f"{name}:", flush=True)
        project = create(flutter, work, name, case, kind)
        if name == "combined":
            for probe in PROBES:
                print(f" {probe}", flush=True)
                run_probe(ycode, project, frames / "combined", probe, f"{kind}-plugins")
        else:
            plugin_kind = f"{kind}-plugins" if case["packages"] else kind
            run_probe(ycode, project, frames, name if name != "counter" else None, plugin_kind)
    print("All shell plugin cases passed.")


if __name__ == "__main__":
    main()
