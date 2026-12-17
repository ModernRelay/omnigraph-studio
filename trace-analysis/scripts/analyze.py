#!/usr/bin/env python3
"""Measure every task of every run from its raw traces.

    analyze.py [run ...]   -> analysis/<run>.md (call by call) and analysis/metrics.json

Sources per run: tasks.jsonl (the runner's start and end), the agent's own session JSONL
(claude/ for the panel, cliclaude/ for the command line), approvals.log (cards the person
decided), rec/*.ndjson (Studio's recording of the panel agent's protocol), events.log
(Studio's revisions) and tasks/NN-view.json.
"""
import glob, json, os, re, sys
from datetime import datetime

B = "/persist/stress2"
OUT = f"{B}/analysis"
os.makedirs(OUT, exist_ok=True)

def ts(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()

DISCOVERY = [
    (r"omnigraph-studio\s+(--help|-h|help)\b", "studio --help"),
    (r"omnigraph-studio\s+actions\b", "studio actions"),
    (r"omnigraph-studio\s+describe\b", "studio describe"),
    (r"omnigraph-studio\s+skill\s+show\b", "studio skill show"),
    (r"omnigraph-studio\s+view\b", "studio view"),
    (r"omnigraph-studio\s+events\b", "studio events"),
    (r"\bwhich\s+omnigraph", "which"),
    (r"omnigraph\s+(--help|-h)\b|omnigraph\s+[a-z-]+(\s+[a-z-]+)?\s+--help", "omnigraph --help"),
    (r"omnigraph\s+skill\s+show", "omnigraph skill show"),
    (r"omnigraph\s+(--target\s+\S+\s+)?(--graph\s+\S+\s+)?schema\s+show|omnigraph\s+schema\s+show", "omnigraph schema show"),
    (r"omnigraph\s+target\s+(list|inspect|show)", "omnigraph target list"),
    (r"omnigraph\s+branch\s+list", "omnigraph branch list"),
    (r"omnigraph\s+(snapshot|graphs|queries)\b", "omnigraph snapshot/graphs"),
]
TASK = [
    (r"omnigraph-studio\s+do\b", "studio do"),
    (r"omnigraph\s+(query|read)\b", "omnigraph query"),
    (r"omnigraph\s+(mutate|load|change)\b", "omnigraph write"),
    (r"omnigraph\s+branch\s+(create|delete|merge)", "omnigraph branch write"),
    (r"omnigraph\s+target\s+(add|remove)", "omnigraph target add"),
    (r"omnigraph\s+credentials", "omnigraph credentials"),
]

def classify(cmd):
    kinds = []
    for pat, k in TASK + DISCOVERY:
        for _ in re.finditer(pat, cmd):
            kinds.append(k)
    if not kinds:
        kinds = ["other"]
    is_task = any(k in dict((v, 1) for _, v in TASK) for k in kinds)
    return ("task" if is_task else ("discovery" if kinds != ["other"] else "other")), kinds

def result_text(b):
    c = b.get("content")
    if isinstance(c, list):
        c = " ".join(x.get("text", "") for x in c if isinstance(x, dict))
    return str(c or "")

def failure(text, is_error):
    for code in ("declined", "not_available", "not_offered", "failed", "refused", "window_not_found",
                 "ambiguous", "busy", "bad_request", "bad_arguments"):
        if f'"code": "{code}"' in text or f'"code":"{code}"' in text or f"({code})" in text:
            m = re.search(r'"message":\s*"([^"]{0,300})', text)
            return code, (m.group(1) if m else text[:200])
    if "Studio dropped the call" in text:
        return "dropped", "Studio dropped the call."
    if "is not running for this data directory" in text:
        return "not_running", "Studio is not running"
    if is_error:
        first = [l for l in text.splitlines() if l.strip()][:3]
        return "error", " | ".join(first)[:240]
    return None

def entries(cfgdir):
    out = []
    for p in glob.glob(f"{cfgdir}/projects/*/*.jsonl"):
        for line in open(p, errors="replace"):
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if d.get("timestamp") and d.get("type") in ("user", "assistant"):
                out.append(d)
    out.sort(key=lambda d: ts(d["timestamp"]))
    return out

def analyze(run):
    R = f"{B}/runs/{run}"
    tasks = [json.loads(l) for l in open(f"{R}/tasks.jsonl")]
    approvals = [json.loads(l) for l in open(f"{R}/approvals.log")] if os.path.exists(f"{R}/approvals.log") else []
    events = []
    if os.path.exists(f"{R}/events.log"):
        for line in open(f"{R}/events.log"):
            t, _, rest = line.partition(" ")
            m = re.search(r'"revision":\s*(\d+)', rest)
            if m:
                events.append((float(t), int(m.group(1))))
    perms = []
    for p in glob.glob(f"{R}/rec/*.ndjson"):
        for line in open(p, errors="replace"):
            if "can_use_tool" in line:
                try:
                    d = json.loads(line)
                except ValueError:
                    continue
                perms.append(d)
    panel = entries(f"{R}/claude")
    cli = entries(f"{R}/cliclaude")
    md = [f"# {run}\n"]
    metrics = []
    for i, t in enumerate(tasks):
        start, end = t["start"] - 1, t["end"] + 1
        src = panel if t["kind"] == "panel" else cli
        win = [d for d in src if start <= ts(d["timestamp"]) <= end]
        msg_ids, calls, results, texts = set(), [], {}, []
        first_user = None
        for d in win:
            m = d.get("message") or {}
            c = m.get("content")
            if d["type"] == "assistant":
                msg_ids.add(m.get("id"))
                for b in c or []:
                    if b.get("type") == "tool_use":
                        inp = b.get("input") or {}
                        cmd = inp.get("command") if isinstance(inp, dict) and "command" in inp else f"{b.get('name')} {json.dumps(inp)[:300]}"
                        calls.append({"id": b["id"], "t": ts(d["timestamp"]), "tool": b.get("name"), "cmd": cmd})
                    elif b.get("type") == "text" and b["text"].strip():
                        texts.append((ts(d["timestamp"]), b["text"]))
            elif d["type"] == "user":
                if isinstance(c, str) or (isinstance(c, list) and any(x.get("type") == "text" for x in c)):
                    if first_user is None:
                        first_user = ts(d["timestamp"])
                for b in c if isinstance(c, list) else []:
                    if b.get("type") == "tool_result":
                        results[b["tool_use_id"]] = (ts(d["timestamp"]), result_text(b), b.get("is_error", False))
        cards = [a for a in approvals if start <= a["t"] <= end and a["verdict"] == "Allow"]
        questions = [a for a in approvals if start <= a["t"] <= end and a["verdict"] != "Allow"]
        revs = [r for (tt, r) in events if start <= tt <= end]
        disc = taskc = other = 0
        fails = []
        md.append(f"\n## {run} task {t['id']} ({t['kind']}){' CRASH' if t.get('crashed') else ''}\n\n> {t['text']}\n")
        md.append(f"| # | +s | class | command | result |\n|---|---|---|---|---|")
        for n, c in enumerate(calls, 1):
            cls, kinds = classify(c["cmd"])
            c["class"], c["kinds"] = cls, kinds
            disc += cls == "discovery"; taskc += cls == "task"; other += cls == "other"
            r = results.get(c["id"])
            rt = r[1] if r else "(no result)"
            f = failure(rt, r[2] if r else False)
            if f:
                nxt = calls[n]["cmd"][:160] if n < len(calls) else "(final answer)"
                fails.append({"n": n, "code": f[0], "msg": f[1], "next": nxt, "cmd": c["cmd"][:200]})
            short = re.sub(r"\s+", " ", c["cmd"])[:230].replace("|", "\\|")
            res = (f"**{f[0]}**: {f[1][:150]}" if f else re.sub(r"\s+", " ", rt)[:120]).replace("|", "\\|")
            md.append(f"| {n} | {c['t']-t['start']:.0f} | {cls} ({', '.join(sorted(set(kinds)))}) | `{short}` | {res} |")
        final = texts[-1][1] if texts else ""
        md.append(f"\nFinal answer (start): {re.sub(chr(10), ' ', final)[:500]}\n")
        wall = t["end"] - t["start"]
        agent_wall = (max([c['t'] for c in calls] + [x[0] for x in texts]) - first_user) if (first_user and (calls or texts)) else None
        mt = {"run": run, "task": t["id"], "kind": t["kind"], "text": t["text"], "crashed": t.get("crashed", False),
              "turns": len(msg_ids), "calls": len(calls), "discovery": disc, "task_calls": taskc, "other": other,
              "cards": len(cards), "questions": len(questions), "wall": round(wall), "agent_wall": round(agent_wall) if agent_wall else None,
              "failures": fails, "revisions": [min(revs), max(revs)] if revs else None,
              "commands": [(c["class"], c["cmd"][:300], round(c["t"]-t["start"],1)) for c in calls], "start": t["start"], "end": t["end"]}
        metrics.append(mt)
        md.append(f"turns {mt['turns']}, calls {mt['calls']} (discovery {disc}, task {taskc}, other {other}), cards {len(cards)}, questions {len(questions)}, wall {wall:.0f}s, revisions {mt['revisions']}\n")
        if fails:
            md.append("Failures:\n" + "\n".join(f"- call {x['n']} `{x['cmd'][:120]}` → **{x['code']}**: {x['msg'][:200]} → next: `{x['next'][:120]}`" for x in fails) + "\n")
    md.append(f"\nStudio's recording: {len(perms)} permission requests (can_use_tool) across the run; approvals log: {sum(1 for a in approvals if a['verdict']=='Allow')} Allow, {sum(1 for a in approvals if a['verdict']!='Allow')} questions.\n")
    open(f"{OUT}/{run}.md", "w").write("\n".join(md))
    return metrics

if __name__ == "__main__":
    runs = sys.argv[1:] or sorted(os.path.basename(p) for p in glob.glob(f"{B}/runs/*") if os.path.exists(f"{p}/tasks.jsonl") and "smoke" not in p)
    allm = []
    for r in runs:
        allm += analyze(r)
    json.dump(allm, open(f"{OUT}/metrics.json", "w"), indent=1)
    for m in allm:
        print(f"{m['run']}/{m['task']} {m['kind']:5} turns {m['turns']:2} calls {m['calls']:2} (disc {m['discovery']}, task {m['task_calls']}, other {m['other']}) cards {m['cards']:2} q {m['questions']} wall {m['wall']:4}s fails {len(m['failures'])}{' CRASH' if m['crashed'] else ''}  {m['text'][:60]}")
