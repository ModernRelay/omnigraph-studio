# 062: A query's result is drawn as the Data grid is

Status: built 2026-12-27 (branch `feat/stored-workflows-b7`, with [060](../060-stored-workflows/plan.md)
and [061](../061-views-and-result-modes/plan.md))

## Problem

Feedback on #259: "The table looks different from the data grid we have." A stored question's
result, and every other tabular query result, was drawn by `studio_ui`'s older read-only grid
helpers: no header fill, no kind icons, no rule between columns, a flat row selection with no
cell cursor. The type table (Data) draws the same kind of thing with `ds::header_cell`,
`ds::header_fill`, `ds::cell_rule`, `ds::cell_cursor` and `ds::dotted`. Two grids of one design
system looked like two products, and a person moving between a Data table and a question over
the same rows saw a different table.

## Principles

- Constitution I: nothing here reads or writes a graph. Values are drawn from the rows the
  answer already holds.
- V, IX: layout, widths, row height and virtualization are unchanged; a frame draws the same
  columns as before (`studio_ui::grid_places`), and no row costs more.
- VIII: no new action. Keyboard selection, copy (cell, row), ↵ on a linked key and the column
  resize handles are as they were.

## What exists today (checked)

- Data's header row: `TypeTable::render_header_row`, `ds::header_cell` (kind icon, name, type
  detail), `ds::header_fill`, a rule drawn by each column's resize handle
  (`ColumnEdge::End { ruled }`); cells: `ds::data_cell` metrics, `ds::cell_rule` on all but the
  last column; row: `ds::dotted`, `surface::hover`, the cursor's row on
  `surface::selected_document` and its cell ringed by `ds::cell_cursor`
  (`crates/type_table/src/table.rs`, `render_grid`, `render_cell`).
- The query grid already shared `ROW_HEIGHT`, `HEADER_HEIGHT`, `cell_text`, `format_value`,
  `GridPlace`, the resize handle and the column-picking rules with Data; what differed was the
  header, cell and row chrome, which `studio_ui::resizable_grid_header` and `grid_cell` drew
  by hand.
- Values: Data and the query grid both reach `studio_ui::format_value` (null `—` in the disabled
  colour, bools as `true`/`false`, numbers as JSON, lists as the first three items and `+N`),
  and right-align numbers.

## Design

One set of read-only grid primitives in `studio_ui`, built on the `ds` pieces Data uses, and the
query view calls them. Data is untouched.

- `resizable_grid_header` / `grid_header`: the header fill under the hairline, each column drawn
  with `ds::header_cell` (kind icon when known, name) followed by its type in the meta style,
  the rule after every column but the last, drawn by the handle as in Data. `GridColumn` gains
  `icon`.
- `grid_cell(width, align_right, last, cx)`: `ds::data_cell` at the column's width, the rule on
  its right unless it is the last column, `relative` for the cursor.
- `grid_line(cursor, cx)`: the row's height, the dotted hairline below, the hover fill, and the
  cursor's row on the selection's fill.
- `grid_gutter(width, number, cx)`: the row number, muted, set off by the same rule. Row numbers
  stay (a result has no key column to stand in the gutter, as Data's rows do).
- The selected cell is ringed with `ds::cell_cursor`, as Data's cursor cell is.
- Header icons are the ones Data's headers show for a property of the same kind, through one
  function: `studio_workspace::scalar_icon`, which `property_icon` also calls (an enum property
  is its one exception). A result column maps the compiler's type name to a `ScalarKind`
  (`results::kind_icon`, a test holds it equal to `property_icon` for every kind) and otherwise from the first value
  the answer holds (number, truth value, text). A column of nulls, lists, objects or whole nodes
  has no icon: the icons are worked out once, with the table (`ResultTable::observe`, one
  pass that also decides right alignment and stops once every column has shown a value), and a
  frame only reads them; nothing is guessed from a column's name, and no schema is invented. A stored read
  is invoked by name and its catalog entry carries no result types, so its headers show an icon
  from the values and no type text, where Data shows the declared type.

## Decisions

- *Sizing counts the icon.* A header that leads with an icon is `ds::HEADER_ICON_WIDTH` (the
  icon and its gap, from the same tokens `header_cell` lays out) wider, in `header_width` (an
  empty typed result, and the check whether a linked key's detail fits) and `column_width` (a
  populated one), so an untouched column shows its name whole. The bounds (72–360 px) and a
  width the person dragged are as before; a narrower column cuts the name and the cell text
  with an ellipsis beside the icon.
- *Build the query grid on `studio_ui`'s helpers, not on `type_table`.* Feature crates never
  depend on each other, and `type_table`'s grid is a writable one (editing, pinned key column,
  drafts). The shared part is the read-only chrome, which lives in `studio_ui`, so both sides
  call the same functions and tokens. Rejected: copying `render_cell` into `query_editor`;
  moving all of Data's header into `studio_ui` (it carries sort, drag and menu controls a
  read-only grid does not have), which would be a larger change than the feedback needs and
  would touch Data's draw path.
- *No pinned first column.* Data pins its key. A result's first column is not a key unless the
  person linked it, so the query grid scrolls as one strip with its row numbers.
- *Type text stays where the compiler gave it.* `Int?` for a result column, `I32?` in Data: each
  is what its source calls the type. Mapping one to the other would guess.

## Deferred

A stored read's column types wait on the catalog naming them (its node types wait on E43, see
[spec 012](../012-omnigraph-engine-changes/plan.md)); until then a stored read's headers carry
icons from values only.

## Validation log

- 2026-12-27, offscreen snapshots against `omnigraph-server` 0.18.1 on `dev/workflows`
  (synthetic): Data `Task` and the stored `outstanding_tasks`, before and after, light and dark,
  with a cell selected, at 860×640, 1440×900 and 1800×700. Data's frames are the same before and
  after pixel for pixel except the status bar's memory readout.
- `query_editor` `a_header_reserves_the_room_of_its_icon`,
  `icons_and_alignment_are_observed_once_with_the_table`,
  `a_result_columns_icon_is_its_propertys_icon`,
  `a_column_without_a_type_is_iconed_by_its_first_value`,
  `a_known_type_gives_the_icon_before_the_values_do`; the existing result-grid tests (keys,
  selection, copy, linked keys, draw counts) pass unchanged.
- `script/check-layers.py`, `check-design-tokens.py`, `check-brand.py`, `check-pins.py`,
  `check-zed-pin.py`, `check-compat-docs.py`, `check-direct-writes.py`, the wasm check, clippy
  `-D warnings` on `studio_ui` and `query_editor`.

## Corrections

None yet.
