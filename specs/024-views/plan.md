# 024: Views

Status: in progress · step 1 built 2026-11-07 · views on stored queries and on a `.gq` file's queries (of step 3) built 2026-11-08 · step 4 dropped 2026-11-09: query results stay read-only

## Problem

A saved view today is a name for one type table's filters, sort, grouping and columns. It lives
in a menu on that table's toolbar, so it is found only by opening the table first; it cannot be
seen as a tree or a canvas, renamed, or built from a query. A question the person asks again
("active customers in Berlin", "people with more than 40 hours this month") has nowhere to live
but a tab they keep open or a `.gq` file in the Queries panel, whose results are a read-only
grid.

This plan makes a view a thing of its own: named, listed in the sidebar, built from a type or a
query, and opened as a table, a tree or a canvas.

## Principles

- I: the server answers every value a view shows; a view keeps only how to ask.
- II: a view's tab reads one commit, like any table or tree; switching its shape keeps the read
  context.
- III: edits in a view are the same value-bound writes as in a table, with all three outcomes.
- V: a view never refreshes under the person; "Newer data · Refresh" as everywhere.
- VI: every view action is in the sidebar's context menu, the palette and the keymap.
- IX: a view reads in pages, and a canvas of a view draws at most `canvas_max_nodes` nodes.
- X: shared views and the provenance of a stored query's columns wait on the engine (E42, E43).

## What exists today (checked)

Studio at `77ca3964`, Omnigraph `v0.14.0`.

- **Saved views:** `SavedView { name, type, filters, sort, group_by, hidden, order }`, kept per
  graph in `settings.json` under `graphs."<target>/<graph>".views`, upserted by (type, name)
  (`crates/studio_settings/src/studio_settings.rs:243`, `:690-746`). The only UI is the table
  toolbar's Views menu: apply, "Save view…", delete the one shown; no rename
  (`crates/type_table/src/table.rs:1740-1840`, `:3074-3175`).
- **The sidebar's Data panel** lists Schema, then node types and edge types under flat section
  labels; one click previews, a double click keeps (`crates/type_table/src/types_list.rs:20`,
  `:95`, `:226-245`). Spec 020 rules that the left lists things, never views, and the test
  `every_row_is_a_thing` holds it (`specs/020-ui-unification/plan.md:160-166`,
  `types_list.rs:256`).
- **Queries:** the Queries panel lists local `.gq` files and the server's stored queries
  (`crates/query_editor/src/queries_panel.rs`). A stored query is known by its catalog entry:
  name, description and typed parameters, never its text (`GET /graphs/{id}/queries`,
  `crates/graph_client/src/api.rs:171-200`). Results show in the editor's own read-only grid
  (`crates/query_editor/src/results.rs:18`); the status bar offers Tree (`ShowSetInTree` with
  listed nodes) and Graph (`ShowResultsOnCanvas`) (`crates/query_editor/src/view.rs:242`,
  `:3464-3493`).
- **Sets:** `ShowSetInTree` carries a type with filters, or listed nodes, and a commit
  (`crates/studio_actions/src/studio_actions.rs:346`). A table hands a tree its selected rows, or
  its type and filters, but not its sort (`table.rs:7212-7257`). A canvas walks from one node,
  or draws a query's nodes and links (`GraphCanvas::with_results`, which is not restored with
  the workspace, `crates/graph_canvas/src/graph_canvas.rs:552`, `:727`).
- **The view strip** switches a tab's thing between Table, Tree and Canvas (`ViewKind`,
  `ViewLink`, `Item::views`); `Thing` is Schema, Type, Node or Branch
  (`studio_actions.rs:13-95`).
- **Result columns:** `gq_language::check` gives each result column's name, kind and
  nullability, and the node type of a whole-node column (`ResultColumn`,
  `crates/gq_language/src/check.rs:63`). The compiler's AST gives each projection's expression
  (`Projection { expr, alias }`, `Expr::PropAccess { variable, property }`) and a return's
  `distinct` (`omnigraph-compiler` `src/query/ast.rs:467`, `:664`, `:1130`), and each variable's
  binding gives its type.
- **Sharing:** nothing per graph is shared between people today; the only server registry Studio
  can read is stored queries, declared in `cluster.yaml` and read-only to Studio.

## Design

### What a view is

```
View {
  id: String,                 // a UUID; renaming keeps it
  name: String,               // unique per graph
  source: Type {
            type_name, filters, sort, group_by,
            columns: { hidden, order, added },   // `added`: lookups and rollups (spec 023)
          }
        | Query {
            query: File { path } | Stored { name },
            params: Map<String, Value>,
          },
  shape: Table | Tree | Canvas, // the one it opens in: the last one shown
}
```

