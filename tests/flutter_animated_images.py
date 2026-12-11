"""Check that Flutter's Image widget animates GIF, WebP, and APNG images.

The fixture (tests/fixtures/flutter_animated_images.dart, images from
make_animated_images.py) shows three images that play once and a GIF clock
that loops. This test saves every frame Ycode draws and the app's
`ANIM <name> frame <n> at <ms>` lines, then checks:

- each image's frame count, and that the play-once images stop on their
  last frame;
- the time between frames, in guest milliseconds, against the frame
  durations (300 ms, and 100/200/300/400 ms for the clock);
- intermediate frames: the GIF's blue quarter, and the half-transparent blue
  that the WebP and APNG blend over red;
- the last frames' quarters, which show disposal (to the background or to the
  previous frame) and blending, as Apple's Simulator shows them;
- that the drawn clock goes through its colours in order.
"""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

from flutter_counter import DEVICE_PROFILES, read_frame

PLACES = {"gif": (20, 120), "webp": (160, 120), "apng": (20, 260), "clock": (160, 260)}
QUARTERS = {"tl": (30, 30), "tr": (90, 30), "bl": (30, 90), "br": (90, 90)}
WHITE, RED, GREEN, BLUE, YELLOW = (255, 255, 255), (255, 0, 0), (0, 200, 0), (0, 0, 255), (255, 220, 0)
PURPLE = (127, 0, 128)  # half-transparent blue over red
PINK = (255, 128, 128)  # half-transparent white over red
FINAL = {
    "gif": dict(tl=WHITE, tr=RED, bl=RED, br=GREEN),
    "webp": dict(tl=WHITE, tr=RED, bl=RED, br=GREEN),
    "apng": dict(tl=RED, tr=PINK, bl=RED, br=GREEN),
}
FRAMES = {"gif": 3, "webp": 3, "apng": 4}
CLOCK = [RED, GREEN, BLUE, YELLOW]
CLOCK_MS = [100, 200, 300, 400]
# A frame may show a little early (the listener's clock and the codec's timer
# tick apart) or late (frames decode on one emulated IO thread, and the next
# screen frame must come round). Only a frame that came far too early or far
# too late means the durations were read wrong. The interval after frame 0 is
# not checked: the listener may subscribe after frame 0 showed, and an image
# stream hands its current frame to a new listener at once.
EARLY_MS = 20
LATE_MS = 250


def close(actual, wanted, tolerance=12):
    return all(abs(a - b) <= tolerance for a, b in zip(actual, wanted))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    parser.add_argument("--target-frames", type=int, default=24)
    args = parser.parse_args()
    out = args.frames.resolve() / f"animated-images-{args.device_profile}"
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("frame-*.ppm"):
        old.unlink()
    env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    env.update(
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TARGET_FRAMES=str(args.target_frames),
        YCODE_SCREENSHOT_EACH_FRAME_DIR=str(out),
        YCODE_APP_LOG="1",
    )
    result = subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        encoding="utf-8", errors="replace", timeout=900,
    )
    if result.returncode != 0:
        sys.stderr.write(result.stdout[-3000:] + result.stderr[-3000:])
        raise SystemExit(f"ycode exited with status {result.returncode}")

    log = {}
    for name, number, at in re.findall(r"ANIM (\w+) frame (\d+) at (\d+)", result.stdout):
        log.setdefault(name, []).append((int(number), int(at)))
    errors = re.findall(r"ANIM \w+ error .*", result.stdout)
    if errors:
        raise ValueError(f"image errors: {errors}")
    for name, count in FRAMES.items():
        frames = log.get(name, [])
        if [number for number, _ in frames] != list(range(count)):
            raise ValueError(f"{name}: expected frames 0-{count - 1} once, got {frames}")
        for (_, before), (_, after) in zip(frames[1:], frames[2:]):
            if not 300 - EARLY_MS <= after - before <= 300 + LATE_MS:
                raise ValueError(f"{name}: frames {before} ms and {after} ms apart, expected 300 ms")
    clock = log.get("clock", [])
    if len(clock) < 9:
        raise ValueError(f"clock: expected at least 9 frames, got {clock}")
    for (number, before), (_, after) in zip(clock[1:], clock[2:]):
        wanted = CLOCK_MS[number % 4]
        if not wanted - EARLY_MS <= after - before <= wanted + LATE_MS:
            raise ValueError(f"clock: frame {number} lasted {after - before} ms, expected {wanted} ms")

    width, height, scale, _ = DEVICE_PROFILES[args.device_profile]
    paths = sorted(out.glob("frame-*.ppm"), key=lambda path: int(path.stem.split("-")[1]))
    if len(paths) != args.target_frames:
        raise ValueError(f"expected {args.target_frames} frames, found {len(paths)}")

    def sample(pixels, name, quarter):
        x = int((PLACES[name][0] + QUARTERS[quarter][0]) * scale)
        y = int((PLACES[name][1] + QUARTERS[quarter][1]) * scale)
        offset = 3 * (y * width + x)
        return tuple(pixels[offset:offset + 3])

    seen = {name: set() for name in ("gif", "webp", "apng")}
    clock_colours = []
    for path in paths:
        pixels = read_frame(path, width, height)
        for name in seen:
            seen[name].add(sample(pixels, name, "tl"))
        colour = sample(pixels, "clock", "tl")
        index = next((i for i, wanted in enumerate(CLOCK) if close(colour, wanted)), None)
        if index is None:
            raise ValueError(f"{path}: the clock shows {colour}, not one of its colours")
        if not clock_colours or clock_colours[-1] != index:
            clock_colours.append(index)
    for name, wanted in (("gif", BLUE), ("webp", PURPLE), ("apng", PURPLE)):
        if not any(close(colour, wanted) for colour in seen[name]):
            raise ValueError(f"{name}: no frame showed {wanted} in its top left quarter: {seen[name]}")
    for before, after in zip(clock_colours, clock_colours[1:]):
        if after != (before + 1) % 4:
            raise ValueError(f"the clock skipped from colour {before} to {after}: {clock_colours}")
    if len(clock_colours) < 6:
        raise ValueError(f"the clock changed only {len(clock_colours) - 1} times: {clock_colours}")
    last = read_frame(paths[-1], width, height)
    for name, quarters in FINAL.items():
        for quarter, wanted in quarters.items():
            actual = sample(last, name, quarter)
            if not close(actual, wanted):
                raise ValueError(f"{paths[-1]}: {name} {quarter} is {actual}, expected {wanted}")
    print(
        f"GIF, WebP, and APNG animated: {', '.join(f'{n} {len(log[n])} frames' for n in log)}; "
        f"the clock changed {len(clock_colours) - 1} times in order, and the last frame shows "
        "each image's disposal and blending."
    )


if __name__ == "__main__":
    main()
