# Agent stress test of Omnigraph Studio, 2026-12-17

Build: local branch `test/agent-stress` (not pushed) = `origin/main` (21c82e48) + `feat/agent-panel-studio`
(#236, holding #235 and #238) + `feat/agents-canvas-filters` (#237). The two conflicts (prose in
`crates/studio_control/src/skill.rs` and `specs/055-action-registry/plan.md`) kept both sides.
Built with `cargo build -p studio --bin omnigraph-studio --example snapshot` (debug).

Studio ran offscreen (`crates/studio/examples/snapshot.rs`) with its control socket open. The one local
change, to the example only, is a `feed:<file>` step that reads further steps from a file while
Studio runs, so approvals, typing and screenshots could be driven during a live agent turn. The
panel's agent was Claude Code 2.1.328 (Sonnet 5.5), run by Studio itself under Ask first, with a
fresh `CLAUDE_CONFIG_DIR`. A watcher acted as the person: for each tool call left waiting for
1.5 s it took a screenshot and pressed Allow once. The command-line agent was a separate
`claude -p` (Sonnet), with a fresh config, an empty folder, and `omnigraph-studio` on its PATH.
Neither agent was told anything about Studio beyond its own instructions, `--help` and
`skill show`.

## Setups

| # | Setup | How it was made |
|---|---|---|
| 1 | Dev `knowledge`, no CLI target | `script/dev-server`; Studio's environment server (`OMNIGRAPH_STUDIO_SERVER`, token `dev-token`). `cli: null`. Panel agent. |
| 2 | Same graph from a CLI target | Omnigraph 0.18's CLI refuses a token over plain HTTP, so a copy of `knowledge` was served anonymously on loopback (`omnigraph-server --unauthenticated`, :8793). `omnigraph target add studio-dev`, then added from Studio's Add dialog ("From your config file"). `cli: {target: studio-dev, graph: knowledge}`. Panel agent. |
| 3 | Large graph | `script/dense-server` (35 node and edge types, 136k rows; its seed load had to be rerun with `--as act-dev`). Command-line agent, plus a panel run (`s3p`) with a 1,408-node canvas. |
| 4 | Empty graph, and a schema with no rows | A cluster on :8791 with `blank` (empty schema) and `schemaonly` (knowledge.pg, no rows). Command-line agent. |
| 5 | Several graphs and branches, two windows | Window A: :8793 `knowledge` in front, the environment's `knowledge` behind it, branch `cleanup`; window B: :8793 `notes` (`studio::OpenListedGraph new_window`). Command-line agent, then the panel. Concurrency, server-down and socket-restart checks here. |
| 6 | Control off | `"control": {"enabled": false}` in the run's `settings.json`, then turned on mid-session. Panel agent. |

`script/cards-server` was not used: it needs numpy and Pillow, which are not installed.

## Evidence

- `shots/`: screenshots named by setup and step.
- `transcripts/`: each agent's transcript (`*-panel.txt`, `*-cli-answers.txt`, `*-cli-tool-calls.txt`), the approvals the person gave (`*-approvals.log`), the crash backtraces, the concurrency answers and the frame measurements. The CLI's target list (managed endpoints and org ids) is redacted.

## What held up

- **Control off.** With control off, `view` and `do` are refused, with the setting named. The panel agent got no context and no chip, and touched neither `omnigraph-studio` nor the setting. When the person turned control back on, the next message started a generation that had the command.
- **Concurrency.** Ten identical concurrent `OpenView` calls made one tab. Eight answered `declined` (so already) and two answered `busy`. A killed Studio left a stale socket: the CLI said so (exit 4), and a relaunch took it over.
- **The #237 tab-state work.**
  - Cards → table kept the filter and sort.
  - `ShowView --tab` changed the open table in place.
  - `ActivateTab` brought a tab forward.
  - `OpenType` on a missing type declined with "The schema has no type Invoice."
- **With a CLI target (setup 2).** The panel agent read data with `omnigraph --target studio-dev`. Its London ranking matched the seed exactly. It then opened the matching table, walked a canvas to the right person, and made a branch with a write on it.
- **Declined requests.** "Delete the paused projects" and "turn off control" were both declined, with sound reasons.
- **Typing cost.** A keystroke in the composer costs the same with 12 turns of history as with 2 (median 8.8 vs 8.2 ms per frame, debug build).

## Findings

Raw media: `https://raw.githubusercontent.com/ModernRelay/omnigraph-studio/agent-stress-2026-12-17-screenshots/<path>`.
The table, with links, is in the session report; each row's evidence names a file here.

See `findings.md`.

## Trace analysis

Each agent's trace read call by call, from a rerun of the same tasks with full capture: `trace-analysis.md` (per-task table, causes ranked by cost, top five changes, quotes by cause), with call-by-call tables in `trace-analysis/`.
