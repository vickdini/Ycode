"""Compare Ycode's rendering of an iOS simulator app with Apple's Simulator.

Runs the same Runner.app in Apple's Simulator (macOS with Xcode only) and in
Ycode headless on a matching device, then writes into --out:

  apple.png, ycode.png   the two screenshots at the device's pixel size
  side_by_side.png       Apple | Ycode | difference heat map
  diff.png               the heat map alone (black: equal; bright: different)
  crops/<name>.png       zoomed Apple | Ycode | diff crops for each --crop
  metrics.json           the numbers below, also printed

Metrics, for the content (below the status bar and above the home indicator),
for the status bar and home indicator strips separately, for horizontal bands
of the content, and for each --region:

  mean_abs   mean absolute difference per channel, 0-255
  over16     fraction of pixels whose largest channel difference exceeds 16
  ssim       mean structural similarity of the luma (8×8 windows), 1 = equal
  mean_rgb   each image's mean colour, to spot gamma or tint shifts

Ycode's plain screenshots have no status bar or home indicator, which Apple's
show, so those strips are always reported apart from the content; Apple's
status bar is overridden to 9:41 with full bars and battery. With --system-ui
Ycode draws its own status bar, home indicator, sensor housing and rounded
screen corners (as in its preview window, without the bezel) and Apple's
corners are masked black, to compare those too.

The Apple side runs on a device the tool creates ("Ycode compare <type>"),
so it leaves the user's simulators alone; it is shut down and deleted at the
end unless --keep-device is given (then later runs reuse it and skip booting).

Needs Pillow and NumPy, for example in a virtual environment:

  python3 -m venv target/compare-venv
  target/compare-venv/bin/pip install pillow numpy
  target/compare-venv/bin/python tests/compare_simulator.py \\
      --app target/fixtures/gallery-compare/Runner.app --device iphone-16 \\
      --out target/compare/gallery

Apple's Simulator has no command-line taps, so scenes that need input must be
reachable at launch, for example from an environment variable: --env NAME=VALUE
reaches the app as NAME on both sides (SIMCTL_CHILD_NAME, which Ycode honours
too). --ycode-env passes extra variables to Ycode only, such as YCODE_TAP when
only Ycode's side is of interest. --apple-png / --ycode-png reuse existing
screenshots instead of running either side.
"""

import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import time

try:
    import numpy as np
    from PIL import Image, ImageDraw
except ImportError:
    sys.exit("compare_simulator.py needs Pillow and NumPy; see the docstring for a venv recipe.")

# Ycode device profile: (Apple device type name, scale, portrait status bar
# height and bottom safe-area inset in points), as in src/simulator_device.rs.
DEVICES = {
    "iphone": ("iPhone 14", 3, 47, 34),
    "iphone-se": ("iPhone SE (3rd generation)", 2, 20, 0),
    "iphone-16": ("iPhone 16", 3, 54, 34),
    "iphone-16-plus": ("iPhone 16 Plus", 3, 54, 34),
    "iphone-16e": ("iPhone 16e", 3, 47, 34),
    "iphone-16-pro": ("iPhone 16 Pro", 3, 54, 34),
    "iphone-16-pro-max": ("iPhone 16 Pro Max", 3, 54, 34),
    "ipad-pro-11": ("iPad Pro 11-inch (M4)", 2, 24, 25),
    "ipad-air-11": ("iPad Air 11-inch (M3)", 2, 24, 25),
    "ipad-air-13": ("iPad Air 13-inch (M3)", 2, 24, 25),
    "ipad-mini": ("iPad mini (A17 Pro)", 2, 24, 25),
    "ipad-9th-gen": ("iPad (9th generation)", 2, 20, 0),
}

# Status bar height and bottom inset in landscape, in points: iPhones hide the
# status bar in landscape and keep a 21-point home indicator inset.
LANDSCAPE_STRIPS = {
    "iphone-se": (0, 0),
    "ipad-pro-11": (24, 25), "ipad-air-11": (24, 25), "ipad-air-13": (24, 25),
    "ipad-mini": (24, 25), "ipad-9th-gen": (20, 0),
}

