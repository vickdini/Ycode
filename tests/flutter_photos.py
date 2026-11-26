"""Check photo picking with the image_picker plugin in a real Flutter app.

The fixture (tests/fixtures/flutter_photos.dart) picks one photo, several
photos, a photo scaled to 300 points wide, a camera photo, and a photo it
expects to be cancelled, as YCODE_PICK answers each picker, and draws what it
got as rows of grey cells with the picked images below them. This test runs it:

  - with the sample library, picking Sunrise.jpg, then Sunrise, Lagoon (whose
    EXIF orientation turns it upright), and Peaks, then Sunrise scaled, and
    cancelling the last picker; the simulator has no camera, so image_picker
    shows "Camera not available." and returns nothing;
  - with photo and camera access denied, where PHPickerViewController still
    works, as on iOS, and the camera fails with camera_access_denied;
  - with YCODE_PHOTOS pointing at a folder with a test image and a photo added
    to the app container, as dropping an image on the preview adds one.

It samples the rendered pictures' pixels, checks the pixel sizes the app reads
back from the files image_picker wrote, and checks the picker log lines.
"""

import argparse
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import zlib

from flutter_counter import read_frame
from flutter_traits import PROFILES

CELL = 8
COLUMNS = 40
KEYS = "s m r c x d".split()

SAMPLES = dict(
    env={"YCODE_PICK": "Sunrise.jpg;Sunrise,Lagoon.jpg,peaks.png;Sunrise.jpg;cancel"},
    rows=["s1200x800.jpg", "m3:1200x800,640x960,1024x1024", "r300x200.jpg", "cnull", "xnull", "d1"],
    # (x, y, color) in points relative to the single picture's box (120 × 80).
    single=[(60, 50, (255, 214, 72)), (10, 77, (30, 75, 45))],
    # Per thumbnail (60 × 60): Sunrise's sun; Lagoon's coral top and teal
    # bottom, upright; Peaks' violet sky and dark slopes.
    thumbs=[
        [(30, 30, (255, 214, 72))],
        [(30, 6, (238, 112, 92)), (30, 54, (28, 148, 160))],
        [(30, 4, (80, 53, 147)), (30, 56, (62, 52, 96))],
    ],
    log=[
        "Photo picker: picked Sunrise.jpg",
        "Photo picker: picked Sunrise.jpg, Lagoon.jpg, Peaks.png",
        "Alert: “Error” Camera not available. answered OK",
        "Photo picker: cancelled",
    ],
)

DENIED = dict(
    env={
        "YCODE_PICK": "Meadow.png;all;Peaks;cancel",
        "YCODE_PERMISSIONS": "photos=deny;camera=deny",
    },
    rows=[
        "s800x600.png",
        "m4:1200x800,800x600,640x960,1024x1024",
        "r300x300.png",
        "cEcamera_access_denied",
        "xnull",
        "d1",
    ],
    single=[(60, 10, (118, 188, 240)), (60, 76, (60, 135, 48)), (27, 17, (250, 250, 252))],
    thumbs=[[(30, 30, (255, 214, 72))], [(30, 8, (118, 188, 240))], [(30, 6, (238, 112, 92))]],
    log=[
        "Photo picker: picked Meadow.png",
        "Photo picker: picked Sunrise.jpg, Meadow.png, Lagoon.jpg, Peaks.png",
        "answered Don't Allow (camera: denied)",
    ],
)


def png(width, height, pixel):
    """A PNG of `pixel(x, y)` colors."""
    rows = b"".join(b"\0" + b"".join(bytes(pixel(x, y)) for x in range(width)) for y in range(height))

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def run(args, env, screenshot):
    environment = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    environment.update(YCODE_DEVICE_PROFILE=args.device_profile, YCODE_TARGET_FRAMES=str(args.frames_per_run))
    environment.update(env)
    screenshot.unlink(missing_ok=True)
    environment["YCODE_SCREENSHOT_PPM"] = str(screenshot)
    result = subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=environment,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=900,
    )
    if result.returncode != 0:
        raise SystemExit(f"ycode failed ({result.returncode}):\n{result.stderr[-4000:]}")
    return result


