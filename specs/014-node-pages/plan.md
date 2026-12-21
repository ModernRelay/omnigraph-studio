# 014: Node pages, editing in place, and long text

Status: in progress; parts 1 and 3, editing in place with one draft per branch, and adding and removing relationships built · 2026-10-16

## Problem

A node has no page. "Opening" one from a table means one of three paths into the right dock's
inspector, which read different commits, and the inspector is read-only. Editing happens only in
table cells, ends five different ways, and cannot touch relationships: adding one means opening
the relationship's own table and typing the node you came from again, and changing one is a
delete and an insert in two dialogs. Long text is edited in a one-line cell editor, so a
description or a note written in markdown can be neither read nor written comfortably.

People want to open a node from a table in one move, read it as a page, edit its properties
and relationships where they see them, and expand a text property into a full markdown editor.

## Principles

- II: the inspector and the page read the commit of the surface they were opened from; an edit
  never mixes commits.
- III: every save keeps its three outcomes; a draft is kept until the outcome is known.
- IV: every editing surface names the branch it writes to.
- V: a page does not refresh under the person; "Newer data · Refresh" as everywhere.
- VI, VIII: one meaning per key across the table, tree, canvas and page; every control has a
  tooltip with its key.
- IX: a page reads its relationships in pages, not all at once; long text is bounded.
- X: designed against the 0.13 contract; what the engine should own is filed (Deferred).
- XI: the markdown editor is built from Zed's `editor` and `markdown` crates, not
  `markdown_preview`, which needs Zed's `workspace` and `project`.

## What exists today (checked)

Studio at `5b88186`; Zed `v1.23.2` (`~/.cargo/git/checkouts/zed-a70e2ad075855582/c019950`);
Omnigraph `v0.13.0`.

- **No node tab.** Tab kinds are blob, type table, canvas, storage, query, review, history,
  commit, agent and settings (`register_item_kind` in `type_table.rs:36,51`,
  `graph_canvas.rs:54`, `inspectors.rs:16`). The node inspector is `NodePeek`
  (`type_table/src/peek.rs`, 1,179 lines), placed in the right dock by
  `Workspace::set_inspector` (`studio_workspace.rs`, "Selection shows the inspector but never
  reopens a dock the user closed").
- **Three paths fill the inspector at different commits.** The table's own peek reads at the
  table's pin and reuses the table's relationship reads (`table.rs:2774-2850`); `PeekNode` and
  `OpenNode` read at the branch head (`type_table.rs:220-232`; `peek.rs:198-245`).
- **The inspector is read-only**: properties copy on click (`peek.rs:754-828`); a relationship
  group shows at most 8 neighbours, then "+N more" with no action (`peek.rs:23-24, 959-965`).
- **Table keys** (`assets/keymaps/default-macos.json:144-187`): ↵ edits (a non-editable cell
  peeks), Space toggles the peek, G shows the row on the canvas, ⌘N inserts, ⌘⌫ deletes. A
  single click on a value cell edits at once; there is no double-click handling in the table.
  A click on a relationship cell opens the other type filtered to this row
  (`table.rs:2746-2764`); its chips have no handler of their own (`table.rs:5253-5257`).
- **An edit ends five ways**: ↵ and Tab save now, ⌥↵ and clicking away keep a draft, ⌘S saves
  the drafts as one commit (`table.rs:2898-2916, 3066-3236`). Drafts live in each table's
  `cells` map, in memory, cleared on a branch or session switch (`table.rs:69-80, 548-571`).
  `docs/architecture.md` describes a `Draft` entity in `graph_store` that does not exist.
- **Values are typed as text** (`gq_language/src/input.rs:18-102`): enums by name, booleans as
  `true/yes/false/no`, dates `YYYY-MM-DD`, lists comma-separated (an element cannot hold a
  comma), empty text is null for a nullable property.
- **Relationships are written only from edge tables**: `InsertEdgeModal` with two empty
  endpoint searches (`dialogs.rs:394-895`), delete with ⌘⌫ bound to the table's pin
  (`dialogs.rs:1018-1021`). There is no edge update builder (`builder.rs:1669-1945`).
- **Omnigraph 0.13**: edge types have no update; a keyed edge changes by inserting its key
  again, an unkeyed one by delete and insert (`docs/user/mutations/index.md:90-92` at Omnigraph
  main). One mutation is constructive (insert, update) or destructive (delete), never both
  (`docs/dev/writes.md:376-379`, rule D2). Multi-statement mutations publish one commit.
  `@card(min..max)` restricts an edge type's count; `@description("…")` annotates types and
  properties; unknown annotations "are retained as metadata but have no built-in behavior"
  (`docs/user/schema/index.md:81-139`). The 0.13 compiler keeps a property's annotations
  (`PropDecl.annotations`, `crates/omnigraph-compiler/src/schema/ast.rs:74-78` at `v0.13.0`);
  Studio's `gq_language::Property` does not carry them yet (`gq_language/src/schema.rs:29-38`).
- **Zed**: `markdown` (GPL-3.0-or-later) renders markdown and is already Studio's renderer for
  agent replies (`agent_panel/src/panel.rs`, `Markdown::new`, `MarkdownElement::new`).
  `markdown_preview` pairs an editor with a preview but depends on Zed's `workspace` and
  `project` (`crates/markdown_preview/Cargo.toml`). Zed highlights markdown with
  `tree-sitter-md` (`Cargo.toml:898`).

## Design

Four parts, built in this order; each lands on its own.

### 1. One node view, two places; one way to open it

- **The node view** is one component in two densities: the **peek** in the right dock (as
  today, now editable) and the **node page**, a tab (item kind `node`, keyed by graph, branch,
  type and id, and by commit when it holds one, so opening it again activates it). A surface
  that holds a commit (a table or history opened at a commit) opens the peek and the page held
  at that commit (`PeekNode.at_commit`, `OpenNodePage.at_commit`); a surface that reads the
  head opens them at the head.
- **The page**, top to bottom: the type mark, the node's label and `#id`, the commit and
  branch, "Newer data · Refresh"; the actions Explore (G), Open in table, Delete; the
  properties, each a labelled field with its `@description` as help; long text and markdown at
  full height; Blobs with Open and Save, and Choose File…, a file dropped on one, and Clear, as
  spec 004 stores and clears a value; every relationship as a section with its count, read
  in pages of 50 (IX), with "Show more"; for an edge, its endpoints and properties. Back and
  Forward walk pages as any tab.
- **How a property reads** in the peek (the page reads as a document since 2026-11-20: see
  "The page as a document" below), from spec 002's property rows
  (`studio_ui::ds::property_row` and the values in pills): each property is a row, its type's
  icon and its name in a label column, its value in a pill beside it, with no heading over
  them. A list's elements are pills that wrap. A text longer than a pill holds, with words to
  wrap at, leaves its row: it shows under its name, which folds it, at the full width; an email
  or an id stays in its pill and is cut at the pill's end, its whole value in the tooltip. An
  edge's endpoints are rows (← from, → to) whose values are nodes. An enum's menu, a switch, a
  draft's dot and the states beside a row (saving, Copied, Open in the editor) keep the row's
  height; a long text's sit in its head, beside its name, where a folded one shows its
  draft's dot. A field being edited stays level with its label and adds its key hints (and a
  refusal) under it.
