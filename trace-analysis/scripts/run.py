#!/usr/bin/env python3
"""Run one stress scenario end to end and keep every trace.

    run.py <spec.json>

Per run, under /persist/stress2/runs/<name>/:
  studio-<n>.log        Studio's own log (harness steps, panics)
  events.log            `omnigraph-studio events`, each line stamped with wall time
  rec/                  Studio's recording of the panel agent's protocol (STUDIO_AGENT_RECORD_DIR)
  claude/               the panel agent's Claude Code config (its session JSONL)
  cliclaude/            the command-line agent's Claude Code config (its session JSONL)
  cli-out.txt           the command-line agent's printed answers
  approvals.log         every card the person decided, and every question answered
  tasks.jsonl           one record per task: text, start, end, crash
  tasks/NN-view.json    `omnigraph-studio view --json` after the task
  tasks/NN.png          the window after the task
  tasks/NN-sessions/    Studio's agent-sessions folder after the task (files and journal)
"""
import glob, json, os, shutil, signal, subprocess, sys, threading, time
from datetime import datetime

SNAP = "/src/omnigraph-studio/target/debug/examples/snapshot"
CLI = "/src/omnigraph-studio/target/debug/omnigraph-studio"
CLIBIN = "/persist/stress2/clibin"
NESTED = ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_EXECPATH", "CLAUDE_CODE_SESSION_ID",
          "CLAUDE_CODE_CHILD_SESSION", "CLAUDE_CODE_SESSION_ATTENDED", "CLAUDE_PID",
          "CLAUDE_CODE_CHILD_NOTES_DIR", "CLAUDE_EFFORT", "CLAUDE_CONFIG_DIR"]

spec = json.load(open(sys.argv[1]))
NAME = spec["name"]
R = f"/persist/stress2/runs/{NAME}"
DATA = f"{R}/data"
for d in ("tasks", "shots", "claude", "cliclaude", "cliwork"):
    os.makedirs(f"{R}/{d}", exist_ok=True)
os.makedirs(f"{R}/rec", mode=0o700, exist_ok=True)
os.chmod(f"{R}/rec", 0o700)
os.makedirs(DATA, exist_ok=True)
for fname, content in spec.get("data_files", {}).items():
    with open(f"{DATA}/{fname}", "w") as fh:
        fh.write(content if isinstance(content, str) else json.dumps(content, indent=2))

LOG = open(f"{R}/runner.log", "a")
def log(*a):
    line = f"{datetime.now().strftime('%H:%M:%S')} " + " ".join(str(x) for x in a)
    print(f"[{NAME}] {line}", flush=True)
    LOG.write(line + "\n"); LOG.flush()

def base_env():
    env = {k: v for k, v in os.environ.items() if k not in NESTED}
    env["OMNIGRAPH_STUDIO_DATA"] = DATA
    return env

state = {"studio": None, "events": None, "launches": 0, "graph": spec.get("graph"), "feed_seen": 0}

def feed(*steps):
    with open(f"{R}/feed", "a") as fh:
        for s in steps:
            fh.write(s + "\n")

def socket_up():
    return os.path.exists(f"{DATA}/control/studio.sock") and subprocess.run(
        [CLI, "view"], env=base_env(), capture_output=True, timeout=20).returncode in (0, 1)

def studio_alive():
    p = state["studio"]
    return p is not None and p.poll() is None

