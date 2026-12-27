# 061: Views first, and one result in three modes

Status: built 2026-12-27 (branch `feat/stored-workflows-b7`, with [060](../060-stored-workflows/plan.md))

## Problem

[060](../060-stored-workflows/plan.md) made a stored question easy to open and its key columns
links to nodes. Three things still made it hard to *keep and use*:

- **Views were not the front door.** The Data panel's Views section was drawn only once a view
  existed, and its "+" worked only from an open type table. A person with no views, or with a
  graph of a hundred stored questions, had no way to find that a view could be made from one.
  Query views opened as a table whatever they had last been, with `Open as Table` the only entry in
  their menu.
- **A question's nodes were a dead end.** A result's Tree and Graph were two buttons in the status
  bar, each opening a one-way tab with no way back, no selection carried over, a canvas that
  could not be opened further (a click selected, a double click left for a new walk) and
  nodes only where the compiler typed a whole-node column: the key columns 060 links were
  invisible to them.
- **Type views and query views disagreed** about what "last shown as" meant: `SavedView.shape`
  (spec 024) was written by nothing and read by nothing.

This plan makes Views the way into both kinds of thing, and a result one thing in three modes.

## Principles

- I, II, V: a mode switch reads nothing and runs nothing. The rows, the commit they were read at
  and the values that asked are fixed; a neighbour opened under a row reads at that commit; a
  result read again is shown only when the person switches to a mode again.
- III, IV: nothing here writes to a graph. Making a view writes the person's settings, once, when
  they choose; a question that changes data is never offered as a view's source.
- VI, VIII, XIII: every control has an action, a tooltip and a key where the strip has one; a
  pick that opens something to look at is explicit (choosing, ↵, a double click); a preview, a
  restored tab and a link never run or switch mode.
- IX: a result hands at most 5,000 nodes to its tree and canvas; the canvas keeps its own node cap.

## Design

### 1. One list of views, one way to make one

- The **Views** section is the Data panel's first section and is always there. With no view it
  says "No views yet" and how to make one. Query views and type views are one list, in the order
  they were made; a row's icon says what it is made from (a type's table, a stored question).
- **+** is always enabled and is `studio_graph::NewView` (palette, no default key). It opens a
  searchable list of **every** node type and stored read the graph offers (never a write), in a
  window of eight rows that scrolls, with ↑ ↓ Home End and ↵ walking all of it and keeping the selected row
  in view. Nothing typed: Questions and Types each under a heading with its count, and chips
  (All, Questions, Types; Tab goes round them) that filter by source. Text typed: one list ranked
  by the title, an exact title or technical name first (so a type is never buried under questions
  that hold its name), then a title that begins with it, a word of it, one that holds it, then
  the description; every word must be found in the title, the technical name or the description.
  Two questions that humanize to one title show their technical names. Types are listed
  once the schema is read, and the stored questions say as they are: being read, or failed, with
  why and "Try again".
- Choosing makes the view, named as the type or the question is ("Outstanding tasks", then
  "… 2"), and opens it to be looked at: a read that is ready shows its answer. It is renamed,
  duplicated and deleted in the sidebar as any view is. The table toolbar's "Save view…" is
  unchanged: it saves what a table's filters hold.
- A view's right-click menu: **Open**, then **Open as Table**, **Open as Tree**, and for a
  question **Open as Canvas**. Choosing a mode opens the view to be looked at in it, and it is the
  view's from then on (below). A view of a `.gq` file opens in its file's tab and has no modes.
- Opening is the same everywhere: a click previews (nothing runs), a double click, ↵ or a mode in
  the menu opens and shows the answer, a restored tab and a link never run.

### 2. One result, three modes

