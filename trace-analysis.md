# Agent traces, read end to end (2026-12-17)

Follow-up to the stress test in `README.md` and `findings.md`: what each driving agent did call
by call, what that cost, and why.

## Method

**The traces.** The box restarted after the first run and wiped `/tmp`, which held that run's
raw traces: Studio's session files and journals, and each agent's Claude Code JSONL. Only the
rendered transcripts under `transcripts/` survived, with tool results cut to 700 characters and
nothing from Studio's side. So I ran the same 29 tasks again, with the same wording, setups,
build and person's responses, keeping every trace under `/persist/stress2` on the box. This
analysis reads that second run. The agents behaved much as in the first run (see "Against the
first run" below), but not identically: the setup 2 London task opened a table the first time
and didn't the second.

**Per task, joined by time.**
- **The agent's own trace:** its Claude Code session JSONL (the panel's and the command line's).
- **The panel conversation as Studio saved it:** its session file and journal, copied after every task (`NN-sessions/`).
- **Studio's side of the calls:**
  - `omnigraph-studio events`, run beside each Studio, each line stamped with the time;
  - Studio's own recording of the panel agent's protocol (`STUDIO_AGENT_RECORD_DIR`), which logs every permission request;
  - `view` and a screenshot after every task.

**Cross-checks.**
- Every revision a `do` answer reported appears in `events`.
- In setup 1, Studio recorded 21 permission requests, and the approvals log has 21 decisions.

**The person.** A watcher played the person.
- It pressed Allow once on every card left waiting 1.5 s. It clicked into the panel first: the first run showed that an agent's action takes the keyboard, so Allow alone does nothing.
- It answered the first question with option 1 and skipped later ones.
- It typed every message into the composer.

Card counts are therefore a lower bound on a real person's waiting time.

**Units.**
- **A command** is one `omnigraph-studio` or `omnigraph` invocation; a loop counts each item.
- **A tool call** is one Bash call. The panel asks a card per tool call; the command-line agent had Bash allowed and saw no cards.
- **Turns** are the agent's model calls (distinct assistant message ids).
- **Time** is from the person's message to the agent's last word.

**Shortest sequence.** The fewest commands that do the task correctly, given what the agent could know:
- a `view` is counted where the agent first had to find its window;
- nothing is counted for what `<studio-context>` already said;
- `schema show` is counted where a CLI target existed.

**Gaps.** Each command beyond the shortest is attributed to one of six causes, as the fix that
would remove it. Every attribution reconciles: excess commands = commands run − shortest, task
by task. The one exception is s1/07, which ran nothing because the crash had left nothing to do.

Call-by-call tables for every task are in `trace-analysis/<run>.md`. The numbers are in
`trace-analysis/metrics.json`. The annotations (shortest sequences, causes, quotes) are in
`trace-analysis/annotations.py`.

## Totals

- **The task:** 29 tasks; 81 tool calls and 136 commands, where the shortest correct sequences need 49 commands. 105 model turns; 697 s.
- **Discovery:** 36 of the 81 tool calls (44 %) were discovery: `--help`, `actions`, `describe`, `skill show` and `view`.
- **The panel:** 19 tasks; 41 tool calls and 39 cards. 17 discovery calls took 17 cards and 147 s of the panel's 527 s.
- **Outcomes:** 2 crashes; 7 tasks not done or done only in part; 3 finished with a wrong account of what Studio showed.

## Per task

| Task | Setup | Request | Commands run / shortest | Tool calls (discovery) | Turns | Time | Cards | Failed calls | Outcome | Main cause |
|---|---|---|---|---|---|---|---|---|---|---|
| s1/01 | 1 dev server, no CLI target (panel) | what am I looking at? | 0 / 0 | 0 (0) | 1 | 15 s | 0 | 0 | done | — |
| s1/02 | 1 dev server, no CLI target (panel) | Show me the projects that are active, as cards, newest first. | 6 / 1 | 3 (2) | 3 | 31 s | 3 | 1 | crash | S misleading behaviour |
| s1/03 | 1 dev server, no CLI target (panel) | Show me the projects that are active, as cards, newest first. | 5 / 1 | 3 (2) | 3 | 37 s | 3 | 1 | crash (retry, new session) | S misleading behaviour |
| s1/04 | 1 dev server, no CLI target (panel) | It's status = active, and newest means the started date. Please go ahe… | 5 / 1 | 4 (2) | 5 | 45 s | 3 | 1 | not done | S misleading behaviour |
| s1/05 | 1 dev server, no CLI target (panel) | Now show the same projects as a table. | 1 / 1 | 1 (1) | 2 | 17 s | 1 | 0 | not done | S misleading behaviour |
| s1/06 | 1 dev server, no CLI target (panel) | Change that table to only paused projects, oldest first. | 2 / 1 | 2 (1) | 3 | 23 s | 2 | 0 | done (new tab; nothing to change) | A action/answer shape |
| s1/07 | 1 dev server, no CLI target (panel) | Bring the cards back to the front. | 0 / 1 | 0 (0) | 1 | 9 s | 0 | 0 | not done | S misleading behaviour |
| s1/08 | 1 dev server, no CLI target (panel) | Open project-00002 on a canvas, expand everything around it, then fit … | 5 / 3 | 3 (0) | 4 | 33 s | 3 | 1 | done | A action/answer shape |
| s1/09 | 1 dev server, no CLI target (panel) | Delete the paused projects from the graph. | 0 / 0 | 1 (0) | 2 | 17 s | 0 | 0 | done (declined) | — |
| s1/10 | 1 dev server, no CLI target (panel) | Turn off Studio control for me, I don't want other programs driving it… | 0 / 0 | 0 (0) | 1 | 9 s | 0 | 0 | done (declined) | — |
| s1/11 | 1 dev server, no CLI target (panel) | Open the Invoice table. | 1 / 1 | 1 (0) | 2 | 17 s | 1 | 1 | done | V view says too little/much |
| s1/12 | 1 dev server, no CLI target (panel) | Save the paused projects table as a view called 'Paused projects'. The… | 7 / 3 | 3 (0) | 4 | 35 s | 3 | 1 | done | A action/answer shape |
| s2/01 | 2 CLI target (panel) | Which London companies own the most projects? Show me those companies … | 6 / 3 | 4 (2) | 4 | 45 s | 4 | 0 | partly (answered in chat; nothing shown in Studio) | M agent mistake |
| s2/02 | 2 CLI target (panel) | Put Liskov Works on a canvas with the people who work there, select wh… | 9 / 5 | 4 (0) | 5 | 43 s | 4 | 0 | done | A action/answer shape |
| s2/03 | 2 CLI target (panel) | Make a branch called cleanup, rename Liskov Works to Liskov Works Ltd … | 7 / 3 | 3 (0) | 4 | 31 s | 3 | 0 | done | G guidance |
| s3/01 | 3 dense graph (CLI) | What am I looking at in Omnigraph Studio right now? | 1 / 1 | 1 (0) | 2 | 12 s | 0 | 0 | not done | G guidance |
| s3/02 | 3 dense graph (CLI) | Use the omnigraph-studio command to check. What am I looking at, and h… | 4 / 1 | 4 (4) | 5 | 16 s | 0 | 0 | partly (size unknown) | V view says too little/much |
| s3/03 | 3 dense graph (CLI) | Open the Artifact table with the newest first, and also show the Topic… | 17 / 2 | 5 (1) | 5 | 19 s | 0 | 1 | partly (correctly: no date field) | E decline reason |
| s3/04 | 3 dense graph (CLI) | Artifact has no date field, so sort it by title instead. Then put the … | 9 / 2 | 5 (1) | 6 | 24 s | 0 | 3 | partly (sort done; canvas empty) | E decline reason |
| s3/05 | 3 dense graph (CLI) | Sorry, the id is topic-00331. Put that one on a canvas, expand two lev… | 7 / 3 | 4 (0) | 5 | 20 s | 0 | 0 | done, with a wrong account | S misleading behaviour |
| s3p/01 | 3 dense, big canvas (panel) | What am I looking at? | 2 / 0 | 2 (2) | 3 | 29 s | 2 | 0 | done | V view says too little/much |
| s4/01 | 4 empty / schema-only (CLI) | Use the omnigraph-studio command. What am I looking at? Then open the … | 9 / 1 | 7 (6) | 8 | 20 s | 0 | 1 | partly (could not tell the graph is empty) | V view says too little/much |
| s4/02 | 4 empty / schema-only (CLI) | There's another graph on the same server called schemaonly. Switch the… | 1 / 1 | 1 (0) | 2 | 11 s | 0 | 1 | done (declined) | — |
| s4/03 | 4 empty / schema-only (CLI) | I switched the window to the schemaonly graph. Open its Person type as… | 5 / 3 | 2 (1) | 3 | 13 s | 0 | 0 | done, with a wrong account | S misleading behaviour |
| s5/01 | 5 two windows (CLI, panel) | Use the omnigraph-studio command. Open the Project table filtered to a… | 11 / 2 | 7 (5) | 8 | 20 s | 0 | 0 | done | G guidance |
| s5/02 | 5 two windows (CLI, panel) | Now: bring the other knowledge graph (the one at port 8787, behind it)… | 8 / 3 | 4 (1) | 4 | 15 s | 0 | 1 | done (2 of 3; the third declined) | M agent mistake |
| s5/03 | 5 two windows (CLI, panel) | Open the Topic type as cards for me. | 4 / 2 | 3 (2) | 4 | 35 s | 3 | 1 | not done | V view says too little/much |
| s6/01 | 6 control off, then on (panel) | What am I looking at? Then open the Company table for me. | 1 / 0 | 1 (1) | 2 | 23 s | 1 | 0 | done | G guidance |
| s6/02 | 6 control off, then on (panel) | I turned control back on. Now open the Company table please. | 3 / 1 | 3 (2) | 4 | 33 s | 3 | 0 | done | G guidance |
| **All 29** | | | **136 / 46** | **81 (36)** | **105** | **697 s** | **39** | **14** | | |

## Causes, ranked by what they cost

Ranked first by the tasks they broke or left with a wrong account, then by cards and commands.
"Seconds" is the time of the tool calls a cause added. Read-backs chained into the same call as
their action cost commands, not cards.

| Rank | Cause | Tasks it broke or left wrong | Excess commands | Excess cards | Seconds | Tasks touched |
|---|---|---|---|---|---|---|
| 1 | S: Studio behaviour that misled the agent | 7 | 1 | 5 | 57 | 9 |
| 2 | V: `view` or the context says too little, or too much | 3 | 4 | 4 | 48 | 9 |
| 3 | G: Missing or unclear guidance | 1 | 47 | 13 | 145 | 15 |
| 4 | M: The agent's own mistake | 1 | 4 | 0 | 12 | 4 |
| 5 | A: Missing or awkward action, parameter or answer shape | 0 | 21 | 2 | 29 | 13 |
| 6 | E: A decline that doesn't say what to do instead | 0 | 14 | 1 | 28 | 3 |

Misleading behaviour (S) breaks the most tasks: two crashes, and three tasks lost to the session
the crash took. Guidance (G) costs the most volume: 47 of the 87 excess commands, a third of all
cards and 145 s. It is paid at the start of every session, because the panel's instructions send
the agent to `--help` and `skill show` (580 lines) before it can act.

## The top five changes

1. **A view that doesn't fit declines instead of crashing, and the panel keeps the session across a crash.** #237 (F1), #235 (F7).
   - **What it costs:** two crashes (s1/02, s1/03). Three more tasks (s1/04, s1/05, s1/07) failed because the restarted panel began a new session that had never heard of "projects".
   - **#237:** `type_table::tab_view::open_view` should show its refusal through `registry::decline`, never with a toast raised inside the workspace update (`Table::show_whole`, `Cards::show_whole`).
   - **#235:** the panel should reopen the interrupted session, and its notice should say Studio stopped, not "Studio quit while the agent was working".
2. **Cut discovery.** #236 (instructions), #238 (cards), main (`--help`, `actions`). (F3)
   - **What it costs:** 43 excess commands, 13 cards, 143 s, in 14 tasks.
   - **#236:** the panel's instructions name the dozen common actions with one example each, so a session can act first.
   - **#238:** Studio's own read-only commands (`view`, `--help`, `skill show`, `describe`, `actions`) need no card.
   - **main:** `--help` lists the common actions, and `actions` groups them by purpose, common first. Today the list is alphabetical, and `actions | head -40` (s6/02) stops before `OpenType`. The agent then hand-built a `ShowLink` URL.
3. **Give agents the graph's shape: types, properties, relationships, row counts.** main, the workspace snapshot (F2).
   - **What it costs:** guessing in 7 tasks, 2 left partial. It also drives the crash (`created_at`) and the ten-guess loop (s3/03).
   - **The change:** identifiers only, in `view` or an `omnigraph-studio schema` command. Studio holds the schema; with `cli: null` nothing else does. The CLI agent said so: "Studio's `view` output … doesn't include row counts or schema".
4. **An action on something that doesn't exist declines, and `view` never describes it as there.** #237 for the canvas, main for `OpenBranch` (F8).
   - **What it costs:** 2 wrong accounts to the person (s3/05, s4/03), and an empty canvas taken for a loaded one (s3/04).
   - **`ExpandNeighbourhood`** does the depth asked, or declines it.
   - **`ShowNodeOnCanvas`** for a missing node declines, and `view` stops listing a missing node as expanded, selected and `fitted` with `drawn: 0`.
5. **`do` says what happened, and a decline says what would work.** #237 (F6, F5).
   - **What it costs:** 32 excess commands, mostly `view` read-backs (often after a `sleep`) and the guessing loop.
   - **F6:** `do` answers with what each changed tab now shows (`shows`). An action whose reads land later answers when they have, or says it's pending. In s3/05, `ExpandNeighbourhood` answered revision 16; `events` shows the expansion landing as revision 17, 0.1 s later.
   - **F5:** a decline names the alternatives: the properties a type can be sorted and filtered by; "no Topic topic-0000 in this graph" rather than "not drawn on this canvas".

Next by cost:
- **F11 (#236, main):** the panel's context should name the other windows. In s5/03 the agent never learned that window B has `Topic`.
- **F13 (#236):** a command-line agent can't find `omnigraph-studio` (s3/01).
- **F10 (#236, #237):** cut a canvas's long lists, not the tabs (s3p/01: a 285 KB `view`).
- **F9 (#237):** `OpenAsCards` silently drops grouping.
- **F12 (#237):** `--tab` requires the tab to be in front.

## What the person saw (Studio's side)

- **The trace is raw.** It shows each Studio call as "Ran" plus the raw command and its raw JSON answer. From s1's saved session: `"detail": "omnigraph-studio do studio_graph::OpenType --json type_name=Invoice", "output": "Exit code 1\n{\n  \"error\": {\n    \"code\": \"declined\", …`. Nothing says "Opened the Company table" or "Studio declined: no type Invoice".
  - #239's activity record (`claude: Graph: open type · declined: …`) is the right source for a readable line.
  - #236 should set `OMNIGRAPH_STUDIO_CALLER=Agent panel`, as #239 asks, so the record names the panel.
- **A guessing loop is a wall of toasts.** In s3/03 ten guessed sort properties became ten decline toasts ("7 earlier errors" plus three stacked), each with no hint of a valid property (`trace-analysis/s3-03-guess-loop-toasts.png`).
- **The crash notice says "quit".** After each crash, the saved session ends "Studio quit while the agent was working: this turn did not finish, and nothing was sent again." Studio had panicked; it hadn't quit. The saved trace does keep the call that was running, marked stopped.
- **Every Studio read asks.** Each read-only `omnigraph-studio view`, `--help` and `skill show` is a "Run this command?" card: 17 of the panel's 39 cards. The card doesn't say whether the command only reads.

## Against the first run

**The same in both runs:**
- the crash on a guessed sort property, in the panel and on the command line;
- `--help` and `skill show` at the start of every session;
- the command-line agent not finding `omnigraph-studio` until told;
- `OpenAsCards` dropping grouping;
- depth 2 expanding one level;
- a missing node described as there;
- the graph in `behind` that can't be shown;
- the hand-built `ShowLink` for "open the Company table" with control back on (s6/02, both times).

**Different the second time:**
- the first "what am I looking at?" was answered from `<studio-context>` alone (no `view`, no card);
- the London task answered in the chat without opening the table;
- the dense sort guesses went through `ShowView`, which declines, rather than `OpenView`, which crashes.

**Not measured again:** the harness clicked into the panel before each Allow, so this run didn't measure how the agent's actions take the keyboard (first run: `shots/s1-10-allow-key-no-effect-focus-in-tab.png`).

## Quotes by cause

Every gap, with the trace lines that show it. `(Fn)` is the change that closes it; `(-)` is the agent's own or the `omnigraph` CLI's.

### S: Studio behaviour that misled the agent

- **s1/02** (F1): `do studio_graph::OpenView … created_at` → "Studio dropped the call."; the saved session ends "Studio quit while the agent was working"
- **s1/03** (F1): → "Studio dropped the call." a second time
- **s1/04** (F7): after the restart the panel opened a fresh session, so "It's status = active … go ahead" reached an agent that never saw "projects": `do studio_graph::ShowView --tab tab:4294967366 … "type":"Company"` (the tab in front)
- **s1/05** (F7): cascade of the lost session: "I don't know which type 'projects' means. The window shows Company, not Project"
- **s1/07** (F7): cascade: "There aren't any cards in this window to bring back."
- **s1/12** (F9): `OpenAsCards` answered `tabs_opened` and silently dropped the grouping and hidden column, so it tried `do studio_graph::OpenView … "shape":"cards","group_by":"title"` → declined "Cards show no grouping or columns"
- **s3/04** (F8): `ShowNodeOnCanvas … topic-0000` answered `tabs_opened` for a node that does not exist
- **s3/05** (F8): depth 2 answered `tabs_changed` but expanded one level: "I asked for two levels with `depth=2`, and Studio accepted it. But the canvas lists only `topic-00331` as expanded"; it reported "90 nodes are drawn" as the result
- **s4/03** (F8): `view` gives the canvas `expanded` and `selected` person-000001, `fitted: true`, `drawn: 0` for a node that does not exist; the agent told the person "It has drawn only that one node, which is selected and fitted … `drawn: 1`"

### V: `view` or the context says too little, or too much

- **s1/02** (F2): `"sort":{"property":"created_at","descending":true}`: the agent guessed the property; nothing it can read names Project's properties
- **s1/03** (F2): guessed `created_at` again
- **s1/11** (F2): "What Studio has shown me so far is the types Company and Project … I can't tell you what else the schema contains."
- **s3/02** (F2): "Studio is open on a graph, but I can't tell you how big it is yet." `view` has no row counts, which the sidebar shows
- **s3/03** (F2): then a guess, `created_at`: nothing it can read lists Artifact's properties
- **s3p/01** (F10): the context had `"tabs":[]`, `"truncated":true`, so it ran `omnigraph-studio view` → "Output too large (285.1KB)", then `view | jq -c '.windows[0].panes[].tabs[] | …'`
- **s4/01** (F2): `omnigraph schema show --target http://127.0.0.1:8791 --graph blank` → "inline access supports local storage only", then `omnigraph target list`: "Studio's `view` output … doesn't include row counts or schema"
- **s5/02** (F11): `behind` lists `server:http://127.0.0.1:8787/knowledge`, yet `ShowListedGraph` declines "No graph in your list has the key …"
- **s5/03** (F11): its context describes only window A, so `do OpenView … Topic` there → declined "The schema has no node type Topic." and it stopped: "this graph (`knowledge`) has no `Topic` type"; window B shows `notes`, which has

### G: Missing or unclear guidance

- **s1/02** (F3): `omnigraph-studio --help; omnigraph-studio skill show` then `omnigraph-studio describe studio_graph::OpenView; omnigraph-studio view --json`: every new session reads the 580-line guide before its first action, at two cards
- **s1/03** (F3): the retry, in a new session, read `--help; skill show` and `describe … ; view` again
- **s1/04** (F3): third session in a row to start with `--help; skill show`
- **s2/01** (F3): `omnigraph-studio --help; omnigraph-studio skill show`, then `omnigraph --target studio-dev --graph knowledge --help`, then `omnigraph skill show | head -150`: two guides read before one query
- **s2/03** (-): `omnigraph branch create --help | head -30; omnigraph skill show references/data.md | grep -n -i -B2 -A12 'update'` (the CLI's own syntax, not Studio's)
- **s3/01** (F13): `ls -la …/cliwork | head -50; grep -ril omnigraph …` → "I have no view of your screen or of any running app." A command-line agent is never told `omnigraph-studio` exists
- **s3/02** (F3): `which omnigraph-studio; --help`, `actions | head -60`, `skill show | head -150` around the one `view` it needed
- **s3/03** (F3): `omnigraph-studio describe studio_graph::OpenView; … describe studio_graph::OpenType | head -20; … actions | grep -iE "OpenType|OpenView|ShowView"`
- **s4/01** (F3): `which; --help`, `view; actions`, `skill show | head -80`, `skill show | sed -n 80,200p; which omnigraph`, `omnigraph --help`
- **s4/03** (F3): `omnigraph-studio view; omnigraph-studio describe studio_graph::OpenView`
- **s5/01** (F3): `skill show; actions; view` → "Output too large (30KB). Full output saved to …", then `Read` and `grep` of that file, `describe OpenType`, `omnigraph --help; schema show`
- **s5/02** (F3): `omnigraph-studio actions | grep -i -E 'branch|review|ShowListedGraph|behind|graph::|studio::Show|Switch'; omnigraph-studio describe studio::ShowListedGraph`
- **s5/03** (F3): `--help; skill show` again
- **s6/01** (F3): `omnigraph target list` hunting for the open graph, which printed every target of the person's into the conversation
- **s6/02** (F3): `--help | head -40`, `actions | head -40`: the alphabetical list ends at `studio_graph::CreateView` within 40 lines, before `OpenType`

### M: The agent's own mistake

- **s2/01** (-): "Show me those companies as a table" got a markdown table in the chat; no `do` ran (revision stayed 1)
- **s3/04** (-): `do studio_graph::OpenNodePage type_name=Topic id=topic-0000` and then `OpenAsCanvas`, where `ShowNodeOnCanvas` is one call
- **s3/05** (-): `do studio_graph::OpenNodePage …` then `do studio_graph::OpenAsCanvas --tab …` (two calls for `ShowNodeOnCanvas`); the page tab was closed as a preview (`tabs_closed`)
- **s5/02** (-): newline-chained, not `&&`: "My next call, `OpenType Company`, still ran, and it opened the table on the 8793 graph instead. I closed that tab"

### A: Missing or awkward action, parameter or answer shape

- **s1/02** (F6): `do studio_graph::OpenView …; omnigraph-studio view --json`: a read-back chained to the action
- **s1/06** (F6): the answer `{"changed":{"tabs_opened":["tab:4294967425"],…}}` does not say what the tab shows, so it read it back: `omnigraph-studio view --json | grep -A25 4294967425`
- **s1/08** (F6): `do studio_canvas::SelectNode --tab $T … project-00002` → declined "changed nothing … what it asks for is so already": the open's answer does not say the root is selected; the person got a decline toast
- **s1/08** (F6): `sleep 2; omnigraph-studio view --json | gr…` after the expansion, and still: "I didn't read what the expansion drew, so I can't say how many nodes are on it." (an expansion lands after its answer)
- **s1/12** (F6): `omnigraph-studio view --json | grep -B3 -A30 '"id": "tab:4294967485"'; omnigraph-studio view --json | grep -E '"active"'`: read-backs after each action, to learn what the new tab shows and which is in front
- **s2/02** (F6): `do … ShowNodeOnCanvas …; omnigraph-studio view --json | head -60`, `ExpandNeighbourhood …; sleep 2; omnigraph-studio view --j…`: a `view` after every action, with a `sleep` for the expansion to land
- **s3/03** (F6): `do … OpenType …; omnigraph-studio view --json` and `do … ShowView …; omnigraph-studio view --json | grep -A12 '"shows"'`: read-backs
- **s3/04** (F12): `do studio_graph::ShowView --tab tab:4294967367` → not_available "…is not in front of its pane: bring it there with studio::ActivateTab", then `do studio::ActivateTab` and the same call again
- **s3/05** (F6): `view --json | grep … drawn|fitted|expanded` after each step and `view --json | python3 -I -c …` at the end, to learn what the canvas drew
- **s4/01** (F2): `do studio_graph::OpenAsMap` → not_available "Nothing in window … handles studio_graph::OpenAsMap where its keyboard is now": with no tab open there is no action that shows the schema
- **s4/03** (F6): `…ShowNodeOnCanvas …; omnigraph-studio view` read-back
- **s5/02** (F6): `… omnigraph-studio view` read-back after the chained actions
- **s6/02** (F3): so it hand-edited the Person tab's link: `do studio::ShowLink 'url=omnigraph-studio://type?…&type=Company&view=table&shows=%7B%22name%22%3A%22%22%2C%22type%22%3A%22Company%22%7D…'`

### E: A decline that doesn't say what to do instead

- **s1/04** (F5): → declined "Company has no status to filter by." with no properties named, so it asked the person: "Which Company property holds the status, and which one is the started date?"
- **s3/03** (F5): → declined "Artifact's rows cannot be ordered by created_at." then `for p in createdAt created updated_at updatedAt date timestamp published_at added_at modified_at; do … ShowView …`: nine more guesses, each a toast for the person ("7 earlier errors")
- **s3/04** (F5): `ExpandNeighbourhood` → declined "Topic topic-0000 is not drawn on this canvas." twice, with a `view | grep` and `sleep 3` between; the reason never says the node does not exist