- **How a relationship reads** in the peek (a page's groups since 2026-11-20: below): under a
  rule and "Relationships", each group is a fold row,
  "knows → Person ⌄" (← for one pointing at this node) with its count at the end, over its
  neighbours, a row each: its type's mark and its name. On a page a click selects it, which
  the inspector shows, and a second opens its page; in the inspector a click opens its page
  (spec 020). Under the pointer
  a row shows its × and a header its "+", on a page too (until 2026-11-20 the page showed the
  "+" always); the "+" also shows while its group's search is open.
- **Keys, the same on every surface**:
  - Space shows or hides the inspector, which shows what is selected in the tab in front
    (spec 020, since 2026-11-13). What is selected never opens the dock and never closes it.
    Before, Space asked for a peek, which showed the right dock when it was hidden.
  - ↵ is the surface's own action, as today: edit in a table, open in the tree, expand on the
    canvas.
  - ⌘↵ opens the node page, from a table row, a tree node and a canvas node; the inspector's
    header opens the node it shows as a Page, a Tree or a Canvas, and the footer's key hints
    read "⌘↵ Open". On a tree's
    relationship group, which has no page, ⌘↵ opens its table as before; "Open in table" for a
    node moves to ⌥↵ (the tree has no row menu).
  - On a page a neighbour is selected by a click and opened by a second, or by ⌘-click. In
    the inspector a neighbour or an endpoint is a link to its page, opened in the center as a
    preview, which a second click keeps; the tab it was followed from stays (spec 020). The peek's "+N more" reads "+N more · Open page" and opens the page, which
    lists a group's neighbours 50 at a time with "+N more" reading the next.
  - In a table, a click selects a cell; ↵ or a double click edits it (as a spreadsheet;
    typing to edit is deferred). A double click on the key cell opens the page.
  - In a relationship cell each chip is a link: a click peeks that node, ⌘-click opens its
    page; the count ("+N") opens the related table, as the cell does today.

### The page as a document (2026-11-20)

Ragnor saw the page as the inspector stretched to a page's width: every value in a pill, the
name and the key each shown twice, a kind glyph before every label, a raw commit id, a 160 px
label column, the column against the pane's left edge with an empty band to its right,
relationship headers in lower camel case with both directions of one type apart, a 1 KB Blob
drawn as a 16-line hex dump, and a loading page titled by its raw id over a lone "#". The page
now reads as a document; the peek in the inspector keeps its compact look, and both share every
field, edit, draft, conflict, relationship write and Blob slot (`type_table/src/peek/page.rs`
draws what differs).

- **One column, centred.** The page is one column at the reading width
  (`ds::size::READING_WIDTH`, 720 px) centred in its pane, with the page's margin
  (`space::PAGE`) when the pane is narrower. Centred rather than left-aligned with a gutter: a
  document is read, not scanned beside other columns, and centring leaves the same margin either
  side however wide the pane is, so nothing (a group's "+", a Blob card's actions) ends
  mid-screen and the toolbar's view strip above keeps its own edge (better-layout: align to
  shared edges, one per level).
- **One title, one quiet meta line.** The title is the node's name, or its id when it has none.
  Under it, muted: the type's swatch and name; the key, in the buffer font, when the title is a
  name (a click copies it); "read at <commit>" only when the page holds a commit or the branch
  has moved past it; and "Newer data · Refresh". No commit id otherwise, and no `#`.
