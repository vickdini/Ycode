"""Writes the animated images of the animated-images fixture into
flutter_animated_images.dart, between its `// BEGIN IMAGES` and `// END IMAGES`
lines, as base64 strings.

The GIF and APNG containers are written here byte by byte so that each frame
keeps exactly the rectangle, disposal, and blending it is meant to test
(encoders such as Pillow's crop and re-dispose frames on their own). The WebP
frames' VP8L bitstreams come from Pillow, which must be installed; the
container around them is written here too.

    target/compare-venv/bin/python tests/fixtures/make_animated_images.py

Each image is 40×40 pixels in 20×20 quarters. The finite ones end on a frame
whose quarters show what disposal and blending left behind:

  gif   (plays once) red; then blue top left, restored to the background
        (transparent); then green bottom right. Ends: clear, red, red, green.
  webp  (plays once) red with the bottom right clear; then half-transparent blue blended over the top
        left (purple), disposed to the background; then green bottom right,
        not blended. Ends: clear, red, red, green.
  apng  (plays once) red; then half-transparent blue blended over the top
        left, disposed to the previous frame; then half-transparent white
        blended over the top right (pink); then green bottom right, replacing.
        Ends: red, pink, red, green.
  clock (loops forever) four whole-image colours, shown for 100, 200, 300 and
        400 ms: red, green, blue, yellow.
"""

import base64
import io
import re
import struct
import zlib
from pathlib import Path

from PIL import Image

SIZE = 40
HALF = 20
RED = (255, 0, 0, 255)
GREEN = (0, 200, 0, 255)
BLUE = (0, 0, 255, 255)
YELLOW = (255, 220, 0, 255)
BLUE_HALF = (0, 0, 255, 128)
WHITE_HALF = (255, 255, 255, 128)


# ------------------------------------------------------------------ GIF


def lzw(indices, min_code_size):
    """GIF's variable-length LZW, emitting a clear code whenever the table fills."""
    clear, end = 1 << min_code_size, (1 << min_code_size) + 1
    out, bits, nbits = bytearray(), 0, 0

    def emit(code, size):
        nonlocal bits, nbits
        bits |= code << nbits
        nbits += size
        while nbits >= 8:
            out.append(bits & 0xFF)
            bits >>= 8
            nbits -= 8

    def reset():
        return {bytes([i]): i for i in range(clear)}, end + 1, min_code_size + 1

    table, next_code, size = reset()
    emit(clear, size)
    prefix = b""
    for index in indices:
        candidate = prefix + bytes([index])
        if candidate in table:
            prefix = candidate
            continue
        emit(table[prefix], size)
        if next_code < 4096:
            table[candidate] = next_code
            next_code += 1
            if next_code > (1 << size) and size < 12:
                size += 1
        else:
            emit(clear, size)
            table, next_code, size = reset()
        prefix = bytes([index])
    if prefix:
        emit(table[prefix], size)
    emit(end, size)
    if nbits:
        out.append(bits & 0xFF)
    return bytes(out)


def sub_blocks(data):
    return b"".join(bytes([len(data[i:i + 255])]) + data[i:i + 255] for i in range(0, len(data), 255)) + b"\0"


def gif(frames, loops):
    """frames: (x, y, w, h, palette index, delay ms, disposal). Index 0 is transparent."""
    palette = [(0, 0, 0), RED[:3], GREEN[:3], BLUE[:3], YELLOW[:3], (0, 0, 0), (0, 0, 0), (0, 0, 0)]
    out = bytearray(b"GIF89a")
    out += struct.pack("<HHBBB", SIZE, SIZE, 0xF2, 0, 0)  # global table of 8 colours
    out += b"".join(bytes(c) for c in palette)
    if loops is not None:
        out += b"\x21\xFF\x0BNETSCAPE2.0\x03\x01" + struct.pack("<H", loops) + b"\0"
    for x, y, w, h, colour, delay, disposal in frames:
        out += b"\x21\xF9\x04" + bytes([disposal << 2 | 1]) + struct.pack("<H", delay // 10) + b"\0\0"
        out += b"\x2C" + struct.pack("<HHHHB", x, y, w, h, 0)
        out += b"\x03" + sub_blocks(lzw([colour] * (w * h), 3))
    out += b"\x3B"
    return bytes(out)


# ------------------------------------------------------------------ APNG


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def rgba_rows(w, h, colour):
    return zlib.compress(b"".join(b"\0" + bytes(colour) * w for _ in range(h)))


def apng(frames, plays):
    """frames: (x, y, w, h, colour, delay ms, dispose_op, blend_op); the first fills the image."""
    out = bytearray(b"\x89PNG\r\n\x1a\n")
    out += chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0))
    out += chunk(b"acTL", struct.pack(">II", len(frames), plays))
    sequence = 0
    for number, (x, y, w, h, colour, delay, dispose, blend) in enumerate(frames):
        out += chunk(b"fcTL", struct.pack(">IIIIIHHBB", sequence, w, h, x, y, delay, 1000, dispose, blend))
        sequence += 1
        data = rgba_rows(w, h, colour)
        if number == 0:
            out += chunk(b"IDAT", data)
        else:
            out += chunk(b"fdAT", struct.pack(">I", sequence) + data)
            sequence += 1
    out += chunk(b"IEND", b"")
    return bytes(out)