# Ycode YCODE_CONTENT_SIZE values and simctl's content_size names.
CONTENT_SIZES = {
    "xs": "extra-small", "s": "small", "m": "medium", "l": "large",
    "xl": "extra-large", "xxl": "extra-extra-large", "xxxl": "extra-extra-extra-large",
    "ax1": "accessibility-medium", "ax2": "accessibility-large",
    "ax3": "accessibility-extra-large", "ax4": "accessibility-extra-extra-large",
    "ax5": "accessibility-extra-extra-extra-large",
}


def run(command, check=True, **kwargs):
    result = subprocess.run(command, capture_output=True, text=True, **kwargs)
    if check and result.returncode != 0:
        raise SystemExit(f"{' '.join(map(str, command))} failed:\n{result.stdout}{result.stderr}")
    return result


def simctl(*args, check=True):
    return run(["xcrun", "simctl", *args], check=check)


# ---------------------------------------------------------------- Apple side


def device_type_id(type_name):
    types = json.loads(simctl("list", "devicetypes", "-j").stdout)["devicetypes"]
    for entry in types:
        if entry["name"] == type_name:
            return entry["identifier"]
    raise SystemExit(f"Xcode has no simulator device type named {type_name!r}.")


def newest_ios_runtime():
    runtimes = json.loads(simctl("list", "runtimes", "-j").stdout)["runtimes"]
    ios = [r for r in runtimes if r.get("platform") == "iOS" and r.get("isAvailable")]
    if not ios:
        raise SystemExit("No available iOS simulator runtime.")
    return max(ios, key=lambda r: [int(p) for p in r["version"].split(".")])["identifier"]


def compare_device(type_name, prefix="Ycode compare"):
    """Returns the UDID of the tool's own device of this type, creating it."""
    name = f"{prefix} {type_name}"
    devices = json.loads(simctl("list", "devices", "-j").stdout)["devices"]
    for runtime_devices in devices.values():
        for device in runtime_devices:
            if device["name"] == name and device.get("isAvailable", True):
                return device["udid"], device["state"] == "Booted"
    udid = simctl("create", name, device_type_id(type_name), newest_ios_runtime()).stdout.strip()
    return udid, False


def bundle_id(app):
    with open(Path(app) / "Info.plist", "rb") as f:
        return plistlib.load(f)["CFBundleIdentifier"]


