# 066: A view's tab and its result workspace

Status: built 2026-12-29 (branch `feat/stored-workflows-b7`, follows [065](../065-universal-read-views/plan.md); amends
[065](../065-universal-read-views/plan.md) "A file's tab shows one view at a time" and
[061](../061-views-and-result-modes/plan.md), [063](../063-view-arrangement/plan.md) where they name a file's tab)

## Problem

[065](../065-universal-read-views/plan.md) made every read with rows a view: one `SavedView`
(source, values, arrangement, mode) presented by `QueryEditor`. Its tab, though, held *two*
things the code treated as one, and a third that had no home:

- the **view** (a saved query, its values and arrangement),
- the **answer shown**, which is whatever the cursor last ran,
- the **draft** (text, cursor, file) the answer was asked with.

A review of `536035dc` found six places where these were confused (another query's answer took the
view's arrangement, Save and mode; a tab that took a view kept its old answer; a scratch view among
two declarations could not be asked for its answer; ⌘S wrote a file for a scratch view; an answer
asked from another query left the run armed; "run it again, then save" failed open). They were fixed
in place first (the six tests below). The fixes showed the structure underneath:

1. `QueryEditor` is one 12,000-line type that holds the answer, its arrangement (two slots,
   `arrangement` and `other_arrangement`, chosen by a predicate), the selection, a run flag on the
   view (`FileView.run`) and another on the stored question (`Stored.show_pending`), all as fields
   beside the editor. Nothing said which of them belong together.
2. A file's tab *was* the view: views of one file shared one tab (`file_key`), so two of them could
   not be open, and a view saved from a file turned the file's tab into the view's.
3. A saved view of text opened as an editor with its answer under it. A person who opens a view
   wants the answer.

## Principles

- III: no write is retried or made by a view; a view only ever reads. Saving a view writes settings,
  never the file.
- V: nothing moves under the person: another query's answer starts plain; the view's own
  arrangement is untouched by it and returns with its answer; a tab that was an editor stays one
  when it becomes a view.
- XIII: a tab is one view of one thing. A saved view is its own tab, `view:<id>`, whatever its
  source is, as a stored question's and a scratch query's already were.
- II: an answer is of the graph, branch and snapshot it was read on, and says so.

## Design

### 1. One model: `ResultWorkspace` (`query_editor::result_workspace`)

The module holds what a tab keeps of an answer, and the transitions between its states. The tab
holds a draft and a window onto it (`QueryEditor.ws`); it asks, and never decides what the answer
means.

| Part | Is | Replaces |
|---|---|---|
| `Output` and `RowsOutput` | the answer shown, with the exact read that made it (`RanFrom`: query, values, text, **graph, branch, snapshot**) | fields moved out of `view.rs` unchanged, plus the context |
| `selected` | the selected cell, by the answer's own row and column; `select` and `step` | `QueryEditor.selected` and its moves |
| `Presentation` | who owns the answer and how it is arranged (below) | `arrangement`, `other_arrangement`, `arranged_for`, `is_other_answer` |
| `Execution` | `Idle`, `Asked(Ask)`, `Running(task)` (below) | `run_task`, `FileView.run`, `Stored.show_pending` |
| `present` | the mode a view opened to show its answer in | `QueryEditor.present` |
| `hand_over` | the answer, selection and arrangement go to another tab whole | (new) |

Not moved, because it is the tab's chrome and not the answer's state: the arranging controls'
menus and draft (`ArrangeUi`), the inspector's note, scroll handles and focus.

**Ownership and presentation are one rule.** A saved view *owns* the answer of its own query
(`AnswerKey::Query(name)`); every other answer in its tab (another query, a statement, a plan, a
page) is the tab's. `Presentation` keeps an arrangement **by the query it is of**: the owner's
for as long as the tab lives, and the shown other answer's until another arrives. `arrive(key)`
starts an answer plain unless it is the owner's or the query already shown. So there is no "other
slot": the view's arrangement is the entry for its key, and the answer shown reads the entry for
its own. `view_changed`, Revert and Save read `owners()`; every control reads `in_use()`. A tab
that is no view's has no owner, so every answer is its own and starts plain when its query changes
(spec 065 kept).

**The exact read.** `Prepared` (what is sent) carries a `ReadContext` (graph, branch, pinned
commit) made when it was prepared; `RanFrom::new` copies it. "The answer differs from the tab"
(`answer_differs_from_tab`) compares the exact read with a fresh one including the context, so an
answer read on another branch is not saved as the view of this one.

**Explicit run only, and an ask is not a flag.** Nothing runs a view but a person's ask, as an
`Ask { what, context }` in `Execution`: the view and its query (`Asked::View`) or a stored question
(`Asked::Stored`), with where it was asked. The next check runs it only while it still matches
(`held_ask`): the same view, graph, branch and snapshot. One that does not is **dropped on the
spot**, never kept to run later: the branch changing (`SessionEvent::BranchChanged`), the tab
being pinned to a commit, or the file no longer declaring the query. Asking again is the person's
act. A hand-made Run or a tab taking a view stops whatever was asked (`stop`).

### 2. A saved view is its own tab, `view:<id>`

`dedupe_key` is `view:<id>` for every saved view, stored, scratch or file, from the moment the tab
exists. A file's own tab (`file:<path>`) is only ever the file's.

- **Opening** (`OpenQueryFile { view }`, the sidebar's `OpenSavedView`) goes through
  `open_file_view`: it checks the view is of that file, then opens or shows `view:<id>`. The tab is
  made as the view, **before** its file is read, so there is no moment it has the file's key.
  A click only looks; a double click asks for the answer; a restored tab never does.
- **Several views of one file** are several tabs beside the file's own, each with its own answer,
  arrangement, selection, values and text. Each reads the file itself. Edits meet the rule every
  file tab has: a file changed on disk is told to the other tab as "changed elsewhere", and a draft
  is never written over it (`disk_change`).
- **Restore** (`kind: "query"` with `path` and `view`) reopens `view:<id>` through the same function,
  not run; a view deleted or moved since leaves the file's tab. `source` (Edit source open) comes
  back with it.
- **Creation.** Save as new view… from a file's tab no longer changes the file's tab into the view.
  The view opens in its own tab and **takes the answer shown** (`hand_over` / `adopt_answer`): the
  same rows, selection and arrangement, no second read; the file's tab keeps its key, its text and
  its unsaved state, and is emptied of the answer that now belongs to the view. A scratch tab, which
  has no file to keep, still becomes the view in place and keeps its editor open (V); a stored
  question's tab becomes its view as before.
- **Save writes the view, never the file.** Save, Save as new view and Revert write settings. ⌘S in a
  view's tab with its source hidden and no edit of the file is Save; with the source shown it is the
  file's save under the existing conflict rules. Creating a view from a file with unsaved changes is
  refused ("Save the file first").
- `show_view` makes a tab the view once; a second, different view is an error. (It was the
  refusal-with-unsaved-changes dance of 065.)

### 3. Data first

A saved view of a file's query or of a scratch query opens showing **its answer**, not its text:

- the toolbar (modes strip, view name, Save / Save as new view / Revert when changed, **Edit source**,
  Run) wraps and compacts as before (`ds::toolbar_wrapping`, no clipping), then the parameters,
  then the shared grid with the arrangement chips and filter bar (spec 063);
- **Edit source** (`studio_query::ToggleSource`, ⌘⌥Y) shows the query's editor and problems above the
  answer, and Hide source takes them away; what was typed stays, and so does whether it is shown
  across a restart. Only file and scratch views have it; a stored question has no source to edit and
  a plain query tab always shows its editor;
- the keyboard goes to what is drawn: an editor that is not drawn is never the focus (a focus on a
  part that is not in the tree makes every key and every dispatched action miss), so opening a view
  puts it on the first parameter or the results.

## Decisions

| Decision | Rejected | Why |
|---|---|---|
| One `Presentation` keyed by the query an arrangement is of | A second `other_arrangement` slot chosen by a predicate | A slot per case grows with each case; a key asks one question everywhere |
| `Ask` with the context it was asked in, dropped on mismatch | A `run` bool on the view | A bool stays true while the graph, branch or view moves under it, and runs on the wrong one |
| Context in the exact read | Compare only text and values | The same query on another branch is another answer |
| `view:<id>` from construction | The file's tab takes a view and changes key | A key that changes under a tab breaks dedupe and restore, and only one view could be open |
| Hand the answer to the new view's tab | Read again; or leave the view's tab empty | Saving a view is not a request to read; the person is looking at the answer |
| Scratch tab becomes the view in place, editor kept open | Hide the editor on save | Nothing moves under the person (V) |
| ArrangeUi, inspector note and scroll stay on the tab | Move them into the workspace | They are drawing state tied to the tab's focus and handles, not the answer |

## Not built

- Rendering the grid from the workspace module: `render_rows` and its cell and header drawing need the
  tab's focus handles, listeners and scroll state, and stay in `view.rs` (spec 062's shared grid is
  what they draw with). The workspace is the model they read.
- Tree and Canvas remain tabs of other crates, seeded from the workspace's projection (spec 061); the
  proof that they get the same filtered rows and selection is a test of the actions the tab
  hands them, and no read happens when moving between modes.

## Validation log

- 2026-12-29: the six regression tests of the first fix, kept green (`query_editor::view::tests::views`):
  `another_querys_answer_in_a_views_tab_is_not_the_views`, `a_tab_that_takes_a_view_keeps_nothing_it_held`,
  `a_scratch_view_among_two_queries_gives_its_answer`, `save_in_a_scratch_views_tab_never_writes_a_file`,
  `asking_for_a_views_answer_from_another_query_runs_it_once`, `a_tab_that_cannot_be_prepared_saves_nothing`.
- 2026-12-29: new, in a real window (`Workspace` with `query_editor::init`, actions dispatched as the
  sidebar dispatches them): `several_views_of_one_file_open_together_beside_the_file` (three tabs, keys,
  one read each, independent arrangement, selection and edits, restore of all three without a run, a view
  of another file opens nothing); `a_view_saved_from_a_file_opens_beside_it_with_its_answer` (the file's tab
  keeps its key and bytes, the view takes answer, selection and arrangement, no second read);
  `saving_a_view_never_writes_its_file_and_edits_meet_the_disk_rule`;
  `a_view_is_data_first_and_edit_source_reveals_the_query` (and the keyboard stays on what is drawn);
  `a_pending_run_is_dropped_when_the_tab_no_longer_matches_it`;
  `table_tree_and_canvas_show_one_filtered_answer_and_selection`; unit tests of `Presentation`,
  `Execution` and `hand_over` in `result_workspace`.
- The old test that two views took turns in one tab is gone with the behaviour it tested.
- Offscreen snapshots, synthetic fixtures only: `b7/result-workspace/{before,after}/` on
  `feat/stored-workflows-b7-screenshots`, with `tests.txt`.
