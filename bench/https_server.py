#!/usr/bin/env python3
"""A small local HTTPS server for the fetch benchmark and manual checks.

    bench/https_server.py --cert DIR --port 8443

Generates a throwaway CA and a localhost certificate in DIR (with openssl)
if they are not there yet. Point sugarbun at the CA with SSL_CERT_FILE and
Deno with --cert. Routes:

    /json            small JSON body
    /echo            echoes method, headers, and body as JSON
    /redirect?to=URL 302 to URL
    /big             2 MiB body (over the 1 MiB cap)
    /slow?ms=N       waits N ms, then answers
"""

import argparse
import json
import os
import ssl
import subprocess
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse


def ensure_certs(d: str) -> tuple[str, str, str]:
    os.makedirs(d, exist_ok=True)
    ca_key, ca, key, csr, crt, ext = (os.path.join(d, n) for n in ("ca.key", "ca.pem", "leaf.key", "leaf.csr", "leaf.pem", "leaf.ext"))
    if not os.path.exists(crt):
        run = lambda *a: subprocess.run(a, check=True, capture_output=True)
        run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", ca_key, "-out", ca, "-days", "30", "-subj", "/CN=sugarbun-bench-ca")
        run("openssl", "req", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", csr, "-subj", "/CN=localhost")
        with open(ext, "w") as f:
            f.write("subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n")
        run("openssl", "x509", "-req", "-in", csr, "-CA", ca, "-CAkey", ca_key, "-CAcreateserial", "-out", crt, "-days", "30", "-extfile", ext)
    return ca, crt, key


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _send(self, status, body: bytes, ctype="application/json", extra=None):
        self.send_response(status)
        self.send_header("content-type", ctype)
        self.send_header("content-length", str(len(body)))
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def _route(self):
        u = urlparse(self.path)
        q = parse_qs(u.query)
        n = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(n) if n else b""
        if u.path == "/json":
            return self._send(200, json.dumps({"items": [1, 2, 3], "ok": True}).encode())
        if u.path == "/echo":
            return self._send(200, json.dumps({"method": self.command, "headers": dict(self.headers.items()), "body": body.decode("utf-8", "replace")}).encode())
        if u.path == "/redirect":
            return self._send(302, b"", extra={"location": q.get("to", ["/json"])[0]})
        if u.path == "/big":
            return self._send(200, b"x" * (2 * 1024 * 1024), "text/plain")
        if u.path == "/slow":
            time.sleep(int(q.get("ms", ["1000"])[0]) / 1000)
            return self._send(200, b'"slow"')
        return self._send(404, b'{"error":"not found"}')

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = _route


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cert", required=True)
    ap.add_argument("--port", type=int, default=8443)
    a = ap.parse_args()
    ca, crt, key = ensure_certs(a.cert)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(crt, key)
    srv = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    print(f"listening on https://localhost:{a.port} (CA {ca})", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
