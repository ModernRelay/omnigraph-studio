#!/usr/bin/env python3
"""Studio takes Zed's crates at one release tag, and GPUI with them, once (docs/zed-pin.md,
constitution XI). Fail when the build says otherwise:

- every dependency on zed-industries/zed, in every manifest of the workspace and in any of its
  tables (dependencies of every kind, target tables, the workspace's, patches), names the same
  release tag, and a tag rather than a branch or a revision,
- Cargo.lock holds exactly one `gpui`: a second, from crates.io or another revision, would be
  another `App` and `Window` beside Zed's (`cargo tree -d` shows where it comes from),
- every crate Cargo.lock takes from zed-industries/zed comes from that tag,
- the prose that states the pin names that tag, and the commit Cargo.lock resolved it to.

Run from anywhere; exits 1 and says what to change.
"""
import pathlib
import re
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
ZED = "https://github.com/zed-industries/zed"

# Where the pin is stated in words: file, and a pattern that must match with the tag and the
# first 12 hex digits of its commit in it.
STATEMENTS = [
    ("AGENTS.md", r"\| Zed crates \| tag `{tag}` \(`{commit}`\)"),
    ("docs/zed-pin.md", r"\*\*Current pin:\*\* `{tag}` \(commit `{commit}"),
    ("rust-toolchain.toml", r"Zed's toolchain at the pinned tag \({tag}\)"),
]


def manifests():
    """The workspace's manifests: its root and every member's (crates, grammars)."""
    root = ROOT / "Cargo.toml"
    found = [root]
    for member in tomllib.loads(root.read_text())["workspace"]["members"]:
        found.append(ROOT / member / "Cargo.toml")
    return found


def repository(url):
    """A git URL as one repository, whatever its spelling: no `.git`, no trailing slash. A prefix
    match would also take Zed's other repositories (`zed-industries/zed-font-kit` and the like)
    for Zed."""
    return url.removesuffix("/").removesuffix(".git").removesuffix("/")


def lock_source(source):
    """(repository, query, commit) of a Cargo.lock git source such as
    `git+https://github.com/zed-industries/zed?tag=v1.27.0#c84a…`, or None for any other."""
    if not source.startswith("git+"):
        return None
    url, _, commit = source.removeprefix("git+").partition("#")
    url, _, query = url.partition("?")
    return repository(url), query, commit


def git_dependencies(table, where):
    """(where, name, spec) for every dependency in a manifest's tables that names a git source."""
    for key, value in table.items():
        if not isinstance(value, dict):
            continue
        if "git" in value and isinstance(value["git"], str):
            yield where, key, value
        else:
            yield from git_dependencies(value, f"{where}.{key}")


def main() -> int:
    problems = []
    tags = {}
    for manifest in manifests():
        relative = manifest.relative_to(ROOT)
        data = tomllib.loads(manifest.read_text())
        for where, name, spec in git_dependencies(data, str(relative)):
            if repository(spec["git"]) != ZED:
                continue
            if "tag" not in spec or "rev" in spec or "branch" in spec:
                problems.append(f"{where}: {name} names Zed without a release tag: {spec}")
                continue
            tags.setdefault(spec["tag"], []).append(f"{where}: {name}")
    if not tags:
        problems.append("no manifest names zed-industries/zed")
    elif len(tags) > 1:
        for tag, names in sorted(tags.items(), key=lambda item: -len(item[1])):
            shown = ", ".join(names) if len(names) <= 3 else f"{len(names)} dependencies"
            problems.append(f"tag {tag}: {shown}")
        problems.append("Zed's crates are at more than one tag; move them all to one")

    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
    packages = lock.get("package", [])
    gpuis = [p for p in packages if p["name"] == "gpui"]
    if len(gpuis) != 1:
        listed = ", ".join(f"{p['version']} ({p.get('source', 'path')})" for p in gpuis)
        problems.append(
            f"Cargo.lock holds {len(gpuis)} gpui, expected exactly one (constitution XI): "
            f"{listed or 'none'}"
        )

    commit = None
    if len(tags) == 1:
        (tag,) = tags
        commits = set()
        for package in packages:
            source = lock_source(package.get("source", ""))
            if source is None or source[0] != ZED:
                continue
            _, query, resolved = source
            if query != f"tag={tag}":
                problems.append(
                    f"Cargo.lock: {package['name']} comes from {package['source']}, not tag {tag}"
                )
            else:
                commits.add(resolved)
        if len(commits) == 1:
            (commit,) = commits
        elif commits:
            problems.append(f"Cargo.lock resolves tag {tag} to more than one commit: {commits}")
        else:
            problems.append(f"Cargo.lock takes nothing from Zed at tag {tag}; run cargo update")
        if commit:
            for path, pattern in STATEMENTS:
                text = (ROOT / path).read_text()
                expected = pattern.format(tag=re.escape(tag), commit=re.escape(commit[:12]))
                if not re.search(expected, text):
                    problems.append(
                        f"{path} does not state the pin {tag} ({commit[:12]}) "
                        f"(expected /{expected}/)"
                    )

    for problem in problems:
        print(problem)
    if problems:
        return 1
    print(f"zed pin ok: {next(iter(tags))} ({commit[:12]}), one gpui")
    return 0


sys.exit(main())