A query tab (a stored question, a saved view of one, or a file's query) that has answered offers
the standard view strip as its first toolbar item: **Table** (this tab), **Tree**, **Canvas**. They
are the one result:

- **Identity.** The mode tabs are named by the query tab's key (`stored-query:<name>`,
  `view:<id>`, `file:<path>`): the tree is `tree-result:<graph>:<key>`, the canvas
  `canvas-result:<graph>:<key>`. There is one of each per query tab, whatever rows it holds now.
  Switching to a mode again shows the *current* result in the tab the person already has, with
  its camera, its open rows and its dragged nodes kept, rather than a second tab (the older rule,
  "a changed set is another tab", stays for sets that are not a query's result).
- **One walk.** The tree and the canvas of a result share one `Exploration`
  (`Exploration::for_result`), the same one a tree and canvas of a walk from a node share. What is
  open and selected in one is open and selected in the other. The result's nodes are its roots
  (`SetRoots::Listed`), and the exploration reads what opens under them at the commit the rows were
  read at while the tab follows its branch (`snapshot`), or at the commit it holds.
- **Names.** A linked key is shown by its key unless the person chose a *display column* in the
  Link nodes menu ("Show nodes as": any other text column of the result, or "Key only"), per
  graph, query and key column (`row_labels`, kept with the link and cleared with it). The name is
  that column's text in the row the node was first named in, from rows the result already holds:
  no further question is asked, nothing is guessed from a column's name, and a choice whose column
  the result no longer has shows the key (the choice is kept). A whole node keeps its type's own
  label.
- **Which nodes.** Only what the question says is a node: a column that returns whole nodes
  (the compiler's type), and a column the person linked to a node type with 060's *Link nodes*
  (including a column an alias names). Nothing is read from a column's name or a value's look.
  A node that comes again in another row or column is the one already there; an empty or missing
  key is no node. A result with no node column stays a table: Tree and Canvas stay in the strip,
  disabled, and the tooltip says why ("return whole nodes, or link a key column with Link
  nodes"). Aggregates and counts are such results.
- **Matches and neighbours.** The nodes the question returned are the *matches*. In the tree
  they are the top rows, in a root's weight with its type's mark; a neighbour opened under one is
  lighter, and says "in the result" when it is also a match. On the canvas they are the walk's
  roots, drawn as roots are, with the pairs that share a row joined; the summary reads "3 matches ·
  4 neighbours opened". Clicking a chip opens what it relates to, as on any canvas; a double click
  opens its page.
- **Selection.** The node selected in the table (the cell's own, else the row's first) is selected
  in the mode it goes to; choosing Table from the tree or canvas selects the cell that holds the
  node selected there, scrolled into view, and leaves the selection alone for a node the rows do
  not hold. Table and Tree and Canvas find each other by the key, not by position.
- **Going back.** *Table* finds the open query tab by its key and never opens one: a result's
  table that was closed says so and reads nothing, since opening it would read what nobody asked.
- **Bounds.** At most 5,000 nodes go to a mode (the tooltip says "Show the first 5,000 of 12,031");
  the canvas keeps its node cap and says how many it left out; a rerun with other rows or an empty
  result shows them (an empty canvas says "No nodes in the result"); a node that left the
  rows takes what was open under it with it, one that stays keeps it, and the selection stays
  only if its row does.
- **Staleness.** A mode's tab shows the answer it was asked for; the query tab's own "Newer
  data · Refresh" is the one signal. Switching to the mode again after a rerun updates it:
  its rows, and what was read under them. A rerun at **another commit** (the branch moved, other
  inputs on a newer head, a held tab) lets go of every neighbour, count and label read at the
  earlier commit and reads again at the new one, keeping what is open and selected for the rows
  that stay (`Exploration::show_result`); the same commit keeps what was read, which cannot have
  changed. Schema changes rebuild the walk as they do for every tree and canvas.
- **Co-occurrence.** The nodes of one row are joined by a plain line on the canvas, whatever else
  is open; no other edge is drawn between matches, and no edge is invented by an expansion.
- **Tabs.** The query tab, its tree and its canvas are named by the question or view and the
  mode: "Outstanding tasks", "Outstanding tasks · Tree", "Outstanding tasks · Canvas". A stored
  query's toolbar does not repeat the name its tab says: it shows the strip, what it is
  ("question") and the controls. Under 1,200 px of window the text buttons (Link nodes, branch
  review, snapshot, Run) are their icons, with tooltips, so the strip and every action stay in
  reach.

### 3. The view remembers how it is shown

`SavedView.shape` (spec 024) is now read and written, one rule for both kinds of view:

- **Written** when the person chooses Table, Tree or Canvas in the strip of any tab of a saved view
  (the query tab, its tree, its canvas, a type view's table or its tree): the workspace asks the
  tab for its *view family* (its own key, or for a result's tree and canvas the query tab's) and,
  when that is `view:<id>`, records the shape. It is the view's preference, not a query input: it
  does not mark the tab changed and is not part of Save.
- **Read** when the person opens the view to look at it (a double click, ↵, **Open as …**, a pick
  in New view). A query view runs and, once the answer is in, goes to the mode if the answer holds
  nodes there; with none, or when it failed, it stays the table with nothing said (the strip
  says why the mode is not offered). A type view opens its table and then its tree. A preview, a
  restored tab and a link never switch mode.
- A type view's Canvas is not a mode: the canvas of a table walks from the row under the cursor
  (spec 020), which is not a set. It is not written and not offered in a type view's menu.

## Decisions

| Decision | Rejected | Why |
|---|---|---|
| Modes are sibling tabs of one result with one identity and one shared walk | One tab that swaps its body | The tree, canvas and query editor are three crates at layer 5 that may not depend on each other; a tab of its own per mode is spec 020's rule; what the person sees is one result with a stable place for each mode, and the walk is one source of truth |
| The canvas of a result is the walk from its nodes | Keep the static results picture and add expansion to it | Two scenes (a fixed list and an exploration) would have to agree on every click, key and layout; one exploration already has expansion, paging, the cap, and the tree shares it |
| `from` (the query tab's key) names a result everywhere | A result id minted per run | The key is stable across reruns, restarts and mode changes, and is already how the query tab is found; the shape is kept under the view's key for the same reason |
| One New view list, bounded to seven rows | The catalog as a section of the sidebar; a submenu per kind | Stored questions are many and written for agents too (spec 024: a question is a source, not a view); a search scales, a list does not |
| Making a view names it and opens it | Ask a name first | The person chose something to look at; rename is one gesture away; no unfinished state is held |
| The shape is remembered on switch | Remembered only on Save | A mode is how it is looked at, not a value it asks with; making it a Save would mark a view changed by looking at it |

## Deferred

- Showing a result's selection in the *inspector* of the query tab is unchanged (060).
- A type view's canvas as a mode (a set drawn as roots) waits for a table that can list its
  rows as nodes cheaply; today the person picks rows, and the tree's Canvas link is enabled for
  a picked set.
- Sharing views waits on E42 (spec 024).

## Validation log

- 2026-12-27 (review fixes): `new_view` (a hundred questions, the last type reached by the keys and by its source; an exact title first; duplicate titles), `query_editor` (the chosen display column from the rows already held, a missing column and a taken-back link show the key, no extra read), `graph_store` (a result read again at another commit forgets the earlier commit's neighbours), `graph_canvas` (the row's joining line survives an expansion and nothing else is joined; tab names), `studio_settings` (the choice is kept and goes with its link).
- 2026-12-27: `cargo test` for `graph_store` (one result is one walk for its tree and canvas;
  reading again keeps what stays; matches), `query_editor` (linked key columns name nodes, aliases
  too, duplicates once, empty keys none; a stored read's modes follow its links, carry the
  selected node and the key, go back; a view opened to see goes to its mode only when it has
  nodes), `relationship_tree`, `graph_canvas`, `type_table` (rows of the Views section with none,
  New view search and naming, a saved view's tree names its tab and the table selects what the
  tree had), `studio_workspace` (going back never opens a tab; the saved view a key names).
  `studio_update` and `studio_workspace` each have one failing test that expects a folder it
  cannot write (the sandbox runs as root); they fail the same on the commit before this change.
- Offscreen snapshots against `omnigraph-server` 0.18.1 serving `dev/workflows` (synthetic):
  see the pull request's frames, "Views and modes".
