# Drawing cost

How GPUI decides what to draw again, the rules Studio follows so a keystroke or a scroll does
not lay out more than it changed, and how to measure and guard them.

## What GPUI draws again

Measured against Zed v1.23.2 (`crates/gpui/src/window.rs`, `view.rs`):

- `cx.notify()` on a view marks that view and every view around it for drawing
  (`Window::mark_view_dirty`). It also calls the entity's `observe` callbacks.
- A view drawn with `AnyView::cached(style)` replays its last frame while it is not marked and
  its bounds, clip and text style are the same.
- A cached view that draws again draws every cached view inside it again too: `prepaint_view`
  sets `window.refreshing` while it draws. Caching only helps a view whose surroundings are
  not cached, or not drawn.
- Typing in an editor marks the editor, so every view around the field draws again, and with
  them every cached view inside the nearest cached one.
- An entity made while a frame is drawn counts as read before its own cached draw, so GPUI
  leaves it out of what that view depends on and stops redrawing it when it notifies. Make
  views that are drawn cached when their owner is made, not on its first draw.
- The first key after mouse input switches GPUI to keyboard input, which draws the whole
  window once (`Window::dispatch_event`).

## Rules

- A field (editor) is never drawn inside a large view. Draw it beside it, or over it with
  `studio_ui::OverlaySlot`: the large view marks the place while it draws, the field is drawn
  there from outside.
- A large part of a tab (a grid, a canvas) is a view of its own, drawn cached, made with the
  tab. The tab answers `Item::caches_its_parts` with `true`, so its pane does not cache the
  whole tab and draw the part again with it. A dock panel does the same with
  `Workspace::set_panel_caches_its_parts`, so its host is drawn uncached.
- `notify` only for state the view draws. A handler that runs on every key (`BufferEdited`)
  does not notify a view the field is not inside; the view around the field draws again
  anyway.
- Work done for each drawn row or cell scales with what is shown, never with what is loaded
  (spec 004, table performance). A grid wider than its view draws only the columns in view,
  one either side, and the ones the cursor or an editor needs; each run of the others is one
  empty gap as wide as they are, so a line lays out a handful of cells, its header the same
  ones, and the scroll range does not change. The columns are picked as the grid draws, from
  the scroll offset and the window's width, which bounds the view's. The rows then draw the
  cells of only those their scrolled strip's width meets: the header's strip tracks the same
  horizontal scroll handle and is laid out before the rows, so GPUI has set that width for
  this frame when the list asks for its rows. The other columns picked are empty boxes. Beside
  the sidebar and the inspector a grid is about half the window, and the window's width alone
  drew several columns past its edge in every row.
- The type table and the query results pick their columns with `studio_ui::columns_in_view` and
  `studio_ui::grid_places`.
- A grid cell's plain value is `studio_ui::CellText`, not a `Label`: the cell's box is fixed by
  its column, so the text asks for no measurement and is cut only when it does not fit. A
  truncated label is measured on every layout pass of every frame, with a line wrapper taken
  from GPUI's pool each time (`TextLayout::layout`); in a table that was a fifth of a scroll
  frame.
- A cell has no element id and no click handler of its own. GPUI keeps an element state and a
  hitbox for every element with an id, each frame, for each of a frame's hundreds of cells; the
  grid takes the click and finds the cell under it (`TypeTable::row_cell_at`), and a control in
  a cell stops the click. A cell takes an id only for a tooltip. On 2026-11-10 this took a
  table scroll from 4.7 to 4.4 ms.
- An element's request-layout and prepaint states are small: GPUI moves them, with the element,
  from step to step of every frame. A `ShapedLine` is about 3 KB, its runs held inline, so a
  cell keeps its line boxed (`studio_ui::CellText`, guarded by
  `a_cell_moves_a_pointer_not_its_line`). Unboxed, the copies were a tenth of a table scroll
  frame; boxing took it from 5.1 to 4.7 ms.

## Guards

Every costly view counts its draws in tests (`#[cfg(test)] renders`), and a headless test drives
the interaction and asserts the count:

| Guard | Holds |
| --- | --- |
| `type_table` `typing_in_a_field_leaves_the_grid_as_it_was` | The grid follows the table's `notify`; typing in the filter field or a cell does not draw it |
| `type_table` `rows_draw_only_the_columns_in_view` | A 21-column type draws the pinned column and those in view; scrolled to the end, the last; the cursor's column always; a line lays out one gap for the rest, as wide as they are; widened, every column in the frame of the resize |
| `type_table` `rows_draw_the_cells_their_own_view_meets` | In a grid half its window's width, rows leave the columns past its edge empty that the window's width picks; widened with the window unchanged, the first frame after it draws them |
| `query_editor` `a_wide_result_draws_only_the_columns_in_view` | A 60-column result draws the columns in view and one gap for the rest, as wide as they are; scrolled to the end, the last |
| `query_editor` `typing_in_the_query_leaves_the_results_as_they_were` | The result area follows the tab's `notify`; typing in the query does not draw it |
| `query_editor` `typing_leaves_the_problems_as_they_were` | The problems strip is a cached view of its own; typing that leaves the problems unchanged does not draw it |
| `graph_store` `counts_landing_together_are_taken_in_one_walk` | Expand all on 140 nodes asks 2,800 counts in 40 reads; the walk is flattened at most once a read and views hear at most one `Loaded` a read (3 walks and 2 events measured; 2,801 and 2,800 before) |
| `graph_canvas` `long_names_wrap_and_drawing_them_wraps_nothing` | A walk's names are wrapped and measured once, when it is laid out (`paint::chip_text`); pointing at every chip and zooming draw the canvas and wrap no name and lay out nothing; the chips drawn, as tall and wide as their wrapped names, do not overlap |
| `graph_canvas` `a_canvas_at_rest_is_not_drawn_again` | A canvas whose chips and view glided asks for no frame once they rest, one glide after the last change, and is drawn no more over 120 frames and 30 s; while they move it is drawn once a frame |
| `command_palette` `answers_land_in_one_draw_whatever_the_types` | Twelve node types' answers land in one draw (`LANDING_DELAY`), not one a type; moving through the rows draws the palette once a key |
| `review` `typing_in_the_search_leaves_the_changes_as_they_were` | The review's list of changes is a cached view of its own (`ReviewRows`): keys in its search draw it no times, the search landing once |
| `review` `a_key_that_looks_at_a_change_draws_the_outline_once` | Opening a change looks at it (spec 054): the digest follows the look in place, so a key that looks at something new draws the outline as often as one that does not, and works no draft out |
| `history` `the_rows_draw_once_a_key_and_only_for_what_they_show` | A node's history rows are a cached view of their own (`NodeHistoryRows`, spec 046): ↓ J K ↑ draw them once a key, another branch's commit draws them no times |
| `history` `moving_through_a_commits_changes_draws_the_list_once_a_key` | A commit's list of changes is a cached view of its own (`CommitRows`): J and K draw it once a key |
| `type_table` `a_key_draws_the_cards_once_and_covers_land_together` | A Cards tab's cards are a cached view of their own (`CardsGrid`, spec 048): an arrow key, Home and End draw them once a key, and the covers of a screen landing together draw them once (`cards::LANDING_DELAY`), not once a card. It runs on a picture card's default, whose cards are placed as their covers are measured (the masonry Gallery's was, spec 048 amended 2026-12-09), so a landing that places cards draws once too |
| `type_table` `a_format_change_draws_the_cards_once` | With three fields a card, an arrow key, Home and End still draw `CardsGrid` once: a field is a line of the card, with no view, element id or read of its own, and what a row's fields show is made once and kept. A field shown, moved or hidden, another size, no cover and the default card each draw it once; a change that changes nothing, no times (spec 048) |
| `type_table` `typing_a_filter_draws_the_cards_no_times` | A Cards tab holds the table's filter bar (spec 048, slice 5): a key typed in its value field and a move through the values it offers draw `CardsGrid` no times, since the field is what is notified and the cards are a cached view beside it. A filter applied draws it once without its rows, once as the page lands and once as the count lands |
| `type_table` `keys_typed_in_the_sentence_field_are_its_text` | A Cards tab's toolbar holds the table's "Filter in words" field (spec 048, slice 7): a key typed in it draws `CardsGrid` no times, as a key typed in the filter's value field does not. The answer landing draws it as a filter applied does: once without its rows, then once a read |
| `type_table` `relationship_fields_land_in_place_and_draw_the_cards_once` | A relationship shown as a card's field (spec 048, slice 6) is a line of the card from the start, empty until it is read: the counts and the neighbours of a screen of cards landing draw `CardsGrid` once, `cards::LANDING_DELAY` after the first, with the covers that land meanwhile, and no card moves or changes its size. An arrow key still draws it once. The table's relationship reads, which these are (`relations.rs`), draw the table as each lands, as before |
| `type_table` `a_frame_lays_out_only_the_lines_near_the_view` | With 5,000 rows read, a frame of `CardsGrid` builds the cards of the lines meeting the view and half a screen either side (under 200 in the test's window), at the end, in the middle and at the start; a card is one element id and one click handler |
| `type_table` `counts_landing_draw_the_inspector_only_as_the_list_changes` | The inspector counts a node's relationship groups before it lists them (spec 014, 2026-12-13), so a count can land for a group with no row yet: it draws the view only when the list changes. Of fifteen groups landing in order, the twelve with none draw it no times, each of the three with neighbours once, as its row shows, and the last once more, as "Counting relationships…" gives way to the empty row; with the first group's count out, the other fourteen land without a draw and the first then lists every row in one. The view is drawn cached, as its dock's host draws it |
| `studio_workspace` `a_tab_that_caches_its_parts_keeps_them_while_a_field_changes` | A tab that caches its parts keeps them while a field changes; a cached tab draws them again, which is the GPUI behavior the opt-out exists for |
| `studio_workspace` `a_panel_that_caches_its_parts_keeps_them_while_a_field_changes` | The same for a dock panel, in the right, bottom and left docks: one that caches its parts keeps them while a field changes, and one in a cached host draws them again |

Draw counts are exact, so they run in CI. Times are not: the machine's load moves them several
times over.

## Measuring

`script/measure-frames` runs the common cases against the development graph (`script/dev-server`)
on `release-fast`: a key in the table's filter field, in a cell, in the query editor with six
result columns, and in the Go To palette; a table scroll, and one with the relationship columns in
view (scrolled sideways to them first); the whole window drawn again, as each
frame of an animation draws it (a dialog or a toast coming up, the connection dot); and a
scroll of a node page, the inspector (in a 1440x600 window, where a person's relationships are
taller than the dock), its tree and History, and a pan of its canvas. On 2026-10-18 (Apple M5 Pro, load
average 8) each key cost 1.2 to 2.0 ms of main-thread CPU and a table scroll 4.3 ms. On the
personal graph's 92-column Person type a table scroll costs 4.0 ms, and a 63-column query
result 2.2 ms.

On 2026-11-10 (Apple M5 Pro, load average 6 to 20), the median of eight alternating runs of the
same two builds: a table scroll 5.1 ms before the two rules above and 4.4 ms after; every other
case 1 to 2.5 ms, and the whole window redrawn about what a table scroll costs, since the table
is most of the window. What is left of a table frame is GPUI's own work per element: a quad for
each cell's rule (about a tenth of the frame), Taffy's layout and each element's style. Drawing
the column rules once per column, over the rows, would take the quads; it is not done, since the
rules would then draw over the cursor's ring and the edit field.

On 2026-11-11 (load average 35 to 47) the inspector's scroll cost 4.3 ms on a company of the
development graph and 1.4 to 6.5 ms on a person of the personal graph, with its 60 relationship
groups, and read nothing as it scrolled. Turning off the re-measure of the items each draw
changed nothing beyond the machine's noise.

In the running app, `studio.show_performance` puts Studio's memory and CPU at the end of the
footer, and a build with `--features perf` (GPUI's `profiler`) has GPUI's frame-time overlay on
⌘⌥⇧F (`studio::ToggleFrameOverlay`): frame times, then their distribution, then hidden.

`crates/studio/examples/snapshot.rs` draws Studio offscreen against a server and measures frames:
`measure:<n>` with `,type` (a key into the focused field), `,scroll=<dy>` (`,scroll=<dx>:<dy>` sideways) or `,drag=<dx>:<dy>`.
It prints wall time, the main thread's CPU time and the main thread's allocations per frame.
Compare CPU times only in the same session, on the `release-fast` profile. Allocations are
counted, not timed (the example's global allocator counts each thread's, as Zed's
`bench_metrics::CountingAllocator` does), so they are the same for the same frame on any
machine: the number to compare across sessions and machines, and the one that shows what a
change to a frame's elements saved where a time cannot.

```bash
cargo build --profile release-fast -p studio --example snapshot
OMNIGRAPH_STUDIO_SERVER=http://127.0.0.1:8787 OMNIGRAPH_STUDIO_TOKEN=dev-token \
  OMNIGRAPH_STUDIO_GRAPH=knowledge \
  target/release-fast/examples/snapshot /tmp/out.png \
  'studio_graph::OpenType={"type_name":"Person"}' 'studio_table::AddFilter' 'measure:200,type'
```

### Benchmarks

`studio_bench` holds Studio's benchmarks, on GPUI's `#[gpui::bench]` and Criterion: the same
loop every run, measured with `gpui::BenchMeasurement` (wall time, with instructions, context
switches, page faults and allocations where the machine gives them) and a GPUI frame report.

- `type_table_frame`: a frame of a 200-row type table while its grid replays from its cache, at 5,
  20 and 60 columns. Text is shaped by the platform and each frame drawn by the headless renderer
  (Metal on macOS, wgpu on Linux).
- `review_fold`: folding a capped review's 50,000 changes (spec 008's budget).
- `canvas_layout`: a query result's layout on the canvas at 500 to 10,000 nodes (spec 006).
- `query_analysis`: the query editor's analysis of a 500-line source, and a completion in it
  (spike S4's budget).

```bash
cargo bench -p studio_bench --profile release-fast --bench type_table_frame
BENCH_MEASUREMENT=foreground-allocations cargo bench -p studio_bench --profile release-fast
```

A benchmark builds without any crate's `test-support` (`script/check-bench-features`, in CI):
the server is the one seam, recorded answers in memory (`studio_bench::session`), and everything
after it is Studio's production path. Timing a loop inside a `#[gpui::test]` measures the test
scheduler and its test doubles instead, so an instrument goes here, not in a test. Up to Zed
v1.32.0 a benchmark's app has no asset source, so icons are not drawn; GPUI's own repository has
since added `BenchAppContext::set_asset_source`, which the `gpui` revision Zed v1.33.0-pre names
(`72729192`) has. Results of a run are in `docs/perf/`.

To see where a frame goes, run a long measure and sample the process: on macOS,
`/usr/bin/sample <pid> 8 -file out.txt`, then read the main thread's heaviest frames.
