"""Check simulated location in a real Flutter app with the geolocator plugin.

The fixture (tests/fixtures/flutter_location.dart, .m, and .swift) asks for
location permission through geolocator, gets the current position, listens to
the position stream, and runs a native Core Location probe next to it. It draws
what each reports as rows of grey cells. This test runs it:

  - at a fixed coordinate with an altitude and accuracy, moved to Apple Park
    a few seconds after the first frame (YCODE_LOCATION_AFTER_FIRST_FRAME);
  - on the City Run route, whose updates change coordinates at running speed;
  - on a GPX track with recorded times and elevations;
  - with no location (`none`), where requests fail with kCLErrorLocationUnknown;
  - with location permission denied, where they fail with kCLErrorDenied.

With --geolocator-only it checks an app built from flutter_location.dart
without the native probe, as `ycode flutter run` assembles one (see
tests/flutter_shell_plugins.py): the probe's rows stay empty.
"""

import argparse
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from flutter_traits import decode_rows

KEYS = "p g h z s l k a o u r m i".split()
# The rows from the native probe in flutter_location.m.
NATIVE_KEYS = "a o u r m i".split()

# Apple Park to the Ferry Building, as the probe's CLLocations measure it.
APPLE_PARK = (37.3349, -122.009)
FERRY_BUILDING = (37.7955, -122.3937)


def haversine(a, b):
    lat1, lon1, lat2, lon2 = map(math.radians, (*a, *b))
    h = math.sin((lat2 - lat1) / 2) ** 2 + math.cos(lat1) * math.cos(lat2) * math.sin((lon2 - lon1) / 2) ** 2
    return 2 * 6371008.8 * math.asin(min(1.0, math.sqrt(h)))


COMMON = {
    "m": f"m1,0,{round(haversine(APPLE_PARK, FERRY_BUILDING) / 1000)}",
    "i": r"i35,12,4,-1,-1,48\.85840",
}

FIXED = dict(
    COMMON,
    p="p0,2,1",
    g=r"g51\.50070,-0\.12460",
    h="h8,12,1",
    z="z[0-9]",
    # The fixed coordinate, then Apple Park.
    s="s2,2,0",
    l=r"l37\.3349,-122\.0090",
    k="k0,-1",
    a="a4,0",
    o=r"o51\.50070,-0\.12460",
    u="u2,0,-",
    # Kilometer accuracy reports a kilometer.
    r="r1000",
)

ROUTE = dict(
    COMMON,
    p="p0,2,1",
    g=r"g37\.78[0-9]{3},-122\.40[0-9]{3}",
    h="h5,-,1",
    z="z[0-9]+",
    # At least six updates a second apart at 3 m/s, which cover several
    # coordinates at four decimals (about 11 m).
    s="s([6-9]|[1-9][0-9]),[3-9],30",
    l=r"l37\.78[0-9]{2},-122\.40[0-9]{2}",
    k="k30,[0-9]+",
    a="a4,0",
    o=r"o37\.78[0-9]{3},-122\.40[0-9]{3}",
    # The 10 m distance filter lets through fewer updates than the stream.
    u="u[2-5],0,-",
    r="r1000",
)

GPX_POINTS = [
    # Latitude, longitude, elevation, and seconds after the start: north at
    # about 11 m/s for ten seconds.
    (46.5580 + 0.0002 * index, 7.8350, 1200 + 10 * index, 2 * index)
    for index in range(6)
]

GPX = dict(
    COMMON,
    p="p0,2,1",
    g=r"g46\.558[0-9]{2},7\.83500",
    h="h5,12[0-5][0-9],1",
    z="z[0-9]+",
    s="s[3-9],[3-9],[0-9]+",
    # The track ends at its last point and stops there.
    l=r"l46\.5590,7\.8350",
    k="k0,0",
    a="a4,0",
    o=r"o46\.558[0-9]{2},7\.83500",
    u="u[2-9],0,-",
    r="r1000",
)

NONE = dict(
    COMMON,
    p="p0,2,1",
    g="gtimeout",
    h="h-",
    z="z-",
    # geolocator keeps listening after kCLErrorLocationUnknown.
    s="s-",
    l="l-",
    k="k-",
    a="a4,0",
    o="oE0",
    u="u0,1,0",
    r="r-",
)

