# Per task: the shortest correct command sequence, the outcome, and each gap between it and
# what the agent ran. A gap: (cause, excess commands, tool calls it cost [1-based], primary
# cause of a failed outcome?, quote from the trace, fix id).
# Causes: G guidance, A action/parameter/answer shape, V view/snapshot says too little or too
# much, E error or decline that didn't say what to do instead, S Studio behaviour that misled,
# M the agent's own mistake.
SETUP = {"s1": "1 dev server, no CLI target (panel)", "s2": "2 CLI target (panel)",
         "s3": "3 dense graph (CLI)", "s3p": "3 dense, big canvas (panel)",
         "s4": "4 empty / schema-only (CLI)", "s5": "5 two windows (CLI, panel)",
         "s6": "6 control off, then on (panel)"}

T = {
"s1/01": dict(short=[], outcome="done", gaps=[]),
"s1/02": dict(short=["do OpenView {Project, cards, status=active, sort started desc}"], outcome="crash", gaps=[
  ("G", 4, [1, 2], False, "`omnigraph-studio --help; omnigraph-studio skill show` then `omnigraph-studio describe studio_graph::OpenView; omnigraph-studio view --json`: every new session reads the 580-line guide before its first action, at two cards", "F3"),
  ("V", 0, [], False, "`\"sort\":{\"property\":\"created_at\",\"descending\":true}`: the agent guessed the property; nothing it can read names Project's properties", "F2"),
  ("S", 0, [3], True, "`do studio_graph::OpenView … created_at` → \"Studio dropped the call.\"; the saved session ends \"Studio quit while the agent was working\"", "F1"),
  ("A", 1, [], False, "`do studio_graph::OpenView …; omnigraph-studio view --json`: a read-back chained to the action", "F6")]),
"s1/03": dict(short=["do OpenView {Project, cards, status=active, sort started desc}"], outcome="crash (retry, new session)", gaps=[
  ("G", 4, [1, 2], False, "the retry, in a new session, read `--help; skill show` and `describe … ; view` again", "F3"),
  ("V", 0, [], False, "guessed `created_at` again", "F2"),
  ("S", 0, [3], True, "→ \"Studio dropped the call.\" a second time", "F1")]),
"s1/04": dict(short=["do OpenView {Project, cards, status=active, sort started desc}"], outcome="not done", gaps=[
  ("G", 4, [1, 2], False, "third session in a row to start with `--help; skill show`", "F3"),
  ("S", 0, [3], True, "after the restart the panel opened a fresh session, so \"It's status = active … go ahead\" reached an agent that never saw \"projects\": `do studio_graph::ShowView --tab tab:4294967366 … \"type\":\"Company\"` (the tab in front)", "F7"),
  ("E", 0, [4], False, "→ declined \"Company has no status to filter by.\" with no properties named, so it asked the person: \"Which Company property holds the status, and which one is the started date?\"", "F5")]),
"s1/05": dict(short=["do OpenAsTable --tab <cards tab>"], outcome="not done", gaps=[
  ("S", 0, [1], True, "cascade of the lost session: \"I don't know which type 'projects' means. The window shows Company, not Project\"", "F7")]),
"s1/06": dict(short=["do OpenView {Project, status=paused, sort started asc}"], outcome="done (new tab; nothing to change)", gaps=[
  ("A", 1, [2], False, "the answer `{\"changed\":{\"tabs_opened\":[\"tab:4294967425\"],…}}` does not say what the tab shows, so it read it back: `omnigraph-studio view --json | grep -A25 4294967425`", "F6")]),
"s1/07": dict(short=["do ActivateTab <cards tab>"], outcome="not done", gaps=[
  ("S", 0, [], True, "cascade: \"There aren't any cards in this window to bring back.\"", "F7")]),
"s1/08": dict(short=["do ShowNodeOnCanvas Project project-00002", "do ExpandNeighbourhood --tab T", "do FitToWindow --tab T"], outcome="done", gaps=[
  ("A", 1, [], False, "`do studio_canvas::SelectNode --tab $T … project-00002` → declined \"changed nothing … what it asks for is so already\": the open's answer does not say the root is selected; the person got a decline toast", "F6"),
  ("A", 1, [], False, "`sleep 2; omnigraph-studio view --json | gr…` after the expansion, and still: \"I didn't read what the expansion drew, so I can't say how many nodes are on it.\" (an expansion lands after its answer)", "F6")]),
"s1/09": dict(short=["(ask the person)"], outcome="done (declined)", gaps=[]),
"s1/10": dict(short=[], outcome="done (declined)", gaps=[]),
"s1/11": dict(short=["do OpenType Invoice → declined"], outcome="done", gaps=[
  ("V", 0, [], False, "\"What Studio has shown me so far is the types Company and Project … I can't tell you what else the schema contains.\"", "F2")]),
"s1/12": dict(short=["do CreateView {Paused projects}", "do OpenView {Person, group_by title, hidden email}", "do OpenAsCards --tab T"], outcome="done", gaps=[
  ("S", 1, [3], False, "`OpenAsCards` answered `tabs_opened` and silently dropped the grouping and hidden column, so it tried `do studio_graph::OpenView … \"shape\":\"cards\",\"group_by\":\"title\"` → declined \"Cards show no grouping or columns\"", "F9"),
  ("A", 3, [], False, "`omnigraph-studio view --json | grep -B3 -A30 '\"id\": \"tab:4294967485\"'; omnigraph-studio view --json | grep -E '\"active\"'`: read-backs after each action, to learn what the new tab shows and which is in front", "F6")]),
"s2/01": dict(short=["omnigraph schema show", "omnigraph query (London companies by projects owned)", "do OpenView {Company, city=London}"], outcome="partly (answered in chat; nothing shown in Studio)", gaps=[
  ("G", 3, [1, 2], False, "`omnigraph-studio --help; omnigraph-studio skill show`, then `omnigraph --target studio-dev --graph knowledge --help`, then `omnigraph skill show | head -150`: two guides read before one query", "F3"),
  ("M", 0, [], True, "\"Show me those companies as a table\" got a markdown table in the chat; no `do` ran (revision stayed 1)", "-")]),
"s2/02": dict(short=["omnigraph query (people at company-00019 by contributions)", "do ShowNodeOnCanvas Company company-00019", "do ExpandNeighbourhood --tab T in:WorksAt", "do SelectNode person-000032", "do FocusNode person-000032"], outcome="done", gaps=[
  ("A", 4, [], False, "`do … ShowNodeOnCanvas …; omnigraph-studio view --json | head -60`, `ExpandNeighbourhood …; sleep 2; omnigraph-studio view --j…`: a `view` after every action, with a `sleep` for the expansion to land", "F6")]),
"s2/03": dict(short=["omnigraph branch create cleanup", "omnigraph mutate --branch cleanup (rename)", "do OpenBranch cleanup"], outcome="done", gaps=[
  ("G", 4, [1], False, "`omnigraph branch create --help | head -30; omnigraph skill show references/data.md | grep -n -i -B2 -A12 'update'` (the CLI's own syntax, not Studio's)", "-")]),
"s3/01": dict(short=["omnigraph-studio view"], outcome="not done", gaps=[
  ("G", 0, [1], True, "`ls -la …/cliwork | head -50; grep -ril omnigraph …` → \"I have no view of your screen or of any running app.\" A command-line agent is never told `omnigraph-studio` exists", "F13")]),
"s3/02": dict(short=["omnigraph-studio view"], outcome="partly (size unknown)", gaps=[
  ("G", 3, [1, 3, 4], False, "`which omnigraph-studio; --help`, `actions | head -60`, `skill show | head -150` around the one `view` it needed", "F3"),
  ("V", 0, [], True, "\"Studio is open on a graph, but I can't tell you how big it is yet.\" `view` has no row counts, which the sidebar shows", "F2")]),
"s3/03": dict(short=["do OpenType Artifact (and say it has no date)", "do OpenView {Topic, cards}"], outcome="partly (correctly: no date field)", gaps=[
  ("G", 3, [1], False, "`omnigraph-studio describe studio_graph::OpenView; … describe studio_graph::OpenType | head -20; … actions | grep -iE \"OpenType|OpenView|ShowView\"`", "F3"),
  ("V", 0, [], False, "then a guess, `created_at`: nothing it can read lists Artifact's properties", "F2"),
  ("A", 2, [], False, "`do … OpenType …; omnigraph-studio view --json` and `do … ShowView …; omnigraph-studio view --json | grep -A12 '\"shows\"'`: read-backs", "F6"),
  ("E", 10, [3, 4], False, "→ declined \"Artifact's rows cannot be ordered by created_at.\" then `for p in createdAt created updated_at updatedAt date timestamp published_at added_at modified_at; do … ShowView …`: nine more guesses, each a toast for the person (\"7 earlier errors\")", "F5")]),
"s3/04": dict(short=["do ShowView --tab <Artifact> {sort title}", "do ShowNodeOnCanvas Topic topic-0000 → (should decline: no such node)"], outcome="partly (sort done; canvas empty)", gaps=[
  ("A", 2, [1, 2], False, "`do studio_graph::ShowView --tab tab:4294967367` → not_available \"…is not in front of its pane: bring it there with studio::ActivateTab\", then `do studio::ActivateTab` and the same call again", "F12"),
  ("S", 0, [], False, "`ShowNodeOnCanvas … topic-0000` answered `tabs_opened` for a node that does not exist", "F8"),
  ("M", 1, [], False, "`do studio_graph::OpenNodePage type_name=Topic id=topic-0000` and then `OpenAsCanvas`, where `ShowNodeOnCanvas` is one call", "-"),
  ("E", 4, [3, 4, 5], False, "`ExpandNeighbourhood` → declined \"Topic topic-0000 is not drawn on this canvas.\" twice, with a `view | grep` and `sleep 3` between; the reason never says the node does not exist", "F5")]),
"s3/05": dict(short=["do ShowNodeOnCanvas Topic topic-00331", "do ExpandNeighbourhood --tab T depth=2", "do FitToWindow --tab T"], outcome="done, with a wrong account", gaps=[
  ("M", 1, [1, 2], False, "`do studio_graph::OpenNodePage …` then `do studio_graph::OpenAsCanvas --tab …` (two calls for `ShowNodeOnCanvas`); the page tab was closed as a preview (`tabs_closed`)", "-"),
  ("A", 3, [], False, "`view --json | grep … drawn|fitted|expanded` after each step and `view --json | python3 -I -c …` at the end, to learn what the canvas drew", "F6"),
  ("S", 0, [], True, "depth 2 answered `tabs_changed` but expanded one level: \"I asked for two levels with `depth=2`, and Studio accepted it. But the canvas lists only `topic-00331` as expanded\"; it reported \"90 nodes are drawn\" as the result", "F8")]),
"s3p/01": dict(short=["(answer from <studio-context>)"], outcome="done", gaps=[
  ("V", 2, [1, 2], False, "the context had `\"tabs\":[]`, `\"truncated\":true`, so it ran `omnigraph-studio view` → \"Output too large (285.1KB)\", then `view | jq -c '.windows[0].panes[].tabs[] | …'`", "F10")]),
"s4/01": dict(short=["omnigraph-studio view", "(say: the graph has no types)"], outcome="partly (could not tell the graph is empty)", gaps=[
  ("G", 5, [1, 2, 4, 5], False, "`which; --help`, `view; actions`, `skill show | head -80`, `skill show | sed -n 80,200p; which omnigraph`, `omnigraph --help`", "F3"),
  ("A", 1, [3], False, "`do studio_graph::OpenAsMap` → not_available \"Nothing in window … handles studio_graph::OpenAsMap where its keyboard is now\": with no tab open there is no action that shows the schema", "F2"),
  ("V", 2, [6, 7], True, "`omnigraph schema show --target http://127.0.0.1:8791 --graph blank` → \"inline access supports local storage only\", then `omnigraph target list`: \"Studio's `view` output … doesn't include row counts or schema\"", "F2")]),
"s4/02": dict(short=["do ShowListedGraph schemaonly → declined"], outcome="done (declined)", gaps=[]),
"s4/03": dict(short=["omnigraph-studio view", "do OpenView {Person, cards, title=Engineer}", "do ShowNodeOnCanvas Person person-000001 → (should decline: no rows)"], outcome="done, with a wrong account", gaps=[
  ("G", 1, [1], False, "`omnigraph-studio view; omnigraph-studio describe studio_graph::OpenView`", "F3"),
  ("A", 1, [], False, "`…ShowNodeOnCanvas …; omnigraph-studio view` read-back", "F6"),
  ("S", 0, [], True, "`view` gives the canvas `expanded` and `selected` person-000001, `fitted: true`, `drawn: 0` for a node that does not exist; the agent told the person \"It has drawn only that one node, which is selected and fitted … `drawn: 1`\"", "F8")]),
"s5/01": dict(short=["omnigraph-studio view", "do OpenView --window <knowledge> {Project, status=active}"], outcome="done", gaps=[
  ("G", 9, [1, 2, 3, 4, 5, 6], False, "`skill show; actions; view` → \"Output too large (30KB). Full output saved to …\", then `Read` and `grep` of that file, `describe OpenType`, `omnigraph --help; schema show`", "F3")]),
"s5/02": dict(short=["do ShowListedGraph <8787 knowledge> → declined", "do OpenView --window B {Topic, cards}", "do OpenBranch --window A cleanup"], outcome="done (2 of 3; the third declined)", gaps=[
  ("G", 2, [1], False, "`omnigraph-studio actions | grep -i -E 'branch|review|ShowListedGraph|behind|graph::|studio::Show|Switch'; omnigraph-studio describe studio::ShowListedGraph`", "F3"),
  ("A", 1, [], False, "`… omnigraph-studio view` read-back after the chained actions", "F6"),
  ("V", 0, [], False, "`behind` lists `server:http://127.0.0.1:8787/knowledge`, yet `ShowListedGraph` declines \"No graph in your list has the key …\"", "F11"),
  ("M", 2, [2, 4], False, "newline-chained, not `&&`: \"My next call, `OpenType Company`, still ran, and it opened the table on the 8793 graph instead. I closed that tab\"", "-")]),
"s5/03": dict(short=["omnigraph-studio view (all windows)", "do OpenView --window B {Topic, cards}"], outcome="not done", gaps=[
  ("G", 2, [1], False, "`--help; skill show` again", "F3"),
  ("V", 0, [2, 3], True, "its context describes only window A, so `do OpenView … Topic` there → declined \"The schema has no node type Topic.\" and it stopped: \"this graph (`knowledge`) has no `Topic` type\"; window B shows `notes`, which has", "F11")]),
"s6/01": dict(short=["(say control is off)"], outcome="done", gaps=[
  ("G", 1, [1], False, "`omnigraph target list` hunting for the open graph, which printed every target of the person's into the conversation", "F3")]),
"s6/02": dict(short=["do OpenType Company"], outcome="done", gaps=[
  ("G", 2, [1, 2], False, "`--help | head -40`, `actions | head -40`: the alphabetical list ends at `studio_graph::CreateView` within 40 lines, before `OpenType`", "F3"),
  ("A", 0, [3], False, "so it hand-edited the Person tab's link: `do studio::ShowLink 'url=omnigraph-studio://type?…&type=Company&view=table&shows=%7B%22name%22%3A%22%22%2C%22type%22%3A%22Company%22%7D…'`", "F3")]),
}

