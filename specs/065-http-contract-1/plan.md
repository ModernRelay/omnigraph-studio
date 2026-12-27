# 065: HTTP contract 1, read from the server

Status: built 2026-12-27, on [064](../064-graph-node-bindings/plan.md) (stacked on #259, branch
`feat/stored-workflows-b7`). **No Omnigraph release speaks contract 1.** It is the contract
Omnigraph's `main` has spoken since #1796; the stored-query declarations spec 064 reads are
Omnigraph#1813 on top of it. Studio's pin (`omnigraph-compiler` `v0.18.1`) is unchanged.

## Problem

Studio sent `omnigraph-http-api: 0.14` on every request and refused every other answer. A server
built from Omnigraph's `main` speaks contract `1`, refuses `0.14` before it runs anything, and
answers `1`: Studio called it "a server that did not say which contract it speaks" and opened
nothing, so the graph-owned bindings of 064 could not be seen working end to end.

## Principles

I, III, X, XII. A server speaks one contract exactly; a client does not guess it, loosen the
match or retry a write.

## Design

- `graph_client::Contract` is the set Studio speaks (`V0_14`, `V1`), parsed only by exact match of
  the header value (no numeric reading: `1.0`, `01`, `v1`, ` 1`, `1,1`, `0.14.0` are none).
- **Negotiation is per client, hence per server.** A `GraphClient` holds the contract its server
  named. Before its first protected request it asks the public `GET /healthz` (no token, no
  contract header, no body), once for all requests waiting; the connection's own health checks
  update it. A protected request then sends exactly that value. A new transport
  (`set_http`) forgets it.
- **A server in no contract Studio speaks gets nothing protected.** The answer to `/healthz` may
  name none, another number, an alternate spelling, a repeated or a listed value, or have no
  header: the read fails as `ContractMismatch { served }` and the write as `NotSent`; only
  `/healthz` was asked. A gateway's error without the header stays "something between Studio and
  the server".
- **A server that changes contract meanwhile** answers a protected request in another contract:
  the read fails with what it said and the held contract is forgotten, so the next request asks
  again. A write that meets it is judged by the contract it was sent under (header missing or
  different: unknown, settled by reading history) and is **never sent again**.
- `compat::contract_mismatch` says which side is out of date by position: `0.N` (including the
  edge builds' `0.15`, `0.16`, which no release served) and anything below Studio's newest is the
  server's to upgrade; an integer above 1 is Studio's. `compat::UNRELEASED` records the build
  Studio was run against (Omnigraph#1796/#1813, commit `0ed1c735`, `/healthz` says `0.19.0`);
  `TESTED` stays releases only.
- The connection asks health, then the graph list (they used to run together): the list is a
  protected request and needs the contract health names.

## What contract 1 changes for Studio (Omnigraph `v0.18.1` → `0ed1c735`)

Every breaking fragment in `changelog.d/*.breaking.md` was read; the OpenAPI documents were
diffed (`openapi/contract-1/` holds the new one, a reference, not a pin).

| Change | Studio |
|---|---|
| Header `0.14` → `1`, exact | Negotiated, above. |
| Stored query call needs `expect_mutation` | Studio always sent it (`invoke_stored_read` false, `invoke_stored_write` true). |
| Extra request fields, misplaced URL parameters, undeclared stored-query arguments refused (400) | Test: every call's query names and body fields are checked against its operation in both documents. A stored form sends the query's declared parameters only. |
| Keyed `insert` of an existing key refused (0.18.1 replaced the row) | Studio already read the key free before an insert, bound to that commit. Live test: on contract 1 the second insert is refused with nothing written. |
| Loads need a `mode`; `check` removed; `/load/check` added; `merge` mode gone | Studio makes no load. Not used, not exposed. |
| JSON loads strict; list elements that became null refused; shared node/edge type names refused (T62); `earlier_storage_format` removed; change feed needs `read` on authoring branches | Server-side refusals Studio shows as refusals (a 403 or 400, disposition `none`); `BranchStartRefusalReason` keeps the value for old servers. |
| `ReadOutput.columns`, `SchemaOutput.catalogue_source` and `system_columns`, `CommitOutput.published` now required | Declared, optional, never relied on (`kind` stays the commit's kind). |
| `QueryCatalogEntry.param_nodes`, `row_nodes` | Spec 064 reads them; the shape matches a real catalog (fixture `tests/fixtures/contract-1-catalog.json`). |
| Graphs need storage v20 | The server's; nothing to do. |

## Limits

- Contract 1 has **no release**. What is claimed is what the live test and the walkthrough below
  ran, on a debug build of that commit; nothing newer. When a release carries it, it becomes a row
  of `TESTED` and leaves `UNRELEASED`, and CI covers it.
- Not exercised against contract 1: blob writes, schema apply, commit publish and drop, managed
  clusters (control plane), sign-in. They are unchanged requests (route, query and body checked
  against the document) and are used as before, but are not claimed tested.
- `script/dev-server` accepts either contract. `cards-server`, `dense-server` and `demo-video` still
  require contract 0.14.
- No feature span is added to `compat::FEATURES` for the declarations: they are read from the
  catalog when present (064).
- The offline compiler is `v0.18.1`: a `.gq` file with `@param_node` or `@row_node` is not
  understood by the editor's checks (stored queries come from the server by name, so the
  catalog path is unaffected).

## Validation log

- 2026-12-27, live: `live_compat` (`STUDIO_COMPAT_EXPECT=0.19.0`) against
  `omnigraph`/`omnigraph-server` built from Omnigraph#1813 (`0ed1c735`), and against `v0.18.1`
  release binaries: graphs, discovery, schema, snapshot, query, access, branches (detailed),
  stored queries, history, a commit, its changes, a diff, merge-base, merge preview, the change
  feed, create branch, a mutation, the key read, a held-key insert (refused on 1), merge,
  delete branch. Both pass.
- Walkthrough, offscreen Studio against the real `omnigraph-server` (no proxy), synthetic tasks
  graph (`script/workflows-server` with `queries/tasks.gq` carrying `@param_node` and `@row_node`),
  clean settings with no links: `open_tasks_with_owners` links `t.slug` to Task and `owner` to
  Person; Link nodes says "Declared by the graph"; the Task page's Questions & actions offers
  Close task, which asks the branch with the slug `t-101` filled in (not confirmed). The base build
  (#259) shows "Server did not say which contract it speaks". Frames are on the pull request.
- Tests: `graph_client` (negotiation, mismatches, change of contract, one write, concurrent
  asks, exact matching, routes and parameters against both documents, real catalog),
  `graph_store` (`compat`, connection states for every spelling).
