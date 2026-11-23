"""Check the real Flutter counter and restart through Ycode's X11 preview window."""

import argparse
from pathlib import Path
import subprocess
import time

from flutter_counter import COUNTER_MASKS, HEIGHT, WIDTH


def capture(window):
    ppm = subprocess.check_output(
        ["import", "-silent", "-window", window, "-depth", "8", "ppm:-"], timeout=10
    )
    magic, size, levels, pixels = ppm.split(b"\n", 3)
    width, height = map(int, size.split())
    if magic != b"P6" or levels != b"255" or len(pixels) != width * height * 3:
        raise ValueError("Unexpected X11 screenshot format")
    return ppm, width, height, pixels


def locate_counter(width, height, pixels):
    def rgb(x, y):
        offset = (y * width + x) * 3
        return pixels[offset : offset + 3]

    def background(x, y):
        return all(
            abs(actual - expected) <= 6
            for actual, expected in zip(rgb(x, y), (254, 247, 255))
        )

    # The Flutter counter has an uninterrupted background row near mid-screen.
    xs = [x for x in range(width) if background(x, height // 2)]
    if len(xs) < 180:
        return None
    left, right = xs[0], xs[-1]
    screen_width = right - left + 1
    screen_height = round(screen_width * HEIGHT / WIDTH)
    bottom = next(
        (y for y in range(height - 1, height // 2, -1) if background(left + 4, y)),
        None,
    )
    if bottom is None or screen_height > bottom + 1:
        return None
    top = bottom + 1 - screen_height

    def is_ink(x, y):
        pixel = rgb(
            left + round(x * screen_width / WIDTH),
            top + round(y * screen_height / HEIGHT),
        )
        return max(pixel) < 150

    samples = "".join(
        "#" if is_ink(x, y) else "."
        for y in range(1352, 1410, 4)
        for x in range(560, 611, 3)
    )
    errors = [
        sum(
            actual != expected
            for actual, expected in zip(samples, mask.strip().replace("\n", ""))
        )
        for mask in COUNTER_MASKS
    ]
    digit = min(range(len(errors)), key=errors.__getitem__)
    if errors[digit] > 55 or abs(errors[0] - errors[1]) < 12:
        return None
    return digit, (left, top, screen_width, screen_height)


def wait_for_counter(process, window, digit, destination):
    end = time.monotonic() + 300
    last_digit = None
    ppm = None
    while process.poll() is None and time.monotonic() < end:
        ppm, width, height, pixels = capture(window)
        result = locate_counter(width, height, pixels)
        if result:
            last_digit, rect = result
            if last_digit == digit:
                destination.write_bytes(ppm)
                print(f"Flutter desktop preview displayed {digit}", flush=True)
                return rect
        time.sleep(1)
    if ppm is not None:
        destination.write_bytes(ppm)
    raise RuntimeError(f"Expected visible counter {digit}, last detected {last_digit}")


def click(window, x, y):
    subprocess.run(
        ["xdotool", "mousemove", "--window", window, str(x), str(y), "click", "1"],
        check=True,
        timeout=10,
    )


def wait_for_window(process):
    end = time.monotonic() + 30
    while process.poll() is None and time.monotonic() < end:
        search = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--name", "^Ycode Simulator"],
            capture_output=True,
            text=True,
            timeout=10,
        )
        if search.returncode == 0 and search.stdout.strip():
            return search.stdout.splitlines()[-1]
        time.sleep(0.25)
    raise RuntimeError(f"Preview window did not open (exit code {process.poll()}); see ycode.log")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    with (args.output / "ycode.log").open("w") as log:
        process = subprocess.Popen(
            [args.ycode.resolve(), "preview", args.bundle.resolve()],
            stdout=log,
            stderr=subprocess.STDOUT,
        )
        try:
            window = wait_for_window(process)
            x, y, width, height = wait_for_counter(
                process, window, 0, args.output / "initial.ppm"
            )
            click(window, x + round(width * 346 / 390), y + round(height * 800 / 844))
            wait_for_counter(process, window, 1, args.output / "tapped.ppm")
            # Restart app is the second button in the preview toolbar.
            click(window, 151, 12)
            wait_for_counter(process, window, 0, args.output / "restarted.ppm")
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
