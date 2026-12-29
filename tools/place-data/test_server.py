#!/usr/bin/env python3
"""Test-only HTTPS file server on 127.0.0.1 with request logging and switchable faults.

MODEFILE holds one of: ok | fail | truncate | corrupt | redirect | ratelimit | stall:<bytes> |
slow:<bytes per second> | slowfail:<bytes per second>, optionally followed by a space and a file
name prefix the fault applies to. It is read again for every request. Port 0 picks a free port.
"""

import argparse
import http.server
from pathlib import Path
import ssl
import time

# A redirect points to the same file with this query, so a client that follows it would succeed.
REDIRECTED = "?redirected"


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def note(self, text):
        with open(self.server.log_file, "a", encoding="utf-8") as out:
            out.write(f"{time.strftime('%FT%TZ', time.gmtime())} {text}\n")

    def log_message(self, *args):
        pass

    def do_GET(self):
        headers = "; ".join(f"{k}: {v}" for k, v in self.headers.items())
        body = self.headers.get("Content-Length", "0")
        name = self.path.lstrip("/").removesuffix(REDIRECTED)
        mode, _, prefix = self.server.mode_file.read_text().strip().partition(" ")
        if not name.startswith(prefix) or self.path.endswith(REDIRECTED):
            mode = "ok"
        self.note(f"GET {self.path!r} body={body} mode={mode} headers=[{headers}]")
        target = self.server.root / name
        if mode == "fail":
            self.send_empty(500)
        elif mode == "ratelimit":
            self.send_empty(429)
        elif "/" in name or not target.is_file():
            self.send_empty(404)
        elif mode == "redirect":
            self.send_empty(302, f"/{name}{REDIRECTED}")
        else:
            self.send_file(mode, target.read_bytes())

    def send_empty(self, status, location=None):
        self.send_response(status)
        if location:
            self.send_header("Location", location)
        self.send_header("Content-Length", "0")
        self.send_header("Connection", "close")
        self.end_headers()
        self.note(f"  -> {status}")

    def send_file(self, mode, data):
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        try:
            sent = self.send_body(mode, data)
        except OSError as error:
            self.note(f"  -> client gone: {type(error).__name__}")
            return
        self.note(f"  -> 200 sent {sent} of {len(data)} bytes")

    def send_body(self, mode, data):
        """Write the body as the mode demands and return the number of bytes sent."""
        kind, _, value = mode.partition(":")
        if kind == "truncate":
            data = data[: len(data) // 2]
        elif kind == "corrupt":
            data = data[:-1] + bytes([data[-1] ^ 1]) if data else data
        elif kind == "stall":
            data = data[: int(value)]
            self.wfile.write(data)
            self.wfile.flush()
            # Keep the connection open until the client gives up.
            while self.connection.recv(1024):
                pass
            return len(data)
        elif kind in ("slow", "slowfail"):
            # slowfail stops at half of the file, so the download fails late.
            step = max(1, int(value) // 5)
            end = len(data) // 2 if kind == "slowfail" else len(data)
            for start in range(0, end, step):
                self.wfile.write(data[start:min(end, start + step)])
                self.wfile.flush()
                time.sleep(0.2)
            return end
        self.wfile.write(data)
        return len(data)


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = True


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("root", type=Path, help="directory to serve")
    parser.add_argument("cert", help="certificate in PEM format")
    parser.add_argument("key", help="private key in PEM format")
    parser.add_argument("mode_file", metavar="modefile", type=Path)
    parser.add_argument("log_file", metavar="log", type=Path)
    parser.add_argument("port", type=int)
    args = parser.parse_args()
    server = Server(("127.0.0.1", args.port), Handler)
    server.root, server.mode_file, server.log_file = args.root, args.mode_file, args.log_file
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(args.cert, args.key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    print(f"ready on 127.0.0.1:{server.server_address[1]}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
