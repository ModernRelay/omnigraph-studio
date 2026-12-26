# 058: One list of graphs, and Connections apart

Status: built 2026-12-26 (branch `feat/unified-graphs-b7`). Builds on [053](../053-graph-list/plan.md)
(its "Open a graph" is replaced by this plan's); leaves its list, sources, credentials, links and
moves as they are.

## Problem

Adding and managing graphs across this computer, custom servers and Omnigraph Cloud is confusing.
Open a graph (the palette's Graphs scope) lists only the graphs the person already added. To open
a graph that a config target, a server or a cluster serves, the person first goes to Add, finds
the source, adds the graph, goes back, and opens it; to see a cluster's graphs they browse to the
cluster and expand it. Three views, an Add step before every first open, and one question left
open: where is the graph I want, and why is it not here?

The person wants one list, searched by what they know of a graph (its name, what the CLI calls
it, where it lives), that opens a graph with ↵ and needs no step before it. Connecting a server,
signing in, trying again and managing clusters stay available, in a place of their own.

## Principles

- I: the list holds addresses and derives its rows from what the registry and its sources hold; it
  keeps no copy of any server's or cluster's graphs. Studio writes nothing to the operator file
  and runs no CLI.
- IV: removing a graph still says what it deletes, and unpinning removes nothing: a pin is a place
  in the picker and not a claim on a graph.
- V: nothing moves under the person. Rows arrive while the picker is open, and the highlight stays
  on its row by key; a section never reorders while it is read except by the person's own pin.
- VI: a control shows its key (Pin ⌘D), a disabled one says why.
- VII: loudness matches cost. Discovery is silent; a server that needs the person is a mark and a
  count on the way to Connections, never a prompt.
- VIII: Pin and Unpin are one action with a binding (`studio_palette::TogglePinnedGraph`).
- IX: work is bounded. Discovery looks into at most 32 clusters, each once, while the picker is open.
- XII: the validation log.

## What exists today (checked)

- The Graphs scope has three views, `Graphs` (the list's entries and the environment server's
  graphs), `Add` (what each source offers that the list does not hold, an address typed, a server
  that needs a token) and `Clusters` (each signed-in control plane's organizations and clusters;
  a cluster's graphs after ↵ expands it): `crates/command_palette/src/graphs.rs` at `47ee5c82`.
  A graph offered is added by ↵ and opened (`run_graph_row`, `GraphRow::Offered`), so the Add view
  is a place to find a graph, not a step the engine needs.
- Opening a graph takes the registry's connection for its address (`connection_for`), listed or
  not (`crates/studio/src/listed_graphs.rs`).
- A server's listing is `GraphListing::{Listed, Discovered, NotAllowed, Failed}`
  (`crates/graph_store/src/connection.rs`); `NotAllowed` is a credential that may neither list nor
  discover, whose graphs "are typed in" (spec 029).
- The operator file's targets are read with `omnigraph-config` (`OperatorFile::servers`,
  `managed`); a target's `default_graph` names a graph without a network.
- The palette keeps its recent keys in `command-palette.json` (`recent.rs`), 50 of them, by the
  action run, never by a graph's address.

## Design

### One list

The Graphs view lists every graph Studio knows or can reach, once, by its canonical address
(`Address::key`, which holds a managed cluster's incarnation, so a cluster made again is another
graph and the old entry keeps its drift mark):

| Source | Row | ↵ |
|---|---|---|
| The person's list (`graphs.json`) | `Listed`, with the same marks, panel, Rename… and Remove… as before | Opens it |
| The environment's server | `Served`, never added, never pinned, never remembered (rule 6) | Opens it |
| A target of the operator file that names a `default_graph` | `Offered` | Opens it, keeps it in the list |
| A server Studio holds (the file's, typed in, a cluster's), once it lists its graphs | `Offered` | Opens it, keeps it in the list |
| A cluster of a control plane signed in to | `Offered`, through the cluster's connection | Opens it, keeps it in the list |

The first row that holds an address wins: the list, then the environment's, then a source.
Nothing is copied: a row is derived each time from the registry (`offered_graphs`), so a graph a
server stops serving leaves the list, and one the person opened stays, as in 053.

**Where a graph lives is on every row**, after its name: "knowledge · Acme · prod" for a cluster,
"knowledge · 127.0.0.1:8787" for a server. Two graphs of one name are two rows that say where. The
names the operator file gives a graph (a target on the same server or cluster whose default graph
it is, or that names no default) follow the place, muted: "notes · server.test · staging".

**Search** matches the whole row text, so a graph is found by its name, a word of where it lives,
or an alias. Results rank by score, with a pinned graph and then a recent one ahead of equals.

**Without text** the list falls in three sections, each graph in the first that holds it:

1. **Pinned**, in the order pinned.
2. **Recent**, the last eight graphs opened, most recent first, by address.
3. The rest, titled and ordered by place, then graph (the one order of every list of graphs, 053).

A row's end says "Pinned", "This window" or its mark ("Needs a token", "Address changed"…).
↵ opens in this window and ⌘↵ in a window of its own, as before. The last row is Connections,
which counts what needs the person: "Connections… · 2 to look at".

### Discovery

While the picker lists graphs (the Graphs and All scopes), and when a sign-in or a read changes a
control plane, Studio looks into clusters without the person expanding them
(`CommandPalette::discover_clusters`):

- each control plane **signed in to** whose organizations are unread is asked to read them once
  (`read_clusters`), as opening Clusters did;
- each ready cluster with a data endpoint, in a signed-in control plane's lists, gets its
  connection (`open_cluster`) and one health check and graph listing, off the main thread, watched
  while the picker is open (`Connection::watch`), then released with it;
- each cluster once per picker, at most **32** (`DISCOVERY_CLUSTERS`); past that the list says so
  ("Not every cluster is searched") and Connections lists every cluster, a cluster's graphs after
  ↵ opens it there, as in 053;
- **no sign-in or token prompt**: a control plane with no sign-in is not signed in to, a cluster's
  token is the control plane's, and a server that wants a token, a sign-in or access is marked
  and counted; its fix is in Connections;
- **no disk or network scan**: the sources are the registry's (the operator file read when it
  changed, the control planes' lists, connections already held). Nothing is probed that no source
  named.

### Connections

Connections (a row of the list, `show:connections`; the address typed in the list goes there
as "Connect <address>…" and is looked at at once) holds what is not a graph:

- the address typed ("Look up"): a server's graphs then join the list, a control plane asks for a
  sign-in;
- a server or cluster that needs the person or does not answer (Needs a token, Token refused,
  Sign in, No access, Not answering…), each with its panel: the token field and Connect, the
  sign-in, Copy access request, **Try again**;
- a control plane with no sign-in: "Sign in to …";
- each signed-in control plane's organizations and clusters, a cluster's panel copying its MCP
  link, endpoint and id (cluster management, as 053's Clusters);
- **Open by ID**, for a server that lists no graphs to the credential held (`listing_denied`):
  what is typed is the graph's id; ↵ opens it there and keeps it in the list. No field is added: the search
  field takes the id, so the keyboard does not move;
- "Make a graph on this computer", the recipe (spec 029), always, not only while the list is
  empty.

The environment's server never appears in Connections as a server to fix; it is Studio's own.

### Pin, unpin, recent

Pins and recents are keys of addresses in `graph-picker.json` in Studio's data directory (read
once at startup and written off the main thread, each atomically), never graphs: a key whose graph
no source offers shows nothing and costs nothing. The environment's graphs are neither pinned nor
remembered. Removing a graph from the list forgets its pin and its place in Recent.

- ⌘D (Ctrl+D) in the picker, or the Pin / Unpin button of the chosen graph's panel, toggles the
  pin of the highlighted graph, listed or offered. The highlight follows the graph to its new
  place. Unpinning changes only the section: nothing is removed or added.
- A graph enters Recent when its server **answers** after the picker opened it
  (`ConnectionState::Ready`): an open that ends refused, unreachable or unreadable is not recorded.
- Up to 64 pins and 8 recents.

### What stays

Rename and Remove, with their consequence text and the drift choices (Use the new address, Keep,
Remove…), the credential rules, links (a link still opens only an address in the list, or one a
source on this computer offers: discovery adds no source, so it adds no link permission), drafts and
saved state under an address's key, 053's moves, and settings. A list saved by an earlier
Studio and a `command-palette.json` read as they were; the new file is separate.

### Focus and async updates

The search field keeps the keyboard. The picker adds no field: Open by ID uses the search text,
Pin is a key and a button. A row that arrives while the picker is open (a server answers, a
cluster is discovered) does not take the highlight: the highlight is held by the row's key, and when
its row leaves the list it lands on a row that is there. The whole list is one draw per change.

## Decisions

- **One view for graphs, one for connections** over keeping Add and Clusters: Add held both a
  step (find a graph) and a task (connect a server); the first is now the list and the second is
  what is left, so Connections takes Add's tasks and Clusters' management together.
- **Offer, not add, in the list**: a graph a source offers is shown as itself and kept only when
  opened (↵), as 053 already did. A separate "Add" would make a step the engine does not need.
  Trade: opening is the act that remembers; a person who only wants it in the list pins it, which
  does not add it, and an unopened, unpinned graph from a source leaves with the source.
- **Alias text in the label** rather than a second field on the palette's candidates: 26 sites build
  candidates and none needs it. Trade: the muted text after the name reads as place and alias together.
- **Pins in their own file** over the palette's `command-palette.json`: that file is written as a
  whole by `recent.rs`, and a second writer of it would race.
- **Discovery cap of 32 clusters**: each is a connection and a listing. Trade: a control plane of
  more clusters shows the first 32 in list order, and says so.

## Deferred

- Pin/unpin from the sidebar and the status bar graph menu.
- Reordering pins by hand.
- Searching a cluster's graphs past the cap without opening it (an engine change would list a
  control plane's graphs: [012](../012-omnigraph-engine-changes/plan.md)).

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-12-26 | One list holds the list's graph, the offered graph and the way to Connections; an address typed carries to Connections | `command_palette` `graphs_is_one_list_of_what_is_known_and_what_is_offered` | Pass |
| 2026-12-26 | An offered graph opens and is kept | `an_offered_graph_is_opened_and_kept` | Pass |
| 2026-12-26 | Pinned, Recent, the rest; a graph once; unpin removes nothing; the highlight follows the graph | `pinned_then_recent_then_the_rest_each_graph_once` | Pass |
| 2026-12-26 | Recent is bounded, pins and recents forget a removed graph | `recent_graphs_are_bounded`; `graph_prefs` tests | Pass |
| 2026-12-26 | Found by name, place and alias | `a_graph_is_found_by_name_place_or_alias` | Pass |
| 2026-12-26 | One row per canonical address, the same name says where | `a_graph_is_listed_once_by_address_and_the_same_name_says_where` (`HTTPS://Server.test:443/` and `https://server.test` are one) | Pass |
| 2026-12-26 | Open by ID where listing is denied | `a_graph_is_opened_by_id_where_listing_is_denied` | Pass |
| 2026-12-26 | Clusters are looked into without expansion, each once, within the cap | `clusters_are_looked_into_without_expansion_and_within_the_cap` | Pass |
| 2026-12-26 | Connections lists a server that needs a token and a cluster, and keeps local creation | `connections_lists_a_server_that_asks_for_a_token`, `connections_lists_clusters_and_manages_one` | Pass |
| 2026-12-26 | A row that arrives later does not take the highlight | `a_row_arriving_later_does_not_take_the_highlight` | Pass |
| 2026-12-26 | The environment's graphs are listed and never added | `graphs_lists_the_environment_servers_graphs_and_adds_none` | Pass |

## Corrections

None yet.
