# 066: A view's tab and the answer it shows

Status: partly built 2026-12-29 (branch `feat/stored-workflows-b7`, follows [065](../065-universal-read-views/plan.md))

## Problem

[065](../065-universal-read-views/plan.md) made every read with rows a view: one `SavedView`
(source, values, arrangement, mode) presented by `QueryEditor`. Its tab, though, holds *two*
things that the code treated as one: the **view** (a saved query, its values and arrangement) and
the **answer shown**, which is whatever the cursor last ran. A review of `536035dc` found six
places where the two were confused:

1. Another query run in a view's tab took the view's arrangement, Save and mode.
2. A tab that was not yet a view kept its old answer and inputs when it took one.
3. A scratch view whose tab holds two declarations could not be asked for its answer.
4. ⌘S in a scratch view's tab wrote a `.gq` file and orphaned the view.
5. Asking for a view's answer with the cursor elsewhere left the run armed.
6. "Run it again, then save" failed open when the tab could not be prepared.

## Principles

- III: no write is retried or made by a view; a view only ever reads.
- V: nothing moves under the person: another query's answer starts plain, and the view's own
  arrangement is untouched by it and returns with its answer.
- XIII: a tab is one view of one thing; a mode chosen in its strip is named by what it shows.

## Design: an arrangement belongs to the answer it was made for

One rule, asked in one place (`QueryEditor::is_other_answer`): the answer shown is **the
view's** when it was read by the view's query (`RanFrom.name` is the view's name, and it is not a
statement, plan or page). Everything that was the view's reads that rule:

| Consumer | Answer is the view's | Answer is another query's |
|---|---|---|
| Arrangement in use | `arrangement` (the view's draft) | `other_arrangement`, plain at first, reset when the query changes (`arranged_for`) |
| `view_changed`, Revert, Save | compare and write `arrangement` | never counted; Save is refused ("run the view's query again, or save this answer as a new view") |
| Result key (`view_family`) | `view:<id>` | the tab's own key, so a mode chosen is not the view's |

A view's arrangement is therefore never overwritten by another query's answer, and returns when
the view's query runs again. Save as new view uses `source_to_keep`, which already keeps the answer
shown, so it stays independent of the view.

The other five findings are the same idea applied to the tab's other state:

- **A tab takes a view whole** (`show_view`): its answer, selection, inputs, values and the other
  arrangement are cleared whenever it takes a view it was not showing, whatever it held before.
- **The view's text is the view's** (`run_file_view`): a scratch view runs the one declaration it
  names. The saved text is checked to be one read (`single_read`); the tab's draft, which may hold
  other queries, is not.
- **⌘S in a scratch view's tab saves the view**, never a file (`save_now`). Save As is the explicit
  way to a file, and the tab is then the file's, no longer the view's.
- **Asking for a view's answer jumps to its query** (`show_answer_of_view` calls
  `start_file_view`), so the run is consumed by the query it is for.
- **Fail closed** (`answer_differs_from_tab`): a tab that cannot be prepared differs from what was
  run, so nothing is saved and the person is told why.

## Not built (follow-up)

The request behind this spec asks for a result workspace extracted from `QueryEditor` with its own
source identity, several views of one file open at once, and a data-first tab with an Edit source
toggle. This change fixes the review's six defects by construction inside the present host and
does not do those: they change the tab's identity (`dedupe_key`, workspace restore, the sidebar
and the repository navigation) and need their own plan. The seam this spec adds is the one that
extraction would cut along: `is_other_answer` / `arrangement_in_use` are the whole interface
between "the view" and "the answer shown".

## Validation log

- 2026-12-29: six regression tests in `query_editor::view::tests::views`, each red at `536035dc`
  and green after: `another_querys_answer_in_a_views_tab_is_not_the_views`,
  `a_tab_that_takes_a_view_keeps_nothing_it_held`, `a_scratch_view_among_two_queries_gives_its_answer`,
  `save_in_a_scratch_views_tab_never_writes_a_file`,
  `asking_for_a_views_answer_from_another_query_runs_it_once`,
  `a_tab_that_cannot_be_prepared_saves_nothing`. `cargo test -p query_editor`: 113 passed.
- Offscreen snapshots against `omnigraph-server` 0.18.1 serving `dev/workflows` (synthetic):
  `b7/workspace/{before,after}/` on `feat/stored-workflows-b7-screenshots`.