def check(path, profile, expected, stderr, what):
    (width, height), scale, top = PROFILES[profile]
    pixels = read_frame(path, width * scale, height * scale)

    def pixel(x, y):
        offset = 3 * (round(y * scale) * width * scale + round(x * scale))
        return tuple(pixels[offset : offset + 3])

    rows = []
    for row in range(len(KEYS)):
        decoded = []
        for column in range(COLUMNS):
            red, green, blue = pixel(CELL + column * CELL + CELL / 2, top + CELL + row * CELL + CELL / 2)
            if not red == green == blue:
                raise SystemExit(f"{what}: row {row} cell {column} is not grey: {(red, green, blue)} ({path})")
            if red:
                decoded.append(chr(red))
        rows.append("".join(decoded))
    for key, actual, wanted in zip(KEYS, rows, expected["rows"]):
        if actual != wanted:
            raise SystemExit(f"{what}: row {key} reads {actual!r}, expected {wanted!r} ({path})\n{stderr[-3000:]}")
    print(f"{what}: {' | '.join(rows)}")

    def near(actual, wanted, tolerance=40):
        return all(abs(a - b) <= tolerance for a, b in zip(actual, wanted))

    # The single picture fills 120 × 80 points under the rows, the thumbnails
    # 60 × 60 points each below it, eight points apart.
    single_top = top + CELL + len(KEYS) * CELL + CELL
    for x, y, color in expected["single"]:
        actual = pixel(CELL + x, single_top + y)
        if not near(actual, color):
            raise SystemExit(f"{what}: the picked photo at ({x}, {y}) is {actual}, expected about {color} ({path})")
    thumbs_top = single_top + 80 + CELL
    for index, samples in enumerate(expected["thumbs"]):
        for x, y, color in samples:
            actual = pixel(CELL + index * (60 + CELL) + x, thumbs_top + y)
            if not near(actual, color):
                raise SystemExit(
                    f"{what}: picked photo {index + 1} at ({x}, {y}) is {actual}, expected about {color} ({path})"
                )
    for line in expected["log"]:
        if line not in stderr:
            raise SystemExit(f"{what}: missing {line!r} in:\n{stderr[-4000:]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=PROFILES, default="iphone")
    parser.add_argument("--frames-per-run", type=int, default=40)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    out = args.frames.resolve()
    profile = args.device_profile

    screenshot = out / f"photos-{profile}-samples.ppm"
    result = run(args, SAMPLES["env"], screenshot)
    check(screenshot, profile, SAMPLES, result.stderr, f"{profile} samples")

    screenshot = out / f"photos-{profile}-denied.ppm"
    result = run(args, DENIED["env"], screenshot)
    check(screenshot, profile, DENIED, result.stderr, f"{profile} denied")

    work = Path(tempfile.mkdtemp(prefix="ycode-photos-"))
    try:
        library = work / "library"
        library.mkdir()
        # Red and blue halves, 64 × 48.
        (library / "Halves.png").write_bytes(png(64, 48, lambda x, y: (220, 30, 40) if x < 32 else (30, 60, 220)))
        (library / "notes.txt").write_text("not a photo")
        container = work / "container"
        (container / ".ycode").mkdir(parents=True)
        # A photo added earlier, as dropping an image on the preview adds one.
        (container / ".ycode" / "photo-Added.png").write_bytes(png(40, 30, lambda x, y: (40, 200, 90)))
        folder = dict(
            env={
                "YCODE_PHOTOS": str(library),
                "YCODE_APP_CONTAINER": str(container),
                "YCODE_PICK": "first;last;first;first",
            },
            rows=["s64x48.png", "m1:40x30", "r64x48.png", "cnull", "x64x48.png", "d1"],
            single=[(30, 40, (220, 30, 40)), (90, 40, (30, 60, 220))],
            thumbs=[[(30, 30, (40, 200, 90))]],
            log=["Photo library: Halves.png (64×48), Added.png (40×30)", "Photo picker: picked Added.png"],
        )
        screenshot = out / f"photos-{profile}-folder.ppm"
        result = run(args, folder["env"], screenshot)
        check(screenshot, profile, folder, result.stderr, f"{profile} YCODE_PHOTOS")
        # image_picker wrote its copies to the app's tmp folder.
        copies = sorted(path.name for path in (container / "tmp").iterdir() if path.name.startswith("image_picker_"))
        if len(copies) < 4:
            raise SystemExit(f"{profile} YCODE_PHOTOS: expected image_picker's copies in tmp, found {copies}")
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"Photos fixture passed on {profile}")


if __name__ == "__main__":
    main()
