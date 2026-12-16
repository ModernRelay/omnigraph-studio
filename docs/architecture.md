# Architecture

Studio is one GPUI application on Zed's crates. It reaches Omnigraph only over HTTP
(constitution I). This page is the current design; decisions and their evidence live in
`specs/`.

## Crate layers

A crate may depend only on crates in lower layers. Feature crates (layer 5) never depend on each
other: what two features share moves down a layer.

| Layer | Crates | Role | Allowed dependencies |
|---|---|---|---|
| 0 | `studio_actions` | Every action type, with doc comments that become palette descriptions, and the action registry (spec 055): each action's entry, declared beside it (what it changes, who may run it, whether the palette lists it, whether it has a key, when it is available), the rows for Zed's actions by owner, and the one way to run an action by name; and the shape of a saved view, which the actions that write one take and which is the state of a tab of a type's rows, its identity made from it (`views`, `SavedView::tab_key`) | `gpui`, `inventory`, serde, `schemars` |
| 1 | `studio_settings`, `studio_theme` | Typed layered settings; graph tokens over Zed's themes, set up through Zed's `theme_settings`, the themes Studio bundles, and Studio's icons in place of Zed's | `gpui`, `settings`, `theme`, `theme_settings`, `assets`, serde; `studio_actions` (a saved view's shape) |
| 1 | `address` | Where an address sends a request: the one rule for "this machine" (`localhost`, `127.0.0.0/8`, `[::1]`, `0.0.0.0`, `[::]`), and the addresses Studio sends anything to (HTTPS, or HTTP to this machine, with no credential or fragment). **No `gpui`** | `url` |
| 2 | `graph_client` | Every request to an Omnigraph server: contract header, DTOs for contract 0.14 (Omnigraph `v0.18.1`'s document), write outcomes, change-feed paging. **No `gpui`** | Zed `http_client` (Apache-2.0), serde |
| 2 | `control_client` | Every request to a managed control plane (spec 021): the organization's clusters, a cluster's detail and status, and a cluster's data token, with a control-plane token and never a graph token. DTOs checked against the control plane's pinned OpenAPI document. **No `gpui`** | Zed `http_client`, serde |
| 2 | `oauth_client` | Studio as an OAuth public client (spec 016): a server's sign-in details, its sign-in service's metadata, PKCE, the loopback callback, the token endpoint. **No `gpui`** | Zed `http_client`, `smol`, `sha2` |
| 2 | `model` | Model calls through OpenRouter (spec 019): a task's input and schema in, a typed answer out; the only crate that calls OpenRouter. Holds no key and reads no setting. **No `gpui`** | Zed `http_client`, `smol`, `schemars` |
| 2 | `agent_provider` | A local coding agent as a stream of events (spec 056, prototype): Claude Code over its streaming JSON mode, Codex over its app server, each as a process tree one supervisor thread starts off the main thread and ends with its session, Studio's quit or (Linux, Windows) Studio's death, with an environment built from a list, their lines read as deltas that one assembler per session turns into ordered events with turn and item ids; items carry how they draw. Records a program's lines as NDJSON when `STUDIO_AGENT_RECORD_DIR` is set (owner-only, said in the panel; a capture becomes a fixture only through `examples/fixture.rs`) and replays recordings; the demo is such a replay. The only crate that starts an agent. Gives the agent nothing of Studio's: no graph, token, CLI or tool server. **No `gpui`** | `smol`, `serde_json`, `libc` (Unix), `windows-sys` (Windows) |
| 2 | `gq_language` | Schema and query intelligence on `omnigraph-compiler`: parse, diagnostics, completion items, hover text, result-column types. **No `gpui`** | `omnigraph-compiler` |
| 2 | `studio_ui` | Studio components on Zed's `ui`: the design system (`ds`: buttons, modals, the context menu forked from Zed's), state chips, write-outcome banners, empty and error states, text read as markdown | `ui`, `menu`, `theme`, `studio_theme`, `pulldown-cmark` |
| 3 | `graph_store` | GPUI entities: the graph list and its sources (spec 053), connections, graph sessions, schema model, snapshot pins, exploration, drafts | `gpui`, `graph_client`, `gq_language`, `omnigraph-config` (the operator file's reader), Zed's `reqwest_client` and the `reqwest` it pins |
| 3 | `studio_update` | The updater (spec 017): checks Studio's own releases, downloads, verifies and installs an update. The only requests not to an Omnigraph server or the sign-in service it names | `gpui`, `studio_settings`, `http_client`, `minisign-verify` |
| 3 | `filter_words` | A filter from a sentence (spec 019): what a type's table or a relationship in the tree sends the model, the answer's shape, and the answer checked against the keys, operators, orders and groupings offered. **No `gpui`** | `model`, `gq_language`, serde |
| 4 | `studio_workspace` | The window frame: panes, tabs, docks, panels, status bar, modal and toast layers; which window each graph is open or opening in, the one registry every such question asks (`graph_windows`); the links Copy Link writes (`link`); the workspace snapshot, what an agent reads of the windows by identifiers and what each tab shows (`Item::shows`: a set's view, a canvas's walk), and its revision (`workspace_snapshot`, spec 055) | `gpui`, `ui`, `editor` (the token field on a graph's page), `studio_ui`, `studio_actions`, `studio_settings`, `graph_store` |
| 4 | `change_cards` | One way to show a change (spec 033), wherever Studio shows one: an entity's row and card, its relationship lines, a run's row, the kind's mark, the summary line by type, a listed commit's counts, the states of a change being read, empty or across a schema change, the button that opens a change's node | `gpui`, `ui`, `studio_ui`, `studio_actions`, `graph_store`, `gq_language` |
| 5 | `command_palette`, `type_table`, `relationship_tree`, `graph_canvas`, `query_editor`, `review`, `history`, `agent_chat` | One surface each (`agent_chat`: the agent chat panel in the right dock and the agent's sessions in the left, kept for all of Studio in `agent-sessions/` (a file per session, an index derived from them, and a journal of a running turn) and shown with no graph open; a running session can also open as a tab of the center, every view over one shared session, spec 056) | layers 0–4 (`agent_chat` also `agent_provider`, layer 2) |
| 5 | `studio_control` | Studio's local control socket (spec 055): a Unix socket in a folder of the data directory only its owner enters, held by one Studio under a lock, each end checking the other's user (a named pipe on Windows, each end checking the other's token user), JSON lines with a fixed number of connections, a timeout per call and a cap per answer; the gate (`control.enabled`), the window a call names, the arguments against their schema, the dispatch through the registry and what it changed; the `omnigraph-studio` client subcommands and the skill built into the binary | `gpui`, `studio_actions`, `studio_settings`, `studio_workspace`, `smol`, `sha2`; `interprocess` on Windows |
| 6 | `studio` | The binary: initialises every crate in order, menus, windows, single instance, URL scheme | everything |
| 6 | `studio_bench` | Studio's benchmarks (`cargo bench -p studio_bench`): a recorded server behind a session and the bootstrap a view needs; built without any crate's `test-support` (`script/check-bench-features`) | `gpui` and `gpui_platform` with `bench-support`, the crates it measures |

`studio_workspace` is forked and trimmed from Zed's `workspace`, without projects,
collaboration or Zed's database (spec 002). `command_palette` is forked from Zed's `picker` and
`command_palette` the same way.

## Data flow

```
view (layer 5) ──reads──▶ entity in graph_store ──calls──▶ graph_client ──HTTP──▶ Omnigraph server
      ▲                         │
      └──── cx.notify() ◀───────┘   (results applied on the main thread)
```

- Views never call `graph_client` directly. They read entities and dispatch actions. The
  session's client is private to `graph_store`, so every read goes through a session method
  that counts it while it runs and notes what it says about the server (the history's and the
  review's change pages among them). No crate outside `graph_store` holds that client.
- `graph_client` sends through Zed's `HttpClient` (the `reqwest_client` that `graph_store::init`
  installs); `graph_store` awaits it in a task it keeps in a field, so dropping or replacing the
  task cancels the request.
- Results are applied in one `update` on the main thread, followed by one `notify`.

## State model

| Entity | Holds | Notes |
|---|---|---|
| `ConnectionRegistry` | the graph list (`graphs.json`: each graph's address, last known endpoint, label and origin), the operator file as last read (`omnigraph-config`), the control planes Studio holds (the `default_control_plane` setting's, each profile's `api`, each one a listed graph is under, each added by address) and every connection | One for the app (spec 053). An address is canonical (`omnigraph_config::canonical_url`) and is the key of everything Studio saves of a graph. A source offers graphs and never changes an entry: one whose source changed is marked, and changes only when the person chooses Update, Keep or Remove |
| `Connection` | server URL, in canonical form, and name (its host, a cluster's name, or `environment`), the cluster it is when it is one, the token (in memory only: a cluster's from its control plane, a sign-in's, or one the person gave, kept in Studio's keychain item `dev.omnigraph.studio.server-token:<origin>`), contract and version check, health and latency, what the server serves beyond contract 0.14 (`ServerFeatures`, from the release each health answer reports), the graph list, state (`connecting`, `ready`, `contract-mismatch`, `unauthorized`, `unreachable`) | One per server origin or managed cluster, which every graph on it shares (one identity per server); the status-bar chip renders it. A 401 is settled by the first that applies: a cluster's data token, the sign-in the 401 offers, then a token the person is asked for (spec 053, Credentials). Code asks `features.has(ServerFeature::…)` before it asks a server for something a later release added or saves as a later release requires, never compares versions itself; a health answer whose release serves other features says so (`ConnectionEvent::FeaturesChanged`), and the sessions on it read the branch list again (spec 003, Server features). Health is checked while a window shows one of its graphs or the Open dialog lists it (`Connection::watch`). A graph's first reads wait until its token is ready (`Connection::token_ready`) |
| `GraphSession` | graph id, branch, schema, branch list, type counts and the commit they count (`counts_commit`), the heads it watches, the read memo, the node-search name indexes by type and commit (spec 031; at most 32 MiB, forgotten with the memo), what the credential may do, drafts and the outcome log | One per open graph in a window, and a graph is open in one window at a time, by the endpoint and graph id it connects to (`GraphEndpoint`): `studio::graph_windows` alone makes a session for a window, and `studio_workspace::graph_windows` counts a window being opened with the graph as having it (spec 002, Links); its views share it. Whatever leaves its read memo, an answer evicted, forgotten, too heavy to keep (one heavier than the memo's whole budget goes only to the views that asked while it was read) or let go of when the session is released, as a window closing its graph releases it, is freed on the background executor; a page is weighed as it is decoded, off the main thread. Each view holds its own snapshot pin. What Studio saves of it is under one key, its address's (`overrides_key`: `server:<url>/<graph>` or `cluster:<route host>/<organization>/<cluster_id>@<incarnation>/<graph>`). A new token on its connection reads what it may do again, forgets every answer the read memo kept with the old one (reads at a commit, Blob cells, relationship counts, branch heads, commits' changes, diffs between two commits) at once, and frees what they held on the background executor, and reads the type counts, the stored-query catalog (once a view has wanted it) and the branch list again, showing none of the old token's meanwhile; a parked session forgets at once and reads when shown again. A read a view sent under the old token answers nothing of it, and views that show what they read (tables, node pages, the tree and canvas, review) let it go and read it again at the commit they show. It keeps the schema, which the server answers alike to every credential that may read the graph, and reads it again only when none is held, since a 401 may have refused it; it keeps the heads and change logs, which describe commits and only carry forward answers read since. A 403 on its graph reads what the credential may do again and keeps the answers; one on another graph of the server changes nothing here |
| `SchemaModel` | the `.pg` source from `GET /schema`, compiled with `omnigraph-compiler` into node, edge and property shapes | One per session, rebuilt when the schema is read again (Refresh, or another writer's schema seen at a head move) |
| `Exploration` | the set of expanded paths (node → relationship group → node …) | Shared by the relationship tree and the canvas |
| Drafts (`GraphSession::drafts`) | unsaved property values by branch, each with the value it was read at (spec 014) | A branch's wait while another is shown; a save is one mutation bound to the values read |
| Outcomes (`GraphSession::outcomes`) | each write and its outcome (committed, refused, unknown), the newest 1,000 | Rendered in the activity panel |

### Snapshot pins

A view's first read returns `graph_commit_id`. Later reads in that view pass it as `snapshot`.
The `GraphSession` watches branch heads for every view: every 30 s while a Studio window is
active and shows the graph, and at once when a window becomes active after a missed poll (or
shows the graph again after parking it), it reads each watched branch's head with a query that
returns no rows (`limit 0`; its answer names the head commit), and it reads the branch list.
Studio's own commits set the head without asking. Before one moves the head, a property write
tells every view the values it set (`SessionEvent::PropertiesWritten`): a table, page or peek
pinned to the commit it was made on that shows the nodes takes the values and moves to its
commit, and a markdown editor with nothing unsaved shows the new value, wherever in Studio the
write was made. A view whose pin is not the head, and that such a write did not move, shows
"Newer data · Refresh" and changes nothing until the person refreshes (constitution II, V),
except an ungrouped type table in front with nothing of the person's in it, which reads the
head itself and takes it in one frame, keeping the cursor and the first row in view (spec 028).
Property writes are bound by value: their `where` names each value read, so a commit that
changed nothing they set does not refuse them. A list cannot be compared in a `where`, so a
write that sets one is bound to a commit holding the values read
(`POST /mutate/if-graph-commit`), read again at the head when the view's pin is not it; a
write that matched nothing, or a 412, reopens the draft.

## The window frame

```
┌───────────────┬──────────────────────────────────────────┬───────────────────┐
│ ●●●  Graph   ⌕│ ← → │ Person │ Company │ query.gq        │ Inspector       × │
│ Types   12 480│                                          │  fields, edges    │
│ Relationships │            active item                   │                   │
│               ├──────────────────────────────────────────┤                   │
│               │ History                               ×  │                   │
├───────────────┴──────────────────────────────────────────┴───────────────────┤
│ ◧ │ ▦ ≡ ⎘ ⑂ ✦ │ ● env · 0.14 · 31 ms │ graph / ⑂ main │ facts …          ⌨ │ ▦ ◷ ⚡ │ ⓘ │
└──────────────────────────────────────────────────────────────────────────────┘
```

- Top bar (spec 020): the traffic lights, the connection chip, graph and branch, what the server is,
  and the Activity and inspector toggles.
- Each column's header is its panel's own (title and buttons).
- Left dock: Data (the schema, node types and edge types with counts), Queries, Branches.
  Right dock: the inspector, which shows what the tab in front has selected
  (spec 020). A tab says its selection changed (`ItemEvent::Selected`) and the workspace asks it
  what is selected (`Item::inspected`) while the inspector is shown; it keeps one view per tab.
  A new window shows the inspector, and only its toggle, ⌘⌥B or Space hides it. Bottom dock:
  Activity.
- Center: panes of tabs, each one view of one thing (type table, cards, page, tree, canvas, map,
  source, query editor, review, history, commit), with a view strip to its thing's other views.
  Each pane's tab strip starts with its own Back and Forward.
- Status bar, after Zed's: the sidebar toggle, the left dock's panel buttons (one carries a
  dot while its panel asks for attention: the Branches panel's while the graph has a branch
  besides main), the tab's few facts, running work, a keyboard button listing the tab's keys,
  and memory and CPU when `studio.show_performance` is on. A button's right-click menu moves its panel to another dock
  (`panels.<id>.dock` in the settings); `studio.bottom_dock_layout` says where the bottom dock
  spans; ⇧⎋ zooms the active pane.

## Actions, keymaps, settings, theme

- Actions are declared in `studio_actions` and bound in `assets/keymaps/default-{macos,linux,
  windows}.json` with key contexts (`TypeTable`, `Canvas`, `QueryEditor`, `Review`, `Tree`).
  Each declaration carries its registry entry (spec 055). The palette, the keymap test and the
  snapshot tool read the registry (`studio_actions::registry`), and none keeps a list of
  actions of its own. An action that writes a graph cannot be declared for agents. Those
  agents may run open and show what a task names in the window they name (`ShowLink` and
  `ShowListedGraph` there, where the person's `OpenLink` and `OpenListedGraph` choose their own
  window), close a tab by its id (`CloseTab`), save
  views (`CreateView`, `UpdateView`) and propose text to a node's editor (`EditText`), which
  the person saves; an agent reads the windows through the workspace snapshot, whose revision
  rises on every change to it. They reach Studio through `studio_control`'s socket, only while the
  person has turned on `control.enabled`, which no action changes; the client subcommands
  (`omnigraph-studio do …`) and the skill are written from the registry's own description
  (`registry::offered`), which needs no running app.
  The person's `keymap.json` loads over them and is read again when it changes; no crate binds
  keys in code, since a reload rebinds from the files alone.
- Settings are one typed document: built-in defaults, then the user file, then per-graph
  overrides. The settings window is generated from the same schema (spec 002). The user file
  is the person's text: comments allowed, a value that does not fit costs only its setting,
  and writes edit only the keys that changed (`studio_settings::document`).
- `studio_theme` sets up Zed's `theme_settings` with Zed's themes and the ones Studio bundles
  (Studio Light and Dark, the defaults, written by `script/studio-theme.py` from Vitesse Refined
  with interfaces.dev's greys; Vitesse Refined itself), and adds one graph token: a color per node
  type, kept per graph (`TypeTints`, which each graph's session makes with its schema). Its asset source serves Nucleo drawings for the Zed icon paths
  `studio_theme::icons` lists, so every `IconName` Studio or Zed's components draw is Tower's
  icon (spec 002, "Icons").

## Testing

- `#[gpui::test]` for views and entities, against `graph_client` driven by Zed's
  `FakeHttpClient` with recorded responses.
- Benchmarks in `studio_bench` (`#[gpui::bench]`, Criterion), never timed tests: a test runs on
  the deterministic test scheduler with test doubles for text and drawing, which a measurement must
  not have (`docs/drawing.md`, "Benchmarks").
- `graph_client` and `gq_language` have plain unit tests; they do not depend on GPUI.
- `address`, `control_client` and `gq_language` also build for a browser
  (`wasm32-unknown-unknown`), which CI's `wasm` job checks, so the layer below the views stays
  ready for GPUI's web platform. The list is `script/check-layers.py`'s `WASM` set. `graph_client`,
  `oauth_client` and `model` are not on it yet: they reach `async-io`, which has no browser
  backend, through `smol`.
- `crates/graph_client/openapi/omnigraph-0.18.1.json` (Omnigraph `v0.18.1`, contract 0.14) is the contract:
  `graph_client`'s contract tests check every DTO's fields and every enum's variants against its
  schemas, and `every_route_the_client_calls_is_in_the_contract` makes
  each of the client's calls once and checks that its method and path are one of the
  document's routes.
- `script/snapshot-set` draws the main views offscreen (`crates/studio/examples/snapshot.rs`) for a
  comparison by eye between two builds; the compatibility workflow uploads them from Linux
  (lavapipe). Nothing compares pixels automatically yet, and nothing runs it on macOS.

## Connecting to graphs

Studio opens the graphs of its own list (spec 053), reached only over HTTP (constitution I):

1. **The graph list** (`graphs.json` in Studio's data directory) holds each graph by its
   address: a server's URL and the graph id, or a managed cluster's control plane, organization,
   cluster id and incarnation and the graph id. A window saves `{address, branch}` and reopens
   what is still listed, without the network.
2. **Sources** offer graphs, and adding one copies it into the list with its origin: the
   operator file (`~/.omnigraph/config.yaml`, read with `omnigraph-config` when the Open dialog
   opens and when it changes; Studio never writes it or runs the CLI), the control planes' ready
   clusters, a link, and Add by address.
3. **Credentials** belong to a server origin or a cluster: the cluster's data token from its
   control plane (spec 021), else the sign-in a 401 offers (spec 016), else a token the person
   gives, kept in Studio's keychain.
4. **Links** name a graph by its address (`server=` or `api=…&organization=…&cluster=…&incarnation=`),
   as `omnigraph studio --target NAME` sends them: a listed graph opens; one under a control
   plane Studio holds, or on a server a local source offers, is added after asking; anything
   else is refused.
5. A local graph is opened by serving it first (`omnigraph-server --cluster <dir>`); Studio does
   not open storage itself.
