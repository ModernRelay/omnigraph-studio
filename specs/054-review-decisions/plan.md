# 054: Deciding a branch's changes, in context

Status: in progress · 2026-12-05 · step 1 built (`crates/review/src/decisions.rs`,
`crates/review/src/view.rs`, `graph_store::fixes::undo_queries`); steps 2 and 3 open (Deferred).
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
- A **decision** is Accept (it lands) or Reject (it does not). A leaf with neither is **open**.
- The **draft** is every decision made, kept in the review. Nothing is written while deciding.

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
 Review · History                                        [⎇ Since the fork ▾] [✦ Summarize]
 ops/update-action-items → main
 3 commits by act-agent · main at FNAMHAFS
┌──────────────────────────────┬─────────────────────────────────────────────────────────────┐
│ [Filter changes            ] │ ▣ Task · Changed on this branch                [✕ Reject X] │
│ ⑂ Whole branch       9   ◐   │ Collect Maya's NY IT-2104 …                    [✓ Accept A] │
│ ▣ Task       ~2      ⚠   ✓✕  │ task-collect-maya-ny-it-2104-20261119                [Edit] │
│   ! Send Fynn the merch …  ⚠ │ PROPERTIES                                                  │
│   ~ Collect Maya's NY …    ✓ │ ● status     next → done                               ✓ ✕ │
│ ▣ Artifact   +1          ○   │ ● brief      − Collect New York Form IT-2104 (Employee…     │
│   + Maya Central verif…    ○ │              + Collect New York Form IT-2104 from Maya…     │
│ ▣ Person     ~1          ✕   │   priority   high                                           │
│   ~ Maya Okafor            ✕ │   due_on     2026-12-15                                     │
│                              │   ▸ updatedAt changed with the edit                         │
│                              │ RELATIONSHIPS                                               │
│                              │ ● from       → Maya Central verification   Artifact  new ✓ ✕│
│                              │   about      → Maya Okafor                 Person           │
├──────────────────────────────┴─────────────────────────────────────────────────────────────┤
│ ▬▬▬▬▬▬░░░  5 of 9 decided · 1 conflict      ☑ Delete the branch after merging  [Resolve 1 conflict  N] │
└────────────────────────────────────────────────────────────────────────────────────────────┘
```

- **Header**: the view strip, then at its end the scope chip and Summarize (spec 019); the
  heading "branch → target"; one meta line, who made it ("3 commits by act-agent") and the fork
  ("main at FNAMHAFS"). The summary line by type, the search pill and the Feed | Split switch
  leave the header: the outline's type rows say the counts, and the filter is the outline's.
  Notices (partial read, capped commits, newer data, the head the undo moved, the merge's
  outcome) stay as `ds::callout` strips under it (spec 008).
- **Outline** (left, 300 pt, a virtualized list of 28 pt rows): the filter field ("Filter
  changes"; spec 008's search, which matches ids, types and values), then
  - **Whole branch**: its leaf count and mark;
  - one row per **type** the branch changed, nodes then relationships whose type the schema
    lacks: its swatch, its name, its counts ("+1 ~2 −1") and mark; a click folds its entities
    away and back; a type of more than 50 entities starts folded when the branch has other types
    (spec 033's `FOLD_PAST`);
  - under it, one row per **entity**: its kind mark (+ ~ −, ! for a conflict, · for a node
    standing only for its relationships), its name, and its mark. Spec 008's "existing first,
    then new" order holds inside each type; the sections themselves go, since the type rows
    carry the counts.
  - **Marks**, at each row's end: accepted (check, Created colour), rejected (cross, Deleted
    colour), partly decided (a dash, muted), open (a hollow ring, muted), and a conflict mark
    (Conflict colour) while any conflict under the row is open. The word is the mark's tooltip,
    so it never rests on colour alone. On hover or selection the mark gives way to two icon
    buttons, Accept and Reject, with their keys in their tooltips.
- **Record** (right): the selected entity, whole:
  - its type's swatch and name, its kind in words ("Changed on this branch", "New on this
    branch", "Removed on this branch", "Conflicts with main"), its name as the heading and its id;
    at the right Reject (X) and Accept (A), each toggled on when the entity is so decided, then
    Edit (↵, spec 008) and Open (O, the node's page where the review reads it).
  - **Properties**: every property of the entity in schema order, in a framed table. An
    unchanged one reads its value, muted. A changed one has a dot of its kind before its name and
    reads before → after (`studio_ui::property_body`: one line when short, the lines and words
    that changed for a long text, a list's gains and losses); each is a leaf with Accept and
    Reject at its end on hover, and its decision's mark. An added node's values read as values
    with a dot of the added colour, a removed node's muted with the removed colour's; the node is
    the leaf, and a line under the table says what each verdict does ("Accept removes it; Reject
    puts it back on the branch."). Bookkeeping rows fold into one line (above).
  - **Relationships**: first the relationships the branch changed with this entity as an end,
    each a leaf ("works at → Lumen Labs  Company  new"), decided here or at the other end, the
    same leaf either way; then the unchanged ones, read at the reviewed head (a removed node's at
    the fork), muted, at most 20 per relationship group, the group then saying "and more: open
    the node's page". Until they are read the section says "Reading relationships…"; a read that
    fails says so and the changed ones still show.
  - A conflict says what each side did in a line under its header: "Changed on main too since
    the fork. Reject keeps main's version." (`conflicts::conflict_wording`).
- **Footer**: a bar of accepted and rejected leaves over all leaves, "5 of 9 decided · 1
  conflict open" (a conflict rejected is resolved), and what the dry run says ("Merges cleanly
  into main"); "Delete the branch after merging" (spec 008) while a merge is what Finish does; and
  **one action**, its label saying what will happen:

  | Draft | Label | Key | Does |
  |---|---|---|---|
  | a conflict is open (counted by entity) | Resolve 1 conflict | N | selects the next open conflict |
  | a leaf is open | Decide 4 more | N | selects the next entity with an open leaf |
  | every leaf rejected | Delete branch | ⌘↵ | opens the summary |
  | every leaf accepted | Merge into main | ⌘↵ | opens the summary |
  | some of each | Merge 6 accepted · undo 3 rejected | ⌘↵ | opens the summary |

  It is disabled, saying why, whenever spec 008's Merge would be (a merge out or unsettled, a
  fix out, a review not read, a review of one commit, the credential), and for Delete branch
  when the credential may not delete it.
- **Summary** (a strip above the footer, opened by ⌘↵ or the action): its title ("Merge into
  main" or "Delete the branch"), the numbered steps, Cancel (esc) and the primary button (↵):
  1. "Undo 3 rejected changes on ops/update-action-items, in 2 commits bound to the head you
     reviewed (FNAMHAFS)." (one commit when the undo holds only deletes or only restores)
  2. "Merge ops/update-action-items into main: 6 accepted changes."
  3. "Delete ops/update-action-items." (when checked)

  or, for Delete branch: "Delete ops/update-action-items. Its 3 commits are not in main and
  are lost; this cannot be undone." While it runs, each step shows its state (waiting, a
  spinner, a check, or what went wrong), and the summary stays until the person closes it. The
  draft stays after any step that does not land.

### What Accept and Reject write

- **Accept** writes nothing of its own: an accepted change is on the branch and the merge takes
  it.
- **Reject** is an **undo on the branch before the merge**: the rejected leaves are put back to
  their merge-base image on the branch, in at most two commits bound to the reviewed head, and
  the merge that follows takes the rest. Because the merge compares rows to the merge base, an
  undone entity merges as the target holds it, including whatever the target changed meanwhile.
  `graph_store::fixes::undo_queries(schema, folded, rejected)` makes the writes:
  - **Deletes**, one mutation: each rejected added node (`delete_nodes`, its relationships with
    it), each rejected added relationship (`delete_edges`), and the old half of a rejected changed
    relationship.
  - **Restores**, one mutation after it: each rejected removed node inserted again with its
    merge-base values (a node without a key cannot be: it would return under a new id, and the
    summary says so and cannot be confirmed: "A rejected change cannot be undone on feature: …
    Accept it, or reject everything to delete the branch."; a Blob or Vector value the same way), each rejected removed relationship inserted again between its
    merge-base ends (an unkeyed one under a new id, as spec 008's Revert), each rejected changed
    relationship's merge-base version, and every rejected property set back, one `update` per
    node bound to every value the review read (`update_rows`), with the node's bookkeeping
    properties too when every leaf of the node is rejected.
  - Each is a fix in spec 008's queue: sent once, bound by `/mutate/if-graph-commit` to the
    reviewed head and then to the commit the one before it left; the restores are sent only once
    the deletes land. A write that affects fewer entities than it names (a value changed since)
    stops the run: "Not everything was undone: the branch changed since it was read. Refresh."
- **Merge** then runs as spec 008's Merge does, checking the branch head is the commit the undo
  left, with `delete_branch` as checked.
- **Delete branch** (every leaf rejected) deletes the branch and writes nothing to the target,
  as spec 008's delete does.
- A **conflict** rejected is undone like any change: the branch's row goes back to the merge
  base and the merge takes the target's. A conflict accepted would keep the branch's version; the
  merge can do that only once the target holds the same row, which means a write to the target
  before the merge (step 2, below). Until then Accept on a conflict is disabled: "Keeping this
  branch's version needs it written to main before the merge, which Studio does not do yet.
  Reject keeps main's, or edit the branch." Accept on a type or the branch leaves conflicts
  open.

### Partial acceptance stays a graph

Decisions are closed under the dependencies between leaves when they are made
(`Draft::decide`), so the draft never holds a state whose undo or merge would leave a
relationship without an end:

| Leaf | Depends on | Rule |
|---|---|---|
| a relationship the branch added | each end the branch added | accepting it accepts those ends; rejecting an end rejects it |
| a relationship the branch removed | each end the branch removed | rejecting it (restoring it) rejects those ends' removal; accepting an end's removal accepts it |
| a relationship moved to another end (`@card(..1)`, spec 008) | its other half | rejecting the removal rejects the addition; accepting the addition accepts the removal |
| a conflicting entity's leaves | each other | decided together |

Deciding a row decides its open leaves, or all of them when none is open; deciding a row whose
leaves are all already so decided clears them (the prototype's toggle). U clears the selected
entity. Clearing does not cascade: an open leaf never makes the draft invalid, and Finish waits
for every leaf to be decided.

### Snapshot pins and keeping the draft

- A decision is kept by the leaf and what its change does (spec 008's reviewed mark, `mark_of`,
  and the property's name), across Refresh, a scope change, a regroup and a new credential: an
  entity changed again since is open again. Decisions live in the review tab and go with it.
- A review of one commit shows the commit read-only: no marks, no decision buttons, no footer
  action ("Review all of feature's commits to decide on them").
- A review that is newer than its head (another writer moved the branch) keeps its draft; Finish
  is disabled with "feature changed after this review was read: Refresh, then decide what is new"
  until a Refresh reads it, after which only the new changes are open.

### Keys

| Key | Action | Does |
|---|---|---|
| J, ↓ / K, ↑ | `NextChange` / `PreviousChange` | the next or previous entity |
| N | `NextOpen` | the next conflict, else the next entity with an open leaf |
| A / X / U | `Accept` / `Reject` / `ClearDecision` | decide the selected entity |
| ⇧A / ⇧X | `AcceptType` / `RejectType` | decide its type |
| ⌥A / ⌥X | `AcceptBranch` / `RejectBranch` | decide the whole branch |
| ⌘↵ | `Finish` | open the summary of what the footer action does |
| ↵ / Esc | `ConfirmFinish` / `CancelFinish` | in the summary |
| ↵ | `EditChange` | edit the selected node (spec 008) |
| O | `studio_changes::OpenChanged` | open its page |

Removed: `AcceptAndNext` (⌘Y), `RevertAndNext` (⌥⌘Z), `SwitchLayout` (⇧⌘V), the review's
`ToggleChange` (Space), `Merge` (⌘⇧↵), and the `studio.review_layout` setting.

## Decisions

| Decision | Rejected alternatives | Why |
|---|---|---|
| Reject writes an undo on the branch, then merges | (a) A merge that leaves changes out; (b) merge everything, then revert on the target; (c) replay the accepted changes on a new branch from the target and merge that; (d) undo on a scratch branch forked from the reviewed head, leaving the author's branch alone | (a) the engine has none (E64). (b) writes the rejected changes into the target's history, for every reader to see, and its undo can fail after the merge landed. (c) loses each change's commit and author, gives unkeyed relationships new ids, and is a second copy of every write. (d) is atomic for the author's branch but adds a branch per review and a second merge source, and still two commits; spec 008 already fixes in place on the reviewed branch. The undo relies on the engine's row comparison, which is checked (What exists today) |
| An undo is at most two commits, deletes first | One commit; one commit per change | A mutation cannot mix deletes with inserts and updates (E25). Deletes first is the order a `@card(..1)` move back needs. One commit per change would publish as many commits as rejections and stop part way more often |
| Decisions closed under dependencies when made | Check at Finish and refuse; let the server refuse the write | The illegal state (an accepted relationship whose new end is rejected) is never held, so the footer's counts are what will happen; the server's refusal would come after the deletes landed |
| A conflict is one leaf | Per property, as a changed node is | The merge compares whole rows: a row with any change of the branch's left still conflicts |
| Accept on a conflict waits for step 2 | Write the branch's row to the target before the merge now | It is a write to the target outside the merge, two commits on main that are not atomic with the merge; it needs the target's values read to bind it (E53 would give them) and its own confirmation. Reject resolves every conflict today |
| Bookkeeping by a table of names on `DateTime` properties | Every changed property a leaf; any `DateTime`; a setting; an annotation | Deciding `updatedAt` alone is meaningless, and a node whose real changes are all rejected but whose `updatedAt` stays still merges and may conflict. Any `DateTime` would hide real dates (`resolved_at`, `due_on`). A setting is machinery for a table. An annotation is the right form and is the engine's to define (E65) |
| One layout: outline and record | Keep Feed and Split | The record shows the whole entity, which a feed of cards cannot without being long; the outline is the three levels the person asked for. One layout is less to read and to keep |
| Type rows without spec 033's Existing and New sections | Keep the sections | The type row's counts say "+1 ~2"; the sections split one type into two rows to decide |
| Decisions live in the review tab | Persist them with the window; in the session's drafts | A first slice; persisting is step 3. The session's drafts are values to write, these are verdicts on someone else's writes |
| One action whose label says what happens | Accept all and Merge as separate buttons | The person asked for one smooth path; the label is the summary in a line |

## Deferred

Steps of this plan:

1. **Step 1 (built)**: the words, the draft and its closure, the outline, the whole record with
   unchanged properties and relationships, the footer action, the summary, the undo and merge,
   the keys; Feed, Split, Mark reviewed and per-change Revert removed.
2. **Step 2: conflicts with three values and Accept.** Read each conflicting entity at the
   target's head (`builder::nodes_fields_by_id`, `edges_of`) and show its properties as three
   values, "At the fork", "main now", "This branch", the differing ones first. Accept writes the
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
- **E63** a merge that takes a side per conflict: Accept on a conflict without a write to the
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

## Corrections