def start_events():
    out = open(f"{R}/events.log", "a")
    out.write(f"{time.time():.3f} # launch {state['launches']}\n"); out.flush()
    p = subprocess.Popen([CLI, "events"], env=base_env(), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    def pump():
        for line in p.stdout:
            out.write(f"{time.time():.3f} {line}"); out.flush()
    threading.Thread(target=pump, daemon=True).start()
    state["events"] = p

def launch(init_steps):
    state["launches"] += 1
    n = state["launches"]
    open(f"{R}/feed", "w").close()
    env = base_env()
    env.update({
        "STUDIO_AGENT_RECORD_DIR": f"{R}/rec",
        "CLAUDE_CONFIG_DIR": f"{R}/claude",
        "SNAPSHOT_WAIT_MS": "1500",
        "SNAPSHOT_SIZE": "1440x900",
        "RUST_BACKTRACE": "1",
    })
    if spec.get("server"):
        env.update({"OMNIGRAPH_STUDIO_SERVER": spec["server"], "OMNIGRAPH_STUDIO_TOKEN": "dev-token",
                    "OMNIGRAPH_STUDIO_GRAPH": state["graph"]})
    for k, v in spec.get("settings_patch", {}).items():
        pass
    logf = open(f"{R}/studio-{n}.log", "w")
    state["studio"] = subprocess.Popen(
        ["claude-accounts", "exec", "auto", "--", SNAP, f"{R}/final-{n}.png", *init_steps, f"feed:{R}/feed"],
        env=env, stdout=logf, stderr=subprocess.STDOUT, cwd=R, start_new_session=True)
    for _ in range(120):
        if os.path.exists(f"{DATA}/control/studio.sock"):
            break
        time.sleep(1)
    time.sleep(3)
    # the initial steps have run once the feed is being read: wait for a marker shot
    shot(f"{R}/shots/launch-{n}.png", wait=60 + 3 * len(init_steps))
    start_events()
    log("launched", n, "graph", state["graph"])

def stop_studio():
    for key in ("events", "studio"):
        p = state.get(key)
        if p and p.poll() is None:
            try:
                os.killpg(p.pid, signal.SIGTERM) if key == "studio" else p.terminate()
            except Exception:
                pass
    time.sleep(2)

def shot(path, wait=30):
    if os.path.exists(path):
        os.remove(path)
    feed(f"shot:{path}")
    t = time.time()
    while time.time() - t < wait:
        if os.path.exists(path) and os.path.getsize(path) > 0:
            time.sleep(0.5)
            return True
        if not studio_alive():
            return False
        time.sleep(0.5)
    return False

# ---- the person at the panel: approvals and questions --------------------------------------
answers = list(spec.get("answers", []))
watch = {"done": set(), "seen": {}, "n": 0, "on": False}
alog = open(f"{R}/approvals.log", "a")

def panel_jsonl_entries():
    out = []
    for p in glob.glob(f"{R}/claude/projects/*/*.jsonl"):
        for line in open(p, errors="replace"):
            try:
                out.append(json.loads(line))
            except ValueError:
                pass
    return out

def watcher():
    while True:
        time.sleep(0.7)
        if not watch["on"] or not studio_alive():
            continue
        uses, results = {}, set()
        for d in panel_jsonl_entries():
            m = d.get("message")
            if not isinstance(m, dict) or not isinstance(m.get("content"), list):
                continue
            for b in m["content"]:
                if b.get("type") == "tool_use":
                    uses[b["id"]] = (b.get("name"), b.get("input"))
                elif b.get("type") == "tool_result":
                    results.add(b.get("tool_use_id"))
        now = time.time()
        for tid, (name, inp) in uses.items():
            if tid in results or tid in watch["done"]:
                continue
            watch["seen"].setdefault(tid, now)
            if now - watch["seen"][tid] < 1.5:
                continue
            watch["done"].add(tid)
            watch["n"] += 1
            n = watch["n"]
            text = json.dumps(inp)[:400]
            if name == "AskUserQuestion":
                if answers:
                    i = answers.pop(0)
                    feed(f"shot:{R}/shots/question-{n:03d}.png", "studio_agent_chat::OpenAgentChat",
                         f'studio_agent_chat::ChooseOption={{"index":{i}}}')
                    verdict = f"ANSWER option {i}"
                else:
                    feed(f"shot:{R}/shots/question-{n:03d}.png", "studio_agent_chat::SkipQuestion")
                    verdict = "SKIP question"
            else:
                feed(f"shot:{R}/shots/card-{n:03d}.png", "studio_agent_chat::OpenAgentChat",
                     "studio_agent_chat::Allow")
                verdict = "Allow"
            alog.write(json.dumps({"t": time.time(), "n": n, "tool_use_id": tid, "verdict": verdict,
                                   "tool": name, "input": inp}) + "\n")
            alog.flush()

threading.Thread(target=watcher, daemon=True).start()

def panel_turn_ended(since):
    for d in panel_jsonl_entries():
        m = d.get("message")
        if d.get("type") == "assistant" and isinstance(m, dict) and m.get("stop_reason") in (
                "end_turn", "stop_sequence", "max_tokens", "refusal"):
            ts = datetime.fromisoformat(d["timestamp"].replace("Z", "+00:00")).timestamp()
            if ts > since + 1:
                return True
    return False

panel_ready = {"on": False}
def panel_init():
    feed("studio_agent_chat::OpenAgentChat", "studio_agent_chat::UseClaudeCode")
    time.sleep(4)
    watch["on"] = True
    panel_ready["on"] = True

def run_cli(text, timeout=600):
    env = base_env()
    env["CLAUDE_CONFIG_DIR"] = f"{R}/cliclaude"
    env["PATH"] = CLIBIN + ":" + env["PATH"]
    cont = ["--continue"] if os.path.exists(f"{R}/cli-started") else []
    open(f"{R}/cli-started", "w").close()
    with open(f"{R}/cli-out.txt", "a") as out:
        out.write(f"### USER: {text}\n"); out.flush()
        t = time.time()
        try:
            r = subprocess.run(["claude-accounts", "exec", "auto", "--", "claude", "-p", *cont, "--model", "sonnet",
                                "--allowedTools", "Bash", "Read", "Grep", "Glob", "--", text],
                               env=env, cwd=f"{R}/cliwork", stdout=out, stderr=subprocess.STDOUT, timeout=timeout)
            code = r.returncode
        except subprocess.TimeoutExpired:
            code = "timeout"
        out.write(f"### (exit {code}, {time.time()-t:.0f}s)\n")

# ---- the scenario -----------------------------------------------------------------------------
launch(spec.get("init_steps", []))
crashed_last = False
records = open(f"{R}/tasks.jsonl", "a")
for i, task in enumerate(spec["tasks"], 1):
    tid = f"{i:02d}"
    if task.get("relaunch_graph"):
        stop_studio()
        state["graph"] = task["relaunch_graph"]
        launch(spec.get("init_steps", []))
        panel_ready["on"] = False
    if task.get("before_cmd"):
        subprocess.run(["bash", "-c", task["before_cmd"]], env=base_env())
        time.sleep(task.get("before_wait", 3))
    if studio_alive() and (state["events"] is None or state["events"].poll() is not None):
        start_events()
    text = task.get("text_after_crash") if crashed_last and task.get("text_after_crash") else task["text"]
    kind = task.get("kind", spec.get("kind"))
    rec = {"id": tid, "kind": kind, "text": text, "start": time.time()}
    log("task", tid, kind, text[:80])
    crashed = False
    if kind == "panel":
        if not panel_ready["on"]:
            panel_init()
        feed("studio_agent_chat::OpenAgentChat", f"type:{text}", "studio_agent_chat::Send")
        start = time.time()
        while time.time() - start < task.get("timeout", 600):
            time.sleep(2)
            if not studio_alive():
                crashed = True
                break
            if panel_turn_ended(start):
                break
    else:
        run_cli(text, task.get("timeout", 600))
        crashed = not studio_alive()
    time.sleep(3)
    rec["end"] = time.time()
    crashed = crashed or not studio_alive()
    rec["crashed"] = crashed
    if not crashed:
        v = subprocess.run([CLI, "view", "--json"], env=base_env(), capture_output=True, text=True, timeout=30)
        open(f"{R}/tasks/{tid}-view.json", "w").write(v.stdout or v.stderr)
        shot(f"{R}/tasks/{tid}.png")
    if os.path.isdir(f"{DATA}/agent-sessions"):
        shutil.copytree(f"{DATA}/agent-sessions", f"{R}/tasks/{tid}-sessions", dirs_exist_ok=True)
    records.write(json.dumps(rec) + "\n"); records.flush()
    log("task", tid, "ended", f"{rec['end']-rec['start']:.0f}s", "CRASH" if crashed else "")
    crashed_last = crashed
    if crashed:
        stop_studio()
        launch(spec.get("init_steps", []))
        panel_ready["on"] = False
        watch["on"] = False
        if task.get("retry_on_crash"):
            spec["tasks"].insert(i, dict(task, retry_on_crash=False, retried=True))
stop_studio()
log("done")
