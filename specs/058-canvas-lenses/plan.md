# 058: Canvas lenses (prototype)

Status: prototype · 2026-12-26 (`crates/graph_canvas`: `lens.rs`, `looking.rs`, `paint.rs`)

## Problem

A walk on the canvas grows past what can be read. Five questions come up that the canvas could
not answer without the person redrawing it by hand: what is just around this node; how are these
two nodes connected; what if only some relationships were drawn; what does it look like when
there are hundreds of nodes; and what changed since an earlier commit.

## Principles

II (one snapshot per view: a comparison names both commits and reads between them), V (nothing
moves under you: no lens moves a chip, and a lens undoes exactly), VI (each control says why it
cannot act), VII (a lens is turned on rarely, so its view change is one short glide; far and near
are drawn, not animated), VIII (every lens is an action, with a key where it is a toggle), IX
(every answer says what it was computed from, and a comparison and a search are bounded), X (no
engine change: the diff route and the walk's own reads).

## What exists today (checked)

- A walk's scene is laid out once and each chip keeps its place (`known`, `pinned`,
  `LayoutNode::previous`): `GraphCanvas::apply_layout`, `layout.rs`. Hiding nodes (`HideNodes`)
  asks for a new scene, which loses the places of what it leaves out (`apply_layout` keeps only
  the chips drawn), so it cannot be a reversible lens.
- A text size below 8.5 px draws a node as its mark and a closed relationship as a dot
  (`paint.rs`, `MARK_ONLY_BELOW`): one level of far, already.
- `GraphSession::diff(from, to, …)` reads the net entity changes between two commits, paged
  (`graph_store/src/session.rs`); an edge's change names its type and both ends
  (`graph_client::api::EntityChangeOutput`, `endpoints`). Commits do not change, so a diff of two
  is one snapshot pair.
- `GraphSession::commit_page` lists a branch's commits; the canvas's exploration knows the commit
  it is pinned at (`Exploration::pin`).

## Design

Every lens is read off the scene as laid out (`lens::resolve`), not made into a new scene, so
**turning one on or off moves no chip, and costs no layout**. State is by chip id (`Lenses`), so
it holds as the walk grows; what it comes to on the scene drawn (`Resolved`) is made again each
time the scene or the lenses change. They compose: isolation and the relationship filter each
say which chips are shown, and a connection is looked for among what is shown.

| Lens | Turn on | What it does | What it says |
|---|---|---|---|
| Isolate | `I` on a selected node (chip menu context: the Canvas keys), again or ⎋ to end | Shows the chip, its relationships and the nodes they reach; the view frames them (or centres on the chip at a readable zoom when they are spread) and goes back when it ends | "Isolated · name", "9 of 53 nodes", Show all |
| Connection | mark two nodes (⇧-click) or select one and mark one, `P`; or `ConnectNodes` by id | The shortest chain of relationships among the shown nodes, lit with its lines, the rest dimmed. Two neighbours of one relationship are joined through its owner, never to each other | The chain in words; how many nodes it looked at, how many are not expanded and how many neighbours "+K more" stand for; "No connection among the 41 drawn" says the same |
| Relationships | the Relationships button, or `ToggleRelationship` | Hides a relationship's chips and what only it reaches; a node another relationship reaches stays | "2 relationships hidden · 9 of 13 nodes shown" |
| Semantic zoom | zoom | Below zoom 0.34 the leaves of one relationship gather into one bubble with their count (a press draws nearer); from 0.65 down it is marks (as before); from 1.4 a node's chip says its type above its name | |
| Compare | the Compare button, or `CompareWithCommit` | Reads the diff from the chosen commit to the one the canvas is held at, and marks each relationship it names that the walk draws: added in green, gone as a ghost chip under its relationship (a relationship with none left gets a ghost relationship) in red | "Comparing 6ERQ5J3G → WAGA6X7G · +3 added · −2 gone · N not drawn", and "partial" when more pages remain |

### How the lenses are presented

Whatever lenses are on, they share **one card** under the canvas's controls (`lens_bar.rs`), a
`float_bar` grown to rows: no pill per lens, no second pill for coverage. Each lens is a block of
one shape, separated by a hairline: an icon, a headline that gives way to what is beside it (its
full text is the tooltip), a muted figure, the one action that takes the lens back, and under
them a muted line for what it was computed from. The card is 520 px wide, or the canvas less its
edges when narrower, and never taller than the canvas; so it is the same width whether the steps
are open or not.

