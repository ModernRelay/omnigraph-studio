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

1. *Sources*, one card of rows, led by a compact header: the title and one secondary action,
   **Add connection…**. No form sits on the page. The action opens the standard dialog
   (`AddConnection`): guidance, one address field with the keyboard in it, Cancel and Add, ↵ looks,
   Esc cancels, and what goes wrong is said in the dialog with the text kept. A server joins the
   list, a control plane asks for a sign-in, nothing else is saved. An address pasted in the
   picker's search opens the dialog with it filled (`AddConnection { address }`).
2. Each row: icon slot and name, **origin** once under it (environment, config target, added by
   address, link, "Cluster of …", "This computer" first for a loopback address; the address only
   when it is not the name; the environment variable that named Studio's own server is found by the
   filter and not said in the row), **standing** once at the right in plain words (Connected, Token
   required, Token refused, Not answering, Sign in needed…) on the name's line at every width, so
   text below stays on the name's indent. No row holds a form. What a source needs is a secondary
   button that asks in the standard dialog: **Connect…** (its token, in a masked field, handed to
   the registry's token store and cleared from the field at once), **Open by ID…** (for a server
   that lists none to the credential; the graph is only tried, spec 059), Sign in, Try again, Copy
   access request, Show graphs. The page has no primary action: none of its buttons is filled.
   What else can be done is in the row's **⋯ menu**: Refresh, Copy address, a cluster's MCP link,
   endpoint and ID. The graphs a source serves stay on the row, as buttons that open them (dimmed
   when hidden, "Show all" past eight). A control plane's row carries its sign-in and, signed in,
   the account in its origin and its organizations' clusters as nested rows; the waitlist and the
   preview notice stay with Settings › Omnigraph Cloud (`cloud_settings::account(…, promote)`).
   The one dialog mechanism (`ModalView`, `modal`, `ModalHeader`, Cancel and a confirm, ↵ and Esc,
   errors inline with the text kept) serves Add connection (`AddConnection`), Connect…
   (`ConnectWithToken { server }`) and Open by ID… (`OpenGraphById { server }`); the last two are
   one type, `ConnectionPrompt`, asking for a token or an ID. A token is in the masked field and
   nowhere else in the dialog; a keychain that did not keep it is said as a warning and the token
   stays in use until Studio quits.
   **Filter.** Beyond eight sources a filter field sits above the list. It reads every word, in
   any case, in a source's name, address and origin; for a cluster also its organization, endpoint
   and ID. A control plane that matches shows all its clusters; one that does not shows only the
   clusters that do, under it. It says how many sources there are, "No source matches “…”." when
   none does, and clears with Clear or Esc. It only changes what is drawn. A short list has none.
3. *A graph on this computer*: with no connection the recipe is open where the page asks for one;
   otherwise a disclosure, "Set up a graph on this computer", closed until asked.

The hidden graphs (067) end the page, and not at all when none is hidden.

The picker keeps its list of graphs and one last row, "Connections…" (with a count of what needs the
person, or "Connect <address>…" when an address is typed). ↵ closes the picker and runs
`OpenConnections` (Settings on the page), or `AddConnection { address }` for a typed address. A link that needs a control plane's sign-in opens the page with that row marked.
A graph row that needs a token or sign-in keeps its panel in the picker.

Shared flows, not copies: `open_failure::run_connection_offer` (sign in, cancel, as another account) is
used by the graph's page and the page; the registry's `keep_token`, `try_graph`, `add_graph`, `open_cluster`.

### Omnigraph Cloud's sign-in

One conditional action, `SignInToOmnigraphCloud`, starts the control plane's own sign-in (the
`ControlPlane::sign_in` Settings' Sign in runs); there is no second mechanism. It is offered
(`cloud_to_sign_in`, its registry condition) while the plane at the `default_control_plane`
address is Omnigraph Cloud's own and is signed out, or its last sign-in could not start (asking
again retries) and has read what the keychain kept at launch (until it has, a kept sign-in would be
dropped for a new one, and the plane's change draws the windows that offer it again). Not while it is signed in (even to no organization: that is the waitlist's rule,
spec 047, and is not conflated), under way (its own surfaces say so, and Settings' Cancel ends
it), off, custom, or without a sign-in to offer. It is shown once in each place that leads a
person to a graph or a command:

- ⌘K: a command, in All and Commands, with a graph open or none (the action is app-wide).
- The Open dialog Studio shows first (and the Graphs scope): a row after the graphs and before
  Connections…, in the Graphs scope alone, since All lists the command.
- The window with no graph, behind that dialog: "Sign in to Omnigraph Cloud" under "Open a graph".

Status, Cancel and Try again are the existing surfaces: Settings › Connections and
Settings › Omnigraph Cloud. Settings' Connections page keeps its plane row's own Sign in.

### Review follow-ups

