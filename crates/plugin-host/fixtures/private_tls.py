"""Test private-address authorization and real TLS; optionally use a LAN interface."""
import ipaddress
import json
import os
from pathlib import Path
import ssl
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


ip = ipaddress.IPv4Address(sys.argv[1] if len(sys.argv) > 1 else "192.168.10.20")
bind = str(ip) if len(sys.argv) > 1 else "127.0.0.1"
if not any(ip in ipaddress.ip_network(net) for net in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
    raise SystemExit("Pass a local RFC1918 address")
calls = []


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def handle_request(self):
        if self.client_address[0] != bind or self.headers.get("Authorization") != "pilot-secret-sentinel":
            self.send_error(403)
            return
        calls.append((self.command, self.path))
        if self.command == "POST":
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if body["date"] != "2099-12-13T10:00:00.000Z":
                calls.append(("invalid", "date"))
                self.send_error(400)
                return
            if len(calls) == 4:
                # Close after consuming the entire write, without acknowledging.
                return
            reply = [{"postId": "post-example", "integration": "channel-a"}]
        elif len(calls) == 5:
            self.send_response(307)
            self.send_header("Location", "/unexpected")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        else:
            reply = [{"id": "channel-a", "identifier": "example", "disabled": False}]
        payload = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(payload)

    do_GET = do_POST = handle_request


with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer((bind, 0), Fixture) as server:
    cert, key = Path(tmp) / "cert.pem", Path(tmp) / "key.pem"
    subprocess.run(["openssl", "req", "-x509", "-nodes", "-newkey", "rsa:2048",
                    "-days", "1", "-subj", "/CN=pilot", "-addext", f"subjectAltName=IP:{bind}",
                    "-addext", "basicConstraints=CA:FALSE", "-out", cert, "-keyout", key],
                   check=True, capture_output=True)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        subprocess.run(["cargo", "test", "--locked", "-p", "wormation-plugin-host", "--lib",
                        "installed_pilot_requests", "--", "--include-ignored"], check=True,
                       env={**os.environ, "WORMATION_PILOT_TLS": f"{ip}:{server.server_port}",
                            "WORMATION_PILOT_BIND": bind,
                            "WORMATION_PILOT_CERT": str(cert),
                            "WORMATION_PILOT_DIR": str(Path("../_plugins").resolve())})
    finally:
        server.shutdown()
        print("Observed requests:", calls, flush=True)
    read = ("GET", "/team/api/integrations")
    write = ("POST", "/team/api/posts")
    assert calls == [read, write, read, write, read], calls
    print("Private TLS: three preflights, two writes, no retry or redirect")