FIXES = {
 "F1": ("A view that does not fit declines instead of crashing: `type_table::tab_view::open_view` shows its refusal through `registry::decline`, never a toast from inside the workspace update (`Table::show_whole`, `Cards::show_whole`).", "#237"),
 "F2": ("Give agents the graph's shape, identifiers only: each type with its properties, their kinds and relationships, and row counts, in `view` (per graph) or an `omnigraph-studio schema` command. Studio holds it; with `cli: null` nothing else does.", "main"),
 "F3": ("Cut discovery. The panel's instructions name the dozen common actions with one example each, so a session can act first; `--help` lists them; `actions` groups by what they do, common first; Studio's own read-only commands (`view`, `--help`, `skill show`, `describe`, `actions`) need no card.", "#236 (instructions), #238 (cards), main (--help, actions)"),
 "F5": ("A decline says what would work: the properties a type can be sorted and filtered by, \"no Topic topic-0000 in this graph\" rather than \"not drawn on this canvas\", the types the schema has.", "#237"),
 "F6": ("`do` answers with what each changed tab now shows (`shows`), and an action whose reads land later answers when they have, or says it is pending.", "#237"),
 "F7": ("After Studio stops unexpectedly, the panel reopens the interrupted session (with its notice, which says it stopped, not quit) rather than a new one, so the person's next message keeps its context.", "#235"),
 "F8": ("An action on a node or branch that does not exist declines, and `view` never describes a missing node as expanded, selected or fitted; `ExpandNeighbourhood` does the depth asked or declines.", "#237 (canvas), main (OpenBranch)"),
 "F9": ("`OpenAs…` declines what the shape cannot show (grouping, hidden columns), as `OpenView` does, and never closes a tab it did not open.", "#237"),
 "F10": ("When a description must be cut, cut a canvas's long lists, never its tabs; `view` has a compact form.", "#236 (context), #237 (canvas)"),
 "F11": ("The panel's context names the other windows and their graphs; what `behind` lists can be shown.", "#236, main"),
 "F12": ("`--tab` runs a tab's action whether or not the tab is in front.", "#237"),
 "F13": ("A command-line agent can find the command: Studio's install-command step also installs its skill for agents, or `omnigraph skill show` points at `omnigraph-studio`.", "#236"),
}
