#!/usr/bin/env python3
"""script/measure-cards reads what the snapshot tool prints and what script/latency-proxy.py
logs; script/cards-graph.py writes load files a server accepts. This checks both without a
server: the harness's parsers against lines the tool printed, the proxy log's tallies against a
small log, and (where Pillow and NumPy are installed) the generator's load files against the
limits a server enforces: 8,000 rows and 24 MiB of decoded Blob input a file, one type a file.

    python3 script/test_measure_cards.py
"""

import importlib.machinery
import importlib.util
import json
import os
import pathlib
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent


def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(ROOT / "script" / path))
    spec = importlib.util.spec_from_loader(name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


MEASURE = load("measure_cards", "measure-cards")

STDERR = """snapshot data: /tmp/x
rss table: resident 405076 kB, peak 419120 kB
fill open: first card 27 ms, first image 152 ms, first screen 269 ms (screen filled), settled 360 ms | 13 frames, slowest 2ms
cards filled: CardsStats { rows: 200, placed: 48, covers: 48, held: 3853524, peak_held: 3853524, reads_in_flight: 0, peak_reads_in_flight: 4, reads_started: 50, reads_dropped: 0, stalled: false, columns: 4, content_height: 1809.6, shortest: 1591.2, screen: 758.0, exhausted: false }
idle 2000 ms: cpu 12.0ms = 0.6% of one core
measure (scroll): frames over 16.7 ms: 2 of 300, over 33 ms: 1, over 100 ms: 0
measure (scroll): 300 frames, median 3.16ms, p90 4.30ms, p95 4.33ms, p99 4.67ms, max 5.38ms | cpu median 0.00ns
resize 700x800: frames 2.9ms, 2.4ms, 2.4ms, 3.2ms, 2.2ms, 3.7ms
"""


class Parse(unittest.TestCase):
    def test_what_the_snapshot_tool_prints(self):
        out = MEASURE.parse(STDERR)
        self.assertEqual(out["fill"]["first_screen"], "269 ms")
        self.assertEqual(out["fill"]["first_card"], "27 ms")
        self.assertEqual(out["fill"]["why"], "screen filled")
        self.assertEqual(out["rss"]["table"], {"resident_mb": 395, "peak_mb": 409})
        stats = out["cards"]["filled"]
        self.assertEqual((stats["placed"], stats["held"], stats["stalled"]), (48, 3853524, False))
        self.assertEqual(stats["content_height"], 1809.6)
        self.assertEqual(out["idle"], [0.6])
        scroll = out["measure"][0]
        self.assertEqual((scroll["over16"], scroll["frames"], scroll["p99"]), (2, 300, "4.67ms"))
        self.assertIn("700x800", out["resize"])

    def test_the_proxy_log_counts_only_what_follows_the_mark(self):
        rows = [
            {"t": 0, "method": "HEAD", "path": "/graphs/g/blob?type=T&id=a", "range": None, "inflight": 1, "bytes": 0, "status": 200, "client_gone": False},
            {"t": 1, "method": "GET", "path": "/__mark_cards", "range": None, "inflight": 1, "bytes": 0, "status": 404, "client_gone": False},
            {"t": 2, "method": "HEAD", "path": "/graphs/g/blob?type=T&id=b", "range": None, "inflight": 2, "bytes": 0, "status": 200, "client_gone": False},
            {"t": 3, "method": "GET", "path": "/graphs/g/blob?type=T&id=b", "range": "bytes=0-9", "inflight": 3, "bytes": 10, "status": 206, "client_gone": False},
            {"t": 4, "method": "GET", "path": "/graphs/g/blob?type=T&id=b", "range": "bytes=0-9", "inflight": 1, "bytes": 10, "status": 206, "client_gone": True},
            {"t": 5, "method": "POST", "path": "/graphs/g/query", "range": None, "inflight": 1, "bytes": 1048576, "status": 200, "client_gone": False},
        ]
        with tempfile.NamedTemporaryFile("w", suffix=".log", delete=False) as log:
            log.write("\n".join(json.dumps(row) for row in rows))
        try:
            wire = MEASURE.wire(log.name)
        finally:
            os.unlink(log.name)
        self.assertEqual((wire["heads"], wire["range_reads"], wire["cells"]), (1, 2, 1))
        self.assertEqual((wire["dropped_by_client"], wire["repeats"], wire["peak_blob_inflight"]), (1, 1, 3))
        self.assertEqual(wire["requests"], 4)


class Generator(unittest.TestCase):
    def test_load_files_fit_what_a_server_takes(self):
        try:
            gen = load("cards_graph", "cards-graph.py")
        except ModuleNotFoundError:
            self.skipTest("Pillow and NumPy are not installed")
        with tempfile.TemporaryDirectory() as tmp:
            out = gen.Chunks(tmp)
            for i in range(20_000):
                out.write(gen.row("Sparse", i) + "\n")
            for i in range(300):
                out.write(gen.row("Photo", i, attachment=b"x" * 200_000) + "\n")
            out.close()
            files = sorted(pathlib.Path(tmp).glob("chunk-*.jsonl"))
            seen = []
            for path in files:
                lines = [json.loads(line) for line in path.read_text().splitlines()]
                self.assertLessEqual(len(lines), 8000)
                self.assertEqual(len({line["type"] for line in lines}), 1, "one type a file")
                decoded = sum(len(line["data"].get("attachment", "")) * 3 // 4 for line in lines)
                self.assertLessEqual(decoded, 24 * 1024 * 1024)
                seen.append((lines[0]["type"], len(lines)))
            self.assertEqual(sum(n for kind, n in seen if kind == "Sparse"), 20_000)
            self.assertEqual(sum(n for kind, n in seen if kind == "Photo"), 300)


if __name__ == "__main__":
    unittest.main()
