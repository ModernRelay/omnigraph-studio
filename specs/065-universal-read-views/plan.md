# 065: Every read with rows is a view of its answer

Status: built 2026-12-28; its tab-versus-answer rules are fixed by [066](../066-view-answer-scope/plan.md) (branch `feat/stored-workflows-b7`, with [060](../060-stored-workflows/plan.md), [061](../061-views-and-result-modes/plan.md) and [063](../063-view-arrangement/plan.md))

## Problem

[063](../063-view-arrangement/plan.md) gave a stored question's answer the Data table's controls
(Columns, Sort, Group, Filters, header menus) and [061](../061-views-and-result-modes/plan.md) gave
it a Table, Tree and Canvas strip and a remembered mode. Both were gated on the tab being a stored
question: a query in a `.gq` file or written in a scratch tab had rows and none of these. A scratch
read also could not be kept as a view at all without first saving a file, and a view of a file's
query kept no arrangement or mode.

A view is a *presentation of a data source*. The source may be a stored question, a query in a file,
or one written here; presenting rows is the same work for all three.

## Principles

- I, II, III, IV: nothing here reads a graph differently or writes one. Arranging and switching
  modes run no query (063, 061). A saved view only ever runs a **read**, and says so before it
  runs.
- V: nothing moves under the person: another query's answer starts plain; the same query's
  keeps its arrangement.
- VI, VIII: the controls are the ones 063 already declared (actions, keys, tooltips). The only new
  action is `studio_graph::OpenScratchView`, which has no key, as `OpenSavedView` has none.
- IX: unchanged bounds (5,000 nodes to a mode; a partial answer takes no filter, order or group).
- XIII: a saved view is a thing in the sidebar; its tab is that view; modes are the strip's.

## Design

### One host, three sources

`SavedView` (spec 024) is the one record: *source* (`ViewQuery`), *values* (`params`), *arrangement*
(`filters`, `sort`, `group_by`, `hidden`, `order`) and *preferred mode* (`shape`). `ViewQuery` names
the source by exactly one of:

| Source | Fields | Tab | Tab key |
|---|---|---|---|
| a stored question | `stored` | the question's own tab, as a view | `view:<id>` |
| a query of a `.gq` file | `file`, `name` | the file's tab, showing the view | the file's key |
| a query written in a scratch tab | `text`, `name` | a scratch tab, no file | `view:<id>` |

`ViewQuery` holds one typed `ViewSource` (`Stored(name)`, `File(path)`, `Inline(text)`) beside the
query's `name` and `params`; every consumer matches on it, so no code decides a source by which
string is empty or which flag is checked first. Settings keep the flat shape every release wrote
(`stored`, or `file` and `name`, or `text` and `name`; `ViewQueryWire`), so existing views read as
they were and write back as they were.

**Fail closed.** A record that names no source, more than one (`stored` with `file`, `file` with
`text`, …) or a file or text without its query's `name` reads as `ViewSource::Unusable`. It keeps the
fields as written (saving settings loses nothing, and the rest of the settings is unaffected), and
it never runs: opening it reads nothing and says why (`ViewQuery::fault`), the sidebar marks it, and
review and the file and scratch tabs skip it. Before this, a `file` beat `text` beat `stored` silently.

One dispatch: `type_table::open_saved_view` matches the source to open the stored question's tab, the
file's tab or a scratch tab; the sidebar row (`types_list::ViewEntry::of`), the review's watch
(`ViewQuery::stored_name`), the file move (`file_path`, `set_file_path`) and the tab restore ask the
same accessors.

No source kind has a branch of its own in presenting rows: `QueryEditor` applies the same
arrangement (`studio_ui::projection`), controls (`ds::arrange`), strip and shape to any tab whose
output is rows. What stayed stored-only is only what is *about* the catalog: Link nodes (a stored
question's key columns, so another read's "no nodes" hint says only to return whole nodes), and the
place in branch review.

### A file's tab shows one view at a time

Views of one file share its tab. A tab only takes a view of **its** file (`view_of_file` checks the
path, on open and on restore). Showing the view already shown changes nothing (the person's unsaved
changes stay). Showing another view needs the one shown to be unchanged, and then nothing of it stays:
its answer, selection, values and arrangement are cleared and the next view's are loaded; with unsaved
changes it refuses and says to save or revert first.

### What a view of a scratch read holds

`ViewQuery.text` is the one declaration and what it needs ahead of it (settings lines), as
`Outline::runnable_text` gives it: exactly what ran. It is never the whole editor. A view made from a
tab with two queries holds one.

### Saving keeps what is shown (`QueryEditor::source_to_keep`)

The query a view keeps is the one the **answer shown** was read with (`RowsOutput::ran`: text, name,
values), never what the editor, the cursor or the inputs hold since:

- the answer was read with other text, another query under the cursor or other values than the tab
  holds now: saving says "Run it again, then save", and saves nothing (also for Save into a view,
  stored views included);
- nothing is shown yet: the declaration under the cursor as the text says now;
- a statement, a plan or a page of a diff is no view's source;
- a file's query is kept by its file only while the file is saved (not dirty, not gone, not changed on
  disk): the view runs the file as saved, so a draft is never what a view runs;
- a write is refused (`gq_language::single_read` and the compiler's answer when known).

### Opening runs only a read

Every route a view is opened by checks before it runs anything:

- `open_scratch_view` reads the saved text with `gq_language::single_read` before it makes a tab: it
  must be one declaration named as the view says, not a statement, not `explain`, nothing that
  changes data. A view edited by hand into anything else opens nothing and says why.
- `run_file_view` (file and scratch tabs) checks again with the tab's own text and the compiler's
  answer when it has one; a failed check runs nothing and says why. A write never reaches the confirm
  bar from a view.
- A single click only looks; a double click, ↵ or a mode in the menu asks for the answer
  (`OpenSavedView.run`, now honoured for file views too). A restored tab and a link never run.

### Arrangement and modes follow the answer

- A tab that is not a saved view arranges the answer of the query it read; another query's answer starts
  plain (`arranged_for`), so a filter of one query is never carried to another's columns. A saved view's
  arrangement is its own and stays.
- Table, Tree and Canvas are the strip of every tab with rows. Nodes are only what the compiler types as
  a whole node (or a column a stored question's Link nodes names); a scalar answer or an aggregate stays a
  table, with the other modes disabled and saying why. The modes use the answer and selection the tab holds;
  nothing reruns.
- The mode last chosen is the view's `shape`. `view_family` of a view's tab is `view:<id>`, whichever source
  it is, so the strip of the table, its tree or its canvas writes it, and a result's tree and canvas are
  named by the view (`from`); the table is found by that key (`show_result_table`).
- A scratch tab that is a view is kept with the workspace as the view (`view` in its saved item, with the
  draft text as left) and comes back as it, unrun.
- The sidebar lists a scratch view with its own tooltip, never as "gone"; a file's and a scratch view's menu
  have Open as Table, Tree and Canvas as a stored question's does. Duplicating copies the source, values,
  arrangement and mode.

## What stays the same

Manual type views keep their own graph execution (`type_table`, the server-side filters); the grid UI is
the shared `ds::arrange` one. Review counts stored views only. Link nodes and "Add to branch review" remain a
stored question's.

## Decisions

| Decision | Rejected | Why |
|---|---|---|
| One more field on `ViewQuery` (`text`) | A second record kind for scratch views | `SavedView` already holds source, values, arrangement and mode; duplicate, rename, revert and the sidebar need nothing new |
| Keep the one declaration as ran | Keep the editor's text | Unrelated text (another query, a draft) must never be saved or run |
| Refuse to save when the answer shown differs from the tab | Save what the tab holds | A view whose arrangement was made on other rows would pass for what the person saw |
| A dirty file cannot be a view by its file | Save its draft into the view | A view of a file runs the file; the draft is not the file |
| Check the source on every open | Trust what settings hold | Settings are the person's text, edited by hand or by another version |

## Deferred

- Link nodes and branch review for file and scratch views: both wait on a catalog name to key by.
- Sharing a scratch view across machines (E42, spec 024): a view is local presentation.

## Validation log

- 2026-12-28 (review follow-up): `studio_settings` (flat shapes read and written as before; mixed,
  empty and half-named records are unusable and written back unchanged without costing other
  settings), `type_table` (origins; only a stored query is gone), `studio` window test (one read,
  of the saved text, on the branch shown, after a click and a double click; restore reads none;
  a write or two-source view opens nothing), `query_editor` (two views of one file: refusal with
  unsaved changes, a clean switch leaves no answer, values or arrangement, a view of another file is
  not shown; modes hint without Link nodes).
- 2026-12-28: `cargo test` for `gq_language` (`single_read`: reads, comments, two queries, writes,
  statements, explain, missing name), `studio_settings` (a view holding its text, serialisation, copy keeps source,
  arrangement and mode), `query_editor` (a scratch answer arranges; another query starts plain; a scratch read is
  saved as a view without a file, holds one declaration, becomes the view, reverts and duplicates; saving
  after the cursor or text moved says to run again; a write is refused; a dirty file is kept only once saved;
  a view is checked to be one read before it runs: write, two queries and a statement run nothing and ask
  nothing; no-node answers stay a table; the tab is restored as the view), `type_table` (only a stored query is
  gone), `studio` (a window: click looks, double click runs, restart restores without a run, a write opens
  nothing and says why).
- Offscreen snapshots against `omnigraph-server` 0.18.1 serving `dev/workflows` (synthetic): see
  the pull request's frames, `b7/universal/`.
