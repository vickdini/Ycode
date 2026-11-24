"""Check guest networking in a real Flutter app.

The fixture (tests/fixtures/flutter_network.dart and .m) looks up localhost,
makes HTTP and HTTPS requests with dart:io and package:http, and NSURLSession
requests through its native probe, against servers this script starts on
127.0.0.1. It encodes the results as rows of grey cells, as the traits fixture
does. The script runs the app online and with YCODE_NETWORK=off, where
loopback still works but other addresses and names fail as on a device
without connectivity. With --external, the online run also fetches
https://example.com, which needs Internet access.

The HTTPS server's certificate for localhost and 127.0.0.1 is signed by the
test CA in tests/fixtures/network. The app trusts that CA through a
SecurityContext once, and accepts the certificate in badCertificateCallback
once.
"""

import argparse
import http.server
import os
from pathlib import Path
import ssl
import subprocess
import threading

from flutter_counter import read_frame

CELL = 8
COLUMNS = 32
CERTS = Path(__file__).resolve().parent / "fixtures" / "network"

PROFILES = {
    # Logical size, scale, and the top safe area inset in points.
    "iphone": ((390, 844), 3, 47),
    "iphone-se": ((375, 667), 2, 20),
}

LOCAL_ROWS = [
    "dns:127.0.0.1,::1",
    "get:200:hello-ycode",
    "post:201:PING-123",
    "tls:200:secure-ycode",
    "bad:1:200",
]
URLSESSION_ROWS = [
    "url:200:hello-ycode:text/plain",
    "urp:201:PING-123:text/plain",
]
ONLINE = LOCAL_ROWS + ["ext:skip", "unr:skip"] + URLSESSION_ROWS + ["urx:skip"]
EXTERNAL = LOCAL_ROWS + ["ext:200:1", "unr:skip"] + URLSESSION_ROWS + ["urx:200"]
# Without connectivity, names don't resolve, other addresses are unreachable
# (ENETUNREACH), and NSURLSession reports NSURLErrorNotConnectedToInternet.
OFFLINE = LOCAL_ROWS + ["ext:E:lookup", "unr:E:sock51"] + URLSESSION_ROWS + ["urx:-1009"]


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body):
        self.send_response(status)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/hello":
            self.reply(200, b"hello-ycode")
        elif self.path == "/secure":
            self.reply(200, b"secure-ycode")
        elif self.path == "/ca.pem":
            self.reply(200, (CERTS / "ca.pem").read_bytes())
        else:
            self.reply(404, b"not found")

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length)
        if self.path == "/echo":
            self.reply(201, body.upper())
        else:
            self.reply(404, b"not found")


def start_servers():
    plain = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    secure = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(CERTS / "server.pem", CERTS / "server.key")
    secure.socket = context.wrap_socket(secure.socket, server_side=True)
    for server in (plain, secure):
        threading.Thread(target=server.serve_forever, daemon=True).start()
    return plain, secure


def decode_rows(path, profile, count):
    (width, height), scale, top = PROFILES[profile]
    width, height = width * scale, height * scale
    pixels = read_frame(path, width, height)
    rows = []
    for row in range(count):
        decoded = []
        for column in range(COLUMNS):
            x = (CELL + column * CELL + CELL // 2) * scale
            y = (top + CELL + row * CELL + CELL // 2) * scale
            offset = 3 * (y * width + x)
            red, green, blue = pixels[offset : offset + 3]
            if not red == green == blue:
                raise ValueError(f"{path}: row {row} cell {column} is not grey: {(red, green, blue)}")
            if red:
                decoded.append(chr(red))
        rows.append("".join(decoded))
    return rows


def run(args, ports, mode, final):
    env = {key: value for key, value in os.environ.items() if not key.startswith(("YCODE_", "SIMCTL_CHILD_"))}
    env.update(
        YCODE_DEVICE_PROFILE=args.device_profile,
        YCODE_TARGET_FRAMES=str(args.frames_to_render),
        YCODE_SCREENSHOT_PPM=str(final),
        SIMCTL_CHILD_NETWORK_HTTP_PORT=str(ports[0]),
        SIMCTL_CHILD_NETWORK_TLS_PORT=str(ports[1]),
        SIMCTL_CHILD_NETWORK_MODE=mode,
    )
    if mode == "offline":
        env["YCODE_NETWORK"] = "off"
    final.unlink(missing_ok=True)
    subprocess.run(
        [args.ycode.resolve(), "simulate", args.bundle.resolve()],
        env=env,
        check=True,
        timeout=900,
    )


def check(path, profile, expected, what):
    rows = decode_rows(path, profile, len(expected))
    for index, (actual, wanted) in enumerate(zip(rows, expected)):
        if actual != wanted:
            raise ValueError(f"{what}: row {index} reads {actual!r}, expected {wanted!r} ({path})")
    print(f"{what}: {' | '.join(rows)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--device-profile", choices=PROFILES, default="iphone")
    parser.add_argument(
        "--external",
        action="store_true",
        default=os.environ.get("YCODE_TEST_EXTERNAL_NETWORK") == "1",
        help="also fetch https://example.com (default: YCODE_TEST_EXTERNAL_NETWORK=1)",
    )
    parser.add_argument("--frames-to-render", type=int, default=2, help=argparse.SUPPRESS)
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    out = args.frames.resolve()
    profile = args.device_profile

    plain, secure = start_servers()
    ports = (plain.server_address[1], secure.server_address[1])
    try:
        mode = "external" if args.external else "online"
        online = out / f"network-{profile}-{mode}.ppm"
        run(args, ports, mode, online)
        check(online, profile, EXTERNAL if args.external else ONLINE, f"{profile} {mode}")

        offline = out / f"network-{profile}-offline.ppm"
        run(args, ports, "offline", offline)
        check(offline, profile, OFFLINE, f"{profile} offline")
    finally:
        plain.shutdown()
        secure.shutdown()


if __name__ == "__main__":
    main()
