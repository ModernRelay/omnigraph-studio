# 060: Stored questions and actions where people work

Status: built 2026-12-26 (branch `feat/stored-workflows-b7`)

## Problem

A graph declares its own questions ("outstanding tasks") and actions ("close a task") as stored
queries. A person who did not write them meets them as `outstanding_tasks` in a code-shaped list,
runs them by pressing Run, reads `t.slug` columns that are not links, and cannot ask "what else is
there about this task?" from the task. A branch's review shows what changed in the graph, not what
that did to the answers people rely on.

This plan lets people use those questions and actions where they work, without writing or seeing
query code, and keeps the editor and `.gq` files exactly as they were.

## Principles

- I, X: only the catalog, `/query`-style stored invoke and the settings are used; nothing the engine
  lacks is assumed. The links are Studio's own, local presentation (see Corrections).
- II: a node opened from a held tab or page is read at that commit; a review reads its two commits.
- III, IV: a stored action only ever opens its confirm bar, which names the branch; nothing is
  written until ↵, and never by a link, a restore or a preview.
- V: results are replaced, never moved under the person.
- VI, VIII: every new control has an action, a key and a tooltip with it.
- IX: a review asks at most 8 saved questions, twice each, and counts at most 10,000 rows.

## What exists today (checked)

- The palette lists stored queries under Queries by their technical name
  (`crates/command_palette/src/command_palette.rs`, `add_stored_rows`); the catalog entry has
  `name`, `description`, `instruction`, `mutation` and typed `params`
  (`crates/graph_client/src/api.rs`, `QueryCatalogEntry`). Checked against `omnigraph-server`
  0.18.1 (`script/workflows-server`): the catalog and `POST /graphs/{id}/queries/{name}` answer as
  above; a one-`String`-key node's id is its key (`Task` `t-103` opens as `t-103`).
- A stored read's tab (spec 007) already shows parameters, runs on Run and asks before any write;
  a stored read can be saved as a view (spec 024).
- A node page's id for a type keyed by one `String` property is that key
  (`NodeType::id_key`).
- The review (spec 008) knows its merge base and reviewed head (`ReviewData::fork`, `head`).
- Closed PRs #152 (rows as nodes, node actions) and #148 (a branch's effect) had the ideas; this
  plan takes only the explicit links and a smaller review section, and none of their other changes.

## Design

### 1. Finding and opening a question

- A stored query is named in words (`graph_client::api::humanize`: `outstanding_tasks` →
  "Outstanding tasks") in the palette, the Queries panel, the tab and its title. The technical name
  is in the row's detail line, a tooltip and the toolbar tip, and is searched.
- The palette finds a query by title (fuzzy, as everything), then by whole or begun words of its
  technical name, description and instruction (`Candidate::also`; ranked below any title match).
- A row ends "question" or "action · changes data"; its detail line says "Shows its answer" or
  "Changes data: it asks which branch before it writes."
- `OpenStoredQuery`/`OpenSavedView` carry `run`. Set by: a palette pick, a double click or ↵ in the
  Queries panel, keeping a view's tab. Never by: a single click (preview), a restored tab, a link, a
  write. With `run`, a read runs as it opens when the catalog is known and every value it needs is
  in (`QueryEditor::show_when_ready`); a read missing a value waits with the keyboard on its field;
  before the catalog is read nothing runs, and the run comes with the catalog.
