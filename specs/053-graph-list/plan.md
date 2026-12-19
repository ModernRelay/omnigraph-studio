# 053: Studio's graph list, where graphs come from, and links to them

Status: built · 2026-12-04. Its `omnigraph-config` is ModernRelay/omnigraph#1664, merged as
`140d90bd` on `main` (2026-12-09) and released in `v0.18.1` (2026-12-10), the tag Studio links.
Corrections below.

Supersedes, once accepted: in [003](../003-connections/plan.md), servers from the CLI's targets,
a server added through the CLI, tokens from `credentials export`, and "Links from the CLI"; in
[021](../021-control-plane/plan.md), "Studio keeps no list" and the `open-cluster` link; in
[the 021 amendment](../021-control-plane/reopening.md), what a window saves.

## Problem

Studio has no list of graphs of its own. Every server it knows is a target in the Omnigraph
CLI's operator file, and adding a server in Studio writes that file by running the CLI. So
Studio needs the CLI installed and at a version it accepts, gets no token on Windows, and keeps
everything it saves of a graph (settings, tabs, drafts, saved queries) under the CLI target's
name, which a rename in the operator file leaves behind. A managed cluster, one that a control plane
runs, appears only while the Open dialog is open, and is remembered only by the window that
had it.

Links cannot be shared. A link names a server by its address and opens only a server Studio
already knows; `omnigraph studio`'s link opens only on the computer that made it; and the one
link that names a managed cluster (`open-cluster`) opens a graph but no page in it. Someone on
a managed cluster cannot send a colleague a link to a node page that opens in the colleague's
Studio.

## Principles

- I: the control plane stays the authority on clusters and the server on graphs. The list
  holds addresses, never graph data. Studio links one more Omnigraph crate, `omnigraph-config`,
  for reading the operator file; this needs a patch amendment to I (it parses configuration and
  opens no data).
- IV: removing a graph from the list says what goes with it (its saved tabs, drafts and saved
  queries) and asks.
- V: an entry whose source changed is marked and offered an update. It never changes by
  itself.
- VI: where an `omnigraph` command does the same (`target add`, `cluster list`), Studio shows
  it. No Studio code runs the `omnigraph` program, and none takes its output: Studio reads the
  operator file with `omnigraph-config` to discover graphs, and a token is typed into Studio.
- IX: each source is read with a time limit and a size cap, when the picker opens and on
  Refresh, never on a timer.
- XII: the validation log below.

## What exists today (checked)

- Studio (main at `f65198f`):
  - "Studio keeps no server list or token of its own (Omnigraph RFC 1017): a server is added as
    a CLI target, through the CLI" (`crates/graph_store/src/registry.rs:1`). The Open dialog's
    add form and the first run both call `ConnectionRegistry::add_target`
    (`crates/studio/src/open_graph.rs:852`, `:1156`); the first run adds `local` at
    `http://127.0.0.1:8787` (`crates/studio/src/first_run.rs:9`).
  - Studio finds, checks and runs the CLI (`crates/graph_store/src/cli_tokens.rs`) and requires
    its target, credential and access protocols to be 2 (`CLI_PROTOCOLS`,
    `crates/graph_store/src/compat.rs:46`). On Windows the add form's token field is disabled,
    because the CLI exports no token there (`crates/studio/src/open_graph.rs:1`).
  - Everything Studio saves of a graph is filed under `<target>@<url>/<graph>`: its `graphs`
    settings, tabs, drafts and saved queries' folder (`overrides_key`,
    `crates/studio_settings/src/studio_settings.rs:447`).
  - A window saves each graph as `{target, url, graph, branch, cluster, plane_owned}`, where
    `cluster` is `ClusterIdentity {route, organization, cluster_id, incarnation}`
    (`SavedGraph`, `crates/studio_workspace/src/persistence.rs:214`).
  - Links (`crates/studio/src/deep_link.rs:1`): `graph`, `node`, `type`, `schema`, `review`,
    `commit` and `query`, each naming `server=<url>&graph=<id>`; `open?target=…&binding=…&home=…`
    from `omnigraph studio`, checked against this computer's CLI; and
    `open-cluster?api=…&organization=…&cluster=…&incarnation=…[&graph=…]`. "A link only shows;
    it never runs a query, writes, adds a server, or carries a token." Every thing that can be
    a tab has a link (`link_to`).
  - Studio signs in to a server whose 401 offers it (spec 016, `crates/graph_store/src/sign_in.rs`)
    and to a control plane, from which it gets a cluster's data token
    (spec 021, `crates/graph_store/src/control_token.rs`).
- The control plane (spec 021, What exists today): `GET /v1/clusters` lists the clusters of an
  organization, each with `cluster_id`, `incarnation`, `name`, `state` and, while data access is
  available, `data_endpoint`. It lists no graphs. A hosted cluster's data address contains its
  id and incarnation, so a re-created cluster has another address
  ([the 021 amendment](../021-control-plane/reopening.md)).
- Omnigraph (main at `95c83e81`):
  - The operator file has `version: 1`, and the CLI refuses any other value
    (`crates/omnigraph-cli/src/operator_schema/validation.rs:40`). Every struct in it refuses
    unknown fields (`deny_unknown_fields`, `operator_schema.rs`, `targets.rs`).
  - Target kinds are `direct` (a local `file://` graph), `server` (an `endpoint` and one `auth`
    provider) and `managed` (a `profile`, `cluster_id`, `cluster_incarnation`, an optional
    `endpoint` and `default_graph`); a profile has `api` and `organization_id`
    (`crates/omnigraph-cli/src/targets.rs:50`, `docs/user/cli/targets.md`).
  - Parsing is private to `omnigraph-cli`; no library crate exposes it. The published JSON
    Schema says that schema validation alone "does not establish a usable" configuration
    (`docs/user/cli/operator-config.schema.json`).
  - Compatibility is tracked by separate numbers, `TARGET_PROTOCOL`, `CREDENTIAL_PROTOCOL` and
    `ACCESS_PROTOCOL` (2) and `STUDIO_PROTOCOL` (1), "independent of the YAML document version"
    (`crates/omnigraph-cli/src/targets.rs:14`), reported by `version --json`
    (`commands/local/output.rs:54`).
  - Auth providers are `omnigraph`, `token` (from the secure store, a variable or a file),
    `exec` (a helper program), `oauth_client_credentials` and `anonymous`
    (`operator_schema.rs:106`). A stored token's keychain account is the SHA-256 of the
    target's owner binding serialized as JSON, under service `omnigraph.operator.static-token.v1`
    (`crates/omnigraph-cli/src/credential_sources/store.rs:36`). On macOS the CLI writes it with
    `SecKeychain::add_generic_password` and no access list (`macos_secure_store.rs`).
  - `credentials export` writes only to a pipe, and the pipe check is false on every platform
    but Unix (`crates/omnigraph-cli/src/commands/targets/mod.rs:454`).

## Design

Three parts, each changing without the others: **sources** say what graphs exist, **the graph
list** says what Studio opens, and **credentials** are settled when a server refuses a request.

### The graph list

Studio keeps its list in `graphs.json` in its data directory:

```json
{
  "version": 1,
  "graphs": [
    {
      "address": {"cluster": {"route": "https://platform.omnigraph.dev", "organization": "org_…",
                            "cluster_id": "…", "incarnation": "…"},
                  "graph": "knowledge"},
      "endpoint": "https://….graph.omnigraph.dev",
      "label": "Knowledge (prod)",
      "origin": {"source": "control_plane"}
    },
    {
      "address": {"server": "http://127.0.0.1:8787", "graph": "dev"},
      "origin": {"source": "config", "key": "local", "file": "/Users/…/.omnigraph/config.yaml"}
    }
  ]
}
```

