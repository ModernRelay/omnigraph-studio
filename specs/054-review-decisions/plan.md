# 054: Deciding a branch's changes, in context

Status: in progress · 2026-12-05 · step 1 built (`crates/review/src/decisions.rs`,
`crates/review/src/view.rs`, `graph_store::fixes::undo_queries`), and on 2026-12-07 changed so an
undecided change is merged (Design, The rule) and fixed after an independent review (Validation
log), and on 2026-12-11 so the summary takes the footer's place (Design, Footer and Summary),
fixed after reviews of that change on 2026-12-14 and 2026-12-15 (Corrections); steps 2 and 3
open (Deferred).
Supersedes spec 008's Review layouts (Feed and Split), its Mark reviewed and its per-change
Revert; spec 008's reading, fixing and merging stand.

## Problem

The review tab shows what a branch changed, but a person cannot easily say what should land.
The person who uses it daily said:

> "make the review page less busy"

> "the 'mark reviewed' thingy feels a bit unintuitive as if though you had approved this for
> merging"

They want to accept or reject at three levels: **the whole branch**, **an entity type** (for
example Product or Person) and **one instance** (for example John). And:

> the diff shows the changed fields without the rest of the node's properties and without its
> relationships, so it is hard to make sense of. Show the change with its collocated semantics.

Today a review is a feed of types or a split list (spec 008), each card holding only the
properties that changed and the relationships that changed. "Mark reviewed" records that a
person looked, and nothing follows from it: Merge takes the whole branch whatever was marked,
and the only way to keep a change out is Revert, a write sent at once, one change at a time.

## Principles

- II (one snapshot per view): the record's unchanged relationships are read at the reviewed
  head, as the cards' names are; a removed node's at the fork. Every write binds to the head the
  one before it left.
- III (three outcomes): the undo writes and the merge each have their own outcome, shown in the
  summary in order; nothing is sent again by itself, and the first step that does not land stops
  the rest with the draft kept.
- IV (every write names its branch; destructive actions say what they destroy, confirmed with ↵):
  the footer's one action states what it will do; its summary lists each write with its branch,
  and deleting a branch says its commits are lost and that this cannot be undone.
- V (nothing moves under you): deciding never removes or reorders a row; marks change in place.
  The review's one action stays at the bottom right: the summary's confirm opens where the
  footer's action was.
- VI (every control explains itself): every decision button shows its key; a decision that
  cannot be made says why on the disabled control.
- VIII (keyboard first): every decision is an action with a binding, in the palette while a
  review is in front.
- IX (work is bounded): the outline is a virtualized list; the record reads at most 20
  relationships per relationship group, saying when there are more.
- X (the engine moves at its own pace): designed on contract 0.14 as `v0.17.1` serves it;
  what would be better from the engine is E25, E53, E63, E64 and E65 below.

## What exists today (checked)

- Studio `main` at `4797874`: `crates/review/src/view.rs` draws the review as a feed of type
  runs or a split list beside one record (`ReviewLayout`, setting `studio.review_layout`), each
  card's property rows from `FoldedChange::card_diffs` (changed properties only) and its
  relationship lines from `EntityGroups::lines` (changed relationships only, mirrored at the
  other end). Each card has Mark reviewed (`AcceptAndNext`, ⌘Y), Edit (↵) and Revert
  (`RevertAndNext`, ⌥⌘Z); Revert sends `graph_store::fixes::revert_query` at once, one change a
  write, through the fix queue (`queue_fix`), each bound to the head the one before left
  (`bound_head`). Merge (⌘⇧↵) checks the branch head equals `bound_head`, then sends
  `POST /branches/merge` (spec 008, Merge).
- A review reads the change feed from the merge base (or `GET /diff` for a branch its target was
  merged into) and folds it per entity: `FoldedChange.before` and `.after` are whole entity images
  (`ChangeImageOutput.properties`: "Exact logical property values, user-schema keys verbatim; a
  null cell keeps its key", `crates/graph_client/openapi/omnigraph-0.17.1.json`). The unchanged
  properties of a changed node are in both images already.
- A review asks the merge's dry run (`dry_run: true`, E8) and keeps its conflicts
  (`MergeConflictOutput`: `type_name`, `entity_id` (nullable), `kind`, `message`). No values (E53).
- Omnigraph `v0.18.0`'s merge (`crates/omnigraph/src/exec/merge.rs`,
  `run_three_way_classification`, the same at `v0.17.1` line 2000): for each row id it compares
  whole rows. `source_changed = source_row != base_row`, `target_changed = target_row !=
  base_row`. Unchanged on the source → the target's row; unchanged on the target → the source's;
  both changed and equal → no conflict; both changed and different → a conflict
  (`classify_merge_conflict`). **A row the branch holds exactly as at the merge base merges as
  the target holds it.** That is what makes "reject" sound without an engine change.
- `POST /branches/merge` takes `source`, `target`, `delete_branch`, `dry_run`, `as_commit`,
  nothing that leaves changes out or picks a side (`BranchMergeRequest`).
- A mutation "may contain several inserts and updates, or several deletes, but it cannot mix
  inserts or updates with deletes", and "an effectful mutation query publishes one graph commit.
  All of its statements become visible together, or none do" (Omnigraph
  `docs/user/mutations/index.md` at `v0.18.0`). So a set of undos is at most two commits: the
  deletes, then the inserts and updates (E25).
- `gq_language::builder`: `delete_nodes` ("their relationships go with them"), `delete_edges`,
  `insert_node`, `insert_edge` (an unkeyed edge gets a new id), `update_rows` (each row bound to
  every value it showed, so a row changed since is left alone and the write affects fewer rows);
  `graph_store::fixes::compose` joins statements into one mutation.
- An Omnigraph schema has no annotation for a property the writer maintains (`@rename_from`,
  `@description`, `@instruction`, `@embed`, `@key`, `@unique`, `@index`, `@range`, `@check`;
  unknown annotations are kept but have no behaviour, `docs/user/schema/index.md`). Studio
  already names nodes by a table of property names when none is chosen
  (`NodeType::default_label_property`: `name`, `title`, `display_name`, `label`).
- The design reference: `design/branch-review-prototype.html` on
  `design/branch-review-prototype` (commit `b9de50f`), in Studio Light and Dark tokens.

## Design

### The words

