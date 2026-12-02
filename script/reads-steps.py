#!/usr/bin/env python3
"""The steps of a `script/measure-frames --reads` run (spec 030), as its JSON file holds them.

A step's key is its name and its occurrence: `click` for the first click, `click #2` for the
second. Both commands below pair steps by that key, never by position, so a step added to,
removed from or moved in the scenario leaves the other steps comparable with older files.

    script/reads-steps.py compare before.json after.json
    script/reads-steps.py check out.json <key>[=<what>]...

`compare` prints, for each step, the requests sent, the reads asked, the time to the first
answer and to settled, and each tally (what was read, who asked, how it was answered) whose
count changed, marked `*`. A step in one file only is printed with `-` for the other side.

`check` exits non-zero naming each given step that measured nothing: it is missing, asked for
nothing, or reached its cap before it settled. `<key>=<what>` also requires a read of that
query name (`click=studio_node`), for a step whose window another reader, such as the head
poll, can fill with reads of its own.
"""

import json
import sys


def load(path):
    with open(path) as f:
        return json.load(f)


def keyed(steps):
    """The steps by key, in their order."""
    seen, out = {}, {}
    for step in steps:
        name = step["step"]
        seen[name] = seen.get(name, 0) + 1
        out[name if seen[name] == 1 else f"{name} #{seen[name]}"] = step
    return out


def paired(before, after):
    """(key, before step or None, after step or None), in the after file's order, with a step
    found only before placed where it was among the steps both files have."""
    b, a = keyed(before), keyed(after)
    pending = list(b)
    out = []
    for key in a:
        if key in pending:
            while pending[0] != key:
                gone = pending.pop(0)
                if gone not in a:
                    out.append((gone, b[gone], None))
            pending.pop(0)
        out.append((key, b.get(key), a[key]))
    out += [(key, b[key], None) for key in pending if key not in a]
    return out


def silent(steps, required):
    """The required steps (`key` or `key=what`) that measured nothing, each with the reason."""
    by_key = keyed(steps)
    out = []
    for need in required:
        key, _, what = need.partition("=")
        step = by_key.get(key)
        if step is None:
            out.append(f"{key} (no such step)")
        elif not step["asked"]:
            out.append(f"{key} (read nothing)")
        elif step["timed_out"]:
            out.append(f"{key} (not settled)")
        elif what and not any(read["what"] == what for read in step["reads"]):
            out.append(f"{key} (read no {what})")
    return out


def ms(value):
    return "-" if value is None else f"{value:.0f} ms"


def side(step, field, show=str):
    return "-" if step is None else show(step[field])


def tally_key(read):
    return (read["what"], read["asker"], read["answered"])


def compare(before, after):
    lines = []
    for key, b, a in paired(before, after):
        late = " (not settled)" if any(s and s["timed_out"] for s in (b, a)) else ""
        only = " (only before)" if a is None else " (only after)" if b is None else ""
        lines.append(
            f"\n{key}: sent {side(b, 'sent')} -> {side(a, 'sent')}, "
            f"asked {side(b, 'asked')} -> {side(a, 'asked')}, "
            f"first {side(b, 'first_ms', ms)} -> {side(a, 'first_ms', ms)}, "
            f"settled {side(b, 'settled_ms', ms)} -> {side(a, 'settled_ms', ms)}{late}{only}"
        )
        counts_b = {tally_key(r): r["count"] for r in (b or {"reads": []})["reads"]}
        counts_a = {tally_key(r): r["count"] for r in (a or {"reads": []})["reads"]}
        for k in sorted(set(counts_b) | set(counts_a)):
            nb, na = counts_b.get(k, 0), counts_a.get(k, 0)
            mark = "" if nb == na else "  *"
            lines.append(f"  {nb:>5} -> {na:<5} {k[0]:<28} {k[1]:<18} {k[2]}{mark}")
    return lines


def main():
    args = sys.argv[1:]
    if len(args) == 3 and args[0] == "compare":
        before, after = load(args[1]), load(args[2])
        print(f"latency {before.get('latency_ms')} ms -> {after.get('latency_ms')} ms")
        print("\n".join(compare(before["steps"], after["steps"])))
    elif len(args) >= 2 and args[0] == "check":
        missed = silent(load(args[1])["steps"], args[2:])
        if missed:
            sys.exit("measured nothing: " + ", ".join(missed))
    else:
        sys.exit("usage: reads-steps.py compare <before.json> <after.json>\n"
                 "       reads-steps.py check <out.json> <key>[=<what>]...")


if __name__ == "__main__":
    main()