DENIED = dict(
    COMMON,
    p="p0,1,1",
    g="gdenied",
    h="h-",
    z="z-",
    s="s!.+",
    l="l-",
    k="k-",
    a="a2,0",
    o="oE1",
    u="u0,1,1",
    r="r-",
)


def gpx_text():
    points = "\n".join(
        f'    <trkpt lat="{lat:.4f}" lon="{lon:.4f}"><ele>{ele}</ele>'
        f"<time>2025-10-09T08:53:{20 + seconds:02d}Z</time></trkpt>"
        for lat, lon, ele, seconds in GPX_POINTS
    )
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="Ycode tests" xmlns="http://www.topografix.com/GPX/1/1">
  <trk><name>Ycode Walk</name><trkseg>
{points}
  </trkseg></trk>
</gpx>
"""


def run(args, frames, env, screenshot, extra=()):
    environment = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_") or key.startswith("YCODE_JIT")}
    environment.update(YCODE_DEVICE_PROFILE=args.device_profile, YCODE_TARGET_FRAMES=str(frames))
    environment.update(env)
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
    if result.returncode != 0:
        raise SystemExit(f"ycode failed ({result.returncode}):\n{result.stderr[-4000:]}")
    return result


def check_rows(path, profile, expected, what):
    rows = decode_rows(path, profile, len(KEYS))
    for key, actual in zip(KEYS, rows):
        if not re.fullmatch(expected[key], actual):
            raise SystemExit(f"{what}: row {key} reads {actual!r}, expected {expected[key]!r} ({path})")
    print(f"{what}: {' | '.join(rows)}")


def check_lines(stderr, what, present=()):
    for wanted in present:
        if wanted not in stderr:
            raise SystemExit(f"{what}: missing {wanted!r} in:\n{stderr[-4000:]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=["iphone", "iphone-se"], default="iphone")
    parser.add_argument(
        "--frames-per-run",
        type=int,
        default=100,
        help="frames per run; the fixture draws about ten frames per second of guest time",
    )
    parser.add_argument(
        "--geolocator-only",
        action="store_true",
        help="the app has no native probe, as one `ycode flutter run` builds: its rows stay empty",
    )
    args = parser.parse_args()
    if args.geolocator_only:
        for expected in (FIXED, ROUTE, GPX, NONE, DENIED):
            expected.update({key: f"{key}-" for key in NATIVE_KEYS})
    args.frames.mkdir(parents=True, exist_ok=True)
    out = args.frames.resolve()
    profile = args.device_profile
    frames = args.frames_per_run
    work = Path(tempfile.mkdtemp(prefix="ycode-location-"))
    try:
        screenshot = out / f"location-{profile}-fixed.ppm"
        result = run(
            args,
            frames,
            {
                "YCODE_LOCATION": "51.5007,-0.1246,12,8",
                "YCODE_LOCATION_AFTER_FIRST_FRAME": "5s:apple",
            },
            screenshot,
        )
        check_rows(screenshot, profile, FIXED, f"{profile} fixed, then Apple")
        check_lines(
            result.stderr,
            "fixed",
            ["Simulated location: 51.5007, -0.1246", "Simulated location changed: Apple"],
        )

        screenshot = out / f"location-{profile}-route.ppm"
        run(args, frames, {}, screenshot, extra=["--location", "city-run"])
        check_rows(screenshot, profile, ROUTE, f"{profile} City Run")

        gpx = work / "walk.gpx"
        gpx.write_text(gpx_text())
        screenshot = out / f"location-{profile}-gpx.ppm"
        run(args, frames, {"YCODE_LOCATION": str(gpx)}, screenshot)
        check_rows(screenshot, profile, GPX, f"{profile} GPX")

        screenshot = out / f"location-{profile}-none.ppm"
        result = run(args, frames // 2, {"YCODE_LOCATION": "none"}, screenshot)
        check_rows(screenshot, profile, NONE, f"{profile} none")
        check_lines(result.stderr, "none", ["Location update failed: kCLErrorDomain error 0"])

        screenshot = out / f"location-{profile}-denied.ppm"
        result = run(
            args,
            frames // 2,
            {"YCODE_LOCATION": "apple", "YCODE_PERMISSIONS": "location=deny"},
            screenshot,
        )
        check_rows(screenshot, profile, DENIED, f"{profile} denied")
        check_lines(result.stderr, "denied", ["Location update failed: kCLErrorDomain error 1"])
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"Location fixture passed on {profile}")


if __name__ == "__main__":
    main()