- **Nothing twice.** The property the title shows (the label property) and the key, when its
  value is the id, are left out of the property list. A click on the title, or F2
  (`studio_node::EditNodeName`, bound in `NodeView`, so the palette lists it on a page whose name
  can be edited), opens the name's row with its field, as a row's click does; the row stays while
  it is edited, saving, held as a draft or absent at the commit shown, and goes when the field
  closes. One function says what the title does with the name (`title_role`): it edits it, or
  copies one the credential may not change; the list leaves the name's row out only then, so the
  two cannot drift (review of #161). An enum naming a node keeps its row, with its menu, since
  the title edits text only. A title that does not edit the name (an enum's, one the credential
  may not change, or an id) copies what it shows on a click. An empty name names nothing: the
  title is the id and the name keeps its row; the key stays in the meta line, copied on
  a click, unless the title shows it and copies it itself. "Copied" shows beside what was copied:
  the title, or the key (second review of #161).
- **Properties as plain text.** A label and value grid: the name, muted, in a 112 px column
  (`ds::size::DOCUMENT_LABEL`, the inspector's `FIELD_LABEL`) with no kind glyph
  (`ds::document_row`), the value as body text beside it, a list's items with commas, none a
  dim dash. The kind stays in the tooltip. A long text shows under its name at the full width,
  as markdown when it has markup, as before. Enum menus and switches stay controls. A field
  being edited keeps its text where the value read (`reach` measured from the column's edge, not
  a pill's inset).
- **Blobs as compact cards**, each under its name: a `ds::card` whose first line holds the
  value's kind (PNG, Text, Bytes…, `tile::kind_word`) and size, then Open, Save…, Choose File…
  and Clear; under it an image's preview, a text's first six lines, or one line of the first
  eight bytes in hex. "Show bytes" reveals the 128-byte dump and "Hide bytes" folds it again; the
  peek keeps its dump. A file dropped on the card is stored as before.
- **Relationships by type, both directions together.** A group's header is the type as the
  sidebar names it ("Knows"), the arrow and the other type, muted ("→ Person"), its count, then
  its chevron. The groups of one type sit together, each pair where its first group was in the
  list; the second direction leaves out the type's name, so "Knows → Person 4" reads over
  "← Person 1". The "+" shows under the pointer and while its search is open, with its tooltip.
  The values and the relationships are set apart by space and the "Relationships" label, not a
  rule.
- **Reading.** Before the node's read lands, the title and three rows are still bars of the
  well's grey (`ds::skeleton`), with the type in the meta line, which the page knows already.
- **Type tints, per graph.** Company and Person hashed to the same brick, so a company among
  people read as a person. One graph's node types now take different tints: each type takes the
  tint its name hashes to unless a type before it in name order took it, then the next free one;
  past eight types the rest keep their hashed tint. It depends only on the graph's set of types,
  not the schema's order. The tints are a fact about one graph, so the session makes them when it
  takes the schema (`install_schema`, `studio_theme::TypeTints`) and keeps them with it; every
  view draws a type in its own graph's tints (`GraphSession::type_tints`), and nothing is
  process-wide. In the development graph Company keeps brick and Person turns teal; a second
  graph with Person and Topic draws its Person brick and moves nothing of the first, in any
  window (review of #161). The hashed colour is not public: a view cannot draw a type outside its
  graph's tints.
- **Not done.** The "+" and a property have no key of their own (a group cannot hold the focus
  yet), as before; the page's `+` shows on hover rather than on a keyboard focus it cannot take.

### 2. Edit where you read: typed fields and one draft per branch

- **Built first, before the shared draft**: on the page and in the peek a click on a value
  opens it in place, its text on the edge it read at; ↵ saves (a value-bound update, as a cell
  saves), Esc puts it back, and text, which reads as markdown, takes a line break on ⇧↵ (as the
  agent composer). An enum is a menu of its values and a boolean a switch, each saving as it is
  chosen; a nullable value has × to set none. A changed field stays open until it is saved or
  cancelled, so leaving it writes nothing and loses nothing; a refused, conflicting or unknown
  save opens the field again with what was typed and why. A saved field moves the view to its
  own commit.
- **Built: the shared draft.** `GraphSession` keeps drafts by branch (`DraftKey` type, id and
  property; `DraftEntry` the value read and the text), announced by `DraftsChanged`. Leaving a
  changed field on a page or in the peek keeps it there and closes the field; the value shows
  what was typed with a dot, and the page shows "N changes not saved · Discard · Save" (⌘S, one
  commit, bound to the values it shows; Discard asks once). A table's cells read the same
  drafts, through a view it rebuilds from the session when they change, so a draft typed on a
  page shows in the type's table and the reverse, and saving it anywhere lets it go everywhere;
  the text editor's save lets the property's draft go too. A save, or the read after one that
  matched nothing, settles a draft only while it is as the save sent it: one retyped or let go
  in another view during the round trip stands, and nothing reopens over it
  (`GraphSession::settle_draft_on`). A read after a field's save that matched nothing and finds
  the value the save would have made (an earlier try whose outcome was unknown landed, or the
  same change made elsewhere) closes the field and lets its draft go, as ⌘S's drafts do, rather
  than naming the person's own change as another's. One write of a property is out at a time:
  a second, from a control drawn before the first went out, is kept as the property's draft
  (both since 2026-10-28). Opening a cell or a field no longer
  takes its draft, so Esc ends the edit and keeps it; switching branch keeps each branch's
  drafts for when it is shown again (they were dropped before). A field open when the page or
  the peek follows the window to another branch, or when the peek goes, is kept as its draft
  on the branch it was typed on, a field a refused or conflicting save opened again included,
  whose text nothing else holds; a branch deleted meanwhile keeps none (since 2026-10-21;
  before, a branch change closed every field and kept nothing). While the table the peek came
  from saves one of the node's cells, the peek shows the value stored, the save's dot, and
  does not open that field.
- **One draft per branch**, the `graph_store::Draft` that `docs/architecture.md` describes:
  entries keyed by type, id and property (or by edge), each holding the value it was read at
  (so saves stay value-bound) and the new value. Table cells, peek fields and page fields read
  and write the same draft, so an edit made in the page shows in the table and the reverse.
- **One rule for ending an edit**: ↵ saves that field now; Tab saves and moves to the next
  field or cell; leaving a changed field keeps it in the draft, dotted; ⌘S saves the whole
  draft as one commit; Esc puts the field back to what it held before this edit (a draft
  entry is not lost by Esc). A surface holding draft entries shows the pill it shows today,
  "N changes · Discard · Save as one commit"; the status bar shows only their count.
- **Typed editors**: an enum is a menu of its values; a boolean a switch; a date and a
  datetime a field with a calendar; a list editable chips (so an element may hold a comma); a
  nullable property a clear button (×) that sets null, so an empty string can also be stored;
  numbers right-aligned, with `@range` bounds shown and checked before saving as the server
  checks them (Omnigraph #1071): both bounds inclusive, `..max` an inclusive maximum, each
  element of a list against the range, integer bounds within `I64`; `@check` regexes checked
  before saving. The server stays the authority; these checks only save a round trip.
- Keys and ids stay read-only (the engine cannot change them).

### 3. Long text and markdown

- **Every String value is read as markdown.** Studio parses it as CommonMark (the parser of
  Zed's `markdown`) and renders what it finds. Plain text has no markup, so it renders as
  itself; a value with headings, lists, links, emphasis or code renders them. Keys, ids and
  enum values are not parsed. Soft line breaks render as line breaks, so plain text keeps its
  lines. What is stored is always the raw text: rendering never rewrites a value, and an edit
  saves exactly what was typed.
- **In a table** a value shows its first line, markup removed by the same parse; ↵ or a double
  click edits a one-line value in the cell; a value with a line break or markup opens in the
  editor (below), read at the table's commit, since a one-line cell editor would flatten it.
  The cell's ⤢ or ⌘⇧↵ opens any text there (spec 004, Editing).
- **A link a cell shows opens from the table.** When the first line a cell shows holds a link
  (an inline link `[text](url)` or an autolink `<url>`), the cell reads in the accent and ⌥-click
  or ⌥↵ (`studio_table::OpenCellLink`) opens the first such link with the system, as a click on
  it opens it on the page (Zed's `markdown` calls `cx.open_url`). The table keeps one click
  handler for the grid: ⌥-click is decided in `click_cell` from the cell's value, and whether a
  cell is a link is made once with its text (`CellText::link`, the link's destination), so no
  frame parses a value again: the accent, ⌥-click, ⌥↵ and the status bar's "Open link" all read
  it. The cell's tooltip is that destination, since a link's text need not say where it goes. A plain click still only moves the cursor, and ⌘-click and ⇧-click still pick rows.
  Contact links such as `[WhatsApp +92 …](whatsapp://send?phone=92…)` or `[Call …](tel:+…)` open
  in the app the system names for them.
- **On the page** a value renders (Zed's `markdown`, as agent replies render). A click on it or
  ↵ edits it in place: Zed's `Editor` in full mode, soft-wrapped, growing with its text,
  highlighted with `tree-sitter-md`; ⌘↵ or leaving it ends the edit into the draft. A segmented
  Edit · Preview · Split switch sits on the field's corner.
- **Expand** (⤢ on a text value under the pointer or in its open field, or ⌘⇧↵ in the field)
  opens the property as its own tab, "Keyset paging · body": Zed's editor, soft-wrapped with no
  gutter or shaded line, beside the markdown it renders, which follows every keystroke, as Zed's
  markdown preview to the side; Edit · Split · Preview chooses the panes. Opened from a field,
  it reads the value at the commit the field was edited at and shows what was typed, so its
  save stays bound to what the person read. ⌘S saves; the tab's dot says unsaved. A value
  changed elsewhere meanwhile is not overwritten: the text stays, and "Use theirs" or "Keep
  mine" (the next save replaces the value as it is now) decides. A save in the editor, a cell
  or a page is told to every view before the head moves: a table, page or peek at the commit
  it was made on takes the value and moves to the save's commit, and an editor with nothing
  unsaved shows it, so opening the editor again from any of them never shows the old value.
  Markdown highlighting in the editor (`tree-sitter-md`) is not wired yet. The tab names its
  node (`Item::thing`), so Copy Link on it opens the node's page (2026-12-21).
- Bounds: a value over 256 KB opens read-only with a notice, and every editor saves through the
  ordinary value-bound update.

### 4. Relationships from the node

- **A page's group is read when its row is drawn.** The page and the peek draw as one list,
  which lays out only the rows in view and a few past them. On a page a group is read (its
  first neighbours and one more, its count past that) when its row is first laid out, so a
  type with dozens of relationships reads only those in view, and scrolling reads the rest,
  each once. The peek that
  follows a table's cursor waits a moment before reading, and a hidden inspector reads nothing.
  Nor does a page, or a property's text editor, that is not drawn: one restored with the
  workspace behind another tab reads its node when it is first shown, and one behind another
  tab when the branch moves reads it again then; the tab is named by the node's label it was
  saved with until the page reads it (since 2026-10-29; before, each read at start and at
  every move). What the table counted for the row is shown without a read.
- **The inspector counts a node's groups before it lists them** (since 2026-12-13; before, it
  laid every group out before its count, as a page does, and the ones with none were rows
  ending in "0"). When its list first lays the relationships out, so a hidden inspector still
  reads nothing, and after the moment a peek that follows the table's cursor waits, it reads
  every group the table did not count, in the groups' order, each with the read a page's drawn
  row makes, no more of its group reads out at once than the connection sends (8,
  `READ_CONCURRENCY`): each one that lands starts the next. A group takes its place only once
  it and every group before it are counted: listed when it has neighbours, when its count
  failed (its reason in the tooltip) or while a write or its outcome is out on it, and under
  the "Empty" row when it has none. The groups the table counted take part in the same order,
  counted already, so every node's rows are in one order, the groups' own. A small group the
  table counted without listing its neighbours has them read in the same queue, and takes its
  place once they are in, so it too shows already open. Rows therefore show from the top, a
  small group open since nothing is under it yet, and a read that lands moves no row shown.
  While a group is not placed, one muted line, "Counting relationships…", a row high, stands
  where the next row will show; once the last is placed the "Empty" row takes its place, with
  how many have none.
  - *A read's deadline.* A group whose read is still out 3 s after it was sent
    (`AHEAD_DEADLINE`) takes its row without it, ending in "…" (or in the table's count, when
    it is the neighbours that are out), and keeps that row whatever it holds; the groups after
    it wait no longer. The 3 s are each read's own, so a server that takes a second for every
    read passes them for none, however many groups a type has. When the read lands the row
    shows its count and stays closed, however small the group: rows are shown under it by then.
  - *What bounds the reads.* The type's own number of groups, and how long the person stays on
    the node: when the inspector moves to another node the reads out are dropped and the rest
    are not sent.
- **A group laid out before its count keeps its row**: every group of a page, and in the
  inspector a group whose read was still out at its deadline. It shows "…"
  until it is read; once read, it keeps its row whatever it holds, so a count arriving never
  moves the rows in view.
  Nor does a small group opening: on a page, one counted while the list moves, or within half
  a second of it, shows its count and stays closed for a click, and the rows under it stay
  where they are (since 2026-11-11; before, each small group counted mid-scroll opened and
  pushed them down); in the inspector, where only a group past its deadline is counted with
  its row shown, that group stays closed.
  Folding a group found empty would pull the next ones into view and read them all. In the
  inspector the groups known to have none before they were given a row (the table counted them,
  or the inspector did before listing them) fold into one "Empty"
  row after the rest, with their number; opening it lists them beneath it, each with its "+",
  so the rows above do not move. A listed group whose last neighbour is removed moves under the
  empty row; one added to from there moves up once it has a neighbour.
- **A page hides the relationships with none** (Ragnor, 2026-11-09), as a tree does: no
  "Empty" row, and a group leaves the page once it is counted empty. Its toolbar has the tree's
  eye, which shows them again after the others, and Collapse all; both are the tree's own
  buttons (`studio_workspace::empty_groups_toggle`, `collapse_all_button`). The peek in the
  inspector keeps its Empty row.
- **Built so far**: a group's "+" (§1 says where it sits) opens a
  search over the other type, eight matches by name or id; ↑↓ choose and ↵ adds, written at
  once as one commit with this node at the end its group points from. On an outgoing
  `@card(..1)` group with a neighbour, ↵ replaces it: the old one is removed first, then the new
  one added, two commits (rule D2). A neighbour's × turns into "Remove" on
  the first press, which stays shown, and removes the relationship on the second; the node
  stays. Neighbour rows
  now carry their edge's id (`$e.@id as edge_id` in the neighbours read). A relationship type
  that needs properties is added from its own table, which the "+" opens. A refusal or a write
  that matched nothing stays on the group with its reason; the group is read again at the
  view's commit, which follows its own commits. A keyed relationship (`@key(@src, @dst)`) is
  added only where its key is free (since 2026-12-19; spec 004, "An insert never replaces"):
  Omnigraph takes an insert of a key an edge holds as that edge's replacement, so until then
  adding a node already related emptied the relationship's values. The "+" reads the key at
  the branch head first (after the removal, for a replace): taken, nothing is sent and the
  group says "main already has a Rated from ada to bob. Adding it again would replace that
  one, so nothing was added."; unread, nothing is sent and it says why; free, the addition
  goes bound to that read's commit, and a branch that moved under it (a 412) reads "Nothing
  was written: main changed while the relationship was being added. Add it again to check the
  key again." A relationship without a key is added as before: the same pair again is a
  second edge. Not yet: the table's relationship cell picker,
  editing edge properties, and refusing to remove the last edge of a `@card(1..)` group before
  saving.
- Each relationship section on the page and in the peek has **+ Add**: a search over the other
  type (by label and id, as `InsertEdgeModal` searches today) with this node already the
  endpoint; picking a node adds a draft entry, and an edge type with properties asks for them
  in a small form. Each neighbour row has a remove button (×).
- An edge type with `@card(..1)` is a **field**, not a section: one picker that sets, replaces
  or clears the target. `@card(1..)` refuses removing the last edge before saving, with the
  reason.
- **Edge properties** edit like node properties. A keyed edge saves by inserting its key again
  (an upsert); an unkeyed edge saves as delete and insert, and says that its id changes.
- **In a table**, ↵ on a relationship cell opens the same picker as a popover: the current
  neighbours with ×, and a search to add.
- **Saving a draft that adds and removes**: rule D2 makes that two commits. Studio saves the
  constructive part, then the destructive one, except that a replacement on a `@card(..1)`
  edge deletes first; the outcome names each commit, and a failure of the second leaves the
  first in place, says so, and keeps the rest of the draft. "Save as one change" instead
  creates a branch from the pin, writes both parts there and merges it (spec 008), slower
  (seconds on a hosted server) but one commit on the branch.

## Decisions

| Decision | Rejected alternatives | Why |
|---|---|---|
| A node page tab and the peek, one component | Inspector only, zoomed to full size | A page takes the pane's back and forward, splits and restore like every document; zoom is a view of the dock, not a place |
| ⌘↵ opens the page everywhere; ↵ keeps each surface's own action | ↵ opens the page in tables | ↵ editing a cell is the spreadsheet convention people bring; changing it would break every table edit for one open |
| Click selects, ↵ or a double click edits | Click edits (today) | Click-to-edit makes selecting, copying and opening a chip impossible with the mouse, and causes accidental edits |
| One draft per branch, ↵ saves the field now | Every change saves on its own; drafts only | Quick single edits stay one keystroke; a mixed edit across the table and the page still publishes once; nothing is written by leaving a field |
| Every String renders as markdown, parsed from its text | `@format("markdown")` in the schema; a Studio setting per property | Plain text renders as itself, so parsing everything costs nothing for text without markup; 0.13 refuses adding an annotation to an existing property, so a schema marker would reach only properties declared with it from the start; a setting lives on one machine |
| Zed's `editor` and `markdown`, not `markdown_preview` | `markdown_preview` | It needs Zed's `workspace` and `project`, which Studio replaced |
| D2 saves as two ordered commits, with "Save as one change" through a branch | Refuse mixed drafts | People edit relationships as one thought; the engine's documented way to make mixed work one result is a branch |
| The page reads as a document: plain values, one title, both directions of a type together, centred (2026-11-20) | The peek's rows and pills at a page's width; a left-aligned column with a gutter | Pills made plain text read as tags or buttons; the name and key showed twice; a centred column keeps the same margin either side, so no control ends mid-screen, where a left-aligned one left a wide empty band to its right |
| One graph's node types take different tints, assigned in name order | Hash alone (today's); a palette per schema order | Hash alone let Company and Person share brick; name order depends on the set of types, not on how the schema lists them |
| The tints are kept with each graph's schema, in its session | One process-wide map by type name (this spec's first fix) | The map let a second graph with Person but no Company draw the first graph's people as companies again, in every window; a fact about one graph lives with that graph (review of #161) |
| The inspector counts every group the table did not count before it lists it, 8 reads at a time, and gives each its place from the top as it is counted, folding the ones with none (2026-12-13) | Every group laid out before its count, keeping its row (the rule until then); a row leaving once it is counted empty, as on a page; counting only the first 24 groups, the rest read as drawn, with one deadline of 1.5 s for the whole run (this change's first build) | Laid out first, each group with none was a row ending in "0" and the few a node has were scattered among them, which Andrew reported twice. A row that leaves when counted pulls the rows under it up while the person reads them (V), and reads on until the dock is full. The cap of 24 left the groups past it as rows ending in "0" (a Person of the personal graph has 92), and a run's deadline is passed by the third round of eight where a request takes 0.7 s, as that graph's does: so the type's own groups bound the reads (IX), and the deadline is each read's. Placing from the top keeps what the old rule kept: no row shown moves when a count lands. It costs a read for every group the table did not count when the cursor rests on a node, where before only the groups in view were read (Corrections) |

## Follow-ups

- **One owner for how the page and the peek look** (maintainer review of #161, item 6):
  `peek.rs` branches on `page` in about 27 places (row, value, draft text, an editor's reach,
  group header, count, list order). A small value that says how this view looks (`row`,
  `value`, `reach`, `group_header`) would make a new look rule change one place. Not in #161.

## Deferred

- E25: one mutation that may hold inserts, updates and deletes (lift D2 for one write), so a
  relationship replacement is one commit without a branch.
- E26: edge update (T16), so an unkeyed edge's properties change without a new id.
- R2 (on Omnigraph main, not 0.13): unpublished commits could hold "Save as one change" for
  review before it reaches the branch.
- Typing into a table's selected cell needs the keymap to leave printable keys to the table;
  j, k, g and Space are table keys today, so typing to edit waits on moving those to modifiers
  or on edit-on-↵ alone.
- Node history on the page (the commits that touched this node) waits on a per-entity change
  query (E6).
- An opt-out for text that must not be read as markdown (identifiers with `*` or `_`, code):
  `@format("text")` on a property, which 0.13 accepts on a new property or type but refuses to
  add to an existing one (Validation log). E27 would let annotation-only changes apply.

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-12-19 | The "+" adds a keyed relationship only where its key is free | `type_table` `peek::tests::a_keyed_relationship_is_added_only_where_its_key_is_free` (a `Rated` keyed by its ends, from p1: to p2, which has one; to p7, whose key read is refused; to p9, free; to p9 with the branch moved under the addition; an unkeyed `Knows` to p2; and a `Role` whose key names a property), failing with the addition sent unbound, sent over a taken key, or sent with no key read (each undone in turn); the measurements in spec 004's validation log, 2026-12-19 | One `studio_edge_key_taken` read of the branch for each `Rated`, none for `Knows`; nothing sent for p2 and p7, each with its reason; p9 sent once bound to the read's commit; the 412 told as nothing written, with nothing sent again; `Knows` sent unbound; `Role` neither read nor sent, saying its key needs `kind`. Not checked in the running app |
| 2026-12-13 | The inspector lists the relationships a node has and folds the ones with none, and a read that lands moves no row shown | `type_table` `peek::tests`: `the_inspector_lists_what_a_node_has_and_folds_the_rest` (fifteen groups, three with neighbours: those three in order, each open, then "Empty 12", no row ending in 0; opened, the twelve list under it and the rows above stay), `counts_landing_out_of_order_show_no_row_early_and_move_none` (the first group's count held: nothing shows though five others are counted; each row's top compared across four frames), `a_slow_server_shows_rows_top_down_and_none_uncounted` (thirty groups, every read taking 700 ms, then 1,100 ms: at frames 50 ms apart no group's row ends in "…" or in 0, rows only show under the ones shown, in four steps, and none moves), `a_read_out_at_its_deadline_takes_a_closed_row_and_the_rest_go_on` (at 2,999 ms nothing changes; at 3 s it alone takes a row ending in "…"; counted 2 later, the row stays where it is, closed), `a_group_the_table_counted_shows_open_once_its_neighbours_are_in` (nothing shows while its neighbours are out; then it shows open with them; out past its deadline, it shows closed with the table's count and stays closed), `a_group_counted_ahead_opens_though_the_list_moves`. Each fails with its rule taken out: the groups laid out before their counts, no top-down rule, no deadline, a deadline of 1.5 s, a deadline for the run in place of each read's, a row taken at its deadline opening when counted, a group the table counted not waiting for its neighbours, the scroll rule applied to a group with no row yet | Pass |
| 2026-12-13 | The inspector's reads and draws stay bounded | `type_table` `peek::tests`: `every_group_is_counted_ahead_eight_at_a_time` (sixty groups in a 480 × 360 window: sixty reads with no scroll, 8 out and the session's `reads_in_flight` 8, each one that lands starting the next, each once, no row ending in 0 at any step, "Empty 54" last), `leaving_a_node_sends_no_more_of_its_reads` (thirty groups held at the server: 8 sent; the view replaced by another node's: no further request for the node left, its 8 recorded `Dropped`, the next node's 30 read), `a_hidden_inspector_counts_no_group`, `a_row_the_cursor_passes_has_no_group_counted` (a view replaced 60 ms into its 120 ms wait reads nothing; the next one reads its 15 groups), `what_the_table_counted_is_placed_and_not_read_again` (the table counted 4 of 15: 11 reads, none of those four, one of them listed before any read), `counts_landing_draw_the_inspector_only_as_the_list_changes` (`docs/drawing.md`). Each fails with its rule taken out: only the first 24 read, no limit, reads started when the groups are laid out, no wait, the table's counts read again, a draw for every count. Each of these and the six above ran over 25 scheduler seeds | Pass. `type_table` 413 tests (401 before); the workspace 1,681, none failing |
| 2026-12-13 | A page is as it was | `peek::page::tests`, `node_page::tests` and the page's tests in `peek::tests` (`only_the_groups_drawn_are_read_and_scrolling_reads_the_rest_once`, `a_group_that_fits_its_page_is_read_once`, `relationships_with_none_fold_away_until_asked_for`) pass with no assertion changed. Two peek tests changed: `a_group_counted_while_scrolling_stays_closed` runs on a page, the one view that still counts a group as its row is drawn, and tells the groups counted mid-scroll by which they are, since a page pairs directions; `a_peek_of_a_tables_row_at_the_head_reads_the_edges_it_writes` lays the relationships out where it drew the group's row, since the neighbours of a group the table counted are read before it is listed. The comments of `relationships_with_none_fold_away_until_asked_for` and `a_peek_reads_only_what_the_table_did_not` name the groups that still keep a row uncounted | Pass |
| 2026-12-13 | The inspector before and after, against a server | Offscreen snapshots (`snapshot`, 1440 × 900) against Omnigraph 0.18.1 serving two scratch graphs: a Person with 18 relationship groups, one person with neighbours in 3, the table having counted 5; types with 15 and 60 groups; the same through `script/latency-proxy.py` holding each request 600 ms, 700 ms and 1,100 ms; the session's ledger (`reads:`) for the nodes with 15 and 60 groups | Before: `contributes 2`, three rows ending in 0, `knows 3`, five more ending in 0, `worksAt 1`, three more, "Empty 4"; on the 60-group node a column of rows ending in 0 to the dock's end. After: `contributes 2`, `knows 3`, `worksAt 1`, "Empty 15"; opened, the fifteen under it, the three above where they were; the 60-group node shows its four groups and "Empty 56". At 600 ms and at 1,100 ms a request: "Counting relationships…" alone, then `contributes` and `knows` both open with the line under them, then `worksAt` and "Empty 15", with no row ending in "…" or 0 in any frame. The 60-group node at 700 ms: two groups and the line, then three, then four, then "Empty 56". Reads as in Corrections: 10 and 10 for 15 groups, 28 and 55 for 60. Not checked: the personal graph, and the installed app |
| 2026-11-20 | Review of #161: an enum name, copying, and tints across graphs | `type_table` `an_enum_name_keeps_its_row_and_the_title_copies_it`, `an_unnamed_nodes_key_stays_copyable`; `studio_theme` `a_second_graph_keeps_the_first_graphs_types_apart`, `a_second_graphs_schema_leaves_the_first_graphs_tints`; each fails with its fix taken out | Pass. An enum name's row and menu stay and the title copies it; an unnamed node's key is in the meta line and copies; a second graph without Company leaves Person teal |
| 2026-11-21 | Bugbot on #161: a cleared name left the old name in the tab | `type_table` `node_page::tests::a_cleared_name_leaves_no_stale_tab_title`, which fails with the fix taken out | Pass. Once the node is read, a node with no name names its tab by its id |
| 2026-11-21 | Maintainer review of #161: one owner for the title's rule, tints per graph, an empty name | `type_table` `peek::page::tests`: `a_graphs_schema_draws_its_types_apart` (fails with the session's `TypeTints::of` taken out), `two_graphs_sharing_a_type_keep_their_own_tints`, `the_title_and_the_list_agree_on_the_name`, `an_empty_name_titles_the_page_by_its_id` (fails with the empty-name filter taken out), and the enum test, which fails if `title_role` stops refusing a picker; `studio_theme` `two_graphs_sharing_a_type_keep_their_own_tints` | Pass |
| 2026-11-20 | Second review of #161: the copied mark | `type_table` `an_enum_name_keeps_its_row_and_the_title_copies_it`, which fails with the fix taken out | Pass. Copying the title marks the title, not the key; copying the key marks the key |
| 2026-11-20 | The page reads as a document, and one graph's types take different tints | `type_table` `peek::page::tests`: `a_page_lists_nothing_its_title_and_meta_show` (name and slug rows absent on a page, present in the peek), `the_title_edits_the_name_on_a_click_or_f2` (a click on the title and F2 open the name's row; Esc closes it), `both_directions_of_a_relationship_sit_together` (Knows → and ← adjacent, the second without the type's name, where before every outgoing group came first), `a_groups_add_shows_only_under_the_pointer_or_while_adding`, `a_page_being_read_shows_bars_not_its_id`, `a_blob_is_a_card_whose_bytes_show_on_asking`, `a_card_shows_a_texts_first_lines_and_a_line_of_bytes`; `studio_theme` `one_graphs_types_get_different_tints`. Two older tests changed for the new look only: `a_long_texts_controls_and_folded_draft_sit_in_its_head` uses a `bio` property, since the name is now the title rather than a row, and `only_the_groups_drawn_are_read_and_scrolling_reads_the_rest_once` counts drawn groups in the list's order, which pairs directions. Offscreen snapshots against `script/dev-server` of person-000000, project-00000 and the note lance-versions, light and dark, and of person-000000 before its read lands | person-000000: "Radia Knuth" over "Person · person-000000", then title, email, born and tags as plain text in a 112 px column, then "Contributes → Project 1", "Knows → Person 4" over "← Person 1", "WorksAt → Company 1"; the column centred in its pane. lance-versions: an "attachment" card reading "Bytes 1.0 KB" with "00 01 02 03 04 05 06 07 …", no dump. Reading: bars for the title and three rows under "Person". Company brick, Person teal. No draw-count guard added: the page draws fewer elements than before (no pill boxes or kind icons), the same list and cached parts |
| 2026-11-18 | ⌘R reads a node's page again at the head, as its Refresh button does | `type_table` `peek::tests::cmd_r_reads_a_nodes_page_again` (another writer's commit changing the node; ⌘R with the page focused reads it at c2; fails with the handler taken out) | Bound only for a node read at its branch's head: a page held at a commit never moves, and an edge is read with its table. "Newer data · Refresh" names the key. Before, ⌘R read only the session and the page kept its old values |
| 2026-11-11 | A small group counted while the list scrolls stays closed | `type_table` `a_group_counted_while_scrolling_stays_closed` (30 relationships with one neighbour each: those counted before any scroll open; those counted over four scrolls stay closed; once still for `SCROLL_SETTLE`, the next one opens), failing with the rule undone (all 16 open); a person of the personal graph scrolled offscreen with its 60 groups landing (`snapshot` `measure:700,live`), 3.2 ms a frame median, 5.4 ms at most | Fixed. Ragnor saw the inspector stutter while its relationships loaded: no frame was slow, but each small group counted in view opened and pushed every row under it down while the list moved |
| 2026-11-07 | A save made anywhere moves the views showing it | `type_table` `a_write_made_elsewhere_moves_the_table_with_it` (fails with the announcement off: the table stays at `c1`), `a_write_made_elsewhere_moves_the_page_with_it`, `an_open_editor_takes_a_value_written_elsewhere` (unsaved text stays bound to the value it was typed over) | A table and a page at `c1` move to the write's `c2` with the new name and no "Newer data"; an idle editor shows the new value. Before, a save in the editor left the table it was opened from at the old commit, so the editor opened again from it read the old value there |
| 2026-10-29 | Views not drawn read nothing, a write out shows again on its branch, and ⌘S reaches a page with no field open | `type_table` `a_page_not_drawn_reads_nothing` (made, then the branch moved, with no window: no read, then drawn: read), `text_editor::tests::a_tab_not_drawn_reads_nothing` (an editor in a window that draws a blank root), `a_nodes_page_reads_it_and_names_its_tab` (extended: the saved label names a restored page before it reads), `a_write_out_shows_again_on_its_branch` (main → fix → main before the write lands), `a_page_with_no_field_open_saves_its_drafts_with_cmd_s`; the Blob tab's first read asked after its draw, and only when it can start | All pass. Before: every restored page and text editor read its node at start and at every branch move, shown or not; a write's markers went with a branch switch, so coming back before it landed let the property be written again; a page's own focus sat outside its view, so ⌘S saved nothing until a field was open. A first version of the Blob tab's deferral redrew itself in a loop while waiting for the schema, caught by its tests hanging |
| 2026-10-28 | A save that finds its own value written closes the field, one write of a property is out at a time, and markdown is made once | `type_table` `a_conflict_with_the_value_typed_closes_the_field` (a write matching nothing at a head that holds what it would write), `a_second_write_of_a_property_waits_as_a_draft`, `a_texts_markdown_is_made_once_while_it_stands` (a text kept, changed, plain, then cleared) | All pass. Before: the field reopened saying the value had changed elsewhere to what the person typed; two writes of one property could both go; the markdown views were walked with an allocation per property each frame (texts were already parsed once) |
| 2026-10-21 | A long text's controls sit in its head | `type_table` `a_long_texts_controls_and_folded_draft_sit_in_its_head` (a page's name made long: "Open in the editor" within the head's bounds; folded with a draft, its dot there), failing with the controls appended after the text as before, the button 32 px under the head | A regression review found the long text's "Open in the editor", saving dot and "Copied" stacked under the text, each a 32 px line, the hover-only button a blank strip, and a folded text's draft without its dot |
| 2026-10-21 | A property reads as a row with its value in a pill; a long text leaves its pill; a relationship lists its neighbours as rows | `type_table` `a_long_text_leaves_its_box_and_a_short_one_stays` (a name, an email-like value with no words to wrap at, a sentence); `studio_ui` `property_and_control_parts_draw_at_their_sizes`; the 163 other `type_table` tests unchanged (fields, drafts, conflicts, relationship writes, Blob slots); offscreen snapshots of person-000001's peek in the dev graph, at rest and with the pointer on a neighbour and on a header, and of keyset-paging in the `notes` graph | Name, email and dates in pills beside their icons; tags wrapped as pills; "contributes → Project", "knows → Person" and "worksAt → Company" over rows of marks and names, the × and the "+" only under the pointer; the note's body under a "body" fold at the full width. A first pass boxed neighbours as values with their × and "+" always shown, which read as clutter beside the reference |
| 2026-10-21 | A field open when the view follows another branch stays a draft there | `type_table` `open_fields_stay_drafts_on_the_branch_a_page_leaves` (name refused with a 403 and opened again with its notice, title being typed), failing with the fields cleared as before; `peek` `a_refused_field_opens_again_with_its_text_and_reason` (the peek going keeps the refused text) unchanged | After the session moved to fix, main held name "Ada Lovelace" bound to "Ada" and title "Countess" bound to null, fix none, and no field stayed open. Before, both texts were lost: a field with a notice stays open after a blur, so nothing else had kept it |
| 2026-10-20 | A draft retyped elsewhere while its save is out stands | `graph_store` `drafts_wait_with_their_branch` (settled only as it went out); `type_table` `a_save_that_lands_after_a_branch_switch_keeps_the_new_branchs_draft` (a landed and a refused cell save over a retyped draft), `a_batch_reads_its_rows_again_in_one_read` and `peek` `a_conflict_is_bound_to_the_value_read_at_the_head` (a batch's and a node's drafts read again) | The retyped draft keeps its text after the save lands or is refused, and no editor reopens over it; a draft unchanged since the save settles as before |
| 2026-10-18 | A node's relationship groups are read as their rows are drawn | `type_table` `only_the_groups_drawn_are_read_and_scrolling_reads_the_rest_once` (60 groups on a 480 × 360 page, then scrolled to the end), `a_peek_reads_only_what_the_table_did_not`, `relationships_with_none_fold_away_until_asked_for`; offscreen snapshots against a local server holding a made-up graph whose Person takes part in 72 relationship groups, with the server's read requests counted | The table alone took 13 requests and the table with a row's peek 37, where the peek used to read all 72 groups and the node. Opening the page took 31 requests; scrolled to its end, 79, each group read once. Groups read as empty kept their rows, and small ones opened once read |
| 2026-10-17 | A node lists only the relationships it has | `type_table` `relationships_with_none_fold_away_until_asked_for` (not counted, with neighbours, with none, a failed count, a write out, the row open, adding with it closed); offscreen snapshots of Leslie Wirth's page, then with Empty opened | Three groups with neighbours, then "Empty 1"; opened, `contributes Project` with "+" and 0 appeared under it and the rows above stayed where they were |
| 2026-10-16 | One draft per branch, shared by tables and pages | `graph_store` `drafts_wait_with_their_branch`; `type_table` `a_field_left_changed_is_a_draft_the_table_shows_and_save_lands` (a page's draft in the type's table, ⌘S on the page: one commit, gone from both), and the table's own tests unchanged; an offscreen snapshot of Project Fable 36 with name left changed | "Project Fable 36 (draft)" with a dot and "1 change not saved · Discard · Save" under the title |
| 2026-10-16 | A text cell with lines or markup opens in the editor | `type_table` `a_text_cell_with_lines_opens_in_the_editor_not_the_cell`; an offscreen click on keyset-paging's body cell in the `notes` graph | The click opened "Keyset paging · body" in the editor; a plain name still edits in its cell |
| 2026-10-16 | Relationships are added and removed from the node | `gq_language` `relationship_queries_compile_in_both_directions` (the neighbours read returns `$e.@id as edge_id` and compiles); `type_table` `a_relationship_is_removed_on_the_second_press`, `a_refused_relationship_says_why_on_its_group`; `$e.@id` read through the 0.13 server with `omnigraph query`; offscreen snapshots of Radia Knuth's page: "+" on worksAt, "Liskov", ↵, then × twice on Liskov Systems; the CLI read three, then two workplaces | The search listed four Liskov companies with the first highlighted and "↑↓ choose · ↵ add · esc cancel · write · main"; ↵ made worksAt 3 with Liskov Systems listed; the first × press read "Remove", the second made it 2 again |
| 2026-10-16 | A text property opens in its own editor with a live preview | `type_table` `a_saved_text_is_bound_to_the_value_read_and_leaves_the_tab_clean` (typed text over the value read at `c1`), `a_text_changed_elsewhere_is_kept_and_offered_both_ways` (a write matching nothing), `a_refused_text_is_kept_with_the_reason`; offscreen snapshots of Keyset paging's body: the split editor, a line typed, ⌘S; the CLI read the new body, and it was set back | The preview followed the typed line; ⌘S toasted "Set body of keyset-paging · committed to main" and cleared the tab's dot, while the Note table's tab took its newer-data dot |
| 2026-10-16 | A field edits in place and saves value-bound | `type_table` `a_saved_field_moves_the_view_to_its_own_commit` and `a_refused_field_opens_again_with_its_text_and_reason` (a 403: old value back, the field open with the typed text and a refusal), both on a page made before the schema was read; offscreen snapshots of Project Fable 36: the editor over `name`, then ↵; the CLI read the new name, and it was set back | The editor's text sits on the values' edge once the frame reaches back by its padding, border and Zed's editor inset (the font's descent, its gutter margin); the hint reads "↵ save · ⇧↵ line break · esc cancel · write · main"; after ↵ the title and the field read the new name at the page's own commit, with no "Newer data". A page restored before the schema was read used to fail with "The schema is still loading."; it now reads its node when the schema arrives |
| 2026-10-16 | Text values read as markdown | `studio_ui` `text` tests (plain values such as `foo_bar_baz` and `3 < 4` stay plain; headings, emphasis, lists, line breaks, links and code are markup; a cell's first line drops the markup); `type_table` `a_text_cell_shows_its_markdowns_first_line` (keys, enums and lists are not parsed); offscreen snapshots of the `notes` graph after giving two notes a markdown and a multi-line body (`dev/notes-seed.jsonl`) | The page renders the heading, bold, inline code, the list and the link, headings near the body's size (Zed's agent style); the peek keeps the plain body's three lines; capitals measure the same as the labels beside them once the size is set on the element around the markdown, since GPUI's text runs carry no size; the table cell reads "Keyset paging…" |
| 2026-10-16 | Part 1: a node's page and the ways to open it | `type_table` `a_nodes_page_reads_it_and_names_its_tab` (label as the tab title, one tab per node and commit, remembered and restored, a held page never newer); `studio_workspace` `an_asked_for_peek_shows_the_inspector_that_selection_leaves_hidden`; offscreen snapshots of Radia Knuth's page and of a peek | The page lists every property and opens every non-empty relationship group; the tab reads "Radia Knuth"; the peek has ↗ beside Explore and the footer "⌘↵ Open"; a peek asked for while the right dock was hidden shows it |
| 2026-10-16 | The flows above are today's | A read of `type_table`, `relationship_tree`, `graph_canvas`, `inspectors`, `review` and the keymaps, citing file and line | As listed under "What exists today" |
| 2026-10-16 | 0.13 keeps unknown annotations and the compiler exposes them per property | `docs/user/schema/index.md:139` at Omnigraph main; `git show v0.13.0:crates/omnigraph-compiler/src/schema/ast.rs` | "retained as metadata"; `PropDecl { name, prop_type, annotations }` |
| 2026-10-16 | D2 and edge update rules | `docs/dev/writes.md:376-379`, `docs/user/mutations/index.md:90-92` at Omnigraph main | One mutation constructive or destructive; edges have no update |
| 2026-10-16 | 0.13 keeps a property annotation it does not know, but only from the start | `omnigraph` 0.13.0 on a scratch graph: `init` with `body: String? @format("markdown")`, `schema show`; `schema plan` adding the annotation to an existing property, then a new property and a new type carrying it | `init` and `schema show` keep it verbatim; adding it to `Note.body`: "supported: no … changing annotations beyond @description/@instruction is not supported in schema migration v1"; a new property or type with it: "supported: yes" |
| 2026-10-16 | Plain text keeps its lines when rendered as markdown | `crates/markdown/src/markdown.rs:3292-3295` at Zed `v1.23.2` | `MarkdownStyle::soft_break_as_hard_break` renders a soft break as a line break |
| 2026-10-16 | `markdown_preview` cannot be used as it is | `crates/markdown_preview/Cargo.toml` at Zed `v1.23.2` | Depends on `workspace` and `project` |
| 2026-11-09 | A page hides the relationships with none until its eye shows them, and Collapse all closes every group; the peek keeps its Empty row | `type_table` `relationships_with_none_fold_away_until_asked_for`; `only_the_groups_drawn_are_read_and_scrolling_reads_the_rest_once` with them shown | Pass. Not yet checked in the running app |
| 2026-12-18 | A link a cell shows opens from the table | `studio_ui` `a_cell_opens_the_first_link_of_its_first_line` (also run standalone against `pulldown-cmark` 0.13.6 with Zed's `PARSE_OPTIONS` at `87d09998c570`); `type_table` `alt_click_opens_the_link_a_text_cell_shows` and `open_link_is_offered_on_a_cell_that_shows_one` (`TestPlatform::opened_url`); Zed `crates/markdown/src/markdown.rs` at `87d09998c570` opens a clicked link with `cx.open_url` and filters no scheme | The first link of the first line opens, a link below it does not, a bare address the parser does not link does not; a plain click opens nothing; ⌥-click on plain text is a plain click; ⌥↵ is offered only on a cell that shows a link |

## Corrections

- **The text editor's tab names its node** (2026-12-21). It came with spec 055's step 2 (#229)
  and went with the control socket (#250); it is back as the person's own. Without it the tab
  showed no thing, so Copy Link on it gave the bare graph. `type_table` `text_editor::tests::the_tab_names_its_node` checks it, and fails on
  `7141b83f`.
- **A page hides groups found empty** (Ragnor, 2026-11-09). This design kept a group read as
  empty in its row, since hiding it pulls the next groups into view and reads them. A page now
  hides them as a tree does, so a node whose groups are mostly empty reads every count, one per
  group, until the page is full or none is left. The peek keeps the rows in place.
- **The inspector counts ahead and folds the relationships with none** (Andrew, 2026-12-13).
  The peek kept every group in the row it was laid out in before its count, so on a type with
  fifteen groups of which three have neighbours it showed twelve rows ending in "0" with the
  three among them; only what the table had counted folded into "Empty". It now counts every
  group the table did not count before it lists it (§4), and such a node shows its three
  groups and "Empty 12". Why this and not a page's rule: a count that lands still moves no row
  shown. A first build the same day counted only the first 24 uncounted groups, with one
  deadline of 1.5 s for the run. On the owner's graph (a remote server at about 0.7 s a
  request, a type with 92 groups) that left the groups past the 24th as rows ending in "0" and
  let the third round of eight pass the deadline, so the cap went and the deadline became each
  read's own, 3 s.
  - *What it costs in reads.* One group read for every group the table did not count, and one
    for a small group it counted without listing its neighbours, when the cursor rests on a
    node: each one request, a second for a group with more than eight edges, 8 at a time, in
    the groups' order. Before, it read the groups whose rows were in view. The cost is bounded
    by the type's own number of groups and by how long the person stays: moving to another
    node drops the reads out and sends no more. The wait before a peek that follows the cursor
    reads is unchanged, so the rows the cursor passes still read nothing, and a group the
    session already holds a count of 0 for is answered with no request, as on a page (spec
    030, a group counted empty).

    Measured through the session's ledger (`snapshot` `reads:`) against Omnigraph 0.18.1 in a
    1440 × 900 window, the table having counted the 6 groups of its first relationship
    columns: the `studio_neighbours` the inspector sent when a row was selected.

    | Node's type | Before | After |
    |---|---|---|
    | 15 groups, 3 with neighbours | 10: all 15 rows were in view, 9 of them not counted by the table, and the neighbours of 1 it counted | 10, the same reads |
    | 60 groups, 4 with neighbours | 28 for the rows in view, 55 once scrolled to the end | 55 with no scroll: the 54 the table did not count, and the neighbours of 1 it counted |

    At 8 at a time 55 reads are seven rounds, about 5 s where a request takes 0.7 s, the rows
    showing from the top meanwhile.
  - *What it does not fix.* A read that takes longer than 3 s: its group takes a row ending in
    "…" and keeps it, with a "0" if it has none. And the wait: "Empty" and its number show only
    once the last group is counted, seven rounds for the 60-group node above.
