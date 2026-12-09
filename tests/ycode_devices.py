"""Verify named devices: per-device app data that persists across launches,
isolation between devices, uninstall keeping the keychain, and erase.

Uses the shared_preferences and flutter_secure_storage fixtures:

    python3 tests/ycode_devices.py target/release/ycode \
        <fixtures>/shared-preferences/Runner.app <fixtures>/secure-storage/Runner.app frames/
"""

import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys

from flutter_secure_storage import verify_keychain, verify_secure_storage
from flutter_shared_preferences import verify_preferences_plist, verify_shared_preferences


def bundle_id(bundle):
    with open(bundle / "Info.plist", "rb") as handle:
        return plistlib.load(handle)["CFBundleIdentifier"]


class Devices:
    def __init__(self, ycode, root):
        self.ycode = ycode
        self.env = dict(os.environ, YCODE_DEVICES_DIR=str(root))
        for name in (
            "YCODE_DEVICE",
            "YCODE_DEVICE_PROFILE",
            "YCODE_APP_CONTAINER",
            "YCODE_MAX_STEPS",
            "YCODE_TAP",
            "YCODE_DRAG",
            "YCODE_TEXT",
        ):
            self.env.pop(name, None)

    def run(self, *args, check=True, env=None):
        result = subprocess.run(
            [self.ycode, *args],
            env=env or self.env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=600,
        )
        if check and result.returncode != 0:
            sys.stderr.write(result.stderr)
            raise RuntimeError(f"ycode {' '.join(map(str, args))} failed")
        return result

    def container(self, device, identifier):
        return Path(self.run("device", "container", device, identifier).stdout.strip())

    def launch(self, frames, tag, verify, profile, command):
        """Run the app headless and check its second frame (or the first, if the
        result arrived there)."""
        first = frames / f"{tag}-frame1.ppm"
        final = frames / f"{tag}.ppm"
        for frame in (first, final):
            frame.unlink(missing_ok=True)
        env = dict(
            self.env,
            YCODE_TARGET_FRAMES="2",
            YCODE_SCREENSHOT_FRAME1_PPM=str(first),
            YCODE_SCREENSHOT_PPM=str(final),
        )
        result = self.run(*command, check=False, env=env)
        if result.returncode == 0:
            verify(final, profile)
        elif (
            first.is_file()
            and not final.exists()
            and "The app went idle without rendering frame 2" in result.stderr
        ):
            verify(first, profile)
        else:
            sys.stderr.write(result.stderr)
            raise RuntimeError(f"{tag}: ycode {' '.join(map(str, command))} failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("shared_preferences", type=Path)
    parser.add_argument("secure_storage", type=Path)
    parser.add_argument("frames", type=Path)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    root = frames / "ycode-devices"
    shutil.rmtree(root, ignore_errors=True)
    devices = Devices(args.ycode.resolve(), root)
    prefs_app = args.shared_preferences.resolve()
    keychain_app = args.secure_storage.resolve()
    prefs, keychain = bundle_id(prefs_app), bundle_id(keychain_app)
    profiles = {"Phone A": "iphone", "Phone B": "iphone-16-pro"}

    for name, profile in profiles.items():
        devices.run("device", "create", name, "--profile", profile)
        devices.run("device", "install", name, prefs_app)
        devices.run("device", "install", name, keychain_app)
    if devices.run("device", "create", "phone a", check=False).returncode == 0:
        raise ValueError("a second device named 'phone a' was created")

    def launch_both(name, launches, tag):
        profile = profiles[name]
        for identifier, verify in ((prefs, verify_shared_preferences), (keychain, verify_secure_storage)):
            devices.launch(
                frames,
                f"devices-{tag}-{identifier}",
                verify,
                profile,
                ["device", "launch", name, identifier, "--headless"],
            )
        verify_preferences_plist(devices.container(name, prefs), prefs_app, launches)
        verify_keychain(devices.container(name, keychain), keychain_app, launches)

    # Data persists across launches on one device...
    launch_both("Phone A", 1, "a1")
    launch_both("Phone A", 2, "a2")
    # ...and another device starts from its own, empty containers.
    launch_both("Phone B", 1, "b1")
    # `simulate --device` and YCODE_DEVICE use the same containers, by bundle id.
    profile_a = profiles["Phone A"]
    devices.launch(frames, "devices-a3", verify_shared_preferences, profile_a,
                   ["simulate", prefs, "--device", "Phone A"])
    verify_preferences_plist(devices.container("Phone A", prefs), prefs_app, 3)
    saved_env = devices.env
    devices.env = dict(saved_env, YCODE_DEVICE="phone b")
    devices.launch(frames, "devices-b2", verify_shared_preferences, profiles["Phone B"],
                   ["simulate", prefs_app])
    devices.env = saved_env
    verify_preferences_plist(devices.container("Phone B", prefs), prefs_app, 2)
    verify_preferences_plist(devices.container("Phone A", prefs), prefs_app, 3)

    # Uninstalling removes the app's data but, as on iOS, keeps its keychain.
    devices.run("device", "uninstall", "Phone A", keychain)
    apps = json.loads(devices.run("device", "list", "--json").stdout)
    phone_a = next(device for device in apps if device["name"] == "Phone A")
    if [app["bundleIdentifier"] for app in phone_a["apps"]] != [prefs]:
        raise ValueError(f"unexpected apps after uninstalling: {phone_a['apps']}")
    devices.run("device", "install", "Phone A", keychain_app)
    devices.launch(frames, "devices-a-reinstalled", verify_secure_storage, profile_a,
                   ["device", "launch", "Phone A", keychain, "--headless"])
    verify_keychain(devices.container("Phone A", keychain), keychain_app, 3)

    # Erasing wipes the data; with --keep-apps the apps stay installed.
    devices.run("device", "erase", "Phone A", "--keep-apps")
    launch_both("Phone A", 1, "a-erased")
    verify_preferences_plist(devices.container("Phone B", prefs), prefs_app, 2)
    devices.run("device", "erase", "Phone B")
    listed = json.loads(devices.run("device", "list", "--json").stdout)
    phone_b = next(device for device in listed if device["name"] == "Phone B")
    if phone_b["apps"] or phone_b["state"] != "Shutdown":
        raise ValueError(f"Phone B was not erased: {phone_b}")
    if (root / phone_b["uuid"] / "Containers").exists():
        raise ValueError("Phone B still has app containers after erase")

    for name in profiles:
        devices.run("device", "delete", name)
    if json.loads(devices.run("device", "list", "--json").stdout):
        raise ValueError("devices remain after deleting them")
    print(
        "Named devices kept shared_preferences and keychain data per device across "
        "launches, isolated two devices, kept the keychain across a reinstall, and erased it."
    )


if __name__ == "__main__":
    main()