# ------------------------------------------------------------------ WebP


def riff_chunk(kind, data):
    pad = b"\0" if len(data) % 2 else b""
    return kind + struct.pack("<I", len(data)) + data + pad


def vp8l(w, h, colour, clear=None):
    """A lossless bitstream of one colour, with the `clear` box (x0, y0, x1, y1) transparent."""
    image = Image.new("RGBA", (w, h), colour)
    if clear:
        image.paste((0, 0, 0, 0), clear)
    buffer = io.BytesIO()
    image.save(buffer, "WEBP", lossless=True, exact=True)
    data = buffer.getvalue()
    start = data.index(b"VP8L")
    length = struct.unpack("<I", data[start + 4:start + 8])[0]
    return riff_chunk(b"VP8L", data[start + 8:start + 8 + length])


def u24(value):
    return struct.pack("<I", value)[:3]


def webp(frames, loops):
    """frames: (x, y, w, h, colour, delay ms, dispose to background, blend, clear box or None)."""
    body = riff_chunk(b"VP8X", bytes([0x12, 0, 0, 0]) + u24(SIZE - 1) + u24(SIZE - 1))  # animation, alpha
    body += riff_chunk(b"ANIM", b"\0\0\0\0" + struct.pack("<H", loops))
    for x, y, w, h, colour, delay, dispose, blend, clear in frames:
        flags = (0 if blend else 2) | (1 if dispose else 0)
        header = u24(x // 2) + u24(y // 2) + u24(w - 1) + u24(h - 1) + u24(delay) + bytes([flags])
        body += riff_chunk(b"ANMF", header + vp8l(w, h, colour, clear))
    return b"RIFF" + struct.pack("<I", 4 + len(body)) + b"WEBP" + body


def images():
    # GIF disposal: 1 keeps the frame, 2 restores its rectangle to the background.
    gif_once = gif([
        (0, 0, SIZE, SIZE, 1, 300, 1),
        (0, 0, HALF, HALF, 3, 300, 2),
        (HALF, HALF, HALF, HALF, 2, 300, 1),
    ], loops=None)
    # Skia takes an animated WebP's alpha type from its first frame and Flutter
    # decodes every frame with it, so an opaque first frame makes a later frame
    # with transparency fail ("Could not getPixels for frame 2") on iOS too.
    # The first frame therefore leaves the bottom right quarter clear.
    webp_once = webp([
        (0, 0, SIZE, SIZE, RED, 300, False, False, (HALF, HALF, SIZE, SIZE)),
        (0, 0, HALF, HALF, BLUE_HALF, 300, True, True, None),
        (HALF, HALF, HALF, HALF, GREEN, 300, False, False, None),
    ], loops=1)
    # APNG dispose_op: 0 none, 1 background, 2 previous; blend_op: 0 source, 1 over.
    apng_once = apng([
        (0, 0, SIZE, SIZE, RED, 300, 0, 0),
        (0, 0, HALF, HALF, BLUE_HALF, 300, 2, 1),
        (HALF, 0, HALF, HALF, WHITE_HALF, 300, 0, 1),
        (HALF, HALF, HALF, HALF, GREEN, 300, 0, 0),
    ], plays=1)
    clock = gif([
        (0, 0, SIZE, SIZE, 1, 100, 1),
        (0, 0, SIZE, SIZE, 2, 200, 1),
        (0, 0, SIZE, SIZE, 3, 300, 1),
        (0, 0, SIZE, SIZE, 4, 400, 1),
    ], loops=0)
    return dict(gifOnce=gif_once, webpOnce=webp_once, apngOnce=apng_once, clockGif=clock)


def main():
    dart = Path(__file__).with_name("flutter_animated_images.dart")
    lines = [f"const {name} = '{base64.b64encode(data).decode()}';" for name, data in images().items()]
    source = dart.read_text()
    source = re.sub(r"(// BEGIN IMAGES\n).*?(// END IMAGES)", lambda m: m.group(1) + "\n".join(lines) + "\n" + m.group(2),
                    source, flags=re.S)
    dart.write_text(source)
    print(f"wrote {len(lines)} images into {dart}")


if __name__ == "__main__":
    main()
