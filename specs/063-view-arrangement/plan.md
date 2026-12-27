# 063: Arranging a view's answer (filters, order, groups, columns)

Status: built 2026-12-27 (branch `feat/stored-workflows-b7`, with [060](../060-stored-workflows/plan.md) and [061](../061-views-and-result-modes/plan.md))

## Problem

One stored question can serve many people's needs, but a view of it could only keep its parameter
values. "Open tasks, biggest first, without the title" and "open tasks by owner" were the same
saved view. `SavedView` already had `filters`, `sort`, `group_by`, `hidden` and `order` (spec 024,
used by type tables); a stored question's view ignored them.

## Principles

- I, II: arranging reads nothing. It is a deterministic local transformation of the answer the tab
  already holds, at the commit it was read at. Editing an arrangement never refetches, never runs a
  query, never writes to the graph or to the shared question.
- III, IV: nothing here writes a graph. The only write is the person's own settings, on Save,
  Save as new view or the name dialog, as before.
- V: layout is stable. Hiding or moving a column and narrowing rows change what is drawn, never the
  place of what stays; the column widths a person dragged stay with the column name.
- VI, VIII: Arrange (`studio_query::ArrangeRows`, ctrl/cmd-alt-A) and Reset
  (`studio_query::ResetArrangement`, ctrl/cmd-alt-shift-A) are actions with keys, tooltips and
  palette entries; every control in the dialog is a real button, select or field, reached by Tab.
- IX: arranging is local work over rows the tab already holds (a result is capped by the server's
  answer limit); it runs once per change, never in a frame.

## Design

### One pure projection (`studio_ui::projection`)

`Projection::of(cells, arrangement, whole)` returns which answer rows (by index, in order), which
columns (by index, in order) and, when grouped, the group heads, plus `issues`. It reads the
answer and changes nothing in it, so:

- **identity**: a row and a column keep their index. Selection, copying, the inspector's row, the
  tree and the canvas all keep addressing the answer's own cells, also for a hidden column.
- **ordering**: sorting is stable (equal rows keep the order the server gave); empty cells sort
  last in either direction; numbers compare as numbers (exactly, for integers), text ignoring case.
- **filters** (`Op`: is, is not, contains, starts with, is one of, less than, at most, greater
  than, at least, is empty, is not empty; keys equal a table's `FilterOp::key`, checked by a test)
  read a cell by the kind its column holds, so a typed "5" compares as a number. "Is not" keeps
  empty cells. Every filter must hold.
- **grouping** gathers rows under a column's value (empty last); group heads say the value and the
  row count. They are not collapsible.
- **review** counts with the same function (below), so a count and a tab cannot disagree.

### Honest limits (never silent)

- **Partial answers.** Filters, order and groups need the whole answer. A page (a paged diff), a
  cut answer or one where the server counted more rows than it sent is not filtered, sorted or
  grouped, and says so ("This answer holds 5 of 12 rows, so rows cannot be filtered…"). Columns
  still apply: they show no row.
- **Drift.** A filter whose column left the answer, whose operator only a server can test (full
  text, date presets, relationships, conditions) or whose value does not read as the column's kind
  is never dropped quietly and never half-applied: **no** filter is applied while one cannot be,
  every row is shown, and the bar names each reason ("Filters not applied: this answer has no
  column …"). A sort or grouping on a missing column is said and left off; the rest applies. What
  the view saved is kept as it is, until the person saves.
- **Columns.** Names the answer lacks are skipped and kept in the view; a column the question
  returns later is shown at the end. The last column shown cannot be hidden in the dialog.
- **Scope.** The bar always says "3 of 5 rows" (or "5 rows"), and what is on: filters, order,
  grouping, columns. Zero matches is an answer: "No rows match", with the way back.

### The tab

- A stored read's answer has an **arrange bar** above its rows: the count and scope, what is not
  applied and why, **Reset** and **Arrange**. Narrow windows (under 1,200 px) draw them as icons.
- **Arrange** opens one dialog over a copy: filters (column, operator, value), sort and direction,
  grouping, and columns (show, move earlier / later). Apply puts it into the tab; Cancel changes
  nothing; Reset in the dialog clears it. A filter the dialog cannot edit (a kept operator) is
  shown and removable, never rewritten.
- The tab's arrangement is the view's working copy: it is part of what makes a view's tab
  **changed** (the dot, Save, Save as new view, Revert), exactly as parameter values are. Save
  writes the arrangement into **this view only**; Save as new view writes it into a new view; Revert
  brings back the saved one; Reset shows everything and leaves the view as saved until Save.
  The stored question and its other views are never touched. The question's own tab can be
  arranged too; Save as view… carries it.
- A view opens arranged as saved. Preview, restore and links run nothing, as before; an explicit
  open reads once, then arranges.
- Tree and Canvas are seeded by the rows the view shows, in the order it shows them; a hidden key
  column still names its nodes. Choosing a node a filter removed leaves the selection alone.
- Selection steps (↑ ↓ ← →) walk the rows and columns shown; a selection the new arrangement
  does not show is let go. The inspector, copy cell and copy row keep working on the answer's own
  cells.

### Branch review

A watched view's saved **filters** are applied to both answers (fork and head) with the same
projection: "3 of 7 rows → 5 of 9 rows". A side that is not whole, too large, failed or whose filters
cannot be tested says so (`filter not applied`, reason in the tooltip) and no delta is made from
it. Sort, groups and columns do not change a count and are not part of it.

## Decisions

| Decision | Rejected | Why |
|---|---|---|
| One `Projection` over index lists | Copying or reordering the answer's rows | Identity, copying, selection, links and nodes all stay the answer's; hidden columns stay addressable |
| All filters or none on drift | Apply the filters that still work | A half of a filter set silently shows more than the view means; the bar says what to fix |
| `Arrangement` is a plain value over `SavedView`'s existing fields | New settings keys | The fields exist, are serialised, and compare, copy and revert as one value |
| The projection lives in `studio_ui` | In `query_editor` | The review (a sibling feature crate) must count with it; `studio_ui` already depends on the settings types |
| One dialog | A popover per concern | A value needs a text field; one place for keyboard order, Apply and Cancel |
| Local operators only | Translating to GQ and re-asking | No refetch; the engine's filters stay with Data's table |

## Deferred

- Sorting by clicking a header, and dragging a column to reorder it.
- Collapsible groups; aggregates per group.
- A view of a `.gq` file's query keeps no arrangement (ad hoc `.gq` behaviour is unchanged).
- Operators that need the engine (full text, relationships) wait on a server answer shape that
  says what it filtered (E-ids in [spec 012](../012-omnigraph-engine-changes/plan.md) when needed).

## Validation log

- 2026-12-27: `cargo test` for `studio_ui::projection` (filters by kind and index, drift and
  partial answers apply nothing and say why, stable and exact sorting, grouping lines, column
  order, stepping), `query_editor` (a view arranges the held answer and changes nothing in it,
  reads once, keys walk the rows shown, copy keeps hidden cells; two views of one question
  independent through Save and Revert; partial and drifted answers; the rows kept seed the tree and
  canvas, a hidden key still names nodes, zero matches clears; operator keys equal the table's),
  `review` (counts under saved filters, unknown when a filter cannot be tested, no delta from it).
- Offscreen snapshots against `omnigraph-server` 0.18.1 serving `dev/workflows` (synthetic): see
  the pull request's frames, `b7/customize/`.
