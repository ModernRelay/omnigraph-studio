#!/usr/bin/env python3
"""Studio takes Zed's crates at one release tag, and GPUI with them, once (docs/zed-pin.md,
constitution XI). Fail when the build says otherwise:

- every dependency on zed-industries/zed, in every manifest of the workspace and in any of its
  tables (dependencies of every kind, target tables, the workspace's, patches), names the same
  release tag, and a tag rather than a branch or a revision,
- every dependency on zed-industries/gpui, GPUI's own repository, which Zed takes GPUI from
  since v1.33.0, names one full revision, and nothing patches that repository,
- Cargo.lock holds exactly one `gpui`: a second, from crates.io or another revision, would be
  another `App` and `Window` beside Zed's (`cargo tree -d` shows where it comes from),
- every crate Cargo.lock takes from zed-industries/zed comes from that tag, and every crate it
  takes from zed-industries/gpui from that revision; Zed's crates at the tag depend on those, so
  the revision is the one Zed's tag pins (one Zed pinned otherwise would be a second source of
  the same crates in Cargo.lock),
- where Cargo's git checkout of Zed at that commit is on this computer (after any build), Zed's
  own Cargo.toml pins every crate Studio takes from GPUI's repository at that revision, and
  Zed's rust-toolchain.toml names Studio's channel,
- the prose that states the pin names that tag, the commit Cargo.lock resolved it to, and the
  GPUI revision.

Run from anywhere; exits 1 and says what to change.
"""
import os
import pathlib
import re
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
ZED = "https://github.com/zed-industries/zed"
GPUI = "https://github.com/zed-industries/gpui"