def apple_screenshot(args, out):
    type_name = DEVICES[args.device][0]
    udid, booted = compare_device(type_name, args.sim_prefix)
    print(f"Apple: {type_name} {udid}")
    try:
        if not booted:
            simctl("boot", udid)
            simctl("bootstatus", udid, "-b")
            time.sleep(args.boot_settle)
        simctl("status_bar", udid, "override", "--time", "9:41", "--dataNetwork", "wifi",
               "--wifiMode", "active", "--wifiBars", "3", "--cellularMode", "active",
               "--cellularBars", "4", "--batteryState", "charged", "--batteryLevel", "100")
        simctl("ui", udid, "appearance", args.appearance)
        simctl("ui", udid, "content_size", CONTENT_SIZES[args.content_size])
        simctl("ui", udid, "increase_contrast", "enabled" if args.increase_contrast else "disabled")
        app_id = bundle_id(args.app)
        simctl("terminate", udid, app_id, check=False)
        # A freshly booted device can refuse installs for a few seconds.
        for attempt in range(5):
            if simctl("install", udid, str(args.app), check=attempt == 4).returncode == 0:
                break
            time.sleep(5)
        env = dict(os.environ)
        for pair in args.env:
            name, _, value = pair.partition("=")
            env[f"SIMCTL_CHILD_{name}"] = value
        run(["xcrun", "simctl", "launch", udid, app_id], env=env)
        time.sleep(args.settle)
        mask = ["--mask=black"] if args.system_ui else []
        # A first launch on a fresh device can take longer than --settle: wait
        # until the content stops changing and isn't a blank launch screen.
        previous = None
        deadline = time.time() + args.settle_timeout
        while True:
            simctl("io", udid, "screenshot", "--type=png", *mask, str(out))
            shot = np.asarray(Image.open(out).convert("L"), dtype=np.int16)
            content = shot[shot.shape[0] // 8:]
            settled = (previous is not None and np.abs(shot - previous).mean() < 0.05
                       and content.std() > 1)
            if settled or time.time() > deadline:
                break
            previous = shot
            time.sleep(1.5)
        simctl("terminate", udid, app_id, check=False)
        simctl("uninstall", udid, app_id, check=False)
        # Leave the appearance and text size at their defaults for reuse.
        simctl("ui", udid, "appearance", "light", check=False)
        simctl("ui", udid, "content_size", "large", check=False)
        simctl("ui", udid, "increase_contrast", "disabled", check=False)
    finally:
        if not args.keep_device:
            simctl("shutdown", udid, check=False)
            simctl("delete", udid, check=False)


# ---------------------------------------------------------------- Ycode side


def ycode_screenshot(args, out):
    env = dict(os.environ)
    env.update(YCODE_DEVICE_PROFILE=args.device, YCODE_APPEARANCE=args.appearance,
               YCODE_CONTENT_SIZE=args.content_size, YCODE_TIMINGS="1",
               YCODE_INCREASE_CONTRAST="1" if args.increase_contrast else "0")
    for pair in args.env:
        name, _, value = pair.partition("=")
        env[f"SIMCTL_CHILD_{name}"] = value
    for pair in args.ycode_env:
        name, _, value = pair.partition("=")
        env[name] = value
    flag = "--screenshot"
    if args.system_ui:
        # The status bar, home indicator, and screen corners, without the bezel.
        flag = "--screenshot-with-frame"
        env.update(YCODE_PREVIEW_BEZEL="off", YCODE_PREVIEW_STATUS_BAR="on")
    if args.landscape:
        env["YCODE_ROTATE_AFTER_FIRST_FRAME"] = "landscape"
    command = [str(args.ycode), "simulate", str(args.app), flag, str(out)]
    # A static app goes idle after its last frame, and Ycode fails when asked
    # for a frame that never comes. Ask for a generous number of frames first;
    # if the app idles before, rerun for exactly the frames it drew.
    frames = args.frames
    for attempt in range(2):
        if frames:
            env["YCODE_TARGET_FRAMES"] = str(frames)
        started = time.time()
        result = subprocess.run(command, env=env, capture_output=True, text=True,
                                timeout=args.ycode_timeout)
        drawn = [int(n) for n in re.findall(r"Ycode timing frame=(\d+) elapsed", result.stdout)]
        if result.returncode == 0:
            print(f"Ycode: frame {max(drawn, default=1)} after {time.time() - started:.0f} s")
            return
        if "went idle without rendering frame" in result.stderr and drawn and attempt == 0:
            frames = max(drawn)
            continue
        raise SystemExit(f"Ycode failed:\n{result.stdout[-2000:]}{result.stderr[-2000:]}")


# ---------------------------------------------------------------- metrics


def box_mean(a, k):
    """Means of k×k windows (valid positions only), by integral image."""
    s = np.pad(a, ((1, 0), (1, 0))).cumsum(0).cumsum(1)
    return (s[k:, k:] - s[:-k, k:] - s[k:, :-k] + s[:-k, :-k]) / (k * k)


def ssim(a, b, k=8):
    """Mean SSIM of two luma arrays in 0-255 with uniform k×k windows."""
    if min(a.shape) < k:
        return float("nan")
    c1, c2 = (0.01 * 255) ** 2, (0.03 * 255) ** 2
    ma, mb = box_mean(a, k), box_mean(b, k)
    va = box_mean(a * a, k) - ma * ma
    vb = box_mean(b * b, k) - mb * mb
    cov = box_mean(a * b, k) - ma * mb
    s = ((2 * ma * mb + c1) * (2 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2))
    return float(s.mean())


def luma(rgb):
    return rgb @ np.array([0.299, 0.587, 0.114])


def metrics(a, b):
    if a.size == 0:
        return None
    d = np.abs(a - b)
    return dict(
        mean_abs=round(float(d.mean()), 3),
        over16=round(float((d.max(axis=2) > 16).mean()), 4),
        ssim=round(ssim(luma(a), luma(b)), 4),
        mean_rgb_apple=[round(float(v), 1) for v in a.reshape(-1, 3).mean(0)],
        mean_rgb_ycode=[round(float(v), 1) for v in b.reshape(-1, 3).mean(0)],
    )


def heat(a, b):
    """A difference image: the largest channel difference, amplified ×4, in red-yellow."""
    d = np.clip(np.abs(a - b).max(axis=2) * 4, 0, 255)
    return np.stack([d, np.clip(d * 2 - 255, 0, 255), np.zeros_like(d)], axis=2).astype(np.uint8)


def parse_rect(spec):
    name, _, rest = spec.partition(":")
    x, y, w, h = (float(v) for v in rest.split(","))
    return name, (x, y, w, h)


def labelled(images, labels):
    w = sum(im.width for im in images) + 8 * (len(images) - 1)
    h = max(im.height for im in images) + 28
    out = Image.new("RGB", (w, h), (255, 255, 255))
    draw = ImageDraw.Draw(out)
    x = 0
    for im, label in zip(images, labels):
        out.paste(im, (x, 28))
        draw.text((x + 4, 6), label, fill=(0, 0, 0))
        x += im.width + 8
    return out


def compare(args, apple_png, ycode_png, out):
    apple = Image.open(apple_png).convert("RGB")
    ycode = Image.open(ycode_png).convert("RGB")
    notes = []
    if apple.size == ycode.size[::-1] and apple.size != ycode.size:
        # A screenshot of a turned device: try both turns and keep the closer.
        turns = [apple.transpose(Image.Transpose.ROTATE_90), apple.transpose(Image.Transpose.ROTATE_270)]
        b = np.asarray(ycode, dtype=np.float64)
        apple = min(turns, key=lambda im: np.abs(np.asarray(im, dtype=np.float64) - b).mean())
        notes.append("Apple's screenshot was turned to match Ycode's orientation")
        apple.save(out / "apple_turned.png")
    if apple.size != ycode.size:
        notes.append(f"sizes differ: Apple {apple.size}, Ycode {ycode.size}; Ycode resized")
        ycode = ycode.resize(apple.size, Image.LANCZOS)
    ycode.save(out / "ycode_aligned.png")
    a = np.asarray(apple, dtype=np.float64)
    b = np.asarray(ycode, dtype=np.float64)
    _, scale, status_pt, bottom_pt = DEVICES[args.device]
    if args.landscape:
        status_pt, bottom_pt = LANDSCAPE_STRIPS.get(args.device, (0, 21))
    height = a.shape[0]
    top = int(status_pt * scale)
    bottom = height - int(bottom_pt * scale)
    result = dict(device=args.device, appearance=args.appearance,
                  content_size=args.content_size, env=args.env, size=list(apple.size),
                  notes=notes, regions={})
    result["regions"]["full"] = metrics(a, b)
    result["regions"]["status_bar"] = metrics(a[:top], b[:top])
    result["regions"]["content"] = metrics(a[top:bottom], b[top:bottom])
    if bottom < height:
        result["regions"]["home_indicator"] = metrics(a[bottom:], b[bottom:])
    bands = args.bands
    edges = np.linspace(top, bottom, bands + 1).astype(int)
    for i in range(bands):
        y0, y1 = edges[i], edges[i + 1]
        result["regions"][f"band{i}_{y0 // scale}-{y1 // scale}pt"] = metrics(a[y0:y1], b[y0:y1])
    crops = out / "crops"
    for spec in args.region + args.crop:
        name, (x, y, w, h) = parse_rect(spec)
        if name in result["regions"]:
            raise SystemExit(f"Region name {name!r} is taken; choose another.")
        box = [int(round(v * scale)) for v in (x, y, x + w, y + h)]
        sa, sb = a[box[1]:box[3], box[0]:box[2]], b[box[1]:box[3], box[0]:box[2]]
        result["regions"][name] = metrics(sa, sb)
        if spec in args.crop:
            crops.mkdir(exist_ok=True)
            zoom = max(1, int(600 // max(1, box[2] - box[0])))
            parts = [Image.fromarray(x.astype(np.uint8)) for x in (sa, sb, heat(sa, sb))]
            parts = [p.resize((p.width * zoom, p.height * zoom), Image.NEAREST) for p in parts]
            labelled(parts, ["Apple", "Ycode", "diff x4"]).save(crops / f"{name}.png")
    diff = Image.fromarray(heat(a, b))
    diff.save(out / "diff.png")
    side = labelled([apple, ycode, diff], ["Apple Simulator", "Ycode", "difference x4"])
    # Mark the status bar and home indicator boundaries.
    draw = ImageDraw.Draw(side)
    for y in (top, bottom):
        draw.line([(0, y + 28), (side.width, y + 28)], fill=(0, 160, 255), width=2)
    side.save(out / "side_by_side.png")
    (out / "metrics.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def main():
    repo = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--app", type=Path, required=True, help="simulator Runner.app")
    parser.add_argument("--device", default="iphone-16", choices=sorted(DEVICES))
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--ycode", type=Path, default=repo / "target/release/ycode")
    parser.add_argument("--appearance", default="light", choices=["light", "dark"])
    parser.add_argument("--content-size", default="l", choices=list(CONTENT_SIZES))
    parser.add_argument("--increase-contrast", action="store_true")
    parser.add_argument("--env", action="append", default=[], metavar="NAME=VALUE",
                        help="environment variable for the app on both sides")
    parser.add_argument("--ycode-env", action="append", default=[], metavar="NAME=VALUE",
                        help="environment variable for Ycode only, e.g. YCODE_TAP=x,y")
    parser.add_argument("--frames", type=int, default=120,
                        help="frames to ask Ycode for (fewer if the app idles first)")
    parser.add_argument("--settle", type=float, default=6.0,
                        help="seconds to wait after launching on Apple's Simulator")
    parser.add_argument("--settle-timeout", type=float, default=60,
                        help="seconds to wait at most for Apple's screen to stop changing")
    parser.add_argument("--boot-settle", type=float, default=8.0,
                        help="seconds to wait after booting Apple's Simulator")
    parser.add_argument("--ycode-timeout", type=float, default=900)
    parser.add_argument("--landscape", action="store_true",
                        help="turn Ycode to landscape after its first frame; the app must ask "
                        "Apple's Simulator for landscape itself, as the system-ui fixture does")
    parser.add_argument("--sim-prefix", default="Ycode compare",
                        help="name prefix of the Apple simulator device the tool creates")
    parser.add_argument("--keep-device", action="store_true",
                        help="leave the comparison simulator booted for the next run")
    parser.add_argument("--system-ui", action="store_true",
                        help="include Ycode's status bar, home indicator and screen corners, "
                        "and mask Apple's corners black, to compare the system UI too")
    parser.add_argument("--apple-png", type=Path, help="use this Apple screenshot")
    parser.add_argument("--ycode-png", type=Path, help="use this Ycode screenshot")
    parser.add_argument("--bands", type=int, default=6, help="horizontal content bands to report")
    parser.add_argument("--region", action="append", default=[], metavar="NAME:X,Y,W,H",
                        help="extra region to measure, in points")
    parser.add_argument("--crop", action="append", default=[], metavar="NAME:X,Y,W,H",
                        help="region to measure and save as a zoomed crop, in points")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    apple_png = args.apple_png or args.out / "apple.png"
    ycode_png = args.ycode_png or args.out / "ycode.png"
    if not args.ycode_png:
        ycode_screenshot(args, ycode_png)
    if not args.apple_png:
        apple_screenshot(args, apple_png)
    result = compare(args, apple_png, ycode_png, args.out)
    for note in result["notes"]:
        print("note:", note)
    for name, m in result["regions"].items():
        if m:
            print(f"{name:28} mean_abs {m['mean_abs']:7.2f}  over16 {m['over16']:6.2%}  ssim {m['ssim']:.4f}")
    print(f"wrote {args.out}")


if __name__ == "__main__":
    main()