A connection leads with its two ends and how many relationships join them ("Perlman Group to
Allen Works · 4 relationships"); the scope sits under it, muted, and what stands between that
and the whole graph ("· 12 not expanded") in body ink, so incomplete coverage is not lost.
The count is the disclosure of the **steps**: a numbered list, one row for each relationship in
the order walked, as *node walked from · relationship with an arrow toward the end it runs to ·
node reached* (`← WorksAt` means the relationship runs from the right-hand node into the left),
with the same facts as a sentence in its tooltip ("Leslie Wirth WorksAt Perlman Group"). The list
scrolls inside the card when the canvas is short. Keys: `D` shows or hides the steps
(`ToggleConnectionSteps`), `P` clears the connection; both are in the palette, and the buttons'
tooltips name them. Steps close with their connection.

**Stable positions.** A lens never asks for a layout. A comparison does (its ghosts are scene
chips), and a layout keeps every chip drawn before where it was (`known`) and every chip the
person placed where it was put (`pinned`); ghosts take free room. Expanding while filtered adds
chips to the scene as always, and the filter applies to them. Unplaced chips below an expansion
still make room for it, as they did before (`layout.rs`, bands).

**Snapshot isolation.** A comparison is `diff(from, to)` with `to` the commit the canvas's
exploration is pinned at and `from` a commit the person chose: both immutable, so the answer
cannot mix two states of the branch. When the canvas takes another commit (Refresh), the
comparison is read again between `from` and that one, and what it marked is replaced; it is never
kept across two snapshots. `from` is never the branch head unless the person picks it.

**Bounds.** A search looks at the nodes drawn and says so. A comparison reads at most 8 pages of
2,048 changes and says "partial" past that. Nothing here asks the server for more than the walk
already reads, except the diff pages.

## Decisions

| Decision | Rejected | Why |
|---|---|---|
| Lenses are masks on the laid-out scene | Rebuild the scene without the chips (as `HideNodes` does) | A rebuilt scene forgets the places of what it leaves out, so a lens would not undo and chips would move; and each toggle would cost a layout |
| A comparison reads the server's diff | A second walk pinned at the earlier commit, compared neighbour by neighbour | The diff is exact for the range and one read (paged), where a second walk reads each relationship again at the other commit and cannot tell a changed page from a changed relationship; it also needs no private exploration |
| A connection joins through relationship owners | Treat a relationship chip as joining all its neighbours | Two people who work at one company are not connected to each other by that: the path would name a link the graph does not have |
| Search only among nodes shown | Search the whole graph (a server query) | The canvas is the loaded graph: honest, immediate, and consistent with a filter. A server-side shortest path is an engine need (below) |
| Ghosts are named by key unless the name is known | Read the removed node at the earlier commit | One more read per ghost at a second commit; the key identifies it exactly |

## Limits of the prototype

- A connection is among the nodes drawn: collapsed nodes and "+K more" are not looked through,
  and the bar says how many there are. There is no "search deeper" action yet.
- A comparison marks only relationships of nodes drawn expanded. A relationship whose relationship
  chip is closed marks the chip ("changed"); one behind "+K more" is counted, not drawn. Node
  property changes are not compared. A diff past 16,384 changes is partial.
- A ghost is named by its key unless the session already knows its name.
- A relationship removed from a node leaves a ghost only under an open relationship, or under a
  node that is expanded.
- Lenses are not saved with the tab, and a results canvas and a schema canvas have no
  relationship filter or comparison (they have no walk).
- Isolation frames what it keeps; because chips do not move, a neighbourhood whose chips are far
  apart is centred on its node at a readable zoom instead.
- The bubbles hit-test as their first leaf; a press draws nearer, it does not select.

## Deferred

A shortest-path or neighbourhood read on the server, bounded and paged, would let a connection
look beyond what is drawn; nothing here needs it to be correct, and none is designed against.
Recorded here, not in spec 012: no gap blocks this prototype.

## Validation log

- 2026-12-26: `cargo test -p graph_canvas` (102 tests, 19 of them for lenses: `lens.rs`
  for the pure rules, `looking_tests.rs` for the canvas); `crates/graph_canvas/src/lens.rs`
  checks that a diff's moved, added and deleted edges fold as above.
- 2026-12-26: films of each lens recorded offscreen on the development graph (`script/canvas-lens-media`),
  Radia Knuth's walk, with two commits written for the comparison.
- 2026-12-26: against Omnigraph 0.18.1's server, `GET /diff?from&to` answered each edge change
  with `kind`, `type.name`, `op` and `endpoints {from, to}` as keys of the ends.
- 2026-12-26 (presentation): offscreen captures at 1440×900, 1100×420 and 760×620, on the
  development graph: a connection collapsed and with its steps open, the narrow pane (names
  clipped, full in tooltips), and isolate, filter, a no-connection result and a comparison on at
  once. Before: a one-line chain of arrows in a pill and a second pill for coverage. Unit tests
  for the steps' direction (against, toward and away from a relationship's owner), a step
  between two nodes without a chip, the scope's wording, and the disclosure closing with its
  connection. `script/canvas-lens-media` records the connection film with the steps.