- Kept per graph in `settings.json`, `graphs."<target>/<graph>".views`, as today: personal, on
  this Mac. Existing `SavedView` entries are read as Type views: shape Table, and an id made
  from their type and name (`Person/Founders`, unique per graph) until they are next changed,
  when it is written. Reading the file never writes it.
- A view names a graph, not a branch: it opens on the window's branch. A filter, sort or column
  the branch's schema lacks is left out with the toolbar notice tables give today.

### The sidebar

```
Data
  Schema
VIEWS                          +
  ▦ Active customers
  ⑂ People by project
  ◇ Big projects        (query)
NODE TYPES
  Person     230k
  …
```

- **Views** is the Data panel's first section, before node types, listed by name. The icon is
  the shape it opens in; a query view says "query" in its tooltip. The section is hidden with no
  views.
- One click previews, a double click keeps, as types do. A view's row is lit while the active tab
  shows it, in any shape.
- **+** offers "New view from this table" (when a table or tree of a type is active) and "New
  query view…" (a `.gq` file or a stored query that only reads).
- Context menu: Open as Table, Open as Tree, Open as Canvas; Rename (inline); Duplicate; Delete,
  with Undo in its toast (a view is a setting, so Undo puts it back).
- ⌘K lists views under **Views**, in the All and Types scopes, each with its type ("view ·
  Person"); running one opens it.
- Spec 020's rule is amended: a sidebar row answers "what?", and a view does ("active
  customers"); its shapes (Table, Tree, Canvas) still have no row.

### A view's tab

- Key `view:<id>@<commit or head>`, title the view's name, the view strip the shapes it can take.
  Switching shape keeps the tab's read context and sets `shape`.
- **Changed since saved.** Changing a view's filters, sort, grouping, columns or parameters in its
  tab marks it: a dot on the tab and "Save · Save as new view… · Revert" in the toolbar (⌘⌥S,
  ⌘⇧S, ⌘⌥Z), and closing the tab asks first. Nothing is saved by itself. Save as new view makes
  the tab the new view; the one it was stays as saved. A view renamed elsewhere renames its tab;
  one deleted leaves the tab as its type's table.
- The table toolbar's Views menu stays, listing the views of that type, and "Save view…" makes a
  view that appears in the sidebar.

### Type views

- **Table:** a type table with the view's state, editable as any table.
- **Tree:** a set tree of the view's rows (type and filters), paged in the view's sort.
  `ShowSetInTree` gains `sort`.
- **Canvas:** the view's first `canvas_max_nodes` rows, in its sort, and the relationships among
  them, drawn as a results canvas does; a view with more rows says "Showing 200 of 1,284 ·
  Narrow the view". Positions are kept per view (`canvas_positions` under `view:<id>`). The
  canvas is restored with the workspace, from the view.

### Query views

- **Reading.** The view's query runs at the tab's commit with the view's parameters; the
  parameter bar shows above the shape, as in the editor. A query view has no Newer data until it
  is run again: Refresh runs it at the head.
- **Table:** a results table: the editor's grid in a tab of its own, with the type table's cell
  cursor and copy. Its cells are read-only; a type view is where values are edited.
- **Tree:** the set of nodes its rows return, as the editor's Tree does today.
- **Canvas:** its nodes and the links among them, as the editor's Graph does today; offered only
  when its rows link nodes, and otherwise disabled with the reason.

### Query results are read-only

A query's results, whether from a `.gq` file, a stored query or a view of either, are never
edited in place (Ragnor, 2026-11-09). Some columns of a file's query could be traced to one
node's property and some not, and a stored query's never can (E43), so editable cells would
differ from query to query in ways the grid cannot show plainly. Values are edited in a type's
table or view.

### Views on stored queries

A stored query is the graph's shared definition of a question; a view is one person's way of
looking at its answer. A stored query is therefore a view's source, never a second kind of row
in the Views section.

- **What the view keeps:** the stored query's name, the parameter values and the shape. Hiding
  and ordering its columns wait for the results table of step 3; the tab keeps its column
  widths, as a stored query's tab does. The parameters are its filters: Studio adds no filter or
  sort of its own, since the server could not answer it and a page sorted on this Mac breaks
  principle I.
- **Where each lives.** Stored queries stay in the Queries panel under Stored, and are not
  listed as views by themselves: many need parameters before they run, and some are written
  for agents, not people. A stored query's row has "Save as view…" in its context menu, and
  ⌘⇧S in its results tab does the same; both make a view with the parameters as set.
- **Only reads.** A stored query that changes data (its catalog entry says so) cannot be a
  view's source; its "Save as view…" is disabled with that reason.
- **Its tab** is the query editor's stored-query tab, keyed `view:<id>[@commit]` and titled by
  the view. ⌘S saves the values into the view (in a stored query's own tab it asks for a name),
  ⌘⇧S saves them as a new view, ⌘⌥Z reverts.
- **Kept by name.** When the catalog no longer has the name, the view's row is dimmed with
  "Stored query <name> is gone" in its tooltip, as a view of a deleted type is, and opening it
  says so in a toast. When the parameters change, values of parameters that are gone are left
  out, and a new parameter the query needs opens the parameter bar on that field rather than
  running and failing.
- **Sharing goes through stored queries.** Until E42, a type view offers "Copy as stored
  query": the `.gq` text that asks what the view asks (its type, filters and sort) and the
  `cluster.yaml` entry for it, on the clipboard. Someone commits them; every Studio then lists
  the stored query, and anyone can make a view of it. Studio never writes `cluster.yaml`.

### Build order

1. Views in the sidebar: the `View` record and the migration, the Views section, open and
   preview, rename, duplicate, delete, ⌘K, a view's tab with Save, Save as and Revert. Type
   views as tables.
2. Type views as trees (with sort) and canvases (bounded, positions kept).
3. Query views: tables, trees and canvases from a `.gq` file or a stored query, with
   parameters; "Save as view…" on stored queries, and "Copy as stored query" on type views.
4. ~~Editing a query view's cells.~~ Dropped (2026-11-09): query results stay read-only.
5. Lookup and rollup columns in type views (spec 023).

## Decisions

- **"View" for the saved thing; Table, Tree and Canvas are its shapes.** The person named it a
  view, and the toolbar's Views menu already uses the word. Rejected: "collection" or "lens",
  new words for something people already call a view. Code keeps `ViewKind` for shapes; the
  record is `View`.
- **Personal, in settings, for now** (Ragnor, 2026-11-07). The server has no place for them, and
  storing views as nodes would add a type to every schema. A view built on a stored query is
  already shared through it. Shared views wait on E42.
- **An id, not (type, name).** Renaming keeps open tabs and kept positions, and a query view has
  no type.
- **The last shape shown is the one it opens in.** Rejected: always Table, which makes a view
  meant as a canvas two clicks away.
- **Query results are read-only** (Ragnor, 2026-11-09): one rule for every query, rather than
  cells that are editable in a file's query and not in a stored one's. Rejected: editing the
  cells Studio can trace to a node's property, with hidden ids added to the query sent.
- **A stored query is a view's source, not a view** (Ragnor, 2026-11-08). Stored queries are
  shared and declared by whoever runs the graph; views are personal and cheap. Listing every
  stored query in Views would mix the two and show rows that cannot run without parameters.
  Rejected: stored queries as read-only views in the Views section. Rejected: filters and sort
  over a stored query's rows, which the server cannot answer.
- **Shared views go through stored queries until E42**, and E42 is asked as views that name a
  stored query or a type, never their own query text: one registry of questions per graph, not
  two.

## Deferred

- **E42** (spec 012): a writable view registry on the server, so a view can be shared with
  everyone who opens the graph. A shared view names a stored query or a type, never its own query
  text. *Today:* views are personal; a stored query is the shared form ("Copy as stored
  query").
- **E43** (spec 012): a stored query's result columns with where each comes from (the variable,
  its type and the property), in its catalog entry. Not needed while query results stay
  read-only.
- Following views (a canvas that tracks a table's filter, spec 020), folders of views, and a
  count beside each view in the sidebar.
- Exporting and importing views as a file.

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-11-18 | A view deleted from a table's Views menu offers Undo, as one deleted from the sidebar does | `type_table` `types_list::tests::a_deleted_view_offers_undo` (two views of Person; the one deleted by its id goes alone, and the toast reads "Deleted the view “Founders”."); offscreen snapshot against the development graph: a saved view of Person shown, Delete “Everyone” chosen in the Views menu, the toast with Undo, and Undo putting the view back in the chip and the sidebar | Both now go through `types_list::delete_view`. Before, the menu deleted at once, with no toast, by type and name (`StudioSettings::delete_view`), which also took a query view of the same type and name (constitution IV) |
| 2026-11-07 | Saved views, the Data panel, Queries, sets, the view strip and result columns are as described above | A read of `studio_settings`, `type_table`, `query_editor`, `relationship_tree`, `graph_canvas`, `studio_actions` and `gq_language` at `77ca3964`, citing file and line | As listed under "What exists today" |
| 2026-11-07 | Step 1: a view has an id and a shape, views list first in the Data panel, a view opens in its own tab keyed by id, and its tab saves, saves as new and reverts | `studio_settings` `a_view_keeps_its_id_through_rename_duplicate_and_undo`; `type_table` `a_views_tab_saves_and_reverts_into_its_view`, `saved_views_list_before_the_types`; `command_palette` `saved_views_are_listed_with_the_types`; `studio` keymap tests | Pass. The context menu offers Open as Table until step 2 adds Tree and Canvas. Rename, Duplicate and Delete name a view by id, so they are in its context menu, not the keymap. Not yet checked in the running app |
| 2026-11-08 | Views on stored queries: a view keeps a stored query and its values, opens in the stored query's tab keyed by the view, marks other values as changed, saves, saves as new and reverts; the Queries panel saves a stored query as a view; a view whose stored query is gone is dimmed; a node type's view copies as a stored query whose filter values are named parameters | `studio_settings` `a_query_view_keeps_its_stored_query_and_values`; `query_editor` `a_stored_query_views_tab_saves_and_reverts_its_values`; `gq_language` `a_view_as_a_stored_query_names_its_parameters_for_people` (type-checks); `type_table` `a_view_copies_as_a_stored_query_or_says_why_not`; `studio` keymap tests | Pass. Not built: query views from a `.gq` file, the Views "+" for a query view (the Queries panel's "Save as view…" does it), trees and canvases of a query view, hiding and ordering its columns. Copying refuses an edge type's view and a moving-date filter. Not yet checked in the running app |
| 2026-11-08 | A stored query's catalog entry says whether it changes data | `graph_client` `api.rs:164-200`: `StoredQuery.mutation` and `params` (`:183-187`) | Present; a view's source is limited to reads by it |
| 2026-11-07 | The compiler's AST names each projection's variable and property | `omnigraph-compiler` at `v0.14.0` (`60bfd19`), `src/query/ast.rs`: `Projection { expr, alias }`, `Expr::PropAccess { variable, property }`, the return's `distinct` | Present; a query's result descriptor (`descriptor.rs:21`) gives names and kinds but no sources |
| 2026-11-08 | A view keeps one query of a `.gq` file (its path and name) and its values; it opens in the file's tab, which runs that query with them, is titled by the view, and saves, saves as new and reverts its values; a file's results offer "Save as view…" | `query_editor` `a_files_query_is_a_view_that_runs_with_its_values` | Pass. Not yet checked in the running app |
| 2026-11-09 | Query results are read-only again: no ↵ or double click to edit, no hidden ids added to the query sent, no Read-only header tooltips; a file's query views still save, open and run | `query_editor` `a_files_query_is_a_view_that_runs_with_its_values`; `studio` keymap tests | Pass |

## Corrections

- **A file view opens in the file's own tab** (2026-11-08), keyed by the file, not
  `view:<id>`: two tabs over one file would hold two drafts of it. The tab is titled by the view
  while it shows it, and goes to its query. Its Save, Save as new view and Revert buttons name no
  key there, since ⌘S saves the file.
- **"Save as view…" for a file's query is a button by its results**, for the query under the
  cursor, rather than an entry in the Queries panel: a file can declare several queries.
- **Query results are not edited** (Ragnor, 2026-11-09). Step 4 was built on 2026-11-08 (a
  `.gq` query's cells traced to node properties, with hidden ids added to the query sent) and
  removed the next day: cells editable in one query and not another were confusing.
- **A file view names its file by an absolute path, and Studio keeps that true for its own
  folders** (2026-12-19). The view keeps the path its tab had: for a saved query, a file in the
  graph's saved queries' folder under Studio's data directory; for any other, wherever the
  person keeps it. When Studio moves a graph's saved queries' folder, the views that name a
  file in it are rewritten with the folder, and a view that release 0.4.17 left naming the
  folder's old place is repaired at the next start
  ([spec 053](../053-graph-list/plan.md), Moving what Studio saved before, Correction 37). A
  view of a file anywhere else is never rewritten: a file moved or deleted there is said when
  the view opens ("… could not be read.").
- **The Views section is always there, and `shape` is read and written** (2026-12-27,
  [061](../061-views-and-result-modes/plan.md)): one list for both kinds of view, made from a
  searchable choice of types and stored questions, each remembering the mode it was last shown
  in. The canvas of a type view is still not a mode.
