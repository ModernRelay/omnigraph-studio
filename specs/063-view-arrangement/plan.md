# 063: Arranging a view's answer (filters, order, groups, columns)

Status: built 2026-12-27, consolidated onto the Data table's controls 2026-12-28 (branch `feat/stored-workflows-b7`, with [060](../060-stored-workflows/plan.md) and [061](../061-views-and-result-modes/plan.md))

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
- VI, VIII: there is no separate Arrange surface. The controls are the Data table's, with its
  actions and keys: Add a filter (`studio_table::AddFilter`, ⌘F in the results), Clear filters
  (`ClearFilters`, ⌘⌥⌫), ↵ and Esc for the filter being written (`ConfirmEdit`, `Cancel`,
  in `QueryResults && editing`); Reset (`studio_query::ResetArrangement`, ⌘⌥⇧A) shows every row and
  column. Every control is a real button or menu, reached by Tab, with a tooltip that says why
  it is off.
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
  read a cell by the kind its column holds, so a typed "5" compares as a number. Every filter must
  hold. Text "is" and "is not" are exact (case matters); "contains" and "starts with" ignore case;
  text order compares code points (so ISO dates order). "Is not" keeps empty cells.
- **kinds are one source of truth.** A column's `Kind` (numbers, text, true or false, lists or
  nodes, nothing yet, or mixed) is read over **every** non-empty cell, once, with the table (not
  from the first row, and never while drawing). `Op::allows(kind)` is the one rule: the dialog
  offers exactly `Op::for_kind(kind)`, a saved filter is validated by it, and the review counts
  by it. Emptiness tests read any column; a column that mixes kinds accepts nothing else, and
  says so, so the answer never turns on which row came first. An operator a column cannot be
  tested with ("contains" on numbers) is an issue, never a silent zero.
- **numbers** of every width compare exactly by value (integers to `u64`/`i64` as `i128`, a float
  against an integer without rounding either), so sorting and comparing are one total order,
  transitive for 2^53 + 1, `i64::MAX`, 2^63, `u64::MAX` and floats between them.
- **grouping** gathers rows under a column's value (empty last); group heads say the value and the
  row count. They are not collapsible.
- **review** counts with the same function (below), so a count and a tab cannot disagree.

### Honest limits (never silent)

- **Partial answers.** Filters, order and groups need the whole answer. A page (a next-page
  token, a paged diff), a cut answer or one where the server counted more rows than it sent holds
  only some of its rows, so on it nothing can **put on** a filter, an order or a grouping, by any
  path: the Sort, Group and Filters chips are off (their tooltips say why), ⌘F says why instead of
  opening a draft, a header does not order on a click and its menu leaves out order, group and
  filter, a filter pill does not edit, and a draft left open as the answer turned partial adds
  nothing and says why. The reason is said up front, in the bar under the row count, which reads
  "5 of 12 rows read" (or "5 rows read, a page"), never as if the rows read were the rows there
  are: "This answer holds 5 of 12 rows, so its rows cannot be filtered, sorted or grouped. Columns
  can still be hidden and moved." Columns still apply: they show no row. What a view saved before
  is **kept as saved, shown unapplied** (its pills dimmed) and can be taken off, one piece at a
  time (a pill's ×, a chip's ×, taking a grouping off), all at once (Clear all, Reset), or
  brought back with Revert; the arrangement is never rewritten by the answer being partial.
