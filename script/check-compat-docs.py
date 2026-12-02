#!/usr/bin/env python3
"""Every statement of what Studio supports of an Omnigraph server or CLI is checked against the
one owner, crates/graph_store/src/compat.rs (spec 052): FLOOR, TESTED, CLI_FIRST_RELEASE and
AGENT_CLI_FIRST_RELEASE. Also checks that CI's rows (.github/workflows/compat.yml) and the live
test's (crates/graph_store/tests/live_compat.rs) are the TESTED set (both files must exist), that
the floor's OpenAPI document is the floor release's, and that each statement of the range is present in
full (a half-edited sentence fails, whichever clause of it still reads right).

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
pin = re.search(r'^omnigraph-compiler\s*=.*tag = "v([0-9][^"]*)"', (ROOT / "Cargo.toml").read_text(), re.M)
values = {
    "floor": floor,
    "floor_minor": ".".join(floor.split(".")[:2]),
    "cli": cli,
    "agent": agent,
    "pin": pin.group(1) if pin else sys.exit("Cargo.toml: no omnigraph-compiler tag"),
}

# File and the whole sentence (or table row) it must state, with the values above in it. Matched
# against the file with its white space collapsed, so a line break moves nothing, and in full: a
# sentence half-edited in two places (`puts it in X; it Omnigraph's installer puts in X`) is not
# the sentence, and fails, whatever clause of it still reads right.
STATEMENTS = [
    (
        "AGENTS.md",
        "| Omnigraph HTTP contract | `0.14`, as the `v{pin}` release documents it (`v{floor}` is "
        "the oldest server, `graph_store::compat::FLOOR`) |",
    ),
    ("README.md", "The server needs to run Omnigraph {floor_minor} or later."),
    (
        "docs/development.md",
        "- An Omnigraph server of `v{floor}` or later (HTTP contract 0.14). Studio refuses a "
        "server that speaks another contract, such as Omnigraph 0.13, and its query checks "
        "follow `v{pin}`.",
    ),
    (
        "docs/development.md",
        "- For the servers of the CLI's targets and the sample graph, the `omnigraph` CLI of "
        "`v{cli}` or later; for the agent panel, `v{agent}` or later (`graph_store::compat`). "
        "Omnigraph's installer puts it in `~/.local/bin`:",
    ),
    (
        "docs/deferred-engine-changes.md",
        "Studio's oldest supported server is Omnigraph `v{floor}` (`graph_store::compat::FLOOR`), "
        "the release that fixed HTTP contract 0.14, and Studio changes nothing in the Omnigraph "
        "repository (constitution X).",
    ),
    (
        ".github/workflows/release.yml",
        "Studio connects to an Omnigraph server of v{floor} or later (HTTP contract 0.14); see "
        "the README for connecting and for a sample graph. The servers of your \\`omnigraph\\` "
        "CLI's targets need that CLI at v{cli} or later, and the agent panel at v{agent} or "
        "later.",
    ),
]


def collapse(text):
    return " ".join(text.split())


problems = []
for path, sentence in STATEMENTS:
    text = collapse((ROOT / path).read_text())
    want = collapse(sentence.format(**values))
    if want not in text:
        problems.append("%s does not state, in full: %s" % (path, want))

# CI's rows and the live test's are TESTED. Both files must exist: a deleted workflow or test
# would otherwise switch the check off.
for path, pattern, what in [
    (".github/workflows/compat.yml", r"- \{ tag: v([0-9.]+),", "matrix rows"),
    ("crates/graph_store/tests/live_compat.rs", r'version: "([0-9.]+)",', "rows"),
]:
    file = ROOT / path
    if not file.exists():
        problems.append("%s is missing: it holds the %s TESTED names" % (path, what))
        continue
    rows = re.findall(pattern, file.read_text())
    if rows != tested:
        problems.append("%s's %s %s are not TESTED %s" % (path, what, rows, tested))

# The floor's document is the floor release's.
floor_doc = ROOT / ("crates/graph_client/openapi/floor/omnigraph-%s.json" % floor)
if not floor_doc.exists():
    problems.append("%s is missing: the document of FLOOR %s" % (floor_doc.relative_to(ROOT), floor))
elif '"version": "%s"' % floor not in floor_doc.read_text()[:600]:
    problems.append("%s is not release %s's document" % (floor_doc.relative_to(ROOT), floor))

for problem in problems:
    print(problem)
if problems:
    print("compat.rs is the owner (FLOOR %s, TESTED %s); change the statement to match" % (floor, tested))
    sys.exit(1)
