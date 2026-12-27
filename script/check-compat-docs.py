#!/usr/bin/env python3
"""Every statement of what Studio supports of an Omnigraph server or CLI is checked against the
one owner, crates/graph_store/src/compat.rs (spec 052): FLOOR and TESTED. Also checks that the
live test's rows (crates/graph_store/tests/live_compat.rs) are the TESTED set, that CI's range
(.github/workflows/compat.yml) starts at FLOOR and its managed pin is one of TESTED (both files
must exist), that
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
tested_text = re.search(r"pub const TESTED: &\[&str\] = &\[([^\]]*)\]", COMPAT)
tested = re.findall(r'"([^"]+)"', tested_text.group(1)) if tested_text else sys.exit("no TESTED")
pin = re.search(r'^omnigraph-compiler\s*=.*tag = "v([0-9][^"]*)"', (ROOT / "Cargo.toml").read_text(), re.M)
values = {
    "floor": floor,
    "floor_minor": ".".join(floor.split(".")[:2]),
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
        "the oldest server, `graph_store::compat::FLOOR`); `1`, which no release speaks yet "
        "(`graph_store::compat::UNRELEASED`, spec 065) |",
    ),
    ("README.md", "The server needs to run Omnigraph {floor_minor} or later."),
    (
        "docs/development.md",
        "- An Omnigraph server of `v{floor}` or later (HTTP contract 0.14, or 1 for a build of "
        "Omnigraph's main, spec 065). Studio refuses a server that speaks another contract, "
        "such as Omnigraph 0.13, and its query checks follow `v{pin}`.",
    ),
    (
        "docs/development.md",
        "- For the sample graph, the `omnigraph` CLI of `v{floor}` or later "
        "(`graph_store::compat`). Omnigraph's installer puts it in `~/.local/bin`:",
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
        "the README for connecting and for a sample graph.",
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

# The live test's rows are TESTED. CI's range starts at the floor, and the managed pin it records
# is one of TESTED. Both files must exist: a deleted workflow or test would otherwise switch the
# check off.
live = ROOT / "crates/graph_store/tests/live_compat.rs"
if live.exists():
    live_text = live.read_text()
    table = re.search(r"const ROWS: &\[Row\] = &\[(.*?)\n\];", live_text, re.S)
    rows = re.findall(r'version: "([0-9.]+)",', table.group(1) if table else "")
    if rows != tested:
        problems.append("%s's rows %s are not TESTED %s" % (live.relative_to(ROOT), rows, tested))
else:
    problems.append("%s is missing: its rows are the TESTED names" % live.relative_to(ROOT))

# The builds no release carries (spec 065): the live test names the same ones, and each has its
# contract's OpenAPI document, named for its commit.
unreleased = re.search(r"pub const UNRELEASED: &\[Unreleased\] = &\[(.*?)\n\];", COMPAT, re.S)
builds = re.findall(
    r'version: "([^"]+)",\s*source: "[^"]+",\s*commit: "([^"]+)"', unreleased.group(1) if unreleased else ""
)
if not builds:
    problems.append("compat.rs lists no UNRELEASED build, or in a shape this check does not read")
if live.exists():
    table = re.search(r"const UNRELEASED: &\[Row\] = &\[(.*?)\];", live_text, re.S)
    named = re.findall(r'version: "([0-9.]+)",', table.group(1) if table else "")
    if named != [version for version, _ in builds]:
        problems.append(
            "%s's UNRELEASED rows %s are not compat.rs's %s"
            % (live.relative_to(ROOT), named, [version for version, _ in builds])
        )
for version, commit in builds:
    document = ROOT / ("crates/graph_client/openapi/contract-1/omnigraph-%s.json" % commit)
    if not document.exists():
        problems.append("%s is missing: the document of the UNRELEASED build %s" % (document.relative_to(ROOT), version))
    elif '"version": "%s"' % version not in document.read_text()[:600]:
        problems.append("%s is not the document of build %s" % (document.relative_to(ROOT), version))

workflow = ROOT / ".github/workflows/compat.yml"
if workflow.exists():
    text = workflow.read_text()
    for name, check, want in [
        ("MIN_OMNIGRAPH_VERSION", lambda v: v == floor, "FLOOR %s" % floor),
        ("MANAGED_PIN", lambda v: v in tested, "one of TESTED %s" % tested),
    ]:
        found = re.search(r"^  %s: v([0-9.]+)$" % name, text, re.M)
        if not found:
            problems.append("%s sets no %s" % (workflow.relative_to(ROOT), name))
        elif not check(found.group(1)):
            problems.append(
                "%s's %s v%s is not %s" % (workflow.relative_to(ROOT), name, found.group(1), want)
            )
else:
    problems.append("%s is missing: it runs the range from FLOOR" % workflow.relative_to(ROOT))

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
