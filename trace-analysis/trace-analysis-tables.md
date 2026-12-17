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

| Rank | Cause | Tasks it broke or left wrong | Excess commands | Excess cards | Seconds | Tasks touched |
|---|---|---|---|---|---|---|
| 1 | S: Studio behaviour that misled the agent | 7 | 1 | 5 | 57 | 9 |
| 2 | V: `view` or the context says too little, or too much | 3 | 4 | 4 | 48 | 9 |
| 3 | G: Missing or unclear guidance | 1 | 47 | 13 | 145 | 15 |
| 4 | M: The agent's own mistake | 1 | 4 | 0 | 12 | 4 |
| 5 | A: Missing or awkward action, parameter or answer shape | 0 | 21 | 2 | 29 | 13 |
| 6 | E: A decline that doesn't say what to do instead | 0 | 14 | 1 | 28 | 3 |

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
