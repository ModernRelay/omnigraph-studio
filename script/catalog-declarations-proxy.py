#!/usr/bin/env python3
"""Serve a stored-query catalog that declares node bindings, in front of a real server (spec 064).

Omnigraph 0.18.1 and earlier do not say which node type a stored query's parameter or result column
holds the key of; the engine change that will (E68, docs/deferred-engine-changes.md) is not
released. This proxy stands in for it so Studio's reading of that contract can be seen and tested
without a graph of anyone's: every request goes through to the server unchanged, except
`GET /graphs/<id>/queries`, whose entries gain `param_nodes` and `row_nodes` from a JSON file.

    script/catalog-declarations-proxy.py --upstream http://127.0.0.1:8788 --listen 127.0.0.1:8789 \
        [--declarations dev/workflows/declarations.json]

The file maps a query's name to `{"param_nodes": {name: type}, "row_nodes": {column: type}}`.
Values are written to the catalog as they stand, so a file can declare a type that does not exist
or a parameter that is not text, to see Studio refuse it. Nothing here is Omnigraph's own
behavior: it is a fixture of the contract the engine change agreed.
"""

import argparse
import http.client
import json
import pathlib
import re
import sys
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

CATALOG_PATH = re.compile(r"^/graphs/[^/]+/queries/?$")
HOP_BY_HOP = {"connection", "keep-alive", "transfer-encoding", "te", "trailer", "upgrade"}


def declare(catalog, declarations):
    """`catalog` (a decoded `GET /queries` body) with each listed query's declarations added.

    A query the file does not mention is left as the server sent it, and so is a body that is not
    a catalog.
    """
    queries = catalog.get("queries") if isinstance(catalog, dict) else None
    if not isinstance(queries, list):
        return catalog
    out = []
    for entry in queries:
        found = declarations.get(entry.get("name")) if isinstance(entry, dict) else None
        if found:
            entry = {**entry, **{key: found[key] for key in ("param_nodes", "row_nodes") if key in found}}
        out.append(entry)
    return {**catalog, "queries": out}


def handler(upstream, declarations):
    target = urllib.parse.urlsplit(upstream)

    class Proxy(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def forward(self):
            length = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(length) if length else None
            headers = {k: v for k, v in self.headers.items() if k.lower() not in HOP_BY_HOP | {"host"}}
            conn = http.client.HTTPConnection(target.hostname, target.port, timeout=60)
            try:
                conn.request(self.command, self.path, body=body, headers=headers)
                reply = conn.getresponse()
                payload = reply.read()
                status, reply_headers = reply.status, reply.getheaders()
            finally:
                conn.close()
            path = urllib.parse.urlsplit(self.path).path
            if self.command == "GET" and status == 200 and CATALOG_PATH.match(path):
                try:
                    payload = json.dumps(declare(json.loads(payload), declarations)).encode()
                except ValueError:
                    pass
            self.send_response(status)
            for key, value in reply_headers:
                if key.lower() not in HOP_BY_HOP | {"content-length"}:
                    self.send_header(key, value)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = do_HEAD = do_OPTIONS = forward

        def log_message(self, *args):
            pass

    return Proxy


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--upstream", required=True, help="the real server, http://host:port")
    parser.add_argument("--listen", default="127.0.0.1:8789")
    default = pathlib.Path(__file__).resolve().parent.parent / "dev/workflows/declarations.json"
    parser.add_argument("--declarations", type=pathlib.Path, default=default)
    args = parser.parse_args()
    declarations = json.loads(args.declarations.read_text())
    host, _, port = args.listen.rpartition(":")
    server = ThreadingHTTPServer((host, int(port)), handler(args.upstream, declarations))
    print(f"catalog-declarations-proxy: {args.listen} -> {args.upstream}", file=sys.stderr)
    server.serve_forever()


if __name__ == "__main__":
    main()