- A **change** is what the branch did to one entity (spec 008's folded change).
- A **leaf** is the smallest change a person decides:
  - an added node, a removed node: the node, whole;
  - a changed node: each changed property, except its **bookkeeping** properties (below);
  - a relationship added, removed or changed: the relationship, whole;
  - a node or relationship a merge would stop on (a **conflict**): the entity, whole, since the
    merge compares whole rows and a row decided in part still conflicts.
- A **decision** is Reject: the leaf does not land. A leaf not rejected lands.
- A leaf is **looked at** once the record has shown its entity (opened by a click, J, K or N,
  or the entity the review opens on), or the person marked it so; a rejected leaf counts as
  looked at while the rejection stands. Any other is **unseen**. Looking writes nothing and
  constrains nothing; it is what "N of M looked at" counts, what N skips, and what the
  summary's unseen clause says (since 2026-12-08, round 4; before, Accept marked it).
- The **draft** is every rejection and every look, kept in the review by leaf key. Nothing is
  written while deciding.

### The rule: an undecided change is merged

Since 2026-12-07 (the person who uses the review asked to merge without accepting or rejecting
anything first): review is finding the exceptions. Reject what should not land; everything
untouched goes in. Looking at a change fills the progress bar ("9 of 21 looked at") and Next
unseen skips it, but it never gates the merge.
Each leaf's **fate** (`Draft::fates`) is worked out from the draft and the conflicts shown:

- a leaf the person rejected is undone;
- a leaf of a change a merge would stop on is undone, so the target keeps its version, unless
  the person rejected it (step 2 adds keeping the branch's);
- a leaf that needs an undone leaf (Partial acceptance, below) is undone with it;
- every other leaf lands, seen when looked at.

The footer, the summary and the undo all read the fates, so what the label says is what runs.
The merge stays bound to the head the review was read at: a commit another writer adds during
review is refused, not merged unseen.

### Bookkeeping follows its entity

A property is bookkeeping when the schema gives it a `DateTime` type and its name, compared
without case and without `_`, is one of `updatedat`, `modifiedat`, `lastmodified`,
`lastmodifiedat`, `lastupdated`, `lastupdatedat`, `editedat` (`decisions::BOOKKEEPING`, a
table, as `default_label_property` is). It is not decided alone: it lands when any other change
of its entity lands, and is undone with them when all of them are rejected, so the entity's row
returns to its merge-base image and the merge takes the target's (above). A changed node whose
only change is bookkeeping has that change as its one leaf. The record folds changed bookkeeping
rows into one line, "updatedAt changed with the edit", which opens them.

### The tab

```
 Review · History                                [⎇ Since the fork ▾] [✦ Summarize] [⋯]
 ops/update-action-items → main
 9 changes · 3 commits by act-agent · main at FNAMHAFS
┌──────────────────────────────┬─────────────────────────────────────────────────────────────┐
│ [Filter changes            ] │ ▣ Task · Changed on this branch                 [Reject X]  │
│ ⌄ ▣ Task              2 · +1 │ Collect Maya's NY IT-2104 …                          [Edit] │
│     Send Fynn the merch …  ⚠ │ task-collect-maya-ny-it-2104-20261119                       │
│     Collect Maya's NY …    ✕ │ PROPERTIES                                                  │
│   + Ask Lena for the W-9     │ ● status     next → done                                 ✕ │
│ ⌄ ▣ Artifact             +1  │ ● brief      − Collect New York Form IT-2104 (Employee…     │
│     Maya Central verif…      │              + Collect New York Form IT-2104 from Maya…     │
│ › ▣ Person                1  │   priority   high                                           │
│                              │ RELATIONSHIPS                                               │
│                              │ ● from       → Maya Central verification   Artifact  new    │
├──────────────────────────────┴─────────────────────────────────────────────────────────────┤
│ ▬▬▬░░░  5 of 9 looked at · 2 rejected  [Next unseen N]   ☑ Delete the branch after merging  [Merge 7 changes  ⌘↵] │
└────────────────────────────────────────────────────────────────────────────────────────────┘
```

A row shows only its exceptions (round 4, 2026-12-08): a change untouched is merged, so it looks
plain. A name in the unread weight is not looked at yet (Ask Lena, Maya Central); struck through
and muted with a red cross is rejected (Collect Maya's NY); ⚠ is a conflict. Reject (✕) shows only
on the row hovered or selected. Each fact is said once: the totals in the header, a type's count
on its row, a kind's glyph only where its type mixes kinds.

- **Header**: the view strip, then at its end the scope chip, Summarize (spec 019) and **⋯**,
  the menu of what is done to every change at once: Reject all (⌥X; again, "Take back every
  rejection") and Mark all looked at (⌥A). The heading "branch → target"; one meta line, the
  totals and who made them ("9 changes · 3 commits by act-agent") and the fork ("main at
  FNAMHAFS"). Notices (partial read, capped commits, newer data, the head the undo moved, the
  merge's outcome) stay as `ds::callout` strips under it (spec 008).
- **Outline** (left, 300 pt, a virtualized tree of 28 pt rows): the filter field ("Filter
  changes"; spec 008's search, which matches ids, types and values), then
  - one row per **type** the branch changed, nodes then relationships whose type the schema
    lacks: the fold chevron at the left edge, the type's badge, its name, and its count at the
    right edge (`OutlineType::count_text`): "4" when every entity is changed, "+3" or "−2" when
    every one is added or removed, and the total with its additions and removals when it mixes
    kinds, "4 · +1 −1". A click folds its entities away and back; a type of more than 50
    entities starts folded when the branch has other types (spec 033's `FOLD_PAST`). Folded, it
    shows the marks of what it hides: ⚠ for a conflict, a red cross or dash for rejections. Its
    context menu: Reject every *Type* (⇧X; again, take it back), Mark every *Type* looked at (⇧A),
    Fold or Unfold.
  - under it, one row per **entity**: its name only, by default. A kind's glyph (+ in the added
    colour, − in the removed colour) before it only under a type that mixes kinds, and none for
    a changed entity. The name is in the unread weight (`ds::text::weight::UNREAD`) until the
    entity is looked at; struck through and muted while all of it is undone (rejected, or
    following a rejection it needs). At the row's end, ⚠ while a conflict keeps the target's
    version, then the reject control (`outline::Control`): Reject, shown only while the row is
    hovered or selected; a red cross that stays while the row is rejected, whose click takes the
    rejection back; a red dash while it is partly rejected, whose click rejects the rest; a red
    cross that does nothing on a row undone only for a change it needs. The selected row's fill
    is darker than a hovered row's, and rows keep a gap between their fills (`ds::list_row`,
    spec 002), so a selected row and a hovered one beside it, both showing Reject, never read as
    one block. Its context menu: Reject
    or Take the rejection back (X), and Mark as not looked at (U) or Mark as looked at. Spec
    008's "existing first, then new" order holds inside each type.
  - There is no row for the whole branch: its totals are the header's, its decisions the ⋯
    menu's and ⌥X and ⌥A.
  - **Accessibility**: each row is a tree item with its name as its label and its exceptions in
    words as its description (`outline::mark_words`: its kind, "Rejected: undone on the branch
    before the merge", "Undone with a change it needs", "Partly rejected…", "Conflicts with main:
    main keeps its version", "Not looked at"); a type row says its count in words ("4 entities,
    1 new, 1 removed") and whether it is expanded. Weight, colour and strike-through are never
    the only carrier.
- **Record** (right): the selected entity, whole:
  - its type's swatch and name, its kind in words ("Changed on this branch", "New on this
    branch", "Removed on this branch", "Conflicts with main"), its name as the heading and its id;
    at the right Reject (X), "Rejected" and toggled on while it is, then Edit (↵, spec 008)
    and Open (O, the node's page where the review reads it). Each text button shows its label
    and its key, with no leading icon: a cross before Reject's X said the same thing twice in
    two different glyphs. The key is drawn the same way in every button (`ds::Button`, at
    `ds::text::KEY_HINT`, muted).
  - **Properties**: every property of the entity in schema order, in a framed table. An
    unchanged one reads its value, muted. A changed one has a dot of its kind before its name,
    centred on the name's line and kept on the first line when the value wraps
    (`studio_ui::property_row_led`), and
    reads before → after (`studio_ui::property_body`: one line when short, the lines and words
    that changed for a long text, a list's gains and losses); each is a leaf with the same reject
    control as an outline row at its end (on hover or while ] and [ select it; kept while
    rejected), and ⚠ when its change conflicts. An added node's values read as values
    with a dot of the added colour, a removed node's muted with the removed colour's; the node is
    the leaf, and a line under the table says what Reject does ("Reject puts it back on the
    branch before the merge."). Bookkeeping rows fold into one line (above).
  - **Relationships**: first the relationships the branch changed with this entity as an end,
    each a leaf ("works at → Lumen Labs  Company  new"), decided here or at the other end, the
    same leaf either way; then the unchanged ones, read at the reviewed head (a removed node's at
    the fork), muted, at most 20 per relationship group, the group then saying "and more: open
    the node's page". Until they are read the section says "Reading relationships…"; a read that
    fails says so and the changed ones still show.
  - A conflict says what each side did in a line under its header: "Changed on main too since
    the fork. Reject keeps main's version." (`conflicts::conflict_wording`).
- **Footer**: a bar of the leaves looked at (muted) and rejected (red) over all leaves, "5 of 9
  looked at", then while changes are undone "· 3 rejected" (rejected, or following a rejection),
  and when conflicts keep the target's version "· 2 conflicts keep main's version"; Next unseen (N)
  while a leaf is unseen; what the dry run says ("Merges cleanly into main"); "Delete the branch
  after merging" (spec 008) while a merge is what Finish does; and **one action**, ⌘↵. While the
  summary is open it takes the footer's place (below), so the review shows one merge (or
  delete) at a time and the bar under the changes says which step the person is in. Its
  status text (the progress, the dry run's words, why the review decides nothing) is one size and
  style, muted at the body size, the size of its buttons' labels and its checkbox's; its buttons
  are the standard size and their keys are drawn as every button's are. The action's label
  names the act and what goes into the target, nothing more (`decisions::Finish::label`). What
  is undone and what keeps the target's version the progress beside it says, and the summary
  again before anything is written; the label does not repeat them. The button's accessible
  description is the whole sentence (`decisions::Finish::description`), since a screen reader
  reaches the button without the progress:

  | Fates | Progress | Label | Accessible description |
  |---|---|---|---|
  | nothing undone | 5 of 21 looked at | Merge 21 changes | Merge 21 changes into main |
  | one lands | 4 of 4 looked at · 3 rejected | Merge 1 change | Merge 1 change into main and undo 3 rejected |
  | some rejected | 5 of 21 looked at · 3 rejected | Merge 18 changes | Merge 18 changes into main and undo 3 rejected |
  | a conflict not rejected | 5 of 21 looked at · 2 conflicts keep main's version | Merge 18 changes | Merge 18 changes into main and keep main's version of 2 conflicts |
  | both | 5 of 21 looked at · 3 rejected · 2 conflicts keep main's version | Merge 16 changes | Merge 16 changes into main, undo 3 rejected, and keep main's version of 2 conflicts |
  | nothing lands | 21 of 21 looked at · 21 rejected | Delete branch | Delete the branch; nothing goes into main |
  | no change at all (commits that cancel out) | 0 of 0 looked at | Merge into main | Merge into main; it changes nothing |

  Until 2026-12-08 the label also said what was undone and kept ("Merge 4 · undo 14 rejected ·
  keep main's version of 2 conflicts"), which repeated the progress beside it and the summary.

  Nothing is to be decided first: there is no "Decide N more" or "Resolve N conflicts" state.
  The action is disabled, saying why, when the review decides nothing (below), whenever spec
  008's Merge would be (a merge out or unsettled, a fix out, the credential), while the dry run is
  being read, when the dry run found a conflict no change here stands for (one naming no entity,
  such as a `@card` bound, or an entity only the target changed: a notice under the header shows
  it in the server's words with Show conflicts), and for Delete branch when the credential may
  not delete it.
- **Summary** (opened by ⌘↵ or the action, in the footer's place until it is closed): its title
  ("Merge into main" or "Delete the branch"), the numbered steps, Cancel (esc) and the primary
  button (↵) at the bottom right, where the footer's action was. The bar under the changes is
  one or the other, never both: drawn above the footer, its filled Merge stood over the
  footer's filled "Merge 9 changes", two primary merges at once (2026-12-11). What the bar holds
  is a value, `finish::FinishBar` (the footer with no action and why, the footer and whether
  its action may run, or the summary and its confirm), worked out from the view's state by one
  function, `ReviewView::finish_bar`. The bar is drawn from it, ⌘↵ and ↵ are registered from
  it, and the footer's action and the confirm run only as it says, so a second merge on screen
  is not a state the bar can hold, and what is drawn and what a key does are one answer.
  The confirm is offered, shown disabled with why, or gone once confirmed
  (`finish::Confirm`). It is disabled for the same reasons that keep the footer from deciding
  (the branch deleted, its head moved, the review read again), then for the summary's own (an
  undo that cannot be made, the undo being made), the reason beside it. A ↵ pressed before the
  frame that withdrew the confirm does nothing, and that frame says why.
  Within one bar nothing moves: each of its buttons lays out its key whether or not the key is
  taken now (`ds::Button::key_visible`: a disabled confirm or action keeps ↵'s or ⌘↵'s room,
  hidden), and the keys are read in the key context the frame sets
  (`ds::key_in_context`), so a bar's first frame shows the keys its next does (2026-12-15).
  The bar's controls swap in place: the confirm opens where the action was, and closing the
  summary puts the footer's action and checkbox where Cancel was. A bar drawn otherwise than
  the frame before takes no later press of a multiple click begun before (`finish::BarGuard`,
  on the whole bar), in either direction, so a double click acts once, on the control the
  person saw. Its steps:
  1. "Undo on ops/update-action-items: remove 2 entities the branch added, bound to the head you
     reviewed (FNAMHAFS)." and "… put 3 entities back as at the fork, bound to the commit before,
     so main keeps its version of 2 conflicts." (one write when the undo holds only one kind)
  2. "Merge 21 changes into main, 12 of which you haven't looked at, then delete
     ops/update-action-items." (without the unseen clause when every one was looked at; "Merge
     ops/update-action-items's history into main; it changes nothing" when no change remains;
     "…, and keep ops/update-action-items." when the footer's checkbox was cleared or may not
     be set, since the checkbox is not shown while the summary is). Whether the merge deletes
     the branch is decided once, when the summary is made, and held in the step
     (`StepKind::Merge { delete }`): the step's words and the merge's request both read it, and
     `merge_at` takes it as given, reading neither the checkbox nor what the credential may do
     again. What the credential may do can be dropped while a summary is open (a 403 elsewhere
     drops every answer), so a "keep" read again could become a deletion; held in the plan, a
     confirmed merge can only lose its deletion, when the server refuses it ("Merged as
     M3. ops/update-action-items was not deleted: …"), never gain one

  under them, while unseen changes go in: "Changes you haven't looked at go in as they are
  (12): reject one to keep it out." For Delete branch: "Delete ops/update-action-items,
  once it is checked still at the head you reviewed (FNAMHAFS). Its 3 commits are not in main
  and lost; this cannot be undone." The undo is made off the main thread ("Making the undo…";
  ↵ waits for it). While it runs, each step shows its state (waiting, a spinner, a check, or what
  went wrong), and the summary stays until the person closes it. The draft stays after any step
  that does not land.
- **A summary is one review's plan.** It holds which footer plan it was made from and the head
  it binds to (`finish::Finishing`): its undo binds to that head, then to each of its own
  writes' commits; its merge checks the branch is at the head its own writes left (`merge_at`);
  its delete reads the branch's head again and deletes only while it is the head reviewed. The
  footer's plan rests on the digest and the dry run, and each time either moves (a decision, the
  review read again, the conflicts shown, the dry run asked again because the target moved, a
  new credential) the plan is a new one (`ReviewView::plan_basis`, counted by
  `ReviewView::plan_moved`). A summary not yet confirmed is the bar only while the plan it was
  made from is current (`ReviewView::finish_bar`), and closes when it moves, so the footer shows
  the new plan: a summary that offered Delete because every change conflicted closes once the
  target resolves the conflicts, and the footer offers the merge. Another writer's head seen
  closes it too. A confirmed summary runs the plan it said. ↵ runs only the summary of the
  review shown.

### What Reject writes

- **Looking** writes nothing: a change looked at is on the branch and the merge takes it, as it
  takes an unseen one.
- **Reject** is an **undo on the branch before the merge**: the undone leaves are put back to
  their merge-base image on the branch, in a chain of commits the first of which is bound to the
  reviewed head (Big branches), and the merge that follows takes the rest. Because the merge compares rows to the merge base, an
  undone entity merges as the target holds it, including whatever the target changed meanwhile.
  `graph_store::fixes::undo_queries(schema, folded, rejected)` makes the writes:
  - **Deletes** first: each undone added relationship (`delete_edges`), then each undone added
    node (`delete_nodes`, its relationships with it), by type in chunks of ids.
  - **Restores** after them: each undone removed node inserted again with its merge-base
    values; each undone removed or changed keyed relationship inserted again with its
    merge-base ends and values, an upsert by its derived id with no delete before it (Omnigraph
    `docs/user/mutations/index.md`, "Inserting a node or edge with `@key` is an upsert"); and
    each changed node set back: of a keyed type whose properties are all plain values, by an
    upsert of its whole row (its branch values with the undone properties at their merge-base
    values, and its bookkeeping properties too when every leaf of the node is undone); otherwise
    by one `update` bound to every value the review read (`update_rows`).
  - Each kind is packed into as few writes as fit the server's bounds
    (`graph_store::WriteBounds::SERVER`, Big branches); a small undo is two writes, deletes then
    restores, as before.
  - What cannot be put back as the merge base held it is refused before anything is written, never
    skipped: a removed node, or a removed or changed relationship, without a key (it would come
    back under a new id, and the merge matches rows by id, so it would be another entity); a
    property the fork's image lacks (outside the schema then) or the current schema lacks; a
    Blob or Vector value. The summary then says so and cannot be confirmed: "A change that does
    not land cannot be undone on feature: … Let it land, or reject everything to delete the
    branch."
  - Each is a fix in spec 008's queue: sent once, bound by `/mutate/if-graph-commit` to the
    reviewed head and then to the commit the one before it left; each write is sent only once the
    one before it landed. A failure part way says how many landed: "12 of 39 commits of the undo
    landed first. …"; the review takes no decision until it is read again. A write that affects fewer entities than it names (a value changed since)
    stops the run: "Not everything was undone: the branch changed since it was read. Refresh."
- **Merge** then runs as spec 008's Merge does, checking the branch head is the commit the undo
  left, with `delete_branch` as checked.
- **Delete branch** (nothing lands) deletes the branch and writes nothing to the target, as
  spec 008's delete does, once its head is read again and is the head reviewed.
- A **conflict** is undone like a rejected change: the branch's row goes back to the merge base
  and the merge takes the target's. Merging never overwrites the target's version silently.
  Keeping the branch's version needs the target to hold the same row first, a write to the
  target before the merge (step 2, below); until then the record says "Reject keeps main's
  version", and the person can edit the branch. A conflict looked at before the dry run found it
  (or before the target moved) is a conflict all the same.

### Partial acceptance stays a graph

Every dependency has one shape: rejecting one leaf rejects another, so for the second to land
the first must land (`Leaves::rejects` and its reverse `needs`). They come from what each
relationship's images name, across the whole fold, wherever the outline shows each change:

| Leaf | Needs to land | Rule |
|---|---|---|
| a relationship that ends at a node the branch added now (added, or moved there under its id) | that node | rejecting the node rejects it; taking its rejection back takes the node's back |
| a relationship that ended at a node the branch removed (removed, or moved away under its id) | that node's removal undone, for it to come back | rejecting it rejects the node's removal |
| a one-target relationship (`@card(..1)`) the branch removed from a source | every one of that type the branch added from that source undone, for it to come back | rejecting it rejects those; taking one of those back takes its rejection back |
| a conflicting entity's leaves | each other | decided together |

Rejecting a row rejects its leaves not rejected yet; rejecting a row whose leaves all are
rejected takes the rejection back (the prototype's toggle). Rejecting closes forward (what
needs a rejected leaf is rejected); taking a rejection back closes backward (a rejection a
landing leaf needs is taken back too). The fates close forward from every undone leaf,
conflicts included, so no leaf lands without a leaf it needs. Looking takes no part: it is a set
of its own beside the rejections (`Draft`).

### Snapshot pins and keeping the draft

- A decision is kept by the leaf and what its change does (spec 008's reviewed mark, `mark_of`,
  and the property's name), across Refresh, a scope change, a regroup and a new credential: an
  entity changed again since is open again. Decisions live in the review tab and go with it.
- A review of one commit shows the commit read-only: no marks, no decision buttons, no footer
  action ("Review all of feature's commits to decide on them").
- A review that is newer than its head (another writer moved the branch) keeps its draft; it
  decides nothing and Finish is disabled with "feature changed after this review was read:
  Refresh, then decide what is new" until a Refresh reads it, after which only the new changes are
  unseen.
- The same holds after this review's own writes moved the branch (an undo that landed before a
  step after it failed, an Edit): "Your writes moved feature to R1B2C3D4: Refresh to decide on
  what it holds now". The draft is kept for the read that follows, but no decision is changed and
  no summary opened on the fold the writes left behind (`ReviewView::decides_not`).
- The outline keeps the reader's place by what its rows are (the branch, a type by kind and
  name, an entity by what it is) and how far into the top row they were scrolled: a type folded
  above it, a search, a regroup or a decision leaves the same row at the top; a row that is gone
  gives its place to the nearest one before it still there.

### Big branches

A review holds up to 50,000 changes (`graph_store::REVIEW_CHANGE_CAP`; 20,000 before
2026-12-08). Measured on the dense graph with branches of wide updates, added nodes and
relationships, removed nodes and conflicts (Validation log, 2026-12-08), the rules are:

- **Per-frame and per-key work is bounded by what is on screen.** What the draft comes to (each
  leaf's fate, the counts looked at and rejected, the plan, the branch's mark) is the `Digest`,
  worked out when a rejection, the conflicts or the changes change, never in a frame; opening a
  change, which looks at it, updates it in place for that entity's leaves (`Digest::relook`). A
  folded type's mark is worked out when its row is drawn and kept until the next rejection.
- **Opening does its sorting off the main thread.** The outline's index of types and their
  entities (`outline::index`) is made with the groups in the background; the main thread lays
  the outline out once, with large types already folded.
- **A decision is linear in the leaves it touches.** A rejection is one reach over `rejects`;
  a leaf's key is a hash (`LeafKey = u64`), not a copy of its names, and the draft's two sets
  hash it with Fx, probed once each a leaf (`Draft::tally`).
- **The reader's place is kept by hashed row identity**, so a fold or regroup copies no names
  (`RowKey::id`).
- **The undo fits the server.** Omnigraph `0.17.1` takes a body of at most 1 MiB, a query whose
  expression is at most 256 levels deep (about 254 `and`, `or` and `not`), at most 8,192
  entities of one type for a keyed insert, and each `update` statement scans its type, so many
  statements in one write slow it more than linearly. `WriteBounds::SERVER` keeps each write to
  768 KiB, 200 operators, 4,000 entities of a type and 250 statements; a changed node goes back
  by a whole-row upsert when it can, which needs no `where` per row. The writes are a chain:
  the first bound to the reviewed head, each other to the commit the one before left, so another
  writer cannot come between them. The undo is no longer at most two commits; E25 alone would not
  make it one.
- **Undo (Data) stays at 20,000** (`graph_store::UNDO_CAP`): it puts a whole commit back in one
  write, which the bounds above do not split.

### Keys

| Key | Action | Does |
|---|---|---|
| J, ↓ / K, ↑ | `NextChange` / `PreviousChange` | the next or previous entity |
| N | `NextOpen` | the next conflict not rejected, else the next entity with an unseen leaf, through the whole branch; a filter hiding it is cleared |
| ] / [ | `NextLeaf` / `PreviousLeaf` | select the record's next or previous change (a property or a relationship), so X and U act on it alone; past either end, the entity again |
| X | `Reject` | reject the selected leaf, else the selected entity; again, take the rejection back |
| U | `MarkNotLookedAt` | mark the selected leaf, else the selected entity, not looked at |
| ⇧X / ⇧A | `RejectType` / `MarkTypeLookedAt` | reject its type (again, take it back) / mark every one of its type looked at |
| ⌥X / ⌥A | `RejectBranch` / `MarkBranchLookedAt` | the ⋯ menu's Reject all (again, take every rejection back) / Mark all looked at |
| ⌘↵ | `Finish` | open the summary of what the footer action does |
| ↵ / Esc | `ConfirmFinish` / `CancelFinish` | in the summary |
| ↵ | `EditChange` | edit the selected node (spec 008) |
| O | `studio_changes::OpenChanged` | open its page |

Removed: `AcceptAndNext` (⌘Y), `RevertAndNext` (⌥⌘Z), `SwitchLayout` (⇧⌘V), the review's
`ToggleChange` (Space), `Merge` (⌘⇧↵), and the `studio.review_layout` setting; in round 4,
`Accept` (A), `ClearDecision` (U, now `MarkNotLookedAt`), `AcceptType` and `AcceptBranch` (⇧A and
⌥A, now `MarkTypeLookedAt` and `MarkBranchLookedAt`), none of which had shipped.

## Decisions

| Decision | Rejected alternatives | Why |
|---|---|---|
| Reject writes an undo on the branch, then merges | (a) A merge that leaves changes out; (b) merge everything, then revert on the target; (c) replay the accepted changes on a new branch from the target and merge that; (d) undo on a scratch branch forked from the reviewed head, leaving the author's branch alone | (a) the engine has none (E64). (b) writes the rejected changes into the target's history, for every reader to see, and its undo can fail after the merge landed. (c) loses each change's commit and author, gives unkeyed relationships new ids, and is a second copy of every write. (d) is atomic for the author's branch but adds a branch per review and a second merge source, and still two commits; spec 008 already fixes in place on the reviewed branch. The undo relies on the engine's row comparison, which is checked (What exists today) |
| An undo is deletes first, then restores, each packed into as few writes as the server's bounds take, in one bound chain (2026-12-08; two commits before) | One commit; one commit per change; refuse an undo past one write | A mutation cannot mix deletes with inserts and updates (E25). Deletes first is the order a `@card(..1)` move back needs. One commit per change would publish as many commits as rejections and stop part way more often. One write per kind failed at 308 rows (an expression deeper than 256 levels) and could not be sent at 50,000 (25 MB against a 1 MiB body); refusing would leave big branches with no Reject. The chain keeps the head binding: no other writer comes between its commits |
| Decisions closed under dependencies when made | Check at Finish and refuse; let the server refuse the write | The illegal state (an accepted relationship whose new end is rejected) is never held, so the footer's counts are what will happen; the server's refusal would come after the deletes landed |
| A conflict is one leaf | Per property, as a changed node is | The merge compares whole rows: a row with any change of the branch's left still conflicts |
| Keeping the branch's side of a conflict waits for step 2 | Write the branch's row to the target before the merge now | It is a write to the target outside the merge, two commits on main that are not atomic with the merge; it needs the target's values read to bind it (E53 would give them) and its own confirmation. Reject resolves every conflict today |
| Bookkeeping by a table of names on `DateTime` properties | Every changed property a leaf; any `DateTime`; a setting; an annotation | Deciding `updatedAt` alone is meaningless, and a node whose real changes are all rejected but whose `updatedAt` stays still merges and may conflict. Any `DateTime` would hide real dates (`resolved_at`, `due_on`). A setting is machinery for a table. An annotation is the right form and is the engine's to define (E65) |
| One layout: outline and record | Keep Feed and Split | The record shows the whole entity, which a feed of cards cannot without being long; the outline is the three levels the person asked for. One layout is less to read and to keep |
| Type rows without spec 033's Existing and New sections | Keep the sections | The type row's counts say "+1 ~2"; the sections split one type into two rows to decide |
| Decisions live in the review tab | Persist them with the window; in the session's drafts | A first slice; persisting is step 3. The session's drafts are values to write, these are verdicts on someone else's writes |
| One action whose label says what happens | Accept all and Merge as separate buttons | The person asked for one smooth path; the label is the summary in a line |
| The summary takes the footer's place while it is open (2026-12-11) | (a) The footer stays, its action turned into the confirm, the steps in a strip above it; (b) both stay, the footer's action dimmed or outlined; (c) a modal dialog | The person found two Merge buttons, one over the other, and could not tell which acted. (a) keeps the progress, Next unseen and the checkbox on screen while none of them acts (the checkbox was disabled and N unbound while the summary was open): controls that do nothing in this step. (b) still draws two merges. (c) hides the change the person may want to look at again, and is a second surface for one step. In the footer's place the bar under the changes is one step at a time: deciding, then confirming, running and done. What the footer said that the step needs moves into the summary: the unseen count (its own line), the conflicts kept (the undo's words), the delete-after-merge choice (the merge step's words, either way). The controls swapping under the pointer is a double-click hazard the separate strip did not have, in both directions; the bar takes no later press of a multiple click begun on a bar drawn otherwise (2026-12-14) |
| What the bar holds is one value, `finish::FinishBar`, from one function of the view's state (2026-12-14) | Draw the footer or the summary by branching on `finishing` in the renderer, and guard each key and button by its own check | Separate checks drifted: the confirm stayed enabled for a branch since deleted while `confirm_finish` silently refused, and the test of "one merge" read drawn elements by debug selector, which only debug builds record. One value makes two merges unrepresentable, draws the reason beside a disabled confirm, registers ↵ only where it runs, and is what the test asks, in every build profile |
| The deletion after a merge is decided when the summary is made, and held in its merge step (2026-12-14) | Read the checkbox and what the credential may do when the merge is sent | Read twice, the summary could say "and keep feature" and the merge delete it: a 403 elsewhere drops what the credential may do between the two reads, and the checked default then wins. Held once, the words and the request cannot disagree; the server may still refuse the deletion, which the step reports |
| A summary records the footer plan it was made from, a count moved by every change to the digest or the dry run, and is the bar only while that count is current (2026-12-15) | (a) Close the summary at each place that changes the dry run's answer; (b) work the plan out again in the summary when the dry run lands; (c) keep the fold's identity alone, as before | (a) is the instance, not the class: the dry run's answer is set in seven places and the digest worked out from five, and the one that follows the conflicts shown (the frame) had no close. (b) changes what the person was asked to confirm while they read it, and a Delete can become a merge under the pointer. (c) misses every change of plan that keeps the fold, which is how the stale Delete happened. One count from the two functions that write the plan's inputs (`refresh_digest`, `set_preview`) leaves no write that can skip it, and `finish_bar` cannot show a summary of an old plan |
| A button lays out its key in every state and hides it while the key is not taken; the bar reads its keys in the context the frame sets (2026-12-15) | (a) Leave the key out while it is not taken, as before; (b) a fixed least width for the confirm; (c) show the key greyed while it is not taken | (a) widened the confirm by the key once it was taken, and moved Cancel. (b) is a number to keep in step with each label, font and platform's key. (c) shows a key that does nothing; Studio shows a key only where it runs. Zed's `KeyBinding::for_action_in` reads the frame before's key context, so a summary's first frame found neither ↵ nor Esc (the 2026-12-11 headless snapshots drew Cancel and Merge without them) and the next frame widened both: hidden but laid out alone would still move. The record's Edit and the text editor's Save leave their key out when it is not taken, as the bar did; they are outside the bar and wait for the next change there |
| A row shows only its exceptions (round 4) | A mark on every row (○ ✓ – ✕), the kind's glyph on every row, a Whole branch row | The person found the outline crowded. An untouched change is merged, so untouched is the default and looks plain; each fact is said once (totals in the header, a kind by the type's count unless its type mixes kinds); actions show only where the person works (the row hovered or selected, the context menus, the keys) |
| Looked at is not a decision, and comes from opening a change (round 4) | Accept as a "looked at" verdict; a separate Mark seen button | Accept read as approval, and a verdict joined the dependency rules: accepting a relationship took back its end's rejection. Looking constrains nothing, so it is a second set beside the rejections, and opening a change is the look, as reading a message marks it read; U takes it back |
| The entity the review opens on is looked at (round 4) | Only a change the person moved to | The record shows it whole; leaving it unseen while it is read would count it unseen in the summary. Folding or filtering the selection away shows another, which is looked at too |
| A removed entity is not struck through (round 4) | Strike-through for removed, as before | Strike-through now says rejected; a removed entity under a mixed type has its − glyph, under a uniform type its type's count says "−2" |
| An undecided change is merged (2026-12-07) | Every change decided before merging (the first slice's "Decide N more"); unseen changes held back | The person asked to merge without deciding everything up front: review finds the exceptions. Held back, an unseen change would need a third fate the merge has no form for; merged, it is what the branch already holds. The summary says how many go in unseen |
| An open conflict keeps the target's version | Block the merge until each is rejected | The person asked never to overwrite main silently and to merge without deciding first; keeping the target's version is the only side Studio can take today (step 2), and the label and summary say so |
| A summary holds its fold and head | Check the head at each call site that sends | One place cannot drift: a read again, a credential or another writer cannot hand a plan a head it was not made from (review of #205) |
| No decision after this review's own writes until it is read again | Let decisions go on over the old fold | An undo that landed before the merge failed changed what the fold describes; accepting a node it removed would merge a branch without it (review of #205) |
| An unkeyed relationship's removal or change is not undone | Insert it again under a new id (spec 008's Revert) | A merge matches rows by id: the new one is another relationship to it, and the old one stays removed; a `.gq` insert cannot supply the id (review of #205) |

## Deferred

Steps of this plan:

1. **Step 1 (built)**: the words, the draft and its closure, the outline, the whole record with
   unchanged properties and relationships, the footer action, the summary, the undo and merge,
   the keys; Feed, Split, Mark reviewed and per-change Revert removed.
2. **Step 2: conflicts with three values and keeping the branch's.** Read each conflicting entity at the
   target's head (`builder::nodes_fields_by_id`, `edges_of`) and show its properties as three
   values, "At the fork", "main now", "This branch", the differing ones first. Keeping the branch's writes the
   branch's row to the target before the merge, bound to the target's head and to each value
   read, as the summary's first step ("Write this branch's version of 2 conflicting entities to
   main, bound to main at 8F6WX93."). E53 and E63 would make it one read and one merge.
3. **Step 3: the draft kept with the window** (the tab's saved data, by leaf key), and a
   type row's own record (its entities' leaves in one table) for deciding a large type without
   opening each entity.

Engine changes ([spec 012](../012-omnigraph-engine-changes/plan.md),
[index](../../docs/deferred-engine-changes.md)):

- **E25** one mutation that adds and removes: an undo in one commit.
- **E53** a conflict's base, source and target images: step 2's three values in one read.
- **E63** a merge that takes a side per conflict: keeping the branch's side of a conflict without a write to the
  target first.
- **E64** a merge that leaves changes out (a list of entity ids, or properties, to keep at the
  target's version): Reject without writing to the author's branch.
- **E65** an annotation for a property the writer maintains (`updatedAt`): bookkeeping from the
  schema rather than a table of names.
- E28 (a merge bound to the source head) as spec 008.

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-12-05 | A row the branch holds as at the merge base merges as the target holds it; a conflict is whole rows that differ | Omnigraph `v0.17.1` and `v0.18.0` `crates/omnigraph/src/exec/merge.rs` `run_three_way_classification` (`source_changed = !rows_equal(source, base)`, the target's row when unchanged; a conflict only when both changed and differ) | As the design assumes: Reject is an undo to the merge base, and a conflict's leaves are decided together |
| 2026-12-05 | An undo is at most two commits | Omnigraph `docs/user/mutations/index.md` at `v0.18.0` ("cannot mix inserts or updates with deletes"; one mutation, one commit) | Deletes, then restores and updates |
| 2026-12-05 | The undo's writes compile and count what they must affect | `graph_store` `fixes::tests::an_undo_is_the_deletes_then_the_restores`, `a_changed_relationship_undoes_as_a_delete_and_an_insert` (each part type-checked by `omnigraph-compiler` against the dev schema) | Pass: one `delete` per type in the first, inserts and one bound `update` per type in the second; a rejected property alone is set back, the others left; a keyless removed node is refused naming it |
| 2026-12-05 | Decisions stay a graph, a conflict is whole and only rejected, bookkeeping follows its entity, and decisions survive a read again | `review` `decisions::tests` (7) | Pass: accepting a new relationship accepts its new ends, rejecting an end rejects it; restoring a removed relationship restores its removed end; a row toggles; a conflicting node of two leaves is one conflict to resolve; `updatedAt` is set back only when every other leaf is rejected; a decision is kept by `mark_of` and is open again when the change moved |
| 2026-12-05 | Nothing is written until the summary is confirmed; then the deletes go bound to the reviewed head, the restores to the commit before, and the merge after both | `review` `rejected_changes_are_undone_on_the_branch_then_the_rest_merges` (a fake server whose merge base follows the writes) | Pass: no `/mutate` and no merge while deciding or with the summary open; `If-Graph-Commit` f3 then r1; the merge after the last write; every step Done |
| 2026-12-05 | An undo that does not land stops the run and keeps the draft | `review` `an_undo_that_does_not_land_stops_the_merge` (412, and a write affecting fewer nodes than named), `a_refresh_while_the_undo_is_out_does_not_send_it_again` | Pass: one write, no merge, the step says why, the draft unchanged; a second confirm and a Refresh while out send nothing more |
| 2026-12-05 | The keys decide at three levels and the footer's action is offered only when it can run | `review` `the_keys_decide_an_entity_its_type_and_the_branch`, `merge_is_offered_only_while_it_can_run`, `a_merge_the_credential_may_not_make_is_not_offered`, `a_change_the_credential_may_not_make_is_not_offered`, `a_review_of_one_commit_takes_no_decisions` | Pass |
| 2026-12-05 | The whole flow against a real server | `script/dev-server` (Omnigraph `0.16.0`), branch `review-demo` made by a script: Person p-900000 and Company company-90000 added with `WorksAt` and `Knows`, person-000001 and person-000002 retitled, company-00004 moved city, a `WorksAt` of person-000000 removed, company-00024 removed with its 10 relationships; main retitling person-000002 and moving company-00004 after the fork (two `divergent_update` conflicts). Offscreen snapshots (`crates/studio/examples/snapshot.rs`, 1440×900): Reject both conflicts (N, X), Reject Lamport Group's removal, Accept the Company type (⇧A), Accept the rest (⌥A), ⌘↵, ↵ | The footer read "Resolve 2 conflicts", then "Decide 6 more", then "Merge 7 accepted · undo 14 rejected"; the summary "put 13 entities back as at the fork, bound to the head you reviewed"; confirmed, one undo commit, the merge confirmed in main's history, the branch deleted. Main then held company-00024 and its relationships (216 `WorksAt`, 40 `Owns`, as the seed), Grace Allen's and Turing AI's values as main had set them, and the accepted additions |

| 2026-12-07 | An undecided change is merged; a rejection undoes; nothing landing deletes; an open conflict keeps the target's version | `review` `decisions::tests::an_undecided_change_is_merged`, `a_conflict_keeps_the_targets_version_whatever_was_accepted_before`; `the_keys_decide_an_entity_its_type_and_the_branch` (keys against the labels); `rejected_changes_are_undone_on_the_branch_then_the_rest_merges` (the summary's unseen clause) | Pass: "Merge into main · 7 changes" with nothing decided, "Merge 6 · undo 1 rejected", Delete when all is rejected, "Merge 3 · undo 1 rejected · keep main's version of 2 conflicts"; "Merge 1 change into main, 1 of which you haven't looked at, then delete feature." |
| 2026-12-07 | A summary runs only as the plan of the review it was made from | `review` `a_summary_closes_when_its_review_is_read_again` (read again, another writer's head seen, a new credential), `a_branch_is_deleted_only_at_the_head_reviewed` (another writer's f9 after the summary opened), `an_undo_that_does_not_land_stops_the_merge` (after an undo that committed short, accepting p1 changes nothing and Finish is refused) | Pass. Before: a read again replaced the head the open summary's undo would bind to; a deletion went by name; after a partial run the old fold took decisions |
| 2026-12-07 | Dependencies follow the ends each image names, across the fold | `review` `decisions::tests::a_moved_relationship_needs_the_ends_it_moved_between`, `a_one_target_move_pairs_across_the_outline` | Pass. Before, a relationship moved under its id to an added node could be accepted with the node rejected, and a one-target pair shown on two entities was not related |
| 2026-12-07 | The undo refuses what it cannot put back as the fork held it, and puts a keyed relationship back in place | `graph_store` `fixes::tests::an_unkeyed_relationship_is_not_put_back_under_a_new_id`, `a_rejected_property_is_never_skipped`, `a_changed_keyed_relationship_is_put_back_in_place`, `renaming_respects_whole_names` (one-pass parameter renaming); Omnigraph `docs/user/mutations/index.md` at `v0.18.0` ("Inserting a node or edge with `@key` is an upsert by its derived id"; an unkeyed insert takes a generated or supplied id, which a `.gq` insert cannot supply) | Pass |
| 2026-12-07 | What is shown and reached is what is counted | `review` `a_conflict_no_change_stands_for_blocks_finish`, `a_branch_that_changes_nothing_in_the_end_still_merges`, `next_unseen_reaches_a_change_the_filter_hides`, `the_keys_decide_one_property_of_an_entity`, `every_changed_relationship_is_left_out_of_the_unchanged_ones`, `relationships_are_read_once_a_schema_is_there_and_a_partial_read_says_so` | Pass |
| 2026-12-07 | The reader's place is kept by row identity | `review` `a_change_above_the_view_leaves_the_top_row_in_place` (a type of 8 folded above the top row, a branch and a type decision; then the top row filtered out) | Pass: the same entity at the top, 4 px into it; gone, the one before it. Before, the index was kept, and folding the type above put another row there |
| 2026-12-08 | A review of up to 50,000 changes stays within a frame or two on the main thread | Dense graph (`script/dense-server` with `--as act-dev` for Omnigraph `0.17.1`), branches made by a script of wide updates (three properties, one 60 words), added Mentions with `FoundIn`, added `Cites`, removed Mentions and 10 Persons renamed on main: `big-1k`, `big-10k`, `big-18k` and `big-50k`, whose footers count 1,726, 16,851, 30,259 and 77,983 changes (the last about 47,000 folded changes, under the cap). `crates/studio/examples/snapshot.rs` `block:` and `measure:` steps, release-fast build, 1440×900, on a 2-core box; `finish_load` traced by hand at 18k and 47k | Open: the main thread's part 6.2 ms at 18k and 5.2 ms at 47k (12 and 32–38 ms with the order and the second layout on the main thread). Whole-branch reject, second time: 6.4 / 11.0 / 12.2 / 15.8 ms (7.0 / 43.8 / 121.7 ms, and refused at 47k as partial, before). Accept all: 9.0 / 10.0 / 11.1 / 14.6 ms (8.3 / 50.3 / 137.5 ms). A type: 6.9–11.8 ms. N: 16.8–24.1 ms, of which the review's own 1.6 ms at 47k; the rest is GPUI's dispatch, 10–16 ms at 1k too. Scroll frame median 5.8–6.2 ms and at rest 4.3–4.6 ms at every size. Memory after open 417 / 441 / 466 / 556 MB, peak 639 MB at 47k |
| 2026-12-08 | Deciding is linear | `review` `big_branch_instrument` (ignored; `cargo test --profile release-fast -p review --lib big_branch_instrument -- --ignored --nocapture`), a dense-shaped fold of 1k–50k | At 50k (43,500 changes, 78,500 leaves): groups 158 ms, leaves 75 ms (both off the main thread), reject all 8.6 ms, accept all 7.5 ms (918 ms before the one reach), a type 1.4 ms |
| 2026-12-08 | A fold above the top row costs no copy of the names | `review` `big_outline_instrument` (ignored), every type open | 50,003 rows: 10 ms (32 ms keyed by owned names); 10,004 rows: 1.1 ms |
| 2026-12-08 | The undo fits the server and stays bound | Probes against Omnigraph `0.17.1` (body, depth, per-type and statement bounds above); `graph_store` `fixes::tests::a_big_undo_is_split_into_writes_the_server_takes` (10,000 updates, 3,000 added nodes, 3,000 relationships, every write within `WriteBounds::SERVER`, and within tight bounds); `big_branch_instrument` | At 50k: 80 writes, the largest 165 KB, no `and`, built in 215 ms off the main thread. Before: one write per kind, refused by the server at 308 rows ("deeper than 256 levels"), 25 MB at 50k |
| 2026-12-08 | A big undo and merge land on a real server | Dense server, branches `undo-10k` (14,491 changes) and `undo-30k` (43,494 changes) made without removed Mentions; snapshot steps: N, reject the whole branch, accept the Topic type, Finish, confirm | 10k: deletes in 1 commit bound to the reviewed head, restores in 13 each bound to the one before, merged; main's merge commit changed 308 Topic rows and nothing else. 30k: 3 + 39 commits, merged; main gained 926 Topic updates only. The 10 conflicting Persons kept main's names |
| 2026-12-08 | A type table on a 47k branch | Snapshot `block:studio_graph::OpenType` Mention on `big-50k`, `measure:60,scroll=40` | Its diff is now read whole (50,000 cap, with the review's): scroll median 5.7 ms as before, 508 MB after open (475 MB reading 20,000) |
| 2026-12-08 | Round 4: a row shows only its exceptions, and says them in words | `review` `a_row_shows_only_its_exceptions` (the reject control's four states, a review that decides nothing, uniform and mixed counts and glyphs, `mark_words`) | Pass |
| 2026-12-08 | Round 4: looking is apart from rejecting, and comes from opening a change | `review` `decisions::tests` (a look takes no rejection back; a rejection is a look while it stands; looks kept by key across a read), `the_keys_look_and_reject_at_each_level` (the entity opened on, J, K, N, U, X twice, ⇧X, ⌥X, ⇧A, ⌥A, ⌘↵, Esc; nothing written), `the_keys_decide_one_property_of_an_entity` (] and [ with X and U), `the_menus_reject_and_look_at_rows_types_and_the_branch` (each row's, each type's and the header's entries, run as the menus run them; a row clicked is looked at) | Pass |
| 2026-12-08 | Round 4: a key that looks at a change draws the outline no more often than one that does not | `review` `a_key_that_looks_at_a_change_draws_the_outline_once` (`docs/drawing.md`) | Pass: the digest follows the look in place, none worked out again |
| 2026-12-08 | Round 4 keeps the big-branch numbers | `big-50k` (77,983 changes as the footer counts them), the round-3 build (79550b0) and this one, each twice on the same box, the scenario with J twice added; `big_branch_instrument`, `big_outline_instrument` | Whole-branch reject (second press) 14–16 ms (26–31 ms with round 3's on the same box); Mark all looked at 9–13 ms (Accept all 26–30 ms); a type 0.4–0.5 ms (26–27 ms); Finish 7–15 ms (21–22 ms); J 10–15 ms (12–18 ms); scroll frame median 6.4 ms (6.7–7.8 ms); memory after open 556–558 MB (556–558 MB); open's combined work 297–351 ms (352–430 ms). In process at 50k: reject all 2.5 ms (8.6), look at all 1.4 ms, a fold over 50,002 open rows 6–7 ms (10). One probe of each of the draft's two sets a leaf, hashed with Fx |
| 2026-12-08 | Round 4 frames | `crates/studio/examples/snapshot.rs` against `script/dev-server` (Omnigraph `0.17.1`): `review-uniform` (4 Companies changed, 3 Persons added), `review-demo` (mixed types, two conflicts; Lamport Group and Theo Brandt rejected, a conflict row hovered), the header's ⋯ menu, a type's and an entity's context menu; the same with the round-3 build | As the Outline section says |
| 2026-12-08 | The footer's action names only the act and what goes in; the progress beside it says what is rejected and what keeps main's version, and the accessible description all of it | `review` `decisions::tests::an_undecided_change_is_merged`, `a_conflict_keeps_the_targets_version_whatever_was_looked_at_before`, `a_label_groups_its_counts`, `a_label_names_only_what_goes_in`; `the_keys_look_and_reject_at_each_level` (the progress with one and with every change rejected). Offscreen snapshots (`crates/studio/examples/snapshot.rs`, 1440×900) against `script/dev-server` (Omnigraph `0.16.0`): `review-clean` (3 Companies moved city, 4 Persons retitled, 2 added) and `review-conflicts` (the same, with main retitling person-000002 and moving company-00004 after the fork), before and after | Pass: "Merge 9 changes" with nothing decided; "2 of 9 looked at · 2 rejected" beside "Merge 7 changes"; "4 of 9 looked at · 1 rejected · 2 conflicts keep main's version" beside "Merge 6 changes"; "9 of 9 looked at · 9 rejected" beside "Delete branch" |
| 2026-12-08 | Four visual defects in the review, each fixed in the design system | `studio_ui` `ds::button::tests::rows_keep_apart_and_selection_outweighs_hover` (two `ds::list_row`s `space::ROW_GAP` apart; selection's alpha at least 1.5× hover's) and `a_lead_is_centred_on_the_first_line_of_its_name` (the lead's middle within 0.5 px of the name's at 16 and 22 px rems, with a value three lines tall). Offscreen snapshots (`crates/studio/examples/snapshot.rs`, 1440×900) against `script/dev-server` (Omnigraph `0.16.0`), `review-clean`, before (541b7b2) and after: Turing AI selected with Berners-Lee Labs below it hovered; Turing AI rejected; Donald Dijkstra, whose title wraps | Before: the selected and hovered outline rows were 4.7 % and 2.9 % of one grey and touched; the property dot sat on a fixed 6 px offset; the header read "✕ Rejected X" with the key at Zed's 14 px beside a 12 px label; the footer mixed 10 px status text with 12 px labels and 14 px keys. After: selection at the theme's selection grey (7.8 %) over hover's 2.9 %, 2 px apart; the dot is centred on the name's line and stays on the first line of a wrapped value; "Rejected X" and "Edit ↵"; the footer's text at 12 px and its keys at 11 px |
| 2026-12-11 | The review offers one merge (or delete) at a time: the summary in the footer's place; a double click on the action confirms nothing; the keys still open, close and confirm | `review` `the_review_offers_one_merge_at_a_time` (the drawn action and confirm by debug selector; a double click at the action's right end, which the confirm then covers; ⌘↵, Esc, ↵). On main's drawing it fails with both drawn, `(true, true)`; without `finish::second_click`, at "a double click confirms nothing". Offscreen snapshots (`crates/studio/examples/snapshot.rs`, 1440×900, Linux headless) against `script/dev-server` (Omnigraph `0.18.1`), branch `review-demo` (2 Persons retitled, 1 Company moved city, 1 Person and 1 Company added) and a branch per merged run, light and dark, before (`origin/main`, ffd49ff) and after: at rest, ⌘↵, ↵ while the merge runs, and done | Pass. Before: the summary's filled Merge over the footer's filled "Merge 5 changes"; while the merge ran, the footer's progress, Next unseen, checkbox and action stayed under the running summary, the action cut off at the window's edge. After: the summary alone in the footer's place, its Merge at the bottom right; running and done, the summary alone, then Close. In both, the Linux headless snapshot draws Cancel, Merge and Edit without their keys (↵, Esc), while Close shows Esc: not changed here |
| 2026-12-14 | A review of #225 found four defects; each fixed so the wrong state cannot be made (Corrections) | `review` `the_review_offers_one_merge_at_a_time` (asks `finish_bar` and the registered keys: the footer at rest, the summary alone with ⌘↵, the footer after Esc, the summary alone with its confirm gone after ↵); `a_double_click_acts_once_on_the_bar_it_started_on` (pointer events at the bar's bottom right, and at Cancel, found by single presses from the left: opening, the second press confirms nothing; closing, it neither opens the summary again nor clears the checkbox; a single press after each reaches the control there); `a_press_after_a_swap_is_taken_from_the_next_sequence_on` (`BarGuard` alone); `a_summary_of_a_branch_deleted_since_cannot_be_confirmed` (the branch list loses `feature` with the summary open: confirm `Refused("feature was deleted")`, ↵ not registered, a ↵ already on its way sends nothing); `a_merge_deletes_the_branch_only_as_its_summary_said` (access refusing `branch_delete`, then a 403 on another branch and a failing read again: the summary said keep, the request sends no deletion; access allowing it and a server that keeps the branch: the step says it was not deleted). Run with `cargo test -p review` and `cargo test -p review --profile release-fast`. Each new test fails with its fix taken out: the merge re-reading the deletion sends `"delete_branch":true`; without the guard the second press confirms; a guard on opening alone lets the second press on Cancel open the summary again; a confirm not reading `decides_not` is `Summary(Offered)` | Pass in both profiles. Under `release-fast` one other test of the crate fails, on main too: `branches::tests::the_branches_button_marks_a_branch_besides_main` finds its dot by debug selector, which that profile does not record; not changed here |
| 2026-12-15 | A second review of #225 found two defects; each fixed so the wrong state cannot be made (Corrections) | `review` `a_summary_closes_when_the_dry_run_moves_its_plan` (both changes conflict, so the footer and the summary offer Delete branch; main moves and the dry run read again merges cleanly: the summary is closed, the footer offers "Merge 2 changes", ⌘↵ registered and ↵ not; confirmed, a dry run and a digest since leave the summary as `Sent`); `the_summarys_controls_stay_put_while_its_undo_is_made` (a rejection, ⌘↵, the summary's first frame drawn while its undo is made, then made: Cancel's and the confirm's bounds equal, from the row's own layout); `studio_ui` `ds::button::tests::a_hidden_key_keeps_its_place`. Run with `cargo test -p review -p studio_ui` and `cargo test -p review --profile release-fast`. Each fails with its fix taken out: without the basis, the bar is `Summary(Offered)` of "Delete branch" beside a footer plan of "Merge 2 changes"; with the waiting confirm leaving ↵ out, Cancel moves from x 1730 to 1687; with the keys read as `for_action_in` reads them, Cancel is 66 px wide in the first frame and 110 px in the next, Esc missing from the first. Offscreen snapshots (`crates/studio/examples/snapshot.rs`, 1440×900, Linux headless) against `script/dev-server` (Omnigraph `0.18.1`), before (`origin/main`, f5d7dde) and after: branch `stale-plan` (two people retitled, main retitling both otherwise after the fork), ⌃↵, then main given the branch's titles and its head polled; branch `keys-demo` (two people retitled), ⌃↵, then a hover that draws again | Pass in both profiles. Under `release-fast` `branches::tests::the_branches_button_marks_a_branch_besides_main` fails, on main too (debug selector), as on 2026-12-14. In the app, before: once main resolved the conflicts the record read "Changed on this branch" while the summary still offered Delete stale-plan; after: the summary closed and the footer offered "Merge 2 changes". The summary of `keys-demo` draws alike before and after; the moment its confirm widened lasts as long as the undo is made, a few milliseconds here, which a snapshot step, drawn once it settles, does not catch, so the test measures it. A first cut laid out every key in a slot of its own, and a button whose key is bound to nothing where it is drawn (the record's Reject while the summary is open) grew by the gap before it: Zed draws such a key as `display: none`. Only a hidden key takes a slot now, and the record's buttons draw as on main. Not changed here: the footer of a clean merge is wider than the review at 1440×900 on Linux, where ⌃↵ reads "Ctrl-Enter", and its action is cut off at the edge, on main too |

## Corrections

- 2026-12-15 · A second review of #225 found two defects. (1) An unconfirmed summary could
  show a stale plan. When the target moved, the dry run was read again and the conflicts shown
  changed the digest in the next frame, but the summary kept the plan it was made from: one
  that offered only Delete, because every change conflicted, still offered Delete once the
  target had resolved the conflicts and the draft would merge. Its confirm would have deleted
  the branch. A summary now records the footer plan it was made from (`plan_basis`, moved by
  every write of the digest or the dry run) and is the bar only while that plan is current;
  one not yet confirmed closes when it moves, and the footer shows the new plan. The fold's
  identity, which the confirm checked before, is part of it. (2) Controls moved under the
  pointer. While the undo was made, the disabled confirm left out its ↵; once made, ↵ appeared,
  the confirm widened and Cancel moved left, part of its old place then an enabled Merge. The
  summary's first frame also read its keys in the footer's key context, so Cancel and the
  confirm drew without Esc and ↵ there and widened in the next frame (what the 2026-12-11
  headless snapshots showed). Each button of the bar now lays out its key in every state,
  hidden while it is not taken (`ds::Button::key_visible`), and reads it in the context the
  frame sets (`ds::key_in_context`); the footer's action likewise.

- 2026-12-14 · A review of #225 found four defects in the summary taking the footer's place.
  (1) The summary built its "keep"/"delete" words from the checkbox and what the credential may
  do, and the merge read both again before sending; a 403 elsewhere drops what the credential
  may do, the checked default then won, and a summary that said "and keep feature" deleted it.
  The step now holds the deletion, decided once (`StepKind::Merge { delete }`), and `merge_at`
  takes it. (2) Only the confirm ignored a second press: a double click on Cancel closed the
  summary and its second press landed on the footer's action or checkbox. The guard is now on
  the whole bar, for any swap (`finish::BarGuard`). (3) Another writer deleting the branch while
  a summary was open left its confirm enabled, and `confirm_finish` silently did nothing. The
  confirm is now drawn from the same `decides_not` that gates the footer, disabled with its
  reason, and ↵ registered only while it runs. (4) The test of one merge read the drawn buttons
  by debug selector, which release builds do not record, so it failed under `--profile
  release-fast`. The bar is now a value from one function (`finish_bar`), which the test asks.

- 2026-12-11 · Two merge buttons. The summary was drawn above the footer, and the footer's
  filled action stayed on screen while it was open: "Merge" in the summary over "Merge 9
  changes" in the footer. The person said "merge page has sometimes two merge buttons? it's
  confusing UX". The summary now takes the footer's place (Design, Footer and Summary;
  Decisions). No other place on the review offers a merge: the header's ⋯ menu holds Reject all
  and Mark all looked at, the outline's and record's menus decide entities, and the merge banner
  under the header reports and offers only Refresh or Show conflicts. The sidebar's branch
  menu has its own "Merge into main" (spec 008), outside the review tab.

- 2026-12-08 · Round 4. The outline was crowded: a row could show a kind glyph, a count, a fold
  chevron, Accept and Reject on hover and a state mark at its end, under a Whole branch row with
  its own count and mark. Accept read as approval, and as a verdict it took part in the
  dependency rules. Rows now show only their exceptions; looking is its own set, set by opening
  a change; Accept and the Whole branch row are gone; their actions are in the ⋯ menu, the
  rows' context menus and the keys (The tab; Keys; Decisions).

- 2026-12-08 · Big branches. A branch past 20,000 changes was read-only: its review partial,
  every decision refused with "decide on a review that holds every change". At 18,000 a
  whole-branch decision held the main thread 120–140 ms, the draft's fates were worked out at
  every frame, and the undo was one write per kind, which the server refused at 308 rows. The
  cap is 50,000; what the draft comes to is worked out per decision; the outline's index is made
  off the main thread; the undo is split within measured server bounds in one bound chain; a
  partial review names the CLI merge and splitting the branch (Big branches; Validation log,
  2026-12-08). The summary and the footer wrote counts past 999 ungrouped ("Merge 1696",
  "4500 of which"); they group them, as Studio writes every count.

- 2026-12-07 · The first slice merged only once every leaf was decided ("Decide N more",
  "Resolve N conflicts"). The person asked to merge without deciding first; an undecided change
  is now merged (Design, The rule). An independent review of #205 found: the open summary bound
  its undo to whatever head the review held when confirmed, and a deletion went by name; after an
  undo landed and the merge failed, the old fold took decisions; a relationship moved under its
  id, and a one-target pair shown on two entities, were not related to their ends; an unkeyed
  relationship was put back under a new id, and a rejected property the fork's image lacked was
  skipped; a changed keyed relationship went back as a delete and an insert; a conflict accepted
  before the dry run counted as decided; a conflict naming no entity, and a fold with no change,
  were left out; one property could not be decided by key; N could not reach a filtered change;
  the unchanged relationships left in changed ones folded away, read nothing when the schema came
  late, and hid a group that failed; the undo was made on the main thread. Each is fixed (Design;
  Validation log, 2026-12-07).
