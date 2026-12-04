#!/usr/bin/env python3
"""The Omnigraph release Studio is pinned to has one source: the tag `omnigraph-compiler` is
linked at in Cargo.toml. Everything else that names it is derived and checked here:

- every other Omnigraph crate Studio links (`omnigraph-config`, spec 053) is that release's, from
  the same repository at the same tag,
- the one document in crates/graph_client/openapi/ is that release's (also a test there),
- the prose that states the pin names the same release.

Run from anywhere; exits 1 and says what to change.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Where the pin is stated in words: file, and a pattern that must match with the release in it.
STATEMENTS = [
    ("AGENTS.md", r"\| `omnigraph-compiler` \| tag `v{tag}`"),
    ("AGENTS.md", r"as the `v{tag}` release documents it"),
    ("AGENTS.md", r"openapi/omnigraph-{tag}\.json"),
    ("docs/development.md", r"its query checks follow `v{tag}`"),
    ("docs/architecture.md", r"openapi/omnigraph-{tag}\.json` \(Omnigraph `v{tag}`"),
    ("docs/architecture.md", r"\(Omnigraph `v{tag}`'s document\)"),
    ("docs/deferred-engine-changes.md", r"Git dependency on tag `v{tag}`"),
]


def main() -> int:
    manifest = (ROOT / "Cargo.toml").read_text()
    found = re.search(r'^omnigraph-compiler\s*=.*tag = "v([0-9][^"]*)"', manifest, re.M)
    if not found:
        print("Cargo.toml: omnigraph-compiler is not pinned by a tag")
        return 1
    tag = found.group(1)
    problems = []
    for name, source in re.findall(r'^(omnigraph-[a-z-]+)\s*=\s*\{([^}]*)\}', manifest, re.M):
        expected = f'git = "https://github.com/ModernRelay/omnigraph", tag = "v{tag}"'
        if " ".join(source.split()) != expected:
            problems.append(
                f"Cargo.toml: {name} is not linked at the pinned release ({expected}): {source.strip()}"
            )
    docs = sorted(p.name for p in (ROOT / "crates/graph_client/openapi").iterdir() if p.is_file())
    if docs != [f"omnigraph-{tag}.json"]:
        problems.append(f"crates/graph_client/openapi holds {docs}, expected omnigraph-{tag}.json")
    for path, pattern in STATEMENTS:
        text = (ROOT / path).read_text()
        if not re.search(pattern.format(tag=re.escape(tag)), text):
            problems.append(f"{path} does not state the pin v{tag} (expected /{pattern}/)")
    for problem in problems:
        print(problem)
    if problems:
        print(f"the pin is Cargo.toml's omnigraph-compiler tag (v{tag}); change the others to it")
        return 1
    return 0


sys.exit(main())