- Rename… from a graph's menu keeps the keyboard in the name field (the menu's closing gives it
  back to the name while one is asked), and a graph a source only offers is named through the same
  panel part as a listed one; tested by keyboard alone (Shift-F10, ↓ ↓ ↵, typing, ↵).
- Connections, asked for from a tab scoped to one graph, shows the whole tab's page (the scope
  goes back to all graphs first).
- A window follows each control plane the registry holds, and a plane with nothing kept draws
  its observers once its read is over; the empty window's Cloud sign-in appears then.
- `ConnectWithToken` and `OpenGraphById` name their server and have no default, so the palette
  cannot build them; a row's button does. A cluster connection the registry made and nothing
  has asked offers Show graphs.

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
| 2026-12-30 | A graph opens and joins the list; hidden is marked | `a_graph_of_a_source_opens_and_joins_the_list`, `a_hidden_graph_is_marked_on_its_source` | Pass |
| 2026-12-30 | Control plane, clusters, Show graphs | `a_control_plane_lists_its_organizations_and_clusters` | Pass |
| 2026-12-30 | Filter: none for a short list; by name, origin, address; Esc clears; mutates nothing | `a_long_list_is_filtered_and_nothing_changes`, `the_filter_reads_every_word_in_any_case` | Pass |
| 2026-12-30 | A cluster is found by name, organization or plane, with its control plane kept above it (replaces the picker's cluster search test) | `a_cluster_found_by_name_keeps_its_control_plane` | Pass |
| 2026-12-30 | Narrow (320, 360, 640) stays inside | `at_a_narrow_width_every_source_stays_inside` | Pass |
| 2026-12-30 | First run | `a_first_run_leads_to_adding_and_a_recipe_is_a_disclosure` | Pass |
| 2026-12-30 | Picker row and links open the page | `the_picker_and_links_open_settings_on_connections`, `graphs_is_one_list_of_what_is_known_and_what_is_offered` | Pass |
| 2027-01-01 | The dialog: pasted address filled, keyboard in the field, ↵ adds and closes, errors inline with the text kept, Esc cancels | `add_connection` `enter_adds_the_server_that_answers_and_closes`, `an_error_is_said_in_the_dialog_and_escape_cancels`; `studio` `the_picker_and_links_open_settings_on_connections` | Pass |
| 2027-01-01 | Cloud sign-in is offered only while signed out or retrying (not signed in, with or without an organization, not under way, not off or custom); the action starts the plane's own sign-in | `studio` `cloud_sign_in_is_offered_only_while_it_is_what_can_be_done`, `the_action_starts_the_planes_own_sign_in` | Pass |
| 2027-01-01 | Once in ⌘K (All, Commands), once as the Graphs-scope row after the graphs, ↵ runs the action, nowhere when not offered | `command_palette` `cloud_sign_in_is_offered_once_where_it_belongs` | Pass |
| 2027-01-01 | The empty window offers a graph, then Cloud sign-in, or none | `studio_workspace` `an_empty_window_offers_a_graph_and_then_cloud_sign_in` | Pass |
| 2027-01-01 | Rename… from the menu, by keyboard alone, for a listed and an offered graph: field drawn, focused, typing and ↵ save | `command_palette` `rename_of_a_listed_graph_works_from_the_keyboard`, `rename_of_an_offered_graph_works_from_the_keyboard` (red before: the keyboard stayed in the search; no field for an offered graph) | Pass |
| 2027-01-01 | Connections from a graph-scoped tab; an idle cluster offers Show graphs; kept read before Cloud sign-in; the empty window follows a plane; palette builds no server action | `settings_view` `connections_is_shown_from_a_tab_scoped_to_a_graph`; `connections_page` `an_idle_cluster_connection_offers_show_graphs`; `studio` `cloud_sign_in_is_offered_only_while_it_is_what_can_be_done`, `actions_that_need_a_server_are_not_offered_by_the_palette`; `studio_workspace` `the_empty_window_follows_a_plane_after_its_kept_read` | Pass |
| 2027-01-01 | Rows hold no form: Connect… and Open by ID… ask in a dialog; token masked, kept, cleared; Esc sends nothing; a typed ID is tried, not listed | `connection_prompt` `a_token_is_entered_masked_kept_and_cleared`, `escape_cancels_a_token_unsent`, `a_graph_id_is_tried_not_listed`; `studio` `a_row_asks_in_a_dialog_for_the_server_it_names` | Pass |
| 2027-01-01 | No form on the page; the recipe is a disclosure, open when empty | `a_first_run_leads_to_adding_and_a_recipe_is_a_disclosure` | Pass |
| 2027-01-01 | Rows keep a menu; the page scrolls at short heights | `every_source_is_listed_with_its_standing_and_actions`, `a_tall_page_scrolls_top_to_bottom_and_back` | Pass |
| 2026-12-30 | What the person sees | Offscreen snapshots, loopback synthetic servers only | PR media branch `b7/connections/` |
