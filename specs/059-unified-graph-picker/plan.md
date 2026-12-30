# 059: One list of graphs, and Connections apart

Status: built 2026-12-26; its Connections view is replaced by Settings › Connections ([068](../068-connections-page/plan.md)); its Remove… is replaced by [067](../067-graph-visibility/plan.md) (renumbered from 058, which spec 058 of #257 takes) (branch `feat/unified-graphs-b7`). Builds on [053](../053-graph-list/plan.md)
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
- IX: work is bounded. Discovery has at most 8 clusters in flight, each once, while the picker is open,
  and a picker watches only what something names plus that window: connections an earlier picker
  discovered stay in the registry and are not watched again at start (Correction 1).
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
| The person's list (`graphs.json`) | `Listed`, with the same marks and panel as before; Rename… and Hide in its menu (067) | Opens it |
| The environment's server | `Served`, never added, never pinned, never remembered (rule 6) | Opens it |
| A target of the operator file that names a `default_graph` | `Offered` | Opens it |
| A server Studio holds (the file's, typed in, a cluster's), once it lists its graphs | `Offered` | Opens it |
| A cluster of a control plane signed in to | `Offered`, through the cluster's connection | Opens it |

The first row that holds an address wins: the list, then the environment's, then a source.
Nothing is copied: a row is derived each time from the registry (`offered_graphs`), so a graph a
server stops serving leaves the list, and one the person opened stays, as in 053. The list says
nothing of membership: a graph is opened, not added, and a row never says whether it is "in" a
list. (A graph opened is remembered in `graphs.json` as 053 has it; hiding it is its menu's Hide, and deleting what Studio kept of it is Settings › Storage, spec 067.)

**Where a graph lives is on every row**, after its name: "knowledge · Acme · prod" for a cluster,
"knowledge · 127.0.0.1:8787" for a server. Two graphs of one name are two rows that say where. The
names the operator file gives a graph (a target on the same server or cluster whose default graph
it is, or that names no default) follow the place, muted: "notes · server.test · staging".

In the All scope (K) the graphs are one group, "Graphs", among the types and commands; sections
and place titles belong to the Graphs tab alone, since All orders graphs by label and a title per
place would make a heading and a panel for nearly every graph.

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
  connection (`open_cluster`) and one health check and graph listing, off the main thread,
  watched while it holds a place in the window (`Connection::watch`);
- **a window of 8** (`DISCOVERY_WINDOW`) slides over the clusters in list order: a cluster leaves
  the window when it has answered, failed (an unauthorized or unreachable connection is
  settled) or had 20 s (`DISCOVERY_TIMEOUT`), and the next starts. So every eligible cluster is looked
  into eventually, a cluster that never answers costs 20 s of one place and no more, and no more
  than 8 are in flight at any time, however many clusters a control plane holds. Each cluster is
  started once per picker; what it listed stays in its connection, so its graphs stay in the list;
- **cancellation**: a picker that closes stops the window: nothing not yet started is started,
  and the places held (watches, timers) are let go. A connection already started finishes by its
  own time limits and is not cancelled, since a graph opened from the picker may be using it;
- **reopening**: a cluster connection that only a control plane's listing opened (no graph of the
  list and no managed target of the operator file names its cluster; `ConnectionRegistry::backs_list`)
  is not watched when a picker starts, whatever its scope (P and B included). Discovery reaches
  it again through the window. What an earlier picker left decides what is done, once per picker
  (`Looking::of`): never started, connected and watched; **unreachable** (the network failed),
  connected again, which reads its list; **ready with a graph list that failed**, the list read
  again (`Connection::list_graphs_again`) and nothing else, with no watch and no health check;
  anything else (a list read or refused, a token, sign-in or access wanted, a release Studio does
  not speak) has its graphs or its mark already and takes no place and no watch, since watching
  it would send its owed renewal and lapsed health check at once and the answers would free the
  window at once. A place is held through a connect or a list read under way (or its 20 s), so
  recoveries are bounded like first looks, and nothing is retried in the same picker; Connections'
  Try again is the person's retry. Every connection is observed once, passed over or not, and
  watched once however many ways reach it. Entering Graphs or All by Tab starts discovery at once
  (`set_scope`); no other notification is waited for;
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
  what is typed is the graph's id; ↵ opens it there. The graph is only *tried*
  (`ConnectionRegistry::try_graph`): it joins the list, and Recent, once its window has read its
  schema, and is let go when that fails (404, unreadable, window failed, session released), so a
  mistyped id saves nothing. A first read that fails (a server that blipped, access granted
  since) does not end the watch of a tried graph: its window keeps the session and Refresh can
  read it, so it is listed on the first read that loads, and let go only when its session is
  released; a 404 never loads and saves nothing. These rows follow every row that names something the person has (a
  cluster, a server, a sign-in): the text typed to find those also reads as an id, and must not
  take the highlight. No field is added: the search field takes the id, so the keyboard does not move;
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
- A graph enters Recent when it has **opened**: its session has read the graph's schema, which is
  what a window shows it by. A server that answers but has no such graph (404), a graph whose schema
  cannot be read, a refused token or an unreachable server is not an open and is not recorded. One
  observer per open watches the session, and lets go when it has answered or the session is
  released (`listed_graphs::watch_open`).
- Up to 64 pins and 8 recents. A pin refused at the cap says so ("Not pinned: 64 graphs are.
  Unpin one…"), never "Unpinned". A pin and a place in Recent follow a graph that moved to the
  address its target names now (`graph_prefs::rekey`, beside 053's move of saved state).
- Ranking keeps two recencies apart (`matching::Recency`): commands and types by `command-palette.json`,
  graphs by pins then recents. A graph's use never moves a command's bonus, and a command run last
  stays first with nothing typed in All, ahead of pinned and recent graphs.

### What stays

Rename (now in the graph's menu, spec 067; Remove… is gone), with the drift choices (Use the new address, Keep), the credential rules, links (a link still opens only an address in the list, or one a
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
- **Open, not add, in the list**: a graph a source offers is shown as itself and opened with ↵.
  Opening it keeps it, as 053 did, but no row, button or panel says "add" or "your graphs" about
  an ordinary open. Trade: opening is the act that remembers; a person who only wants a graph at
  hand pins it, which adds nothing, and an unopened, unpinned graph from a source leaves with the
  source.
- **Alias text in the label** rather than a second field on the palette's candidates: 26 sites build
  candidates and none needs it. Trade: the muted text after the name reads as place and alias together.
- **Pins in their own file** over the palette's `command-palette.json`: that file is written as a
  whole by `recent.rs`, and a second writer of it would race.
- **A sliding window of 8 clusters** over a permanent cap: a cap leaves later clusters out for
  good and a failed early one would count against it. Trade: a control plane of many clusters
  fills the list over time (8 at a time, at least 20 s for each window of silent ones) instead of
  at once, and the rows arrive while the picker is open (they do not take the highlight).

## Deferred

- Pin/unpin from the sidebar and the status bar graph menu.
- Reordering pins by hand.
- A control plane's graphs in one request instead of one listing per cluster (an engine change:
  [012](../012-omnigraph-engine-changes/plan.md)).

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
| 2026-12-26 | Clusters that fail at once do not stall the rest, each is looked into once, none expanded | `clusters_that_fail_do_not_stall_the_rest` (19 clusters, none can get a token) | Pass |
| 2026-12-26 | Clusters that never answer hold a place for their time only; never more than 8 in flight; all looked into in the end | `silent_clusters_hold_the_window_only_for_their_time` (19 clusters held connecting: 8, 16, 19 over two 21 s steps) | Pass |
| 2026-12-26 | A closed picker starts no more clusters and holds no watch | `a_closed_picker_starts_no_more_clusters` | Pass |
| 2026-12-26 | Recent means the graph opened: schema read, not a ready server | `listed_graphs` `a_graph_that_opened_is_remembered`, `a_graph_the_server_does_not_have_is_not_remembered`, `a_graph_that_cannot_be_read_is_not_remembered`, `a_session_released_first_is_forgotten` | Pass |
| 2026-12-26 | Connections lists a server that needs a token and a cluster, and keeps local creation | `connections_lists_a_server_that_asks_for_a_token`, `connections_lists_clusters_and_manages_one` | Pass |
| 2026-12-26 | A row that arrives later does not take the highlight | `a_row_arriving_later_does_not_take_the_highlight` | Pass |
| 2026-12-26 | The environment's graphs are listed and never added | `graphs_lists_the_environment_servers_graphs_and_adds_none` | Pass |

## Corrections

1. **2026-12-26, review of #258 at `48c13179`.** (a) The bound held for the first picker of a run
   only: `GraphsState::new` watched every registry connection, and discovered clusters stay there.
   Now only backed connections are watched. (b) Pins and recents were prepended to the commands'
   recent list, two keys per graph, which zeroed commands' recency bonus; the lists are separate.
   (c) Open by ID was first in Connections and added the id before any server said it exists;
   now last of the matching rows and only tried. (d) The Graphs tab's section titles applied in
   All; now the Graphs tab only. (e) Tab to Graphs did not start discovery; it does. (f) A moved
   graph left its pin and recent place on the old key, and a refused pin said "Unpinned"; pins
   are re-keyed and the refusal is its own message. Also: the All group heading is "Graphs", not
   "Your graphs" (nothing says membership). The review's suggestion to watch only graphs that
   back "a list entry, an operator target or an added server" is kept, and its alternative of
   releasing on close is not needed: the window already releases its watches on close.

2. **2026-12-26, second review.** (a) A reopened Graphs or All picker still took a place, and a
   watch, for every cluster an earlier picker left answered, so their owed checks went out
   together and their answers freed the window at once. Such clusters now take no place
   (`discover_clusters` passes over them and fills the window with idle ones). Observers and
   watches are held once per connection (`GraphsState::observe`/`watch`), as discovery, a cluster
   expanded twice and the start of the picker each reached the same connection. (b) A graph typed
   by its ID was let go at its first failed schema read, though its window keeps the session and
   Refresh can read it later, leaving an open graph unlisted (and not reopened at the next start,
   nor in its window's list); it is now watched through failure and let go with its session.

Validation of Correction 2 (2026-12-26):

| Claim | Check | Result |
|---|---|---|
| A reopened Graphs, All or Tab-entered picker over answered clusters takes no place and sends at most a window of health checks | `a_reopened_graphs_picker_asks_no_more_than_its_window`, `a_reopened_all_picker_asks_no_more_than_its_window`, `tabbing_into_graphs_over_answered_clusters_asks_no_more_than_its_window` (19 clusters ready and owing a check) | Pass; all fail with the pass-over taken out |
| Answered clusters do not starve idle ones | `answered_clusters_do_not_hold_back_those_not_yet_looked_into` (12 answered, 5 idle: 5 places, all started) | Pass |
| One observer and one watch per connection | `a_connection_is_observed_and_watched_once` | Pass; fails with the once-guards taken out |
| A tried graph whose first read fails is listed once Refresh loads it; a 404 saves nothing and is let go with its window | `studio` `a_graph_typed_by_id_that_first_failed_is_listed_once_it_loads`, `a_graph_typed_by_id_the_server_does_not_have_saves_nothing`, `a_graph_typed_by_id_joins_the_list_when_it_opens` | Pass; the first two fail with the old rule |

3. **2026-12-26, third review.** Passing over every answered cluster (Correction 2) left a
   cluster unreachable, or ready with a failed graph list, that way for good: a network failure
   before the picker closed was never recovered at reopen. Those two are now recovered once per
   picker within the window as above; clean and refused states and those needing the person stay
   skipped, and passed-over connections are observed.

Validation of Correction 3 (2026-12-26; no UI change):

| Claim | Check | Result |
|---|---|---|
| Over 20 clusters (a window is 8) left as a network failure leaves them (4 listed, 4 ready with a failed list, 4 unreachable, 8 never started), the failed lists are read again once with no health check, the unreachable connected again, the idle started, the listed left unasked, at most a window in flight, nothing retried afterwards | `a_reopened_picker_recovers_what_a_network_failure_left` | Pass; fails with unreachable and failed-list cases passed over |
| A list read under way holds its place through other changes and ends at its time | `a_list_read_under_way_holds_its_place` | Pass; fails without the hold |
| A passed-over connection is observed once | `a_passed_over_connection_is_observed` | Pass; fails without the observe |
| Corrections 1 and 2's tests | `command_palette` 69 tests, `studio` 94 | Pass |

Validation of Correction 2 (2026-12-26): baseline `48c13179`: `command_palette` 53 and `studio`
90 tests passed):

| Claim | Check | Result |
|---|---|---|
| A reopened picker of any scope watches at most its window and the connections something names | `a_reopened_picker_watches_no_more_than_its_window` (19 clusters held, first picker closed, a Nodes picker opened) | Pass; fails with `backs_list` always true |
| A command's recency does not depend on graph pins and recents | `graph_use_leaves_a_commands_recency_alone`, `graphs_pinned_and_opened_do_not_outrank_what_was_run` | Pass |
| A cluster found by name takes the highlight over Open by ID; the row follows the others | `a_cluster_found_by_name_outranks_opening_it_by_id` | Pass |
| Open by ID saves nothing until the graph opens; a 404 saves nothing | `a_graph_is_opened_by_id_where_listing_is_denied`; `studio` `a_graph_typed_by_id_joins_the_list_only_when_it_opens` | Pass |
| All lists graphs under one heading | `all_lists_graphs_under_one_heading` | Pass; fails with the title rule unscoped |
| Tab to Graphs starts discovery | `entering_graphs_by_tab_starts_discovery` | Pass; fails without the call in `set_scope` |
| A refused pin says why; a moved graph keeps its pin | `a_full_pin_list_says_why_a_graph_is_not_pinned`, `a_moved_graph_keeps_its_place`, `pins_follow_a_moved_graph` | Pass |
| What the person sees | Offscreen snapshots before and after, synthetic servers (HTTP stand-ins, no real Omnigraph Cloud): All, Open by ID, refused pin | See #258's `…-screenshots` branch, `unified-graphs/review-fixes/` |
