#!/usr/bin/env python3
"""Join the measured metrics with the annotations into analysis/trace-analysis-tables.md."""
import collections, json, re, sys
sys.path.insert(0, "/persist/stress2/bin")
from annotations import T, FIXES, SETUP

M = {f"{m['run']}/{m['task']}": m for m in json.load(open("/persist/stress2/analysis/metrics.json"))}
NAMES = {"G": "Missing or unclear guidance", "A": "Missing or awkward action, parameter or answer shape",
         "V": "`view` or the context says too little, or too much", "E": "A decline that doesn't say what to do instead",
         "S": "Studio behaviour that misled the agent", "M": "The agent's own mistake"}

def ncmds(c):
    n = len(re.findall(r"(?<![\w/-])omnigraph-studio\s+\S", c)) + len(re.findall(r"(?<![\w/-])omnigraph\s+(?!-studio)\S", c))
    loop = re.search(r"for \w+ in ([^;]+); do", c)
    if loop:
        n += len(loop.group(1).split()) - 1
    return n

def durations(m):
    ts = [t for _, _, t in m["commands"]]
    return [((ts[i + 1] if i + 1 < len(ts) else m["wall"]) - ts[i]) for i in range(len(ts))]

SHORT = {"G": "guidance", "A": "action/answer shape", "V": "view says too little/much", "E": "decline reason", "S": "misleading behaviour", "M": "agent mistake"}
rows, cost = [], collections.defaultdict(lambda: collections.Counter())
quotes = collections.defaultdict(list)
for key, a in T.items():
    m = M[key]
    d = durations(m)
    actual_cmds = sum(ncmds(c) for _, c, _ in m["commands"])
    main = None
    excess_by = collections.Counter()
    for cause, excess, calls, failed, quote, fix in a["gaps"]:
        cards = len(calls) if m["kind"] == "panel" else 0
        secs = sum(d[i - 1] for i in calls if i - 1 < len(d))
        c = cost[cause]
        c["gaps"] += 1; c["excess_cmds"] += excess; c["cards"] += cards; c["seconds"] += secs
        c["failed"] += 1 if failed else 0
        c["tasks"] += 1
        excess_by[cause] += excess + (100 if failed else 0) + secs / 10
        quotes[cause].append((key, quote, fix))
    if a["gaps"]:
        main = max(excess_by, key=excess_by.get)
    rows.append((key, SETUP[m["run"]], m["text"], actual_cmds, sum(1 for x in a["short"] if not x.startswith("(")), m["calls"], m["turns"], m["wall"],
                 m["cards"], m["discovery"], sum(1 for f in m["failures"] if not f["cmd"].startswith("AskUserQuestion")), a["outcome"], main))

out = []
out.append("| Task | Setup | Request | Commands run / shortest | Tool calls (discovery) | Turns | Time | Cards | Failed calls | Outcome | Main cause |")
out.append("|---|---|---|---|---|---|---|---|---|---|---|")
tot = collections.Counter()
for (key, setup, text, ac, sc, calls, turns, wall, cards, disc, fails, outcome, main) in rows:
    out.append(f"| {key} | {setup} | {text[:70]}{'…' if len(text) > 70 else ''} | {ac} / {sc} | {calls} ({disc}) | {turns} | {wall} s | {cards} | {fails} | {outcome} | {(main + ' ' + SHORT[main]) if main else '—'} |")
    tot["ac"] += ac; tot["sc"] += sc; tot["calls"] += calls; tot["disc"] += disc; tot["turns"] += turns
    tot["wall"] += wall; tot["cards"] += cards; tot["fails"] += fails
out.append(f"| **All 29** | | | **{tot['ac']} / {tot['sc']}** | **{tot['calls']} ({tot['disc']})** | **{tot['turns']}** | **{tot['wall']} s** | **{tot['cards']}** | **{tot['fails']}** | | |")
table = "\n".join(out)

rank = sorted(cost.items(), key=lambda kv: (-kv[1]["failed"], -kv[1]["cards"], -kv[1]["excess_cmds"], -kv[1]["seconds"]))
r = ["| Rank | Cause | Tasks it broke or left wrong | Excess commands | Excess cards | Seconds | Tasks touched |", "|---|---|---|---|---|---|---|"]
for i, (cause, c) in enumerate(rank, 1):
    r.append(f"| {i} | {cause}: {NAMES[cause]} | {c['failed']} | {c['excess_cmds']} | {c['cards']} | {c['seconds']:.0f} | {c['tasks']} |")
ranking = "\n".join(r)

q = []
for cause, _ in rank:
    q.append(f"\n### {cause}: {NAMES[cause]}\n")
    for key, quote, fix in quotes[cause]:
        q.append(f"- **{key}** ({fix}): {quote}")
open("/persist/stress2/analysis/trace-analysis-tables.md", "w").write(table + "\n\n" + ranking + "\n" + "\n".join(q) + "\n")

fixcost = collections.defaultdict(lambda: collections.Counter())
for key, a in T.items():
    m = M[key]; d = durations(m)
    for cause, excess, calls, failed, quote, fix in a["gaps"]:
        if fix == "-":
            continue
        f = fixcost[fix]
        f["failed"] += failed; f["excess"] += excess; f["cards"] += len(calls) if m["kind"] == "panel" else 0
        f["seconds"] += sum(d[i - 1] for i in calls if i - 1 < len(d)); f["tasks"] += 1
print(table); print(); print(ranking)
print()
for fix, f in sorted(fixcost.items(), key=lambda kv: (-kv[1]["failed"], -kv[1]["cards"], -kv[1]["excess"])):
    print(fix, dict(f), FIXES[fix][1])