- **Drift.** A filter whose column left the answer, whose operator only a server can test (full
  text, date presets, relationships, conditions) or whose value does not read as the column's kind
  is never dropped quietly and never half-applied (a type that changed under a saved filter
  included): **no** filter is applied while one cannot be,
  every row is shown, and the bar names each reason ("Filters not applied: this answer has no
  column …"). A sort or grouping on a missing column is said and left off; the rest applies. What
  the view saved is kept as it is, until the person saves.
- **Columns.** Names the answer lacks are skipped and kept in the view; a column the question
  returns later is shown at the end. The last column shown cannot be hidden in the dialog.
- **Scope.** The bar always says "3 of 5 rows" (or "5 rows"), and what is on: filters, order,
  grouping, columns. Zero matches is an answer: "No rows match", with the way back.

### The tab (consolidated 2026-12-28)

A stored read's answer has **the Data table's controls**, not a dialog of its own. One
implementation draws them for both (`studio_ui::ds`, module `arrange`); the table and the tab
differ only in what they act on.

- **The bar** over the rows is the table's toolbar: the row count ("3 of 5 rows"), and the chips
  Columns, Sort, Group and Filters. A set chip says what it is set to and clears with its ×.
  Under 760 px (measured, as the table's toolbar is) the chips are their icons, with tooltips that
  name them, and the bar wraps rather than clip (`ds::toolbar_wrapping`); "Unsaved" is a word,
  with the full hint in its tooltip. Under the bar, while a filter stands, is written or something is not applied, is the
  table's filter bar: filter pills (a click edits one in place), the filter being written as a
  pill (column menu with kind icons, test menu offering exactly `Op::for_kind`, value field),
  what is not applied and why, and Clear all. ↵ adds the filter, Esc drops it; a value the column
  cannot be tested with is said in the draft, which stays (`projection::check_filter`).
- **Headers** behave as the table's: a click orders ascending, descending, none; the arrow says
  so; the ⋯ button and a right click open the column menu (order, group, filter, move, hide, show
  all); dragging a header onto another moves it. Column widths stay as before.
- Columns are moved, hidden and shown by the table's own rule (`studio_ui::column_order`), over the
  names the answer has; a name it lacks stays where it was saved. The last column shown stays.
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
  cells. A result is never edited.

### The tab's own toolbar at narrow widths (2026-12-28)

The toolbar above the answer (modes, Link nodes, Save as view…, branch picker, Run, and a changed
view's Save, Save as new view… and Revert) is measured, not read off the window: under 800 px of
tab (beside both docks an 860 px window leaves about 360) its text buttons are their icons with
tooltips, and what still does not fit wraps to a line of its own (`ds::toolbar_wrapping`), so no
action is clipped off the edge. A changed view keeps the words of Save, Save as new view… and
Revert until the tab is narrow.

### What is shared with the Data table

| Piece | Where | Data table | Query tab |
|---|---|---|---|
| Chip skeleton, Sort, Columns, Group, Filters chips | `ds::menu_chip` and friends | choices from the schema | choices from the answer's columns |
| Filter being written (pill, menus, ↵/Esc) | `ds::filter_draft_pill` | `FilterHost`: paths, relationships, server tests | local typed operators |
| Header: arrow, click, menu, drag | `ds::column_header`, `ds::column_menu` | server order | local order |
| Column order, hide, move | `studio_ui::column_order` | `ColumnLayout` | `Arrangement` |
| Width measure, compact rule | `ds::measure_width`, `ds::compact_toolbar` | toolbar | bar |

What stays separate: the table builds queries and relationships against the server
(`type_table::FilterHost`); the tab applies `studio_ui::projection` to rows it holds.

### Branch review

A watched view's saved **filters** are applied to both answers (fork and head) with the same
projection: "3 of 7 rows → 5 of 9 rows". A side that is not whole, too large, failed or whose filters
cannot be tested says so (`filter not applied`, reason in the tooltip) and no delta is made from
it. An answer with a next-page token is not counted at all. Sort, groups and columns do not
change a count and are not part of it.

## Decisions

| Decision | Rejected | Why |
|---|---|---|
| One `Projection` over index lists | Copying or reordering the answer's rows | Identity, copying, selection, links and nodes all stay the answer's; hidden columns stay addressable |
| All filters or none on drift | Apply the filters that still work | A half of a filter set silently shows more than the view means; the bar says what to fix |
| `Arrangement` is a plain value over `SavedView`'s existing fields | New settings keys | The fields exist, are serialised, and compare, copy and revert as one value |
| The projection lives in `studio_ui` | In `query_editor` | The review (a sibling feature crate) must count with it; `studio_ui` already depends on the settings types |
| The Data table's controls, one implementation | A dialog of its own (first built 2026-12-27) | Two ways to do one thing: a stored read's answer is a table, so it filters, sorts, groups and picks columns as one does, with the same keys and chips |
| Local operators only | Translating to GQ and re-asking | No refetch; the engine's filters stay with Data's table |

## Deferred

- Collapsible groups; aggregates per group.
- ~~A view of a `.gq` file's query keeps no arrangement~~: built in [065](../065-universal-read-views/plan.md); a file's and a scratch query's answer arrange and keep it as a stored question's does.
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
- 2026-12-27 (review follow-up): kinds over every cell and one operator rule for the dialog, saved
  filters and review (`studio_ui::projection`: every kind × operator, mixed columns in either
  order, exact numbers past 2^53 and across `u64`/floats, text case); a page token is partial in the
  tab and uncounted in review; an untestable saved filter is said in the tab and unknown in review.
- Offscreen snapshots against `omnigraph-server` 0.18.1 serving `dev/workflows` (synthetic): see
  the pull request's frames, `b7/customize/`.
- 2026-12-28 (consolidation): the Arrange dialog, its bar button and `ArrangeRows` are gone; the
  tab uses the table's chips, filter pill, header and keys. Tests: `studio_ui` (`column_order`,
  `ds::arrange` headers, `projection::check_filter`), `query_editor` (a filter written, added,
  edited in place, dropped and cleared; a draft the answer cannot test says why and stays; the
  table's keys in the results; header click and menu order, group and filter; columns move, hide
  and show all; a filter on a partial answer; narrow chips), `type_table` (437 tests unchanged
  through the shared chips, headers, menu and draft pill). Frames: `b7/arrange/` on the
  screenshots branch (synthetic `dev/workflows`, Omnigraph 0.18.1).
- 2026-12-28 (follow-up): the tab's toolbar and arrange bar wrap and compact by measured width;
  a partial answer refuses to take on a filter, order or grouping by every path and keeps, shows
  unapplied and lets be cleared what a view saved (`query_editor` tests
  `a_partial_answer_refuses_filters_order_and_groups_by_every_path`,
  `saved_filters_on_a_partial_answer_stay_unapplied_and_can_be_cleared`,
  `a_draft_open_as_the_answer_turns_partial_adds_nothing`). Frames: `b7/arrange/` narrow 860 px
  (plain, filtered, dirty) and normal.
