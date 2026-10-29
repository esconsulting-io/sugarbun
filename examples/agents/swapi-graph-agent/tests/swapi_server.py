"""A local HTTPS Star Wars API from recorded records (fixtures/swapi.json).

Under ``/api`` it answers like swapi.dev: ``/api/people/1/`` is a record, and
``/api/people/?search=sky&page=2`` is a page of ten with ``count``, ``next``,
and ``results``. Under ``/info/api`` it answers like swapi.info: a list is
one array, and ``search`` is ignored. The records keep their swapi.dev URLs,
so a tool that fetched a record's URL as is (instead of moving it onto its
own base) would be refused by the grant.
"""

from __future__ import annotations

import json
import re
import ssl
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import trustme

DATA = json.loads((Path(__file__).parent / "fixtures" / "swapi.json").read_text())
BY_ID = {k: {int(r["url"].rstrip("/").rsplit("/", 1)[1]): r for r in v} for k, v in DATA.items()}
PAGE = 10
ROUTE = re.compile(r"^/(info/)?api/(people|planets|films|species|starships|vehicles)/?(?:(\d+)/?)?$")


class SwapiServer:
    def __init__(self, tmp: Path):
        ca = trustme.CA()
        cert = ca.issue_cert("localhost")
        self.ca_file = tmp / "swapi-ca.pem"
        ca.cert_pem.write_to_path(str(self.ca_file))
        ctx = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
        cert.configure_cert(ctx)
        self.requests: list[str] = []
        server = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_GET(self):
                server.requests.append(self.path)
                status, body = server.answer(self.path)
                data = json.dumps(body).encode()
                self.send_response(status)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.httpd.daemon_threads = True
        self.httpd.socket = ctx.wrap_socket(self.httpd.socket, server_side=True)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()

    @property
    def base(self) -> str:
        """swapi.dev-style API base."""
        return f"https://localhost:{self.port}/api"

    @property
    def info_base(self) -> str:
        """swapi.info-style API base."""
        return f"https://localhost:{self.port}/info/api"

    def answer(self, path: str) -> tuple[int, object]:
        u = urlsplit(path)
        m = ROUTE.match(u.path)
        if not m:
            return 404, {"detail": "Not found"}
        info, kind, rid = m.groups()
        if rid:
            rec = BY_ID[kind].get(int(rid))
            return (200, rec) if rec else (404, {"detail": "Not found"})
        if info:
            return 200, DATA[kind]
        q = parse_qs(u.query)
        needle = q.get("search", [""])[0].lower()
        hits = [r for r in DATA[kind] if needle in (r.get("name") or r.get("title", "")).lower()]
        page = int(q.get("page", ["1"])[0])
        start = (page - 1) * PAGE
        nxt = None
        if start + PAGE < len(hits):
            # Like swapi.dev: absolute links on the real host.
            nxt = f"https://swapi.dev/api/{kind}/?search={needle}&page={page + 1}"
        return 200, {"count": len(hits), "next": nxt, "previous": None, "results": hits[start:start + PAGE]}

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()
