#!/usr/bin/env python3
"""Every Omnigraph write a script in script/ runs names its actor with `--as`.

Omnigraph 0.16 and later judge a direct write to a cluster graph by the graph's policy and deny
one that names no actor, and the operator file has no default actor for a direct target, so the
call site is the only place the actor can be set. The server scripts each run their own apply
and loads; this finds a write that forgot it.

A write is one of WRITES (data, branch and commit writes, and maintenance) run through the CLI as
these scripts call it (CALLERS). Lines continued with a backslash are read as one. Run from
anywhere; exits 1 and names each write without `--as`.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# How the scripts run the CLI: their wrappers, the binary by name, or a variable that holds it
# (`$CLI`, `"${CLI}"`, `"${OMNIGRAPH_BIN:-omnigraph}"`), quoted or not.
CALLERS = r'(?:\bquietly|\bog|\bomnigraph|"?\$\{?(?:CLI|OMNIGRAPH_BIN)\b\S*)'
# The direct commands a cluster graph's policy judges, as Omnigraph v0.18.1 does: the writes,
# which are `change`, `schema_apply` (a schema apply, the system-column upgrade and a storage
# upgrade) and the branch and commit actions, and the maintenance, which is `maintain` and
# `reclaim` (Omnigraph's docs/user/operations/policy.md, "Actions" and "Actor identity"). A
# policy denies each of them when it names no actor. A verb is whole: `upgrade` does not match
# `cluster upgrade-ledger`, nor `load` `loader`.
WRITES = (
    r"(?:cluster\s+apply|load|mutate|branch\s+(?:create|delete|merge)|commit\s+(?:publish|drop)"
    r"|blob\s+(?:put|clear)|schema\s+(?:apply|upgrade-system-columns)|upgrade|optimize"
    r"|index\s+(?:build|rebuild)|cleanup)"
)
WRITE = re.compile(rf"{CALLERS}\s+{WRITES}(?![\w-])")
ACTOR = re.compile(r"(?:^|\s)--as(?:\s|=)")


def is_shell(path: pathlib.Path) -> bool:
    try:
        first = path.read_text().split("\n", 1)[0]
    except UnicodeDecodeError:
        return False
    return first.startswith("#!") and re.search(r"\b(?:bash|sh)\b", first) is not None


def commands(text: str):
    """(line number, command) for each line, with backslash continuations joined."""
    start, parts = None, []
    for number, line in enumerate(text.splitlines(), 1):
        if start is None:
            start = number
        if line.rstrip().endswith("\\"):
            parts.append(line.rstrip()[:-1])
            continue
        parts.append(line)
        yield start, " ".join(parts)
        start, parts = None, []
    if parts:
        yield start, " ".join(parts)


def main() -> int:
    problems, writes = [], 0
    for path in sorted((ROOT / "script").iterdir()):
        if not path.is_file() or not is_shell(path):
            continue
        for number, command in commands(path.read_text()):
            if command.lstrip().startswith("#") or not WRITE.search(command):
                continue
            writes += 1
            if not ACTOR.search(command):
                problems.append(f"script/{path.name}:{number}: {command.strip()}")
    if writes == 0:
        print("found no Omnigraph write in script/; if the scripts call the CLI another way, add it to CALLERS")
        return 1
    for problem in problems:
        print(problem)
    if problems:
        print("each write above names no actor: add `--as act-dev`, as dev-server's do")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