- **An entry is one graph.** Its `address` identifies it: a managed cluster's graph by the
  cluster's identity (its control plane's route, organization, cluster id and incarnation) and
  the graph id, any other by the server's URL and the graph id. A managed cluster is one a
  control plane runs, wherever the control plane and the cluster run. Studio needs only the
  control plane's route and the cluster's `endpoint`, and treats every control plane alike. A self-hosted server that no
  control plane runs is a server address.
- **Addresses are compared in one canonical form.** A control plane's route and a server's URL
  are parsed as URLs and kept as scheme, lower-case host, port only when it is not the scheme's
  default, and path with no trailing `/`. The list, the key string, links and the sources all
  use that form, so `https://Platform.omnigraph.dev/` from a profile and
  `https://platform.omnigraph.dev` from the setting are one control plane. Today Studio compares
  routes by trimming a trailing `/` only (`same_route`, `crates/graph_store/src/control_plane.rs:55`). Two entries never
  share an address; adding a graph that is already listed opens the existing entry.
- `endpoint` is a managed graph's last known data address, so a start reopens it without the
  network (as [the 021 amendment](../021-control-plane/reopening.md) does). A data token whose
  `endpoint` differs replaces it; one for another incarnation is refused, as there.
- `label` is the person's name for the entry; without one, Studio shows the graph id and its
  server or cluster name.
- `origin` records where the entry came from: `config` (with the target's name and the file),
  `control_plane`, `link` or `manual`. It is used only to notice changes at the source.
- **The address is the key for everything Studio saves of a graph**: `graphs` settings, tabs,
  drafts and the saved queries' folder. Its string form is
  `cluster:<route host>/<organization>/<cluster_id>@<incarnation>/<graph>` or
  `server:<url>/<graph>`. A window saves `{address, branch}`; `target`, `url` and
  `plane_owned` go.
- **Adding**: from a source in Open a graph's Add view (the palette's Graphs scope), or by an
  address typed there ("Add by address"). The
  first run adds `server:http://127.0.0.1:8787/<graph>` as a `manual` entry.