- Parameters are labelled in words, with a hint of what they take ("a whole number", "a date, like
  2026-12-31", "a list, items separated by commas"), "optional" where they may be left empty. Parse errors keep their existing wording.
- Save as view… is a visible button on a stored read's tab (it was ⌘⇧S only).

### 2. Linking keys to nodes

- Settings, per graph (`graphs.<key>.row_nodes`, `node_params`): `{"outstanding_tasks": {"t.slug":
  "Task"}}` and `{"close_task": {"slug": "Task"}}`. Written only by the Link nodes menu (⌃⌘L /
  Ctrl+Alt+L, `studio_query::LinkNodes`), which offers for each text result column and each
  `String` parameter the node types whose key is one `String` property (and, for a column named
  `t.slug`, only those keyed `slug`), in the schema model's order. Nothing is chosen from a name.
  Taking a link back is in the same menu. A link whose type left the schema, or whose parameter
  left the catalog, is ignored and kept.
- A linked column's cells are links; ↵ (`studio_query::OpenRowNode`) or a double click opens that
  row's node page, held at the commit of a pinned tab.
- A link is honoured only while it can be checked: with the schema or the catalog not read, no link
  is offered or applied, and a link whose type left the schema, whose type cannot hold a key or
  whose parameter is not a `String` is ignored (kept in the settings). Two parameters of one query
  linked to the same type are two choices in the menu ("Between · From", "Between · To"); the
  tab's form says "Task key · from the node" for the one the node filled, and a write's confirm
  bar names the values it sends ("With Slug t-103.").
- A node page's **Questions & actions** menu (⌥↵, `studio_node::ShowStoredQueries`) lists the
  stored queries with a parameter linked to the node's type: questions first, then actions. Choosing
  one opens its tab with `show_node`: the node's key in its parameter, every other input cleared, the
  rows, error and any write waiting for confirmation of an earlier node dropped, a read still out
  forgotten. A question runs; an action opens its confirm bar. A page held at a commit asks its
  questions of that commit and lists actions as unavailable. A tab with a write in flight refuses to
  change values and says so. A tab for a pinned commit has its own key (`stored-query:<name>@<commit>`).

### 3. Saved questions in a branch's review

- A saved view of a stored read has "Add to branch review" (⌥⌘E / Ctrl+Alt+E,
  `studio_query::ToggleReviewView`; `SavedView::in_review`).
- A review of everything since the fork asks each such view at the fork and at the reviewed head
  with the view's saved values, in two concurrent stored reads at those snapshots, and shows
  "Outstanding tasks · 5 rows → 4 rows · 1 fewer". A one-commit review says it compares the whole
  branch only. Unknown fork: said, not guessed.
- **What it depends on, and when it asks again** (`review::answers`). The section's *basis* is
  typed: the two commits and the watched views with their saved values (`Basis`), compared
  as values, never as text made of them. It asks for the stored-query catalog whenever a watched
  view exists (a catalog that failed is read again with each review read, once) and follows
  three things, each by an event, never by polling: the review's commits (`compare`), the
  catalog (`SessionEvent::StoredQueriesChanged`) and the settings (a view put in or out of
  review, or its saved values changed, in any tab). Refreshing writes neither the catalog's nor
  the settings' state, so it cannot loop on the events it answers. Each basis has an epoch: a
  reply for an earlier one is dropped, and its reads are cancelled.
- **A question not asked says why, and why is never guessed.** *Waiting*: the catalog is not read
  yet (the question is asked when it arrives, even after the review was opened). *The stored
  queries could not be read*: the catalog failed, which says nothing of the query. *No longer
  served*: the catalog was read and does not list it. *Changes data*: not asked, ever.
- A count is the answer's `row_count` when it equals the rows held and is at most 10,000. The
  difference is shown only when both sides are such counts, and equal counts say "same count":
  other rows can have come and gone. An answer past 10,000 rows says "more than 10,000 rows"; one
  past the bytes a read may be (`ReadError::TooLarge`) says "too large to read" and is never a
  row count; a read that failed says "not read" (the error is in the tooltip); a cut answer says
  "cut short". None makes a number. At most 8 saved questions are asked; the rest are counted.
  Nothing here holds a merge.
- Limit: Studio cannot see a stored query's text, so a query with a `limit` of its own counts at
  most that many rows, and its delta says so no more than its rows do.

## Decisions

| Decision | Rejected | Why |
|---|---|---|
| Links are explicit, per graph, query and column or parameter | Guess from a `slug` name or a type's spelling (#152 ranked candidates) | A wrong guess opens or writes the wrong node; the person's word is the only source |
| Key is a `String` parameter only | List parameters (#152) | One node's key, one value; a list is a different action |
| `run` on the action, resolved in the tab | Run in the palette or panel | The tab owns the catalog, the parameters and the confirm bar |
| Review section is its own entity | Fold into the review's header state | The review view is 9,000 lines; the section reads two commits and nothing else |
| Count only | Row-level diff (#148) | Needs result-column identity (E43); a count is exact or absent |

## Deferred

E43. Row-level changes of an answer
wait on E43. Sharing links and review marks between people waits on E42.

## Validation log

- 2026-12-26: against `omnigraph-server` 0.18.1 serving `dev/workflows` (synthetic tasks): the
  catalog and stored invoke at `snapshot` answered as designed; `Task` `t-103`'s page opened from
  the row's key; `close_task` on branch `close-t-103` moved `outstanding_tasks` from 5 rows to 4,
  which the review showed as "5 rows → 4 rows · 1 fewer".
- Tests: `graph_client::api::title_tests`, `studio_settings` (node links and review mark),
  `graph_store::stored_links`, `command_palette` (title, name and description search, writes never
  run), `query_editor::view::tests::views` (run only when asked, catalog before run, node key
  replaces the tab, linked column opens its node), `type_table::node_page` (menu by linked type,
  held page), `review::answers` (both commits, same values, delta only from two whole counts,
  failure, too many, write, one-commit review, same commits not read twice).
- Follow-up review: tests for a review opened without the catalog (waits, asks for it, answers when
  it comes, reads it once), a catalog that failed (told apart from a removed query, recovers
  with the next review read, does not re-read idle), settings that move (saved values re-asked,
  unrelated settings and links not, unwatch clears), commits that move before replies land
  (only the later answer shown), `ReadError::TooLarge` never a count, "same count", list hint,
  queries offered only for links that hold (no schema, wrong type, non-`String`), and two
  parameters of one type.
- Offscreen snapshots (`crates/studio/examples/snapshot.rs`) of each step; see the pull request.

## Corrections

- **A result's Tree and Graph buttons are the view strip's modes** (2026-12-27,
  [061](../061-views-and-result-modes/plan.md)): the linked key columns this plan introduced name a
  result's nodes too, and the result's tree and canvas share one walk and go back to the table.
- **Stored queries are shared; presentation stays local** (2026-12-28): a graph's stored queries
  (their names, parameters, descriptions and results) are the contract shared through the catalog
  with every surface, the CLI and MCP included, and Studio adds nothing to it. Which parameter or
  column is a link to which node type, and how a result is drawn (Link nodes, views, the grid,
  actions), is Studio's own presentation, kept per person in its settings. The graph does not
  declare it and the catalog does not carry it. An earlier plan (064) had the catalog declare
  those bindings (E68); it was abandoned and reverted, and E68 is no longer pursued.
