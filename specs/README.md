# Specs

One numbered folder per feature, each with a `plan.md`. Add `validation.md` when the validation
log grows long. Keep folders after they land; they are the record of why Studio is the way it
is.

This is a lean form of GitHub Spec Kit: most features need one plan in the shape below, and only
large ones add Spec Kit's tasks, contracts or data-model files.
Spec Kit's layout is kept, so its commands still work: the constitution is in
`.specify/memory/constitution.md` and the plan template in `.specify/templates/`.

## Shape of a plan

Copy `.specify/templates/plan-template.md`. Sections, in order:

1. **Status**: draft, accepted, in progress, implemented (with date), or superseded.
2. **Problem**: what is wrong or missing, in the user's terms.
3. **Principles**: the constitution principles this touches.
4. **What exists today (checked)**: facts about Studio, Zed and Omnigraph that the design rests
   on, each with a path or command.
5. **Design**: what changes, with exact keys, states, copy, limits and timings.
6. **Decisions**: each choice and the alternatives rejected, with reasons.
7. **Deferred**: what waits, including engine changes (link
   `docs/deferred-engine-changes.md`).
8. **Validation log**: dated checks of every load-bearing claim, with results.
9. **Corrections**: what turned out wrong after implementation.

Add tasks, contracts or data-model files only for large features.

## Index

| # | Plan | Status |
|---|---|---|
| 001 | [Foundation](001-foundation/plan.md) | in progress |
| 002 | [App shell](002-app-shell/plan.md) | in progress |
| 003 | [Connections](003-connections/plan.md) | in progress |
| 004 | [Type tables](004-type-tables/plan.md) | in progress |
| 005 | [Relationship tree](005-relationship-tree/plan.md) | first slice implemented |
| 006 | [Graph canvas](006-graph-canvas/plan.md) | first slice implemented |
| 007 | [Query editor](007-query-editor/plan.md) | first slice landed |
| 008 | [Branches, review and merge](008-branches-review-merge/plan.md) | built on 0.13 |
| 009 | [History](009-history/plan.md) | built on 0.13 |
| 010 | [Inspectors](010-inspectors/plan.md) | superseded: removed 2026-10-31 |
| 011 | [Agent panel](011-agent-panel/plan.md) | removed 2026-12-02 |
| 012 | [Omnigraph engine changes](012-omnigraph-engine-changes/plan.md) | deferred |
| 013 | [The agent uses the Omnigraph CLI](013-agent-cli/plan.md) | removed 2026-12-02 |
| 014 | [Node pages, editing in place, and long text](014-node-pages/plan.md) | part 1 built |
| 015 | [One read model](015-read-model/plan.md) | draft |
| 016 | [Studio as an OAuth client](016-oauth-client/plan.md) | draft |
| 017 | [Studio updates itself](017-auto-update/plan.md) | built; installing waits on signing |
| 018 | [Telemetry, with consent](018-telemetry/plan.md) | superseded: removed 2026-11-14 |
| 019 | [Model calls through OpenRouter](019-model-calls/plan.md) | built; live check with a key pending |
| 020 | [UI/UX unification](020-ui-unification/plan.md) | in progress |
| 021 | [Studio speaks to the managed control plane](021-control-plane/plan.md) | draft; waits on the control plane |
| 022 | [Managing clusters from Studio](022-cluster-management/plan.md) | draft; waits on the control plane |
| 023 | [Lookup and rollup columns](023-lookup-and-rollup-columns/plan.md) | draft |
| 024 | [Views](024-views/plan.md) | steps 1 and 3 (query views, but not their trees, canvases or columns) built; step 4 dropped |
| 025 | [Filters through relationships](025-relation-filters/plan.md) | built; timings pending |
| 026 | [Commits panel](026-commits-panel/plan.md) | step 1 built |
| 027 | [A Windows installer the launcher can find](027-windows-installer/plan.md) | step 1 built |
| 028 | [The table in front follows its branch](028-live-tables/plan.md) | step 1 built |
| 029 | [The first run](029-first-run/plan.md) | implemented |
| 030 | [The read ledger](030-read-ledger/plan.md) | draft |
| 031 | [Finding a node by what people call it](031-node-search/plan.md) | built 2026-11-16 |
| 032 | [Agents drive Studio's window](032-ui-tools/plan.md) | removed 2026-12-02 |
| 033 | [One way to show a change](033-diff-ux/plan.md) | built 2026-11-17 |
| 034 | [Omnigraph 0.15](034-omnigraph-0.15/plan.md) | built 2026-11-18 |
| 035 | [A gallery of a type's files](035-gallery/plan.md) | superseded by 048 (2026-12-09), which holds what it built |
| 046 | [A node's history](046-node-history/plan.md) | step 1 built 2026-11-20 |
| 047 | [Studio without Omnigraph Cloud, and the Cloud waitlist](047-cloud-onboarding/plan.md) | built 2026-11-21 |
| 048 | [Cards, a view of a type's nodes](048-cards/plan.md) | built 2026-12-09: every slice, and Gallery's strengths as parts of a card's format |
| 049 | [Column edges, widths and wrapped text](049-grid-columns/plan.md) | in progress |
| 052 | [Server compatibility](052-server-compatibility/plan.md) | stage 1 implemented 2026-12-02 |
| 053 | [Studio's graph list, where graphs come from, and links to them](053-graph-list/plan.md) | built 2026-12-04; draft until Omnigraph releases `omnigraph-config` |
| 054 | [Deciding a branch's changes, in context](054-review-decisions/plan.md) | step 1 built 2026-12-05 |
| 055 | [One action registry, and a control socket to it](055-action-registry/plan.md) | the registry (step 1) built; the control socket, its client and the snapshot (steps 2 to 4) removed 2026-12-19 |
| 057 | [Update channels](057-update-channels/plan.md) | built 2026-12-18; edge installs wait on edge's key |
| 059 | [One list of graphs, and Connections apart](059-unified-graph-picker/plan.md) | built 2026-12-26 |
| 060 | [Stored questions and actions where people work](060-stored-workflows/plan.md) | built 2026-12-26 |
| 061 | [Views first, and one result in three modes](061-views-and-result-modes/plan.md) | built 2026-12-27; on the Data table's controls 2026-12-28 |
| 062 | [A query's result is drawn as the Data grid is](062-grid-consistency/plan.md) | built 2026-12-27; on the Data table's controls 2026-12-28 |
| 063 | [Arranging a view's answer: filters, order, groups, columns](063-view-arrangement/plan.md) | built 2026-12-27; on the Data table's controls 2026-12-28 |
| 065 | [Every read with rows is a view of its answer](065-universal-read-views/plan.md) | built 2026-12-28 |
| 066 | [A view's tab and its result workspace](066-view-answer-scope/plan.md) | built 2026-12-29 |
| 067 | [Choosing a graph, hiding it, and clearing what Studio keeps of it](067-graph-visibility/plan.md) | built 2026-12-30 |
| 068 | [Connections, a settings page](068-connections-page/plan.md) | built 2026-12-30 |

Each plan's first line holds its full status. 012 is not scheduled: it records every Omnigraph change Studio would use, what Studio does
without it, and which plan waits on it. Each feature plan's Deferred section names its IDs.
