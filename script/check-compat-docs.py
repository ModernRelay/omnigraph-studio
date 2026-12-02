#!/usr/bin/env python3
"""Every statement of what Studio supports of an Omnigraph server or CLI is checked against the
one owner, crates/graph_store/src/compat.rs (spec 052): FLOOR, TESTED, CLI_FIRST_RELEASE and
AGENT_CLI_FIRST_RELEASE. Also checks that CI's rows (.github/workflows/compat.yml) and the live
test's (crates/graph_store/tests/live_compat.rs) are the TESTED set, where those files exist.

Exits 1 and says which statement to change. Change compat.rs first, then the prose.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
COMPAT = (ROOT / "crates/graph_store/src/compat.rs").read_text()


def const(name):
    found = re.search(r'pub const %s: &str = "([^"]+)";' % name, COMPAT)
    if not found:
        sys.exit("compat.rs: no const %s" % name)
    return found.group(1)


floor = const("FLOOR")
cli = const("CLI_FIRST_RELEASE")
agent = const("AGENT_CLI_FIRST_RELEASE")
tested_text = re.search(r"pub const TESTED: &\[&str\] = &\[([^\]]*)\]", COMPAT)
tested = re.findall(r'"([^"]+)"', tested_text.group(1)) if tested_text else sys.exit("no TESTED")
values = {
    "floor": re.escape(floor),
    "floor_minor": re.escape(".".join(floor.split(".")[:2])),
    "cli": re.escape(cli),
    "agent": re.escape(agent),
}

# File, and a pattern that must match, with the values above in it.
STATEMENTS = [
    ("AGENTS.md", r"`v{floor}` is the oldest server"),
    ("README.md", r"Omnigraph {floor_minor} or later"),
    ("docs/development.md", r"server of `v{floor}` or later"),
    ("docs/development.md", r"CLI of `v{cli}` or\n  later; for the agent panel, `v{agent}` or later"),
    ("docs/deferred-engine-changes.md", r"oldest supported server is Omnigraph `v{floor}`"),
    (".github/workflows/release.yml", r"Omnigraph server of v{floor} or later"),
    (".github/workflows/release.yml", r"targets need that CLI at v{cli} or later, and the agent panel at v{agent} or later"),
]

problems = []
for path, pattern in STATEMENTS:
    text = (ROOT / path).read_text()
    if not re.search(pattern.format(**values), text):
        problems.append("%s does not state compat.rs's range (expected /%s/)" % (path, pattern))

workflow = ROOT / ".github/workflows/compat.yml"
if workflow.exists():
    rows = re.findall(r"- \{ tag: v([0-9.]+),", workflow.read_text())
    if rows != tested:
        problems.append("compat.yml's matrix rows %s are not TESTED %s" % (rows, tested))
live = ROOT / "crates/graph_store/tests/live_compat.rs"
if live.exists():
    rows = re.findall(r'version: "([0-9.]+)",', live.read_text())
    if rows != tested:
        problems.append("live_compat.rs's rows %s are not TESTED %s" % (rows, tested))

for problem in problems:
    print(problem)
if problems:
    print("compat.rs is the owner (FLOOR %s, TESTED %s); change the statement to match" % (floor, tested))
    sys.exit(1)
