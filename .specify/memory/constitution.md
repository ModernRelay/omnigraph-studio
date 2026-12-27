# Omnigraph Studio constitution

Version 1.7.3 · ratified 2026-10-11 · amended 2026-10-17 (IV: ↵ and Undo for what Studio can
put back) · amended 2026-10-18 (IV: ↵ for what loses no data) · amended 2026-10-22 (I: the
updater's requests) · amended 2026-10-24 (X: Omnigraph `v0.14.0` and later) · amended 2026-10-30 (I: model calls) · amended 2026-11-01 (XIII: one rule for what a pick does) · amended 2026-11-05 (I: control-plane calls) · amended 2026-11-10 (II, V: a view in front may take new data itself) · amended 2026-11-11 (I: telemetry's uploads) · amended 2026-11-14 (I: telemetry removed) · amended 2026-11-24 (IV: nothing is confirmed by typing) · amended 2026-12-02 (X: the supported range has one owner; a server declares what it serves; newer routes no longer wait on its OpenAPI document) · amended 2026-12-04 (I: the operator file's reader) · amended 2026-12-09 (XIII: Cards holds a set) · amended 2026-12-27 (X: more than one contract, read from the server before a protected request)

Omnigraph Studio is a native desktop app for exploring and changing Omnigraph graphs: type
tables, a relationship tree, a graph canvas, a `.gq` query editor, branches, review, merge and
history. These principles bind every plan and every change. A plan names the principles it
touches; a change that breaks one amends this file first.

## I. The engine is the authority; Studio speaks HTTP

Studio reads and writes graphs only through an Omnigraph server's HTTP API. It never opens
graph storage, never links the engine, and never keeps a copy of graph data that it treats as
true. The one engine crate it links is `omnigraph-compiler`, for parsing schemas and queries
offline; parsing is language intelligence, not data access. It also links `omnigraph-config`,
which reads the operator file's profiles and targets (spec 053): it parses configuration and
opens no data.

*In practice:* one client crate owns every request to a server. Every request sends the
`omnigraph-http-api` contract header and every response is checked for it. `studio_update`
alone fetches Studio's own releases (spec 017), and `model` alone calls OpenRouter, with a
task's input and never a graph token (spec 019). `control_client` alone calls a managed
control plane, with a control-plane token and never a graph token; a data token it is given
goes only to the endpoint it names (spec 021). A response without the contract header has
an unknown effect.

## II. One snapshot per view

Every view reads one commit. It records the `graph_commit_id` its first read returned and pins
later reads to it. When the branch moves, the view offers Refresh. A view that follows its
branch, is in front and holds no draft of the person's may instead read the new commit in the
background and take it in one frame, keeping the person's place (spec 028). A view pinned to a
commit never moves. A write carries the commit it was read at (`Omnigraph-If-Graph-Commit`).

## III. A write has three outcomes

A write is **committed**, **refused** (and nothing was written), or **unknown** (the response
was lost). Studio never retries a write by itself. An unknown outcome is settled by reading
history, never by sending the write again. The person's draft is kept until the outcome is
known.

## IV. Every write names its branch; Cedar decides

Every surface that writes shows the branch it writes to. A destructive action says exactly what
it destroys, including what goes with it, before it runs. When Studio can put it all back, its
outcome offers Undo; when it cannot, it says plainly that it cannot be undone. Either way it is
confirmed with ↵ or its button, never by typing a name or key. Studio reflects the server's
policy and never enforces its own: a hidden button is a courtesy, a 403 is shown as a denial,
and the draft stays.

## V. Nothing moves under you

Layout is stable. A row that stops matching a filter after an edit stays in place, dimmed,
until the list is read again. Columns only grow while results stream. Tabs, buttons and modal
positions keep their size and place. New data announces itself as a chip, never as a jump. Where a view takes new data itself (II), the row
under the cursor and the first row in view stay where they are.

## VI. Every control explains itself

A control shows its keyboard shortcut. A disabled control says why. Where an `omnigraph` CLI
command does the same thing, Studio shows it.

## VII. Loudness matches cost

Routine success is silent. A toast appears only after a durable publish, with one follow-up
action. An error says what happened and what to do next. Motion follows frequency: actions done
many times a minute never animate; rare ones get a short ease-out; reduced motion keeps fades
only.

## VIII. Keyboard first

Everything Studio can do is an action with a binding. Menus, tooltips and the command palette
are generated from actions. The palette lists only actions available where the person is.

## IX. Work is bounded

Every list is virtualized and paged. Every fetch has a page size or a cap, and every cap has an
honest exit ("Too many nodes to draw · Open as table"). Expensive work runs off the main
thread. A frame does no I/O.

## X. The engine moves at its own pace

Studio speaks Omnigraph's HTTP admission contract (`omnigraph-http-api`) in each version it
names (`graph_client::Contract`: 0.14 and 1 today) and refuses a server that speaks another. A
server speaks exactly one and refuses a request that names any other, so Studio reads which
from the server's public `/healthz` before its first protected request, matches the value
exactly (no numeric reading, no alias), sends that value and no other to that server, and sends
nothing protected to one whose answer names none it speaks. A newer contract is a reason to
support it, with its own document and tests, never to relax the match. Within it, what a server serves is decided from one value, the
server's profile: from the server's own declaration when it makes one (`/healthz`
`capabilities`, `gq_language`), and for a server that predates it from the legacy table in
`graph_store::compat`, which is frozen. A feature is used only where it is present, and a rule a
release took back is absent from it again. A feature that would be better with an engine change
is designed against today's API and recorded in `docs/deferred-engine-changes.md`. Studio never
works around a missing route by keeping its own authoritative state. What Studio claims to
support is the set CI runs it against (`compat::TESTED`; those runs report until spec 052's
gating plan makes them block), and every statement of it in the docs is checked against `compat`
(`script/check-compat-docs.py`).

## XI. Zed lineage, GPL boundary

Studio is GPL-3.0-or-later and is built on Zed's crates from git, pinned to one Zed release
tag. Files copied from Zed keep Zed's copyright notice and record the Zed commit they came from.
No AGPL, SSPL or BSL dependencies. No GPUI Kit or other copy of GPUI: there is exactly one
`gpui` in the build.

## XII. Evidence over assumption

Every plan has a validation log. Claims about Zed, GPUI or Omnigraph are checked against source
at the pinned revisions and cited by path. A performance claim needs a measurement, recorded
with the machine and the data size.

## XIII. One rule for what a pick does

The sidebar lists things, a tab is one view of one thing, and everything around the tab follows it.
The top says which server, graph and branch; the left lists what there is; the center shows it; the
right describes what is selected there; the bottom reports what ran.

*In practice:* a sidebar row names a thing, never a view. A view holds only what can answer its
question: Table and Cards a set, Tree a set or one node, Canvas and Page one node. A view is a tab, opened from
the view strip of the tab it comes from, which stays. A view opened from a tab holding a commit holds that commit. A
new "how" control is a tab if it has state, selection or reads of its own, and a toggle only if it
redraws the same state. Plan: `specs/020-ui-unification/plan.md`.

## Governance

Amend this file in a pull request that states the change and bumps the version: major for a
removed or reversed principle, minor for a new one, patch for wording. Plans in `specs/` cite
principles by number.
