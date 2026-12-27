#!/usr/bin/env python3
"""The declarations proxy adds the agreed maps to a catalog and touches nothing else (spec 064)."""

import importlib.util
import json
import pathlib
import threading
import unittest
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

spec = importlib.util.spec_from_file_location(
    "proxy", pathlib.Path(__file__).resolve().parent / "catalog-declarations-proxy.py"
)
proxy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proxy)

CATALOG = {"queries": [{"name": "a", "params": []}, {"name": "b", "mutation": True}]}
FILE = {"a": {"row_nodes": {"t.slug": "Task"}, "param_nodes": {"slug": "Task"}}, "ghost": {"row_nodes": {}}}


class Upstream(BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps(CATALOG if self.path.endswith("/queries") else {"path": self.path}).encode()
        self.send_response(200)
        self.send_header("omnigraph-http-api", "0.14")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


class Declarations(unittest.TestCase):
    def test_a_listed_query_gains_its_maps_and_others_stay(self):
        out = proxy.declare(CATALOG, FILE)
        self.assertEqual(out["queries"][0]["row_nodes"], {"t.slug": "Task"})
        self.assertEqual(out["queries"][0]["param_nodes"], {"slug": "Task"})
        self.assertEqual(out["queries"][1], CATALOG["queries"][1])
        self.assertNotIn("row_nodes", CATALOG["queries"][0], "the input is not changed")

    def test_what_is_not_a_catalog_is_left_alone(self):
        for body in ([], {"queries": 3}, {"other": 1}):
            self.assertEqual(proxy.declare(body, FILE), body)

    def test_only_the_catalog_is_rewritten_and_headers_pass_through(self):
        upstream = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        front = ThreadingHTTPServer(
            ("127.0.0.1", 0), proxy.handler(f"http://127.0.0.1:{upstream.server_port}", FILE)
        )
        for server in (upstream, front):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            base = f"http://127.0.0.1:{front.server_port}"
            with urllib.request.urlopen(f"{base}/graphs/g/queries") as reply:
                self.assertEqual(reply.headers["omnigraph-http-api"], "0.14")
                self.assertEqual(json.load(reply)["queries"][0]["row_nodes"], {"t.slug": "Task"})
            with urllib.request.urlopen(f"{base}/graphs/g/schema") as reply:
                self.assertEqual(json.load(reply), {"path": "/graphs/g/schema"})
        finally:
            for server in (upstream, front):
                server.shutdown()


if __name__ == "__main__":
    unittest.main()