- **Removing** asks: "Remove Knowledge (prod) from your graphs? Its tabs and drafts and its 3
  saved queries on this computer are deleted with it. This cannot be undone. The graph itself is
  not touched." · Remove · Cancel. Studio cannot put the tabs, drafts and saved queries back, so
  the question says so, and it is answered with ↵ or its button (constitution IV): while it
  shows, ↵ removes and Esc ends the question (The selected row's panel).

### Moving what Studio saved before

The first start without `graphs.json` moves what earlier releases saved, once, then writes
`graphs.json`; a later start never moves anything. For each saved key `<target>@<url>/<graph>`
(in `graphs` settings, saved windows, tabs and drafts, and the saved queries' folders):

1. A saved window's graph with a `cluster`: its cluster address.
2. Else the operator file's target named `<target>`: a `server` target at `<url>` gives
   `server:<url>/<graph>`, a `managed` target gives its cluster address.
3. Else, when `<url>` is the first run's `http://127.0.0.1:8787`: `server:<url>/<graph>`.

Each key that resolves becomes an entry (origin `config`, or `control_plane` for 1, or `manual` for 3)
and its saved state is moved to the address key; when two old keys resolve to one address, the
first is moved and the other is left in place. A key that resolves to nothing is left where it
is. The move is logged with what moved and what stayed. It stays in the code while a release
before 0.4.17 can still be updated from (Deferred, Correction 38).

**What names a saved query follows its folder** (Correction 37). A saved query is named by its
file's path in three places: a saved view of one of its queries
([spec 024](../024-views/plan.md), in the graph's `graphs` entry), a query tab, and the
palette's recent list (`command-palette.json`, `query-file:<path>`). When a graph's saved
queries' folder moves, here or when Update gives a graph another address, each of them that
names a file in that folder names it in the folder's new place: the views of every graph, the
tabs that move with the folder, and the recent keys. The folder moves first, and nothing is
renamed for a folder that stayed (the new key already has one, or it could not be moved), so
its views go on naming the files where they still are. A path is in a folder by its parts, as
the system reads it, so a folder whose name only starts alike is another folder. A view may
name any `.gq` file on disk; one outside the folder that moved is left exactly as it is.

**A view that release 0.4.17 left behind is repaired.** 0.4.17 moved the folders and moved the
views as they were, and wrote `graphs.json`, so its move never runs again. At every start,
before the settings are read, a saved view's file is changed only when all of this holds:

1. nothing is at the path the view names;
2. that path is a file directly in a folder of the saved queries' root (`queries/` in the data
   directory), where only Studio makes folders;
3. a file of that name is in the saved queries' folder of the view's graph now.

Then the view names that file. Any other view is left as it is. A view repaired names a file
that is there, so a later start finds nothing to change and does not write the settings; no
mark that the repair ran is kept. A start that stopped between moving a folder and editing the
settings is put right the same way. The repair is logged with the graph's key and both paths.
The palette's recent keys that 0.4.17 left are not repaired: the list names no graph, so rule 3
has no folder to look in, and a key that names no file only costs that query its place among
the recent ones until it is opened again.

### Sources

A source reads and offers candidates. It never writes, and adding a candidate copies it into
the list.

| Source | Offers | Read |
|---|---|---|
| Operator file | Each `server` target, and each `managed` target with an `endpoint`, read with `omnigraph-config` | When Open a graph opens and when the file changes |
| Control planes | For each control plane Studio holds and is signed in to, its ready clusters; picking one lists its graphs from the cluster's server | When Open a graph opens and on Refresh, 10 s and 2 MiB per control plane (as 021) |
| Link | The graph a link names | When a link arrives (Links, below) |

- A `direct` target is not offered: Studio reaches graphs only over HTTP (I).
- Studio holds a control plane when the `default_control_plane` setting names it (spec 021's
  `omnigraph_cloud`, renamed; its default is `https://platform.omnigraph.dev`, shown as
  "Omnigraph Cloud", and is the one place this design names a particular control plane), a profile in the operator file names it, an entry in the list is under it,
  or the person adds it by its address ("Add by address" takes a control plane's HTTPS route as
  well as a server's URL; Studio signs in, then lists its clusters). This is derived, not a
  second list.
- A `managed` target is offered under its cluster address, so it and the control plane's row for
  the same cluster are one candidate.
- A server candidate whose target names `default_graph` offers that graph; otherwise picking it
  lists the server's graphs.
- An operator file whose `version` this Studio does not read is shown, not offered:
  "This operator file is version 2; this Studio reads version 1. Update Studio to add its
  targets." Other sources are unaffected.
- A candidate already in the list is marked "In your graphs" and opens it.
- Each source row shows the CLI command that does the same where one exists (VI):
  `omnigraph target add`, `omnigraph cluster list`.

**When a source changes.** Each time a source is read, entries whose `origin` it owns are
compared with it:

| Found | The entry shows |
|---|---|
| The same target, now at another address | "Changed in the operator file: now `<address>`." · Update · Keep · Remove |
| The target is gone | "No longer in the operator file." · Keep · Remove |
| The cluster has another incarnation | The 021 amendment's message, with Remove |

Nothing changes until the person chooses. Keep clears the mark until the source changes again.

### Open a graph

Open a graph is the command palette's Graphs scope (⌥⌘O; ⌘2 in an open palette), one picker
in place of a dialog of its own. Its rows are the palette's rows and its keys the palette's
keys: ↵ opens the chosen graph here, ⌘↵ in a window of its own, and All finds graphs too.

The scope shows one of three views (`graphs::View`), each reached by a row of the others
(`GraphRow::Show`): Graphs, where it opens; Add; and Clusters. Opening a graph and adding one
are separate places, so the search field filters the list in Graphs and takes an address only
in Add.

| View | Rows | ↵ |
|---|---|---|
| Graphs | Your graphs: each entry, named by its label or id and by where it lives ("Organization · cluster", or a server's host and port), marked only when it needs the person: Sign in, Signing in, Sign-in failed, Needs a token, Token refused, No access, Not answering, Address changed, Gone from config, Cluster made again. Then a control plane to sign in to, its row marked while its sign-in is under way (Signing in) or did not go through (Sign-in failed), Browse clusters by organization, while the list is empty the recipe for a graph on this computer (spec 029), and Add a graph… ("Add <address>…" when the text typed reads as one) | Opens it; signs in; shows the view, carrying an address typed to Add, which looks at it at once |
| Add | All graphs (back); the text typed when it reads as an address; under each source, a server that asks for a token or a sign-in before it lists its graphs, then ("From Omnigraph Cloud", "From your config file", "From <server>") what it offers that the list does not hold; under its control plane, a sign-in that lists more | Goes back; looks at the address, then lists a server's graphs under it or asks to sign in to a control plane; adds a graph and opens it; signs in |
| Clusters | All graphs (back); each signed-in control plane's organizations and their clusters | See below |

Under the list, the chosen row's panel holds what the graph's page would offer, from the same
decision (`open_failure::connection_failure`, `page`): the sign-in, the token field and
Connect, Copy access request, Try again; for a changed source Use the new address and Keep; for
a graph that needs nothing, where it came from. Every graph of the list, whatever it needs,
also offers Rename… and Remove…, which asks first: a graph that will never connect again leaves
the list here (Correction 39). A graph open in a window keeps its address and its place until
it is closed (Correction 16). A control plane's own row says how its sign-in stands, from the
decision and in the words of the page of a graph in one of its clusters
(`open_failure::plane_sign_in`, `sign_in_page`): signed out, with Sign in; under way in the
browser, "Signing in", with Cancel; and one that could not start or did not go through,
"Sign-in failed", with its reason and Try again. Browse clusters lists each signed-in control
plane's organizations and their clusters in its order; ↵ on a cluster shows its graphs, and its
panel copies its MCP link, endpoint and id. The app runs opening, removing and updating by the
address's key (`OpenListedGraph`, `RemoveListedGraph`, `UpdateListedGraph`), where windows and
what is saved of a graph are known.

#### The selected row's panel

Every panel is laid out the same way, each part only when it has something to say, and nothing
repeats the row above it (its name and place):

1. The row's state in a few words: its mark ("Needs a token", "Address changed"), or "Open in a
   window". A healthy graph that no window has open says none.
2. What to know: the page's line, a drift's words, where the graph came from.
3. Field rows (`ds::field_row`): the token field with Connect, a name with Save, a command to
   copy (`ds::command_field`, cut in the middle on screen so its start and the address show).
4. Buttons, at a control's height and corner (`ds::control_button`) where a field row is, else
   the design system's pills: on the state's line when no field row comes between and they
   leave the words their room (at most three, none off), centred on the words and as far in
   from the end as the words are from the start; else under the rows, where they wrap. A
   control button always shows its frame: one with no fill draws as an outline, so its label
   never floats in an edge nobody sees. A button that cannot act now is off and says why on
   itself, in its label as a menu's off entry does: "Remove (close knowledge in its window
   first)", "Use the new address (close … in its window first)". Its tooltip says the rest.

The panel keeps the inset panel's own inset, so its corner stays concentric around the controls
in it, and its text sits on the fields' text edge.

**The keyboard.** The search field has the keyboard, and the list's keys (↑ ↓, text, ↵, ⌘↵,
Esc) work from it. A panel field, the token's or the name's, takes the keyboard only when the
person puts it there: a click in the field, Rename…, and, once, when the server refuses the
token they just sent from the field, for another try. A row that is merely highlighted never
takes it, whatever its mark. The field gives the keyboard back to the search field when the
highlight moves to another row, by a key, by text typed or because its row left the list; when
the panel stops drawing the field (the server took the token); and after Connect and Save. What
the panel holds belongs to the row it was for: when the highlight moves, a token typed and not
sent is emptied (a token is typed for one server and never reaches another's field), the name
field closes and a question asked ends (`CommandPalette::follow_highlight`,
`release_hidden_field`).

**↵ and Esc.** The hint line says what each does now. ↵ is, first, the answer to the panel's
question while it asks one (Remove); else a panel field's button while the field has the
keyboard (Connect, Save); else what the row does (Open, Add and open, Look up, Sign in, Try
again, Show), and nothing on a row that runs nothing (a sign-in under way, which its panel's
Cancel ends). ⌘↵'s hint shows only for a row that opens a graph, and ⌘↵ opens nothing while a
question is asked. Esc ends the question while one is asked ("Cancel") and the palette stays;
otherwise it closes the palette ("Close"). When a row leaves the list (a graph removed, a
control plane signed in), the highlight stays where it was, on the row that took its place.

### Credentials

Credentials belong to a server (a URL's origin) or a managed cluster, not to an entry, since one
server serves many graphs. A request refused with 401 is settled by the first that applies:

1. A cluster address, with its control plane signed in: the cluster's data token (spec 021).
2. A 401 that offers a sign-in (`resource_metadata`): Studio's sign-in (spec 016).
3. Otherwise Studio asks for a token, naming the server, once: "`<host>` needs a token." (or
   "The server refused the token Studio keeps for it.", or, after Update moved the graph,
   that a token is kept per address), and that its operator gives one. The token field is the
   one way a token reaches Studio, on every platform. The token is kept in Studio's keychain,
   service `dev.omnigraph.studio.server-token`, account the origin.

A token is never in a link or an argument: a link is text anyone can send, so a link carries no
token and no command reads one from it. Studio never reads a token from a variable, a file, a
helper or the CLI's store, and never runs the CLI.

Studio holds one identity per server.

### Links

Every link names a graph by its address and, optionally, a place in it:

```
omnigraph-studio://<page>?api=<route>&organization=<org>&cluster=<id>&incarnation=<id>&graph=<id>[&branch=<name>|&at=<commit>][&<page parameters>]
omnigraph-studio://<page>?server=<url>&graph=<id>[&branch=<name>|&at=<commit>][&<page parameters>]
```

`<page>` and its parameters are today's: `graph`, `node` (`type`, `id`, `view`), `type`,
`schema`, `review` (`name`, `view`), `commit` (`id`) and `query` (`text`). `open` and
`open-cluster` are removed. A link carries only what has a name on the server: a saved query
or view that lives on this computer is not linked; a query link carries its text, as today.
Copy Link in Studio writes this form for every tab.

**Resolving a link:**

1. The address is in the list: open it in the window that has it, else the active window,
   else a new one, then open the page.
2. A cluster address that is not: if Studio does not hold its control plane (`api`), the link is
   refused: "This link names the control plane `<route>`, which Studio doesn't know. Add it with
   Add by address if you trust it." Otherwise read the cluster from its control plane (`GET
   /v1/clusters/{id}`, which also checks the person may see it), then ask: "Add knowledge from
   Acme / prod-eu to your graphs?" · Add and open · Cancel. A control plane Studio is not
   signed in to asks for the sign-in first. A refusal says: "You don't have access to this
   cluster in Acme. Ask someone in the organization to add you."
3. A server address that is not: added only when a source on this computer offers that address,
   with the same question. Otherwise it is refused: "This link names `<url>`, which Studio
   doesn't know. Add it with Add by address if you trust it." A clicked link cannot point
   Studio at a server that then asks for a token.
4. A branch, commit, node or view the graph no longer has: the graph opens, and the tab says
   what is missing ("No node Person `p-17` on main"). Studio never opens something else in its
   place.

A link never runs a query, writes or carries a token, as today.

**Shared from a control plane's web console.** A link someone sends is the same address and
page as an `https` URL on the control plane's web console, where it has one; a control plane
without a console shares the `omnigraph-studio://` form. Opening it there hands the `omnigraph-studio://` form to Studio,
and offers the download when Studio is not installed. Access is the reader's own: the link
grants nothing. That page belongs to the control plane (Deferred).

### Changes in Omnigraph

1. A library crate `omnigraph-config` (MIT, no engine dependency) that reads the operator file's
   profiles and targets. The CLI and Studio both use it, so there is one reader by
   construction.
2. The file's `version` becomes its compatibility contract. Reading ignores fields it does not
   know; a change an older reader must understand bumps `version`; a reader refuses a version
   it does not know and names the one it reads. Refusing unknown fields stays as the CLI's own
   check of a file it is asked to validate, not part of reading.
3. `omnigraph studio --target NAME` sends the link above for the target's address, and
   `STUDIO_PROTOCOL` becomes 2. Studio no longer reads `TARGET_PROTOCOL`, `CREDENTIAL_PROTOCOL`
   or `ACCESS_PROTOCOL`.

### What goes away in Studio

`cli_tokens.rs` (finding, checking and running the CLI), `CLI_PROTOCOLS`, the `omnigraph_cli`
setting, the `omnigraph_cloud` setting's name (now `default_control_plane`, with no alias), `ConnectionRegistry::add_target`, the `open` link and its digest check, the
`open-cluster` link, `SavedGraph.target`, `url` and `plane_owned`, and the Windows rule that
disables the token field.

### Order

1. This spec, accepted.
2. Omnigraph: `omnigraph-config`, the `version` rule, and `omnigraph studio`'s new link.
3. Studio, in one change: the list, the sources, the credential order and the links, with the
   removals above and the constitution I amendment.
4. The control plane: the `https` share page.

## Decisions

| Decision | Rejected alternatives | Why |
|---|---|---|
| Studio keeps its own list of graphs | The operator file as Studio's list (RFC 1017, today); no list, sources read at each start | The operator file cannot hold managed graphs Studio found itself, ties Studio to the CLI, and a rename there leaves Studio's saved state behind. Reading sources at each start makes opening a graph depend on a source being readable |
| An entry is one graph | An entry is a server or cluster | Links, saved state and windows all name a graph. A cluster groups graphs in the picker only |
| An entry is a copy that records its origin | An entry that refers to its source | A reference cannot open while its source is unreadable. A copy can drift, and the drift is shown (V) |
| One kind of address for every managed cluster, keyed by its control plane's route | A `cloud` kind for Omnigraph Cloud, with self-hosted control planes and BYOC as other kinds | They differ only in the route and the data endpoint. A kind per hosting model would add a branch for each without a difference in behavior |
| A managed graph's address includes the incarnation | The cluster id alone | A re-created cluster is another cluster with other data (the 021 amendment) |
| Read the operator file with a shared crate | Studio's own reader checked against the JSON Schema; running the CLI (today) | One reader by construction. The schema says it does not establish a usable file. Running the CLI is the dependency this removes |
| `version` is the file's contract, read leniently | Keep refusing unknown fields everywhere | A strict reader breaks every older Studio on any added field |
| Ask for a token Studio cannot get by sign-in | Resolve the CLI's sources (store, variable, file, helper, M2M) | One rule, the same one that starts a sign-in. The CLI's stored token is keyed by a hash of its own serialization and owned by the CLI's binary in the keychain; an app opened from the Dock gets no shell variables; the other sources serve unattended setups. The cost: a token is kept twice, and a stale copy costs one prompt |
| A link adds a managed graph after asking, only under a control plane Studio holds; a server only when a local source offers it | Add any address a link names; refuse every unknown address (today) | A control plane Studio already holds vouches for its graph and checks access. An arbitrary server or control plane from a clicked link could ask for a token or a sign-in |
| Move what was saved under the old keys once (owner, 2026-12-03) | Start fresh | Saved queries kept on this computer would otherwise disappear from Studio. The move is one pass at one start and is deleted a release later (not yet: Correction 38) |
| A view left behind is repaired at every start, by what is on disk (2026-12-19) | A mark that the repair ran; rebuilding each folder's old name from its graph's address | A mark is state to keep and later delete, and a start that stopped part way through a move would still need the repair. An old name cannot be rebuilt: it held a CLI target's name and the URL as it was spelled, which the address does not keep. The three conditions make a second run change nothing |
| One identity per server | An identity per entry | Studio is one person. The operator file's separate targets for separate identities at one endpoint are offered as one server |

## Deferred

- The `https` share page on the web console, and its path (og-control-plane).
- "Request access" from a refused link.
- More than one identity for a server.
- Tokens from a file, a helper or a machine-to-machine login, if someone uses Studio with them.
- Other sources, such as servers found on the local network.
- Deleting the one-time move, and the repair of views with it (Correction 37). Not in 0.5, the
  release after the one that shipped it (Correction 38): it goes when no release before 0.4.17
  is updated from any more, which is the owner's to say.
- The Omnigraph changes go in `docs/deferred-engine-changes.md` when this is accepted.

## Open questions

1. Should the control plane list a cluster's graphs, so the control-plane source can offer graphs
   without a data token? Today the cluster's server lists them.

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-12-03 | Studio keeps no list, adds servers through the CLI | Read `registry.rs:1`, `open_graph.rs:852`, `:1156` at `f65198f` | Holds |
| 2026-12-03 | Saved state is keyed by target and address | Read `overrides_key`, `studio_settings.rs:447` | Holds |
| 2026-12-03 | Today's link grammar and "a link never adds a server" | Read `deep_link.rs:1`, `lib.rs:832` | Holds |
| 2026-12-03 | The operator file accepts only `version: 1` and refuses unknown fields | Read `operator_schema/validation.rs:40` and the structs' `deny_unknown_fields` at omnigraph `95c83e81` | Holds |
| 2026-12-03 | Parsing is private to the CLI | `git grep OperatorConfig` at `95c83e81`: only `omnigraph-cli` (and a bench test) | Holds |
| 2026-12-03 | Five auth providers | Read `StrictAuthProfile`, `operator_schema.rs:106` | Holds |
| 2026-12-03 | A stored token's keychain account is a hash of the owner binding | Read `credential_sources/store.rs:36` | Holds |
| 2026-12-03 | Export needs a pipe and fails off Unix | Read `stdout_is_pipe`, `commands/targets/mod.rs:454` | Holds |
| 2026-12-03 | Another app reading the CLI's keychain item is prompted | Apple's default access list for `SecKeychainItem`; the CLI sets none | Not yet run |
| 2026-12-03 | An app opened from the Dock gets no shell variables | macOS launch behavior | Not yet run |
| 2026-12-04 | GPUI keeps an item per service and account | Read `App::write_credentials(url, username, password)` at Zed `v1.27.0` | One item per key string, its user the account (Corrections 1) |
| 2026-12-04 | Saved state is filed under one key | `git grep overrides_key` at `f65198f` | Holds: settings, tabs and drafts, and the saved queries' folder |
| 2026-12-04 | The CLI of #1664 writes a version-1 file `omnigraph-config` reads; an unknown field reads; `version: 2` is said and the CLI refuses it | Joint check 1, `script/joint-test` with the CLI at `814534e1` | Holds |
| 2026-12-04 | `omnigraph studio --json` prints the new link for a server and a managed target; Studio resolves it by rules 1 to 3 | Joint check 2 | Holds; on a box with no handler the CLI exits 2 (`studio_unavailable`) and still prints `link` |
| 2026-12-04 | A local server that needs a token gets one asked for, kept, and asked for again when wrong | Joint check 3, `omnigraph-server` at `814534e1` behind `script/dev-server` | Holds: its 401 offers no sign-in, a wrong token is refused, the kept one connects the next start |
| 2026-12-04 | The one-time move with an operator file the CLI wrote | Joint check 4 | Holds, the key that resolves to nothing left in place |
| 2026-12-04 | Live Omnigraph Cloud sign-in, cluster graphs, a colleague's link, no access, a cluster made again | Manual, on a Mac | Not yet run: needs a browser and a keychain |
| 2026-12-14 | A reopened window shows its graphs from the turn it exists (Correction 35) | `studio` `a_reopened_window_is_never_without_its_graph`: two saved windows reopened, every window checked after each turn of the executor | Pass. Before, a window had no graph after the third turn |
| 2026-12-15 | Remove and Update wait for a window opening with the graph; one endpoint, one window (Correction 36) | `studio` `remove_waits_for_a_window_opening_with_the_graph`, `update_waits_for_a_window_opening_with_the_graph` (an operator-file target moved from port 8787 to 9797), `one_endpoint_gets_one_window_whichever_address_asks` | Pass; each failed with its fix taken out (spec 002, validation log, 2026-12-15) |
| 2026-12-19 | Release 0.4.16 names a view's file by the absolute path its tab had, in the graph's saved queries' folder; the same path is in the query tab and in the palette's recent key, and in nothing else Studio writes under its data directory (Correction 37) | Read at tag `v0.4.16`: `QueryEditor::file_query` and `serialize` (`crates/query_editor/src/view.rs:2335`, `:900`), `queries_dir` (`crates/studio_settings/src/studio_settings.rs:846`), the palette's `query-file:` key (`crates/command_palette/src/command_palette.rs:674`), and every use of `data_dir()` | Holds. `session.json`, `known_graphs.json`, `window.json`, `models.json`, `cli_probes.json` and the agent's files hold no path into the folder |
| 2026-12-19 | 0.4.17's move leaves such a view naming a path that is gone | The tests of the two rows below, run with `graph_move.rs` as 0.4.17 had it (unchanged from `v0.4.17` to `e2b9c041`), on a profile written by 0.4.16's formats, not by a 0.4.16 build; offscreen (`examples/snapshot`), main's build on such a profile, `studio_graph::OpenSavedView` against Omnigraph 0.18.1 | Six of the eight tests fail. The view names `queries/local_http_~~127.0.0.1_8787~knowledge/people.gq` and the file is in `queries/server_http_~~127.0.0.1_8787~knowledge/`; the window shows "… people.gq could not be read." and opens no tab, and a restored tab of the file counts as changed. What that build made of the profile is, file for file, the profile the repair's test starts from |
| 2026-12-19 | What names a file in a folder that moved follows it, and nothing else is renamed (Correction 37) | `studio` `graph_move::tests`: `a_view_of_a_saved_query_names_its_file_where_the_move_put_it`, `a_view_of_a_file_elsewhere_is_left_as_it_is`, `two_keys_at_one_address_leave_no_view_naming_a_file_that_moved_away`, `a_folder_that_stayed_keeps_its_views`, and `a_moved_view_opens_its_file_in_a_window` (the profile moved, its query tab restored and closed, the view opened as the sidebar opens it: the tab reads the moved file and runs the view's query) | Pass. Each fails with its rule taken out: views renamed though the folder stayed, only the moved entry's views renamed, a path compared by its letters, recent keys not renamed or renamed though the folder stayed, tabs renamed though the folder stayed |
| 2026-12-19 | A view 0.4.17 left behind is repaired once, by the three conditions, and a profile with nothing left behind is not written | `views_release_0_4_17_left_behind_are_repaired_once`, `the_repair_leaves_what_it_cannot_be_sure_of` (a view that fails each condition), `settings_with_nothing_left_behind_are_not_written` (the settings keep their bytes and their time of change) | Pass. Each fails with its condition taken out, and the last with a write of the same bytes put in |
| 2026-12-19 | The same in the app | Offscreen (`examples/snapshot`), this build, on a profile in 0.4.16's formats and on one as 0.4.17 left it, each with a view of each query of `people.gq` and one of a file outside Studio's data, against `omnigraph-server` 0.18.1 serving `dev/` at port 8855 | The view opens the file from the folder's new place and shows 200 rows; the view with a value runs with it, 31 rows; the view of the outside file is as it was; a second start leaves `settings.json` with the same bytes, file and time of change |
| 2026-12-19 | Nothing else changed | `cargo test --workspace --no-fail-fast`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`, `cargo deny check`, the wasm check and the `script/` checks, on macOS | 1828 tests pass, none fail, 4 ignored (`studio`: 107); every check passes. Not run on Windows or Linux, where CI runs the same tests on that system's paths |
| 2026-12-19 | After a refused token the keys still move, filter and close, and a field keeps neither the keyboard nor a token for another row (Correction 39) | `command_palette` `after_a_refused_token_the_keys_still_move_filter_and_close` (the next row has no token field), `a_token_field_keeps_no_keys_and_no_text_for_the_next_row` (it has one): the token typed, ↵, ↓, ↓, text, Esc, through the menu's key bindings. Offscreen pictures of both lists on Omnigraph 0.18.1, before and after | Pass. With the fix taken out both fail at the first ↓: the field still has the keyboard |
| 2026-12-19 | While Remove asks, ↵ removes, Esc ends the question, ⌘↵ opens nothing, and what Studio saved goes only on ↵ or the button (Correction 39) | `command_palette` `enter_answers_the_remove_question_and_escape_ends_it`; `studio` `the_remove_question_deletes_what_was_saved_only_when_answered`, the palette in a workspace with the list's real actions and a saved query on disk. Pictures: the saved queries' folder is there after Esc and gone after ↵ | Pass. With the fix taken out ↵ says Open |
| 2026-12-19 | A row that leaves the list leaves the highlight in place (Correction 39) | `command_palette` `the_highlight_stays_in_place_when_its_row_is_removed` | Pass. Before, the highlight went to the first row |
| 2026-12-19 | Every listed graph offers Rename… and Remove…; Remove is off, and says why on itself, while a window has the graph open or is opening with it (Correction 39) | `command_palette` `a_graph_that_cannot_connect_can_be_renamed_and_removed` (Needs a token, Token refused, Not answering), `remove_is_off_and_says_why_while_a_window_has_the_graph` (a workspace window with the graph open, and one reserved as opening) | Pass. Without the fixes a failing row offers neither, and the off button reads "Remove…" |
| 2026-12-19 | The sign-in row says how its sign-in goes, in the page's words (Correction 39) | `command_palette` `the_sign_in_row_says_how_the_sign_in_goes`: the registry's own sign-in against a fake control plane and sign-in service, through details that cannot be read, Try again, the browser wait (the page handed to GPUI's test platform, which opens none), Cancel, and five minutes with no answer; `studio_workspace` `a_sign_in_that_failed_is_said_with_its_reason` for the page. Pictures against a stand-in control plane on this machine, its sign-in service reachable and not | Pass. A sign-in finished in a browser, and Omnigraph Cloud's own, were not run |

## Corrections

Made while building it (2026-12-04), where the code showed the plan wrong or silent.

1. **The token's keychain item.** GPUI keys an item by one string, with its user as the account,
   so the item is `dev.omnigraph.studio.server-token:<origin>`, its account the origin. A server's
   sign-in (spec 016) is kept by the origin too, where it was kept by the CLI target's name: one
   identity per server. A sign-in kept under a target's name is not read again.
2. **A server's transport is Studio's own setting.** The operator file is a source to discover
   graphs from, not an authority over how Studio reaches them, so a target's `transport` is not
   read. A server's certificate authority is `servers."<address>".certificate_authority` in
   Studio's settings, a PEM file trusted for that origin alone beside the system's roots. Every
   request Studio makes goes through one client that routes by origin
   (`graph_store::transport::Transport`), so none can leave its origin's rules out:
   - an authority that cannot be read fails every request to its origin and says why, and its
     file is read again when it changes, so a repaired or rotated file takes effect on the
     next request;
   - an authority belongs to the origin: settings that name two for one origin are refused,
     and so is an `https://` proxy, whose TLS would trust the authority too;
   - this machine is reached directly, never through a proxy, which would carry a request and
     its token off it;
   - no request follows a redirect: it is answered to its caller, and a next request is routed
     again by its own origin.

   A server on another computer is reached only over `https://` (`address::is_sendable`, which
   `graph_client` checks when it makes a client), so neither a token nor what a server serves
   crosses a network in the clear.
3. **The move's rule 2 for a managed target** also needs the target's `endpoint` to be the old
   key's URL, as a server target's must be: the old key was the endpoint, and a name given to
   another target must not take a graph's state. A managed target without one resolves nothing.
4. **Saved queries' folder names lose characters** (`/` becomes `~`, others `_`), so the move
   finds a folder's key from the keys it knows, else from a known `<target>@<url>/` and the rest
   of the name as the graph id; with none, or more than one, the folder stays. Tabs and drafts
   are files named by a hash of the key, found only by hashing the keys Studio can name.
5. **Saved windows are rewritten** in the new shape `{address, branch}`; a graph whose key
   resolves to nothing leaves its window, its saved state staying where it is.
6. **The development server stays.** `OMNIGRAPH_STUDIO_SERVER` and `OMNIGRAPH_STUDIO_TOKEN`,
   which Studio's scripts and snapshots use, open a server that is in no list and adds nothing to
   it. "Never reads a token from a variable" is about the operator file's token sources.
7. **Add by address without a graph id** tells a server from a control plane by what each says
   of itself: one whose `/healthz` answers with the contract header is a server, whose graphs are
   listed; one whose protected-resource metadata (`/.well-known/oauth-protected-resource`) names
   that address as its resource is a control plane, held for the run and offering its sign-in.
   Any other address is neither, whatever its scheme: a server that is down, or a site that is
   not Omnigraph's, is said to be so.
8. **A graph a window has open** is neither removed nor updated until it is closed: its tabs
   would be written again under the old key.
9. **Rule 2 waits for the sign-in.** A link to a cluster of a control plane Studio holds and is
   not signed in to shows "Open a graph" at that control plane, and goes on once the sign-in is
   held, for up to ten minutes.
10. **A cluster made again** is found from the control plane's list of the organization, read
    while the Open dialog shows it; its graph offers Remove, not Keep.
11. **The pin.** `script/check-pins.py` now checks that every Omnigraph crate Studio links is at
    the pinned release; `omnigraph-config` at #1664's commit fails it until a release carries it.
12. **A graph says what credential it lacks, on its own page, whatever opened it.** The plan
    put the control plane's sign-in in the link's path alone (rule 2), so a cluster's graph
    restored from the list or opened from the Open dialog, its control plane signed out, got no
    data token, sent its reads without one, and its page took the 401 for a missing server token.
    The decision is now one value made from the graph's address and its connection's and control
    plane's state (`studio_workspace::open_failure`), and one function from it to the page's
    title, line and actions, which are on the page: Sign in to the control plane, Sign in with
    another account when it holds a sign-in the cluster refuses, the server's own sign-in, or the
    token field and Connect, which keep the token in the one keychain item. The Open dialog's pane
    for a cluster asks the same. The page names the graph (its label, else its id) and where it
    lives (the control plane's name, or the server's host and port).
13. **A refused identity is spoken to, once, with what helps.** A signed-in person refused a
    graph by its policy (a 403) saw "This token may not read" it, the Data panel repeated the
    failure with the server's cut text and a Try again that would be refused again, the top bar
    kept the branch, "read only" and "Environment not set" of a graph that never opened, and the
    switcher said the server was "Connected" as the graph's state. Every refusal of a credential
    the server knows is now one case of the value (`OpenFailure::NoAccess`): a 403, a server
    that admits no one for it, and a control plane signed in that gives the account nothing for
    the cluster (once "Your Omnigraph Cloud account can't open"). Its page speaks of whose
    credential it is:

    | Credential | Title | Line | Actions |
    |---|---|---|---|
    | A person's sign-in, cluster | "You don't have access to GRAPH" | "You're signed in to ORG on PLANE as NAME. Ask an admin of ORG to grant you access." | the cluster's graphs it may read, **Copy access request**, **Sign in with another account**, **Open a graph…** |
    | A person's sign-in, server | "You don't have access to GRAPH" | "You're signed in to HOST as NAME. Ask an admin of HOST to grant you access." | the server's graphs it may read, **Copy access request**, **Sign in with another account**, **Open a graph…** |
    | A token | "This token doesn't have access to GRAPH" | "HOST accepts the token and does not let it read GRAPH. Ask an admin of HOST to grant it access." | the server's graphs it may read, **Copy access request**, **Open a graph…** |

    NAME is what the sign-in's token calls the person (its `email`, else its `name`); without
    either the line leaves it out, and never shows an id (E66). The graphs it may read are those
    the server named that the access route says the credential may read on `main` (E15), at most
    16 asked and 5 shown, never the refused one; a refusal of the whole cluster or server offers
    none. **Copy access request** copies plain text with the graph id, the cluster id, the
    organization's name and id and the control plane's address (or the server's), the account
    and the principal the server resolved, and no credential. The page shows in place of every
    tab that reads the graph. The Data panel says only "Types show once the graph opens."
    while any page says why; the top bar shows no branch, read-only or environment mark for a
    graph whose schema was never read; the switcher says "The server answered in N ms" and the
    page's title, with a warning dot. Try again is offered only where the failure can pass by
    itself (the server did not answer, its answer could not be read), never for a refusal, and
    no longer for a token the server did not receive.
14. **A link that starts Studio was lost.** `open_windows` opened the saved windows as empty
    shells, waited for the control planes of the clusters they named (up to five seconds), then
    filled them. A link that came meanwhile, by argument or by the platform's open-URL event,
    opened in the active shell, and the fill replaced its graph or, for a shell with nothing
    left to reopen, closed the window: the link did nothing visible. The empty shells were the
    blank "No graph open" window seen before the restored ones. Now no window opens until it can
    show its graphs, and links that come while the windows reopen wait for them and open after.
15. **A link never takes a window with another graph.** A link opens its graph in the window
    that has it open, else in a window with no graph, else in a new window. Before, it opened in
    the active window and replaced that window's graph and tabs.
16. **One rule for a graph open in a window** (Correction 8). The check read each window, and
    a window cannot be read while it handles an event, so the dialog's own window seemed to hold
    nothing and Remove went through. Which window has a graph open is now read from the
    workspaces themselves (`studio_workspace::workspaces`). Remove and Update are disabled
    while it is open, saying "Close GRAPH in its window first", and refuse with it. The window's
    graph menu counts and lists only the graphs the list holds, named and ordered as the list
    names and orders them.
17. **A cluster has one name, its control plane's.** A cluster connection took the name of the
    first graph of the list on it (its label or id, "spike"), and a toast that read the control
    plane called the same cluster by its own name. Each entry now keeps its cluster's and its
    organization's names as the control plane last gave them (`cluster_name`,
    `organization_name`), taken from the control plane's lists when it has read them, else read
    once a sign-in is held; until then a cluster is named by its graph. The link question, the
    connection, the Open dialog and the hover card ("strategy · Until Labs") use them.
18. **Lists of graphs share one order:** by place, then by graph, ignoring case
    (`graph_list::order_key`), in the Open dialog's sidebar and rows and the window's graph menu.
19. **Smaller things the build showed.** The remove question leaves out what is zero; a drift
    row never cuts the graph's name, and offers Remove whatever the drift; after Update the
    dialog stays on the graph at its new address; Settings › Omnigraph Cloud names the account
    when the sign-in names it.
20. **Open a graph is the palette's Graphs scope** (2026-12-05). The dialog was a second picker
    beside ⌘K, with its own list, keys and panes; its rows and fixes are now the palette's
    (Design, Open a graph), on the palette's design and keys, and the dialog, its control-plane
    panes and the helpers only it used are gone. The first run's recipe is a row of the empty
    list whose Open it adds and opens the graph, which says Not answering, with Try again, until
    the server runs: the recipe no longer waits for the server itself. Settings' Clusters
    section goes with it: By cluster lists each organization's clusters, and a cluster's panel
    copies its MCP link, endpoint and id; an organization with no clusters, a
    sign-in in no organization, a failed read and purged clusters are a note row each (spec 021,
    Where clusters are shown). The wording both use (`organizations`, `waitlist`) is the
    palette's, which the app depends on. A row names the graph first and where it lives after it,
    muted.
21. **The panel has one layout, one height and one corner** (2026-12-06). It stacked whatever
    a row had: the page's title, which repeats the row, a token field 28 px tall beside a 22 px
    pill, a grey command bar with a third corner, and a refusal ("Close … first") above a graph
    that needs nothing, inside a panel whose padding was not the one its corner was made for.
    It now follows The selected row's panel. The token field and Connect are one offer
    (`Offer::Token`) and one row, on the graph's page too, where field rows stand on lines of
    their own above the buttons. Three keyboard faults the walkthrough found are fixed with it:
    the list's actions read every window while the dispatching one was being updated, and
    aborted; a page drawn in place of a tab left the keyboard in the hidden tab, so neither the
    Graphs keys nor the page's "Open a graph…" reached the window; and the palette gave the
    keyboard back to a view no longer drawn, so the graph chosen never opened.
22. **Adding a graph is a view of its own** (2026-12-07). Graphs listed "Available to add"
    under the person's graphs, and an address was added by typing it into the field that
    searched them, so opening and adding shared one list and one field and neither was clear.
    The scope now has three views (`View`: Graphs, Add, Clusters), and one row kind shows each
    (`GraphRow::Show`), replacing By cluster and All graphs. Graphs ends with Add a graph…; Add
    lists what each source offers under the source's name and takes an address typed, which
    Graphs carries to it.
23. **A cluster's panel only copies** (2026-12-07). Its Manage button opened a section with the
    cluster's state, latest delivery and the CLI command for each change, beside three Copy
    buttons: one panel crowded with five buttons and a fold. The section is gone; the panel
    copies the MCP link, endpoint and id. Changing a cluster is the CLI's (spec 021).
24. **An address is typed as people type it, and a lookup always answers** (2026-12-07). The
    palette offered "Look up 127.0.0.1:8787" and the lookup then said it was not an address:
    the palette and the registry each had a rule. One rule now decides
    (`graph_list::typed_address`): a URL, or a host with a dot or a port, over HTTP on this
    computer, then HTTPS there, as a local TLS front answers (issue #120), and HTTPS elsewhere;
    an address is a control plane only by its own metadata (rule 7). A server that answered but
    asks for a token or a sign-in
    before it lists its graphs showed nothing at all; it is now a row of Add under its source
    (`GraphRow::Server`), whose panel is a listed graph's failure panel (one `Failing` view
    serves both), and the lookup highlights what answered. What the last action said shows
    under any row. A count of matches counts graphs and clusters, not the ways on, and the
    keys to move and choose show only when there is a row.
25. **One panel for every scope, and the graph this window shows is marked** (2026-12-07). The
    Graphs scope explained its row in a panel under the list while every other scope wrote one
    line in the footer; every scope now uses the panel, and the footer holds only keys. The
    graph this window shows says "This window" on its row, and its panel "Open in this window"
    (another window's, "Open in another window"). With nothing typed, All lists the kinds in
    one order, the graphs and what is in the graph before the commands, and Types lists node
    types, then edge types, under their names, as the sidebar does.
26. **A token is typed, on every platform** (2026-12-08). `omnigraph-studio token set` took the
    CLI's `credentials export` on standard input, which the CLI writes only on Unix, and a
    release build on Windows, a window program, lost its output in a terminal. It is removed,
    with the command a token page offered to copy and the keychain read again when a window
    became active: the token field is the one way in, alike on every platform.
27. **A control plane says it is one** (2026-12-08). Any `https://` address that was not a
    server was held as a control plane, so a server that was down, or a site that is not
    Omnigraph's, offered a sign-in. Rule 7 now asks the address's protected-resource metadata,
    which a control plane serves naming itself (spec 021, CP1.1).
28. **A control plane's refusal is its own, not a guess** (2026-12-08). Every refused data token
    showed "You don't have access" and "Ask an admin", though the cause might be the operator's
    configuration, and a sign-in whose fresh token was refused said "Sign in needed", which
    signed in again to the same refusal. The control plane's answer now reaches the page as it
    came (`OpenFailure::PlaneRefused`), said and offered by its row of spec 021's Errors.
29. **A server that says to try again is not unreadable** (2026-12-08). A 503 (its admission
    snapshot expired, the graph not served yet, the server busy) showed "Can't be read". The
    server's error codes now decide a failure through one table (`session::FAILURE_OF_CODE`),
    its status only when the code is not there; one that says to try again shows "Unavailable"
    and offers Try again.
30. **One transport, by origin** (2026-12-08). Requests were sent through one shared client in
    each place that reached a server, so a server behind a private authority (issue #120) could
    be reached by none of them. Every request now goes through `Transport`, which takes each
    origin's authority from Studio's settings (Correction 2).
31. **What a request may cross** (2026-12-09, from review). Three ways a request left its
    origin's rules: `graph_client` checked a root only for its scheme, so a server on another
    computer added as `http://` got its token in the clear; requests to this machine went
    through the system's proxy, which then carried them and their tokens off it; and an
    authority was read once, on the main thread, keyed by its path, so a repaired file stayed
    refused and two settings for one origin silently shared one. A root is now one Studio sends
    to (`address::is_sendable`), and the transport reaches this machine directly, reads an
    authority again when its file changes, off the main thread, refuses two for one origin or
    one under an `https://` proxy, and follows no redirect (Correction 2).
32. **Every reason a control plane gives no token is typed** (2026-12-09, from review).
    Correction 28 kept the control plane's refusal of a data token, but a sign-in that could not
    be refreshed (its service did not answer, or the sign-in ended), the minute's pause after a
    refusal, and a malformed answer still reached the page with no cause, which then said "ask
    an admin". Each now carries one as a `ControlError`: the page says it and offers what ends
    it, and a passing one is titled as passing ("can't give Studio access … right now").
33. **What answers, and what ends a failure** (2026-12-09, from review).
    - A failed read in By cluster was a note with nothing to run: a refused sign-in offered no
      "Sign in with another account" there. A note now carries what ends its failure, by
      `ControlError::remedy` (sign in, sign in as another account, try again), as a row and a
      button; one an admin or the operator ends is said with nothing to run.
    - A graph the server says must be recovered (`recovery_required`, disposition `recover`)
      showed "try again shortly". A failure is now read by its code, then by the disposition the
      server states (`session::FAILURE_OF_ACTION`), then its status; it shows "needs recovery",
      with no Try again.
    - Add by address took any JSON health answer for an Omnigraph server. Only the contract
      header says an answer is one; anything else goes on to the control-plane check.
    - A control plane's metadata was looked for under its path. It is now at RFC 9728's place,
      the well-known path between the host and the path (`oauth_client::well_known`, which
      RFC 8414's discovery uses too), so a control plane under a path is found.
34. **A link to a server the operator file has just gained** (2026-12-09). The onboarding guide,
    which the first run now hands to the person's coding agent (spec 029, Corrections), ends with
    `omnigraph target add` and then `omnigraph studio`. Its link could arrive before Studio's
    two-second poll of the operator file and be refused as an unknown server. Before refusing a
    server no source offers, Studio reads the file again (`ConnectionRegistry::read_sources_again`)
    and resolves the link against it as it is now (Resolving a link, rule 3).
35. **A reopened window was empty for a turn again** (2026-12-14, from review of #221). Zed v1.33's
    GPUI opens a window on a later turn, so the start opened each saved window as an empty shell
    and gave it its graphs only once every window had opened: the blank "No graph open" window
    of Correction 14 came back for a turn. The start now resolves each saved window's graphs
    first (in the list, a connection for each, a graph listed by two windows in the first) and
    opens only the windows left with one, each given its graphs as GPUI builds it
    (`studio::graph_windows::open_window_with`), so no window exists without its graphs; with
    none left, it opens one window asking for a graph. Links that come meanwhile still wait for
    the start.
36. **A window being opened has its graph** (2026-12-15, from a second review of #221; Correction
    16). Remove and Update asked only whether a built window had the graph open, so either could
    delete or move what Studio keeps of a graph while GPUI was building a window with it, and the
    window then saved its tabs under the old address. Whether a graph is in a window, open or
    opening, is now one registry's (`studio_workspace::graph_windows`, spec 002, Links), which
    Remove, Update and the palette's row ask by the address the window's session saves under:
    Remove and Update are refused with "Close GRAPH in its window first", and the row says
    "Opening in a new window". The registry keys a graph by the endpoint its session connects to,
    so a managed cluster's graph and the same graph listed by hand at the cluster's data endpoint
    are one graph there: asked for together, the second waits for the first's window and is
    refused as open on another connection.
37. **A saved view of a query file named a path the move had emptied** (2026-12-19). The move
    filed a graph's `graphs` entry under its address as it was and renamed the graph's saved
    queries' folder; only the tabs' paths into the folder were rewritten. A saved view of a
    query in a `.gq` file names the file by its path (spec 024), which release 0.4.16 wrote as
    the absolute path of the tab the view was saved from, in the folder that then moved. So in
    0.4.17 a restored query tab read its file, and the saved view of the same file, opened from
    the sidebar, said "… people.gq could not be read." and opened nothing; the restored tab
    that showed the view counted as changed, its file not being the view's. The palette's
    recent key of the file was left too. The same happened whenever Update gave a graph another
    address. Now what names a file in a folder that moved follows the folder, and a view that
    0.4.17 left behind is repaired at the next start (Moving what Studio saved before). Nothing
    else Studio writes under its data directory holds a path into the folder. A key binding in
    `keymap.json` that opens one saved query by its path, if a person wrote one, is theirs and
    is not rewritten.
38. **The move is not deleted in 0.5** (2026-12-19). The plan deleted it one release after it
    shipped, which is 0.5. An update installs the newest release in one step (spec 017), so a
    Studio of 0.4.16 or earlier goes straight to 0.5 and still needs the move there: without
    it, what that release saved of each graph would stay under a key no graph has. 0.5 keeps
    the move, and the repair of Correction 37 with it (Deferred).
39. **Four dead ends in Open a graph** (2026-12-19, from the inventory of 0.4.17).
    - *A panel field stranded the keyboard.* A row whose token was refused put the keyboard in
      its token field at every draw, and the field kept it when the highlight left: on a row
      with no field the keys reached nothing, ↵'s hint still said Connect and Esc did not close;
      on a row that asks for a token too, text typed for the search went into that row's field,
      with any token typed for the row before. The name field after Rename… did the same. A
      field now takes the keyboard only by the person's own act and gives it back when the
      highlight moves, and what the panel holds stays with its row (The selected row's panel,
      The keyboard).
    - *The Remove question took neither key.* ↵ opened the graph and Esc closed the palette
      while the question showed. ↵ now removes and Esc ends the question; the hint says Remove
      and Cancel. Constitution IV has a destructive action confirmed with ↵ or its button and
      saying plainly when it cannot be undone, as the delete dialogs do, so the question gained
      "This cannot be undone." After a removal the highlight stays on the row that took the
      graph's place, where it used to jump to the first row, under a second ↵.
    - *A graph that could not connect could not leave.* Needs a token, Token refused, Not
      answering and the other failures offered only their fix. Every listed graph now offers
      Rename… and Remove… beside it. The off Remove and Use the new address said why only in a
      tooltip; they say it in their label, and buttons that do go under the words.
    - *The sign-in row said nothing.* It read "Sign in" while the browser was open, and when the
      sign-in service could not be reached. A control plane's sign-in is now one decision
      (`open_failure::plane_sign_in`) with one wording (`sign_in_page`) for its own row and for
      the page of a graph in one of its clusters, and it has a third state beside signed out and
      under way: a sign-in that could not start or did not go through
      (`OpenFailure::PlaneSignInFailed`), said with its reason, the control plane called by its
      name, and offered again as Try again. The page of such a graph used to ask for the sign-in
      as if none had been tried.
