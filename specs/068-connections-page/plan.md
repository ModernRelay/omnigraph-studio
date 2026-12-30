# 068: Connections, a settings page

Status: built 2026-12-30 (branch `feat/graph-visibility-b7`). Replaces the picker's Connections view
of [059](../059-unified-graph-picker/plan.md) and the "Manage connections…" button of
[067](../067-graph-visibility/plan.md).

## Problem

Sources of graphs (servers, a control plane's clusters, the environment's server) were managed in a
view of the graph picker: a list of rows with a panel under it, reached by a row, a button in Settings
and a link. Two places named them, neither listed every source with where it came from, how it stands,
what it serves and what acts on it, and the picker carried a second manager beside its list of graphs.

## Principles

- I: the page keeps no copy. Each draw derives its sources from `ConnectionRegistry`.
- III: nothing is retried by itself. Try again, Refresh and Connect are the person's.
- IV: a token is kept only in the keychain, for its address; no row deletes anything.
- V: a source keeps its row while its state changes; fields keep their text.
- VI/VIII: every field takes ↵; every button is a named control with a tooltip where it needs one.
- IX: a source shows eight graphs and "Show all"; a cluster connects when asked ("Show graphs").
- XII: validation log below.

## Design

**Settings › Connections** (the old Connection section, renamed) leads with the sources, then the
server settings, then the hidden graphs (067).

1. *Add a source*: one field for an address, ↵ or Look up. A server joins the list, a control plane asks
   for a sign-in, nothing else is saved (`probe_address`, as the picker's lookup did).
2. *Sources*, one card of rows. Each row: icon, name, **origin** (environment variable, config target,
   added by address, link, "Cluster of …", "This computer" first for a loopback address), **standing**
   (a dot and words: Connected, Needs a token, Sign in needed, Unreachable…, from
   `open_failure::connection_failure` and `Connection::label`), what to know, **graphs** (buttons that
   open, dimmed when hidden), a fix, and actions:
   - server: token field + Connect (↵), Sign in, Cancel, Try again, Copy access request, Refresh,
     Copy address, and, where it lists none to the credential, a graph ID field + Open (tried, not
     listed: spec 059);
   - control plane: its sign-in row, reused from Settings › Omnigraph Cloud
     (`cloud_settings::account`), then organizations → clusters as nested rows (no clusters, read
     failures, waitlist, purged count); a cluster offers Show graphs, Copy MCP link, endpoint, ID;
   - environment server: listed, nothing to fix.
   **Filter.** Beyond eight sources (control planes, their clusters and servers counted together) a
   filter field sits above the list, apart from the address to look up. It reads every word, in any
   case, in a source's name, address and origin; for a cluster also its organization, endpoint and ID.
   A control plane that matches shows all its clusters; one that does not shows only the clusters that
   do, under it, so a match keeps its parent. It says how many sources there are, "No source matches
   “…”." when none does, and clears with Clear or Esc in the field. It only changes what is drawn:
   no connection, entry or setting changes. A short list has no filter.
3. *On this computer*: the recipe for a first graph, always shown.

The picker keeps its list of graphs and one last row, "Connections…" (with a count of what needs the
person, or "Connect <address>…" when an address is typed). ↵ closes the picker and runs
`OpenConnections { address, plane }`, which opens Settings on the page, puts the address in the field
and the keyboard there. A link that needs a control plane's sign-in opens the page with that row marked.
A graph row that needs a token or sign-in keeps its panel in the picker.

Shared flows, not copies: `open_failure::run_connection_offer` (sign in, cancel, as another account) is
used by the graph's page and the page; the registry's `keep_token`, `try_graph`, `add_graph`, `open_cluster`.

### Retired

`View::Connections` and its rows (server, sign-in, cluster, note, open-by-ID, local), `GraphsAt`,
`Group::Offer`/`Cluster`, the "Manage connections…" button.

## Decisions

- Page over modal list: sources have state and fields that outlive a pick; Settings is where the
  person looks for them.
- Derived rows over a stored model: a source that appears or fails shows without bookkeeping.
- Clusters connect on request over auto-connecting every cluster: bounded work (IX); the picker's
  discovery still lists graphs of clusters it looks into.
- Filter on the page over searching in the picker: the list lives here now, and the picker's
  search (059) found clusters only because it listed them. Shown past eight sources so a short
  list carries no clutter; one rule (`matches_filter`) for servers, planes and clusters.
- Trade: the picker no longer fixes a source in place; a graph row that needs the person still does.

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-12-30 | Every kind of source is listed with its fix | `connections_page` `every_source_is_listed_with_its_standing_and_actions` | Pass |
| 2026-12-30 | Origin words | `standings_say_what_a_source_needs` | Pass |
| 2026-12-30 | Token kept, field emptied, server connects; ↵ works | `a_token_is_kept_and_the_server_connects` | Pass |
| 2026-12-30 | Try again | `try_again_reconnects_a_server_that_was_down` | Pass |
| 2026-12-30 | Open by ID tries, lists nothing | `a_graph_is_opened_by_id_where_listing_is_denied` | Pass |
| 2026-12-30 | Look up adds a server; empty is said | `an_address_is_looked_up_and_the_server_joins_the_sources` | Pass |
| 2026-12-30 | A graph opens and joins the list; hidden is marked | `a_graph_of_a_source_opens_and_joins_the_list`, `a_hidden_graph_is_marked_on_its_source` | Pass |
| 2026-12-30 | Control plane, clusters, Show graphs | `a_control_plane_lists_its_organizations_and_clusters` | Pass |
| 2026-12-30 | Filter: none for a short list; by name, origin, address; Esc clears; mutates nothing | `a_long_list_is_filtered_and_nothing_changes`, `the_filter_reads_every_word_in_any_case` | Pass |
| 2026-12-30 | A cluster is found by name, organization or plane, with its control plane kept above it (replaces the picker's cluster search test) | `a_cluster_found_by_name_keeps_its_control_plane` | Pass |
| 2026-12-30 | Narrow (320, 360, 640) stays inside | `at_a_narrow_width_every_source_stays_inside` | Pass |
| 2026-12-30 | First run | `a_first_run_has_no_sources_and_two_ways_to_make_one` | Pass |
| 2026-12-30 | Picker row and links open the page | `the_picker_and_links_open_settings_on_connections`, `graphs_is_one_list_of_what_is_known_and_what_is_offered` | Pass |
| 2026-12-30 | What the person sees | Offscreen snapshots, loopback synthetic servers only | PR media branch `b7/connections/` |
