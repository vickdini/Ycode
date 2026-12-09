"""Verify the flutter_secure_storage fixture stores, reads, and persists keychain items."""

import argparse
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES
from flutter_shared_preferences import result_lines


# The raster thread can present the result in its first frame if the plugin
# finishes before that frame is submitted.
DEFAULT_FRAMES = 2
SERVICE = "flutter_secure_storage_service"


def verify_loading(path, profile="iphone"):
    bands, summary = result_lines(path, profile)
    if len(bands) != 1:
        raise ValueError(f"{path}: expected the single 'Loading' line: {summary}")


def verify_secure_storage(path, profile="iphone"):
    bands, summary = result_lines(path, profile)
    # Success is four lines: "Keychain OK", the name, token, and deleted key, the
    # keys and cleared service, and "Launches: N". "Loading" is a single line, and a
    # mismatch throws an error whose text starts with a nearly full-width line.
    if len(bands) != 4:
        raise ValueError(
            f"{path}: expected 4 result lines, found {len(bands)} "
            f"(still loading or failed?): {summary}"
        )
    widths = [right - left for _, _, left, right in bands]
    for index in (0, 3):
        if widths[index] > 0.65 * max(widths):
            raise ValueError(
                f"{path}: result line {index + 1} is too wide for "
                f"'Keychain OK' or 'Launches' (error text?): {summary}"
            )
    return bands


def verify_keychain(container, bundle, launches, signed=True):
    """Check the keychain file in the container's private area."""
    with open(bundle / "Info.plist", "rb") as handle:
        identifier = plistlib.load(handle)["CFBundleIdentifier"]
    path = container / ".ycode" / "keychain.plist"
    with open(path, "rb") as handle:
        stored = plistlib.load(handle)
    items = {
        item["acct"]: item
        for item in stored["items"]
        if item.get("svce") == SERVICE and item.get("class") == "genp"
    }
    expected = {"launches": str(launches).encode(), "name": b"Ycode", "token": b"second"}
    found = {account: item.get("v_Data") for account, item in items.items()}
    if found != expected or len(stored["items"]) != len(expected):
        raise ValueError(f"{path}: expected {expected}, found {stored['items']}")
    for item in items.values():
        # The default access group is the simulator build's application
        # identifier, or the bundle identifier in an app without entitlements.
        group = item["agrp"].endswith("." + identifier) if signed else item["agrp"] == identifier
        if not group or item["pdmn"] != "ak":
            raise ValueError(f"{path}: unexpected access attributes in {item}")
        if item["sync"] is not False:
            raise ValueError(f"{path}: {item['acct']} should not synchronize")
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument(
        "--target-frames",
        type=int,
        default=DEFAULT_FRAMES,
        help="frame to capture; raise it if the result arrives later",
    )
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    parser.add_argument(
        "--no-entitlements",
        action="store_true",
        help="the app embeds no entitlements, as one `ycode flutter run` assembles",
    )
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    frames = args.frames.resolve()
    # A fresh persisted container shows that the keychain survives a restart.
    container = frames / "secure-storage-container"
    shutil.rmtree(container, ignore_errors=True)
    container.mkdir()
    for launch in (1, 2):
        first = frames / f"secure-storage-{launch}-frame1.ppm"
        final = frames / f"secure-storage-{launch}.ppm"
        for frame in (first, final):
            frame.unlink(missing_ok=True)
        env = dict(
            os.environ,
            YCODE_APP_CONTAINER=str(container),
            YCODE_DEVICE_PROFILE=args.device_profile,
            YCODE_TARGET_FRAMES=str(args.target_frames),
            YCODE_SCREENSHOT_FRAME1_PPM=str(first),
            YCODE_SCREENSHOT_PPM=str(final),
        )
        for name in ("YCODE_MAX_STEPS", "YCODE_TAP", "YCODE_DRAG", "YCODE_TEXT"):
            env.pop(name, None)
        run = subprocess.run(
            [args.ycode.resolve(), "simulate", args.bundle.resolve()],
            env=env,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=600,
        )
        if run.returncode != 0:
            if (
                args.target_frames == DEFAULT_FRAMES
                and first.is_file()
                and not final.exists()
                and "The app went idle without rendering frame 2" in run.stderr
            ):
                verify_secure_storage(first, args.device_profile)
                print(f"Launch {launch} showed the result in frame 1.")
            else:
                sys.stderr.write(run.stderr)
                run.check_returncode()
        else:
            sys.stderr.write(run.stderr)
            verify_secure_storage(final, args.device_profile)
            if args.target_frames > 1:
                try:
                    verify_loading(first, args.device_profile)
                except ValueError:
                    verify_secure_storage(first, args.device_profile)
        keychain = verify_keychain(container, args.bundle.resolve(), launch, not args.no_entitlements)
    print(
        "flutter_secure_storage wrote, read, updated, and deleted keychain items, "
        f"showed 4 result lines, and kept them across a restart in {keychain.name}."
    )


if __name__ == "__main__":
    main()
