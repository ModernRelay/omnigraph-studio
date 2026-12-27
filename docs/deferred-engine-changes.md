# Deferred Omnigraph engine changes

Studio's oldest supported server is Omnigraph `v0.14.0` (`graph_store::compat::FLOOR`), the release that fixed HTTP contract
0.14, and Studio changes nothing in the Omnigraph repository
(constitution X). This is the index; the design of each change, its engine rules and its
evidence are in [spec 012](../specs/012-omnigraph-engine-changes/plan.md). When one is picked up
it goes through Omnigraph's own RFC process.

| ID | Change | Waiting spec | Studio does today |
|---|---|---|---|
| E1 | `omnigraph studio` CLI command: resolve the target, serve locally on loopback, single-use code handoff ([#980](https://github.com/ModernRelay/omnigraph/issues/980)) | 003, 013 | Opens running servers' graphs from its own list, offered by the operator file, the control planes and links (spec 053); local graphs served with `omnigraph-server --cluster <dir>` first |
| E2 | Supported local embedding API in `omnigraph-server`, with a read-only mode | E1 | — |
| E3 | Loopback guard (Host allowlist, Origin check, no CORS) in the launcher | E1 | — |
| E4 | Owner discovery for a graph root (discovery, not fencing) | E1 | — |
| E5 | Writer-safety rules for local sessions | E1 | Enforced by the server Studio talks to |
| E9 | Branch details (head, fork, creator, times). *Landed in `v0.15.0`* (#1012): `DetailedBranchList` below | 002, 008 | From a 0.15 server one `GET /branches?detailed=true` answers a list's heads; from a 0.14 server each is read alone (`GET /commits?branch=`) |
| E11 | Typed result columns or Arrow IPC | 004, 007 | Column types from `omnigraph-compiler`'s `describe_query_operation` |
| E12 | Query profile over HTTP | 007 | Plans only, through `explain query …` |
| E13 | Index status | 010 | Index facts from `explain` statistics |
| E14 | Read-only schema plan | later | Schema changes stay with `omnigraph cluster apply` |
| E16 | Neighbourhood counts per node | 005, 006 | One count query per edge type, concurrent, cached per pinned commit |
| E17 | `omnigraph lsp` language server | 007 | `gq_language` calls `omnigraph-compiler` in-process |
| E18 | Tree-sitter grammars and a Zed extension in the Omnigraph repository | E17 | Grammars in this repository under `grammars/` |
| E19 | Publish `omnigraph-compiler` to crates.io again (stops at 0.8.0) | 001 | Git dependency on tag `v0.18.1` |
| E20 | Delegated, branch-scoped credentials for agents, recorded in history beside the actor ([#978](https://github.com/ModernRelay/omnigraph/issues/978)) |  | Nothing in Studio waits on it |
| E25 | One mutation that both adds and removes (lift rule D2 for one write) | 014, 054 | A relationship replacement saves as two ordered commits, or through a branch and a merge; a review's undo of what was rejected is its deletes, then its restores |
| E26 | Edge update (T16) | 014 | An unkeyed edge's properties save as delete and insert, with a new id |
| E27 | Annotation-only schema changes (a display hint on an existing property) | 014 | Every String reads as markdown; a hint can go only on a new property or type |
| E28 | Merge bound to the reviewed source head (a precondition on the source, as `If-Graph-Commit` binds a write to its target) | 008 | Checks the source head just before merging; a commit landing in between is merged too, and the outcome says the merge took a commit made after the review was read |
| — | `omnigraph-config`, the one reader of the operator file; its `version` as the file's contract, read leniently; `omnigraph studio` sending a graph's address (`protocols.studio` 2) ([#1664](https://github.com/ModernRelay/omnigraph/pull/1664)) | 053 | Merged as `140d90bd`; Studio links `omnigraph-config` at that commit of `main` until a release carries it (`script/check-pins.py` says so) |
| E29 | A Blob write bound to an empty cell (`If-None-Match: *` on `PUT /graphs/{id}/blob`; `If-Match` matches only a cell that holds a value; [#1110](https://github.com/ModernRelay/omnigraph/issues/1110)) | 004 | Reads the cell at the head just before sending, and sends only while it is still empty; a value set in between is overwritten |
| E30 | Lance versions declared as wide as the server sends them: `graph_manifest_version` (`CommitOutput`, `SnapshotOutput`, `SchemaApplyOutput`) and the `published_dataset_version` fields are `u64` in `omnigraph-api-types`, and the OpenAPI document says `int64` with `minimum: 0`. A commit held in a detached `__manifest` version (a write `as commit` or `as unattached branch`) carries a version with the high bit set, past `i64::MAX`, which a client generated from the document cannot decode (format `uint64`, or `int64` without the claim) | 004, 007 | Decodes every manifest and dataset version as `u64`; the contract tests compare field names, not widths |
| E35 | A diff whose cost follows what changed: `GET /diff` and `GET /branches/diff` read both full tables of each type the endpoints differ in unless they are one transaction apart, so a review on a large graph takes most of a minute ([#969](https://github.com/ModernRelay/omnigraph/issues/969); RFC [#1171](https://github.com/ModernRelay/omnigraph/pull/1171) proposes fragment identity) | 008 | Waits up to five minutes for a read of changes (`graph_client::CHANGE_READ_TIMEOUT`); a review says the server is still working after 10 s, and when it stopped waiting; *partly landed in `v0.15.0`* (#1201): across several commits of one history with no merge between them a diff reads only the changed rows, while across a merge, or between two branches that both moved, it still reads both tables, so the waits stay, as a 0.14 server needs them too |
| E36 | A change page that resumes its work: every page of the feed, a diff or a commit's changes plans, resolves and sorts again ([#970](https://github.com/ModernRelay/omnigraph/issues/970)) | 008, 009 | Asks for the largest page (8,192 changes), so most reviews are one page |
| E37 | A commit found by id without checking out every live branch's `__manifest`: a commit only a branch holds costs 6 to 9 s more to name than its branch ([#972](https://github.com/ModernRelay/omnigraph/issues/972)) | 008, 009 | Names commits by id, which pins the read; naming the branch would need a second read when it moves |
| E38 | A work bound on a change-feed page: a page works through up to 128 commits and the HTTP API has no parameter to lower it ([#1157](https://github.com/ModernRelay/omnigraph/issues/1157)) | 008 | Reads the feed in pages of up to 8,192 changes, each waited for up to five minutes |
| E39 | A page of a wide type that reads only what it returns: a sorted page sorts on its keys and then reads its rows, and a filter on `@id` or a key reads only the rows it keeps. On 100,000 rows of 95 columns a sorted first page takes 0.9 s and a point read 0.4 s | 004 | Reads a page in one query; a row a page read is answered from the session's memo |
| E40 | Arithmetic and string functions in GQ expressions (`return`, `order`, filters), so a computed column is the server's projection | 023 | No computed columns |
| E41 | An optional traversal in `match`, so a page sorted by a neighbour's value or an aggregate over a relationship is one keyset run that keeps the nodes with no neighbour | 023 | Sorting by a lookup or rollup is not offered |
| E42 | A per-graph view registry clients may write, so a view is shared with everyone who opens the graph; a view names a stored query or a type, never its own query text | 024 | Views are personal, in Studio's settings |
| E43 | A stored query's result columns with the variable, type and property each comes from, in its catalog entry | 024 | Stored-query views are read-only |
| E44 | A commit's added, changed and removed counts in `CommitOutput`, and by type | 009, 026, 033 | One changes page per drawn commit, partial past 100 |
| E45 | A direct `cluster apply` that releases its admission lock when it ends (or `--release-lock`; [#1359](https://github.com/ModernRelay/omnigraph/issues/1359)) | 029 | Nothing in Studio: the first run shows omnigraph.dev's onboarding prompt, and the guide releases the lock (spec 029, Corrections) |
| E46 | The CLI keeps a token for a loopback `http://` server | 029 | Adds the server as an anonymous target and keeps the token in memory until Studio quits |
| E47 | `GET /graphs` on an `--unauthenticated` server without a cluster policy | 029 | Add server takes an optional graph id; a 404 page says the server does not list its graphs |
| E48 | A mutation precondition scoped to what the write touches, not the graph head; a mutation dry run that returns its changes and `@card` violations ([#1397](https://github.com/ModernRelay/omnigraph/issues/1397)) | 004 | Plans a delete at the branch head it last saw and sends it unbound, relying on the write path's `@card` check |
| E49 | A substring test that ignores case and accents (`icontains`/`istarts_with`, or `lower()`/`fold()` in filters; see E40) | 031 | Types of at most 5,000 nodes are matched in Studio's memory from a name index read once per commit; larger types are searched on the server with each word in four spellings |
| E50 | One request that finds nodes across types, ranked, with a limit per type and the property each matched | 031 | One name-index read per type and commit, at most 8 at once; Studio ranks across types |
| E51 | Full-text search on label-like properties without a per-property `@index`, and a substring (n-gram) mode that finds a word's middle | 031 | Runs `search`/`bm25` only where an index is declared, merges its hits after its own matches, and leaves out a property whose search fails |
| E52 | The schema at a commit, or a commit's schema diff | 033 | A schema change's tab says "Schema change" and the type the refusal names, with no retry |
| E53 | A merge conflict's base, source and target images | 033, 054 | The conflict's kind in words and the server's message, on its record and in the conflicts list |
| E54 | A write refused in validation, before any effect (an `@card` bound, a missing endpoint), states `effects: none` and the violation as a typed detail; 0.14 and 0.15 answer 400 `bad_request` with `effects: unknown, action: reconcile` | 004, 034 | Judges it unknown, as the disposition says, and names the `@card` bound from the server's words; the new-node dialog sends a node with the edges its minimum needs so a 0.15 server does not refuse it |
| E55 | A preview of a Blob cell made by the server: a small image of a picture or of a PDF's first page, at a size asked for, cacheable by content (E57) ([#1465](https://github.com/ModernRelay/omnigraph/issues/1465)) | 048 | Reads each cover's file whole up to 8 MiB and decodes and scales it off the main thread; a PDF's page is drawn on macOS only |
| E56 | A Blob's metadata in GQ: whether a cell holds a value, its size, kind and digest, in a projection and a filter (`$n.file is not null` is `T7` today) ([#1466](https://github.com/ModernRelay/omnigraph/issues/1466)) | 048 | One `HEAD` per cover laid out; while the cards of rows without a file are hidden (W), each row's `HEAD` is read before its card is placed, a screen ahead, and a run of 200 rows without one stops with Read on, as no read can leave them out |
| E57 | A Blob validator that names its bytes, stable across commits that did not change them (today's `ETag` names the type's table version) ([#1467](https://github.com/ModernRelay/omnigraph/issues/1467)) | 048 | Keeps a cover's preview only at the commit it was read at, and reads it again after the Cards tab's pin moves |
| E58 | A media type and, for an image, its pixel size kept with a Blob and answered by its `HEAD` (`Content-Type` is always `application/octet-stream`) ([#1468](https://github.com/ModernRelay/omnigraph/issues/1468)) | 048 | Judges a file by its first 64 KiB and reads an image's size from its header there; a card whose cover takes its picture's shape is placed once that read is in, so covers are measured a screen ahead of the view, and a picture whose header is past it is placed as a square; covers of one shape are placed unread |
| E59 | Diff and change-feed images that describe a Blob by size and digest instead of carrying it whole as `base64:` text ([#1469](https://github.com/ModernRelay/omnigraph/issues/1469)) | 048, 008 | Reads a branch's diff as it comes, both sides of every changed Blob inline, and says in a card's tooltip that its cover changed |
| E60 | A commit's operation (the stored query's name, `mutate`, `load`, `merge`, `blob put`) and an optional message, in `CommitOutput` and the feed's cause; the actor who created a branch in E9's details ([#1470](https://github.com/ModernRelay/omnigraph/issues/1470)) | 046 | A node's History says Studio's own words for the writes it made this session, else nothing |
| E63 | A merge that takes a side for each conflict it names (source or target), in the same publication | 054 | A conflict is resolved by rejecting it: the branch's row goes back to the merge base, so the merge takes the target's; keeping the branch's is not offered |
| E64 | A merge that leaves named entities, or properties, at the target's version | 054 | What a reviewer rejects is undone on the branch, in at most two commits bound to the reviewed head, before the merge |
| E65 | A schema annotation for a property its writer sets with every edit (`updatedAt`) | 054 | A `DateTime` property named like `updatedAt` (`review::decisions::BOOKKEEPING`) follows the rest of its entity's changes and is not decided alone |
| E62 | The commits that changed one entity, paged, with merged-in commits under their own actors; extended (spec 046) with the properties each change set, a property filter and a blame answer ([#1472](https://github.com/ModernRelay/omnigraph/issues/1472)) | 046 | A node's History reads windows of 200 commits with a point read of the node, and of its edges through each relationship group, at each commit, about window × (1 + groups) requests; a merge is credited "via merge of" its branch; a binary search on demand finds its creation past the windows |
| E66 | The signed-in person's email and display name, from the control plane's `GET /v1/auth/session` or as `email`/`name` claims in its access token | 053 | A refused graph's page names the person when the token carries `email` or `name`, else says only where they are signed in; never an id |
| E68 | The node type whose key a stored query's parameter or result column holds, in its catalog entry (extends E43): `param_nodes` and `row_nodes`, maps from the exact parameter name or returned column (an alias included) to a node type, absent meaning empty. The engine change is Omnigraph#1813, on contract 1 (#1796); no release serves either yet (spec 065) | 060, 064 | Studio reads the maps when a catalog has them (064): a valid declaration wins per field, an invalid one links nothing, and a field it leaves out keeps the person's link in Studio's settings; nothing is guessed from a name |
| E67 | A create-only insert in GQ: a plain `insert` of a node or an edge whose `@key` an entity holds is an upsert that replaces it (it keeps its id and edges and loses every value the insert does not name), and only a load in `append` mode refuses one (`key_conflict`) | 004 | Before a dialog or the inspector inserts a node of a keyed type or a keyed edge, reads the key at the branch head, sends nothing when an entity holds it, and binds the insert to that read's commit, so any commit to the branch in between refuses it (a 412) and the person inserts again |

Every server Studio supports serves these (checked against `v0.14.0`'s OpenAPI document, 2026-10-24):

| ID | Feature | Operation | Spec | Studio |
|---|---|---|---|---|
| E6 | Paged graph diff between two branches or commits, and a branch's diff since its merge base, with `before`/`after` images and `kind`/`type`/`op` filters | `diff`, `branchDiff` | 008 | A branch its target was merged into is reviewed from `GET /diff` from that base |
| E7 | Merge base of two branches | `branchMergeBase` | 008 | A review reads its fork and head from it, and a merge is confirmed by the source head becoming the merge base |
| E8 | Merge preview: `dry_run` on `POST /branches/merge` | `branchMerge` with `dry_run` | 008 | A review asks it whether the branch merges cleanly |
| E10 | Paged commit list: `limit`, `page_token`; `head_commit_id`, `next_page_token` (#1013) | `GET /commits` | 009 | History reads a page at a time, the query editor's snapshot picker one page, and Review down to the fork |
| E15 | What the caller's credential may do on a graph and its branches (#1073) | `access` | 002 | Read for the window's branch when a graph opens or the branch changes and after a 403 or a new token, for a branch as its menu opens, and for a review's branch and target. An action it refuses (edits, inserts, deletes, Blob writes and saves on the branch; deleting and merging a branch) is disabled with what the credential lacks and not registered; the status bar's branch reads "read only", and the actor is in the connection chip's tooltip. Branch creation stays offered, judged only with the new name. A 403 is still a denial that keeps the draft |
| E21 | A branch from a commit: `from_commit`, `from_commit_id`, `branch_start_refusal` (#1016) | `POST /branches` | 008, 009 | History's "New branch here…" opens the new-branch dialog at a published commit; a refusal reads its reason in words |
| E22 | The CLI reports a write refused at authentication, policy or the contract as not started (#981) | CLI | 013 | `AGENTS.md` says a Studio refusal wrote nothing |
| E23 | `omnigraph version --json` with the HTTP contract (#987) | CLI | 013 | Studio's CLI is chosen by it |
| E24 | Unix-socket transport (#988) | CLI | 013 | Not used |
| R1 | Blob writes | `blobPut`, `blobClear` | 004 | Choose File, a file dropped from Finder, and Clear, each bound to the value read |
| R2 | Unpublished commits: `as_commit` on writes and merges, publish, drop, `GET /commits?listing=unpublished` | `commitPublish`, `commitDrop` | 004, 008 | A commit a write answers with is a branch's head only when its `kind` is `published`; Studio writes none itself |
| — | `Omnigraph-If-Actor`: the actor a request expects its credential to resolve to (#1074) | every graph route | 013 | Studio's own requests do not send it |
| — | A full-text call on an unindexed property is `T27`; a missing index part is a 409 `full_text_index_required` (#1066) | `POST /query` | 007, 031 | The query editor's check reports `T27`; the 409 is a generic failure. Node search (031) calls `search` only on properties that declare an index and leaves out one whose call fails |
| — | Execution reports and explain pipelines: `ChangeOutput.executed`, `explain_version` 7 (#1099) | `POST /mutate`, `explain` | 007 | Explain trees without pipelines |

Also served: unattached snapshots (`as unattached branch`; `CommitOutput.kind`,
`GET /commits?listing=unattached`) and `ReadOutput.page` for a paged `branch diff` read. The CLI
selects a backend with `--target` and reads an operator file of `targets` in its version-1 form
(#1090, #1115, #1126). Studio reads the operator file itself with `omnigraph-config`, the CLI's
own reader, and offers its server and managed targets; it reads no credential source of the file
and runs no `omnigraph` command (spec 053).

## Server features by release

A later release keeps contract 0.14 and adds to it: a field an answer may carry, a parameter a
route takes, a rule a write must meet. Studio decodes every later field as optional whatever the
server, and uses what a release adds only where the server serves it: `graph_store::ServerFeatures`
works that out from the release `/healthz` reports, at each health answer, from this table. A
version Studio cannot read is taken to be `v0.14.0`, and an edge build (`0.15.1-edge+…`) serves
what the release before it does. A feature goes in this table and in `graph_store::compat::FEATURES` together; a test
(`every_feature_is_named_in_the_docs_with_its_capability_and_releases`) fails when they drift. The
capability column is the name Omnigraph's declaration (omnigraph#1629) will give the rule, so
that table can become the frozen fallback once servers declare: Studio proposes the names until
the declaration lists them, and a rule a release took back is a row with an end (`until`).

| Feature | Capability | First release | What the server does | Studio with it | Studio without it (a 0.14 server) |
|---|---|---|---|---|---|
| `RankedReadOutput` | `reads.ranking` | `0.15.0` | A read ordered by `nearest`, `bm25` or `rrf()` answers `ReadOutput.ranking` (#1130) | The query editor names the search, which way it ranks and its score columns, and warns when the search was not exhaustive | Says nothing of a ranking |
| `DetailedBranchList` | `branches.list.detailed` | `0.15.0` | `GET /branches?detailed=true` answers each branch's head, start and times (#1012, E9) | The heads a list of branches asks for come from one request, and the branches list says when each branch was made and from which | One `GET /commits?branch=&limit=1` per branch drawn |
| `AccessClientId` | `access.client_id` | `0.15.0` | `AccessOutput.client_id` names the OAuth client a person's token was issued to (#1196) | The connection chip's tooltip names it beside the actor | Names the actor alone |
| `CardMinimumOnEveryWrite` | `writes.card_minimum_on_every_write` | `0.15.0` | A `@card` minimum is checked on every write that inserts or updates a source node (#1212) | The new-node dialog asks for each edge the minimum needs and saves them with the node in one mutation | Saves the node alone, which the server takes |
| `NotAdmittedCode` | `http.not_admitted_403` | `0.15.0` | A valid OIDC token whose subject the server admits no principal for is answered 403 `not_admitted` on every route (#1185), where 0.14 answered 401 | The connection says "Not admitted" at the connect, and a 401 to a sign-in held says its token was refused, which a new sign-in may replace | A 401 to a sign-in held says the account may not be admitted |
| `UniqueOnScalarsOnly` | `schema.unique.scalars_only` | `0.15.0` | A schema apply refuses `@unique` on a list or vector property (#1306) | The schema view says the server refuses any apply that keeps one | Says 0.15 will, and that no write can set such a property |
| `GraphDiscoveryHeldOnly` | `graphs.discovery.permission_filtered` | `0.17.0`, until `0.17.1` | `GET /graphs/discovery` lists only the graphs the caller holds some permission on (#1544); 0.17.1 took it back and lists every graph to an admitted identity again (#1562), as 0.16 did | Nothing changes: Studio reads graph ids only. Recorded so that this rule, which three releases answered three ways under contract 0.14, has one owner, not the six copies Studio #179 wrote | The same |

A 403 `not_admitted` is read from the answer itself whatever the release: the connection says
"Not admitted", and a graph or a read refused with it mid-session says to ask the server's
operator.
