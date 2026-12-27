# 064: Node bindings a graph declares for its stored queries

Status: built 2026-12-27 (branch `feat/stored-workflows-b7`, on [060](../060-stored-workflows/plan.md)
and [061](../061-views-and-result-modes/plan.md)). **The server side is not shipped**: Studio reads a
contract an Omnigraph pull request is adding (E68, [012](../012-omnigraph-engine-changes/plan.md)),
and no released server sends it. Nothing here changes with the pinned release; see Limits.

## Problem

060 made a stored query's key columns and `String` parameters into node links, but only by a
person's word: each person linked each column and parameter, once per graph, in Studio's settings.
An agent reading the same catalog gets none of it, and every person of a team repeats the work.
The graph knows (the query binds `$t.slug` to a `Task`'s key); it should say so once, in the
catalog, and Studio and agents should read one contract.

## Principles

- I, X: Studio only reads what the catalog says. Decoding stays tolerant: an absent field is
  "nothing declared", never a guess, and no version check or compat span is added, because there
  is no release to name yet (when one ships, `graph_store::compat` records it; nothing here needs
  it to keep working).
- II: a link opens a node at the tab's commit exactly as before; a question asks a node's page's
  commit; an action is never offered on a held page. Nothing here changes a read's pin.
- III, IV: nothing writes by itself. An action still asks which branch first, and a menu held
  open across a catalog refresh asks the resolver again when it is chosen.
- V: a catalog read again changes what is linked at once, in the frame after it arrives, with no
  new request.

## What exists today (checked)

- `QueryCatalogEntry` carries `name`, `mutation`, `params`, … (`graph_client::api`), and the
  catalog is read again on a token change, a head move that changes the stored queries, and Refresh
  (`GraphSession::read_stored_queries`; `SessionEvent::StoredQueriesChanged`).
- Links were `graphs."<key>".row_nodes` and `node_params` in settings, read through
  `GraphSession::row_nodes` and `node_params` (060). Their consumers: the table's linked cells,
  the tree and canvas seeds, hidden keys, filters (063), the Link nodes menu, a node page's
  Questions & actions menu and the parameter form.

## Design

### The contract (agreed with the engine change)

Each entry of `GET /graphs/{id}/queries` may carry two maps, both additive:

- `param_nodes: {<parameter name>: <node type>}`: the exact bare parameter name.
- `row_nodes: {<result column>: <node type>}`: the exact returned column name, **an alias
  included** (`t.slug as task` is `task`).

A missing map is empty. `graph_client::api::QueryCatalogEntry` decodes them leniently: a value
that is not a non-empty string is `DeclaredNode::Unreadable` (still a declaration, so the field is
refused rather than handed to another source), and a map that is not an object declares nothing;
neither loses the catalog. The contract tests list the 0.18.1 document's fields and are not
extended: these two are not in it.

### One resolver (`graph_store::stored_links`)

`resolve_param` and `resolve_column` turn one field into one `Binding`: `Unbound`,
`Bound { type_name, origin: Graph | Personal }` or `Refused { declared, why }`. Per field:

1. The graph declares it. Valid, it wins, whatever the person linked; invalid, it is **refused**
   and nothing is linked: not the person's link, not a guess.
2. The graph does not declare it (an old server, or a field it left out): the person's link applies
   as in 060 (a text parameter, a type whose key can hold it, a projection's property).

Valid means: the schema is read; the type is a node type keyed by one `String` property
(`SchemaModel::id_key`); a parameter is a single `String` of the catalog (not a list or a number);
a column holds only text over **every** row that came back (the table's `Kind`, read once with the
table) and no whole node. Nothing is read from a spelling: not a name, an alias, a `slug`, a type's
name. Refusals say why (`Why`): unreadable, schema not read, not a node type, parameter not text,
column not text.

`GraphSession::row_bindings`, `param_bindings`, `row_nodes`, `node_params`, `node_queries`,
`node_query_refusals` and `takes_key_of` ask the two functions and nothing else does. They read
the catalog held; with none read, nothing is linked (before, a person's link was honoured without
it, but a result needs the catalog to exist at all, so the difference is not reachable).

### Surfaces

- **Table, Tree, Canvas, hidden keys, filters, selection:** `linked_columns` is the resolver's
  answer for the answer's columns. The tab redraws on `StoredQueriesChanged`, and the tree and
  canvas seed cache is keyed by the resolved links, so a changed catalog rebuilds them. A person's
  **display column** (`row_labels`) applies to a key the graph binds as to one they linked; it is
  never part of the graph's contract.
- **Node page, Questions & actions:** the queries bound to the type, from either source. A
  declaration naming this type that Studio cannot honour is listed as "Not offered, Stale · Slug:
  …", so a missing action has a reason. The action carries the node's type; when it is chosen the
  tab asks `takes_key_of` again, and a binding that went away opens nothing and says so. The
  branch confirmation and the held-commit rules are unchanged.
- **Link nodes menu:** a column or parameter the graph binds is drawn with the server icon, "·
  Task", and a submenu that says "Declared by the graph" and offers nothing to change (no type
  choices, no "Not linked"); a refused one says why and that nothing else stands in. The person's
  display-column choice stays under a graph-bound key. Fields nobody declared are as in 060.
- **Settings:** untouched. A person's link for a field the graph now declares stays in their file,
  shadowed; if the graph stops declaring it, it applies again. Studio never writes a link on the
  graph's behalf.

## Decisions

| Decision | Rejected | Why |
|---|---|---|
| The graph's declaration wins per field and an invalid one refuses | Fall back to the person's link when the declaration is invalid | A stale or wrong declaration is the graph saying something; another source answering for it would open or write the wrong node silently |
| Fields the graph did not declare keep the person's link | Replace personal links wholesale once a server declares anything | An old or partial catalog must not take away what a person set up; settings are kept |
| Validate against the actual answer (all text) | Trust the declaration | A column of numbers or whole nodes declared as a key opens nothing safe |
| No `compat::FEATURES` entry | A feature span for E68 | No release serves it yet; presence of a field is a declaration, not a version guess, and tolerant decoding is the rule |
| `StoredNode` carries the type | Re-resolving by parameter alone | A menu for one type must not fill a parameter that is now bound to another |
| Refusals listed on the node page | Hide them | A missing action should say why |

## Limits

- *Update 2026-12-27:* the engine side exists (Omnigraph#1813, unreleased) and answers in HTTP
  contract 1, which spec [065](../065-http-contract-1/plan.md) teaches Studio; the integration
  is checked there against a real server.
- **No released server sends `param_nodes` or `row_nodes`.** Against `v0.18.1` and earlier every
  catalog declares nothing, so Studio behaves exactly as 060. The behavior here is checked against
  fixtures of the agreed contract, not a server. The engine change is E68; when it ships, record
  the release in `compat`.
- A declaration for a column the answer does not return, or a parameter the query does not have,
  binds nothing and is not reported.
- A map that is not an object is read as no declaration, since it cannot be attributed to a field.
- A person's link is still per graph and per person (E42); the graph's declaration is shared.
- Offscreen snapshots use a synthetic catalog (`script/catalog-declarations-proxy.py` in front of `script/workflows-server`, declarations in `dev/workflows/declarations.json`), not a graph
  of anyone's.

## Deferred

E68 (engine side), E43 (result column types in the catalog), E42 (sharing a person's links).

## Validation log

- 2026-12-27 tests: `graph_client::api::declared_nodes_tests` (old catalog, new catalog, exact
  names, unreadable values, non-object maps); `graph_store::stored_links` (old catalog keeps
  personal links, declaration wins per field, alias bound by exact name, refusals: unknown type,
  number, list, number key, several keys, no key, unreadable, no schema, non-text column, no
  fallback; refusals told by type; offers by origin);
  `query_editor::view::tests::views` (`the_graphs_declaration_binds_columns_over_the_persons_link`:
  alias linked, tree offered, ↵ opens the node, personal conflict, display column, refusals,
  refresh, back to an old catalog, settings unchanged; `a_stale_menu_choice_opens_nothing`);
  `type_table::node_page` (`the_graphs_declarations_make_a_pages_menu`: menu from the catalog,
  conflict, told refusals, refresh, settings unchanged).
- Snapshots: see the pull request (`b7/catalog/` on the media branch).

## Corrections

(none yet)