# Where the pin is stated in words: file, and a pattern that must match with the tag, the first
# 12 hex digits of its commit, and the first 12 of GPUI's revision in it.
STATEMENTS = [
    ("AGENTS.md", r"\| Zed crates \| tag `{tag}` \(`{commit}`\)"),
    ("AGENTS.md", r"\| GPUI \| zed-industries/gpui at rev `{gpui}`"),
    ("docs/zed-pin.md", r"\*\*Current pin:\*\* `{tag}` \(commit `{commit}"),
    ("docs/zed-pin.md", r"GPUI from zed-industries/gpui at revision\s+`{gpui}"),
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


def one(found, what, problems):
    """The one key of `found` ({value: [where…]}), or None after saying there are more."""
    if len(found) == 1:
        return next(iter(found))
    for value, names in sorted(found.items(), key=lambda item: -len(item[1])):
        shown = ", ".join(names) if len(names) <= 3 else f"{len(names)} dependencies"
        problems.append(f"{what} {value}: {shown}")
    if found:
        problems.append(f"{what}s differ; move them all to one")
    return None


def zed_checkout(commit):
    """Cargo's checkout of Zed's repository at `commit`, if a build on this computer made one."""
    home = pathlib.Path(os.environ.get("CARGO_HOME", pathlib.Path.home() / ".cargo"))
    for checkout in sorted((home / "git" / "checkouts").glob("zed-*/" + commit[:7])):
        if (checkout / "Cargo.toml").is_file():
            return checkout
    return None


def main() -> int:
    problems = []
    tags = {}
    revs = {}
    gpui_crates = set()
    for manifest in manifests():
        relative = manifest.relative_to(ROOT)
        data = tomllib.loads(manifest.read_text())
        patches = data.get("patch", {})
        if any(repository(source) == GPUI for source in patches):
            problems.append(f"{relative}: patches {GPUI}; name the revision Zed's tag pins instead")
        for where, name, spec in git_dependencies(data, str(relative)):
            repo = repository(spec["git"])
            if repo == ZED:
                if "tag" not in spec or "rev" in spec or "branch" in spec:
                    problems.append(f"{where}: {name} names Zed without a release tag: {spec}")
                    continue
                tags.setdefault(spec["tag"], []).append(f"{where}: {name}")
            elif repo == GPUI:
                rev = spec.get("rev", "")
                if "tag" in spec or "branch" in spec or not re.fullmatch(r"[0-9a-f]{40}", rev):
                    problems.append(
                        f"{where}: {name} names GPUI's repository without a full revision: {spec}"
                    )
                    continue
                revs.setdefault(rev, []).append(f"{where}: {name}")
                gpui_crates.add(name)
    if not tags:
        problems.append("no manifest names zed-industries/zed")
    tag = one(tags, "Zed tag", problems)
    if not revs:
        problems.append(f"no manifest names {GPUI}, where Zed takes GPUI from")
    rev = one(revs, "GPUI revision", problems)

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
    from_gpui = set()
    zed_takes_gpui = False
    if tag and rev:
        commits = set()
        for package in packages:
            source = lock_source(package.get("source", ""))
            if source is None:
                continue
            repo, query, resolved = source
            if repo == ZED:
                if query != f"tag={tag}":
                    problems.append(
                        f"Cargo.lock: {package['name']} comes from {package['source']}, "
                        f"not tag {tag}"
                    )
                else:
                    commits.add(resolved)
            elif repo == GPUI:
                from_gpui.add(package["name"])
                if query != f"rev={rev}" or resolved != rev:
                    problems.append(
                        f"Cargo.lock: {package['name']} comes from {package['source']}, not "
                        f"revision {rev[:12]}: Zed's tag pins another revision than Studio's "
                        "manifests, or Cargo.lock is stale (cargo update -p gpui)"
                    )
        for package in packages:
            source = lock_source(package.get("source", ""))
            if source and source[0] == ZED:
                deps = {d.split(" ")[0] for d in package.get("dependencies", [])}
                zed_takes_gpui |= bool(deps & from_gpui)
        if len(commits) == 1:
            (commit,) = commits
        elif commits:
            problems.append(f"Cargo.lock resolves tag {tag} to more than one commit: {commits}")
        else:
            problems.append(f"Cargo.lock takes nothing from Zed at tag {tag}; run cargo update")
        if "gpui" not in from_gpui:
            problems.append(f"Cargo.lock takes gpui from somewhere other than {GPUI}")
        elif not zed_takes_gpui:
            problems.append(
                f"no crate of Zed's at {tag} depends on a crate from {GPUI} in Cargo.lock: "
                "Zed's tag does not take GPUI from that repository"
            )

    checked_against = "Cargo.lock"
    if commit and rev and (checkout := zed_checkout(commit)):
        checked_against = f"Zed's Cargo.toml at {commit[:12]}"
        zed = tomllib.loads((checkout / "Cargo.toml").read_text())
        pins = zed.get("workspace", {}).get("dependencies", {})
        for name in sorted(gpui_crates):
            pin = pins.get(name)
            if not isinstance(pin, dict) or repository(pin.get("git", "")) != GPUI:
                problems.append(f"Zed's Cargo.toml at {tag} does not take {name} from {GPUI}")
            elif pin.get("rev") != rev:
                problems.append(
                    f"Zed's Cargo.toml at {tag} pins {name} at {pin.get('rev')}, Studio at {rev}"
                )
        zed_channel = tomllib.loads((checkout / "rust-toolchain.toml").read_text())["toolchain"]
        ours = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]
        if zed_channel["channel"] != ours["channel"]:
            problems.append(
                f"rust-toolchain.toml names {ours['channel']}; Zed's at {tag} names "
                f"{zed_channel['channel']}"
            )

    if commit and rev:
        for path, pattern in STATEMENTS:
            text = (ROOT / path).read_text()
            expected = pattern.format(
                tag=re.escape(tag), commit=re.escape(commit[:12]), gpui=re.escape(rev[:12])
            )
            if not re.search(expected, text):
                problems.append(
                    f"{path} does not state the pin {tag} ({commit[:12]}), GPUI {rev[:12]} "
                    f"(expected /{expected}/)"
                )

    for problem in problems:
        print(problem)
    if problems:
        return 1
    print(
        f"zed pin ok: {tag} ({commit[:12]}), one gpui, from {GPUI} at {rev[:12]} "
        f"(checked against {checked_against})"
    )
    return 0


sys.exit(main())
