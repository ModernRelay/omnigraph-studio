#!/usr/bin/env python3
"""The scripts that serve Studio's development and measuring graphs (script/dev-server,
dense-server, cards-server, dev-sign-in) write their clusters directly. Omnigraph 0.16 and later
deny a direct write to a cluster graph that names no actor, so each `cluster apply` and `load`
names one with `--as` (agent stress test, 2026-12-17: script/dense-server's load named none, and
the server never started). A script whose generator needs Python modules beyond the standard
library checks for them before it writes anything (script/cards-server stopped on an ImportError
after applying its cluster).

    python3 script/test_dev_servers.py
"""

import pathlib
import re
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent
SERVERS = ["dev-server", "dense-server", "cards-server", "dev-sign-in"]
# The generators each server runs, and the modules beyond the standard library they import.
GENERATORS = {"cards-server": "cards-graph.py", "dense-server": "dense-graph.py", "dev-server": "dev-seed.py"}
STANDARD = {
    "argparse", "base64", "bisect", "hashlib", "io", "itertools", "json", "math", "os",
    "pathlib", "random", "re", "string", "struct", "sys", "textwrap", "zlib", "datetime",
    "collections", "functools", "uuid",
}


def commands(text):
    """Each command line, continuations joined, comments left out."""
    joined = re.sub(r"\\\n\s*", " ", text)
    return [line.strip() for line in joined.splitlines() if line.strip() and not line.strip().startswith("#")]


class DevServers(unittest.TestCase):
    def test_every_direct_write_names_its_actor(self):
        for name in SERVERS:
            for line in commands((SCRIPT / name).read_text()):
                if re.search(r"\b(cluster apply|load) --", line) and "quietly" in line:
                    with self.subTest(script=name, line=line):
                        self.assertRegex(line, r"--as\s+\S+", f"{name} writes as no actor")

    def test_a_generators_modules_are_checked_before_anything_is_written(self):
        for name, generator in GENERATORS.items():
            imported = set()
            # The modules it imports at its top: one imported inside a function is optional
            # (cards-graph.py reads HEIC only where pillow_heif is installed).
            for line in (SCRIPT / generator).read_text().splitlines():
                match = re.match(r"(?:import|from)\s+([\w.,\s]+?)(?:\s+import\b.*)?$", line)
                if match:
                    for part in match.group(1).split(","):
                        imported.add(part.split()[0].split(".")[0])
            needed = sorted(module for module in imported - STANDARD if module)
            if not needed:
                continue
            text = (SCRIPT / name).read_text()
            first_write = min(text.find("quietly cluster"), text.find("quietly load"))
            for module in needed:
                with self.subTest(script=name, module=module):
                    asked = text.find(f"import {module}")
                    if asked < 0:
                        asked = text.find(f", {module}")
                    self.assertGreaterEqual(asked, 0, f"{name} never checks for {module}")
                    self.assertLess(asked, first_write, f"{name} checks for {module} after it writes")


if __name__ == "__main__":
    unittest.main()
