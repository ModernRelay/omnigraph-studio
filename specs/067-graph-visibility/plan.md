# 067: Choosing a graph, hiding it, and clearing what Studio keeps of it

Status: its Connection section's "Manage connections…" is replaced by [068](../068-connections-page/plan.md); built 2026-12-30; revised 2026-12-31 (one Connection section, narrow layout, no cap on hidden graphs; branch `feat/graph-visibility-b7`). Builds on [053](../053-graph-list/plan.md)
and [059](../059-unified-graph-picker/plan.md); replaces their Remove….

## Problem

"Remove…" sat in the graph picker, beside Pin and Rename, and did three things under one word:
took a graph out of the list, deleted its tabs, drafts and saved queries, and (for a stale
entry) was the only way to make a mark go away. Discovery brings a graph straight back, so a
person who removed one to tidy the list saw it return, with its saved queries gone. Choosing a
graph, tidying the picker and deleting local work are three questions with three costs; one
button answered all of them and the destructive one was a click from the list.

## Principles

- IV: a deletion says what goes and what stays, asks, and is the only deletion. Hiding and
  unpinning remove nothing, and say so.
- V: nothing moves under the person. A hidden graph stays out through a refresh, discovery, a
  pin and a recent place.
- VI: a control shows its key (the menu's Pin shows ⌘D), a disabled one says why.
- VII: loudness matches cost. Hide and Rename are quiet and reversible; Clear asks.
- VIII: one action per verb: `OpenGraphMenu`, `OpenConnections`; Hide, Rename and Copy are menu
  entries, not actions, since only the menu offers them.
- XII: the validation log.

## What exists today (checked)

- The picker's panel for a listed graph offered Pin, Rename… and Remove…; a graph a source only
  offers offered Pin; a stale entry (changed, gone, made again) offered Use the new address,
  Keep and Remove… (`crates/command_palette/src/graphs.rs` at `992c8d03`).
- `RemoveListedGraph` deleted the entry, its pin and recent place, its `graphs` settings (saved
  views, per-graph settings), its saved queries' folder and its tabs file
  (`graph_move::delete_saved_state`).
- Tabs and drafts are one file per graph, `workspaces/<hash of the key>.json`
  (`studio_workspace::workspace_file`); saved queries are `.gq` files under `queries/<key>`;
  saved views live in the settings file's `graphs` entry.
- `graph_windows::window_saving` says whether a window has the graph open or is opening with it
  (spec 053, Correction 16).
- A graph's name is the list entry's `label`; a graph a source offers is in no list until opened.
- Address text is canonical: no credential, query or fragment (`address`, `graph_list::canonical`).

## Design

Three separate things, each in its one place.

### 1. Choosing: the picker, with one menu

The Graphs scope lists, searches, switches and pins, as 059 has it. **It has no Remove**: not on
a row, not in a panel, not for a stale entry. A stale entry offers Use the new address (when its
target moved) and Keep, as before, and its menu offers Hide. A server that needs the person
keeps its panel and its Try again, Connect, Sign in and Copy access request; hiding a graph does
not hide its server's row in Connections.

Every graph row (listed, offered, or the environment's) has **one menu**, drawn by the design
system's context menu, opened three ways that are one: a **right click** on the row, the row's
**ellipsis** (shown on the highlighted row and while the pointer is over a row), and the
keyboard action **`OpenGraphMenu`** (⌘. · Ctrl+. · Shift+F10) for the highlighted row. Entries:

| Entry | Does | For |
|---|---|---|
| Pin / Unpin (⌘D) | the pin, as 059 | listed and offered graphs |
| Rename… | the panel's name field, as 053; saved as the entry's label | listed and offered graphs |
| Copy address | the graph's server or cluster and its id (`Address::copy_text`) | every graph |
| Hide | hides the graph in the picker (below), and says where to show it again | every graph |

The panel under the list no longer repeats Pin, Rename and Remove; it keeps what is about the
graph's state (the mark, why it fails, what fixes it). Rename on a graph a source only offers
keeps it in the list under that name, as opening it keeps it (053); the name is Studio's own and
is never sent anywhere.

### 2. Hiding: local presentation, Settings › Connection

`graph-picker.json` (spec 059's file, beside pins and recents) holds `hidden`: for each graph its
address key, the name it was shown by and where it lives, once each, in the order hidden. It is
read into a set found by key (`graph_prefs::HiddenSet`), so the picker's one lookup per row costs
the same however many graphs are hidden. **Nothing bounds it**: no cap, and a start or a merge
with the saved file drops nothing; a key repeated in a file is kept once, in its first place. The
picker leaves every hidden key out of all its sources (the list, a source's offer, a cluster's)
before it ranks or sections, and a key still counts as seen so no other source lists it in its
place. Pins and recents are not touched, so a graph shown again is where it was. A move to
another address (053) carries the hiding with it, in its place (`graph_prefs::rekey`).

The environment's server's graphs come and go with the session (053, rule 6), so they cannot be
hidden, as they cannot be pinned or named: their menu is Copy address alone. Nothing of a session
is kept past it.

Hiding closes no window, deletes no entry, connection, setting or saved work, and sends nothing.
A graph opened by a link or by its ID still opens: hiding is about the picker's rows.

**Settings › Connection** is the section that already held the server's health check; the
picker's two things follow its fields, in the same section, so there is one place and one name.
*Sources*: Manage connections… opens the picker's own Connections view (`OpenConnections`), where
a server or control plane is connected, signed in to and tried again. *Hidden graphs*: "Show a
hidden graph in the picker again." Each hidden graph by name and place with **Show**, listed from
what was saved, so a graph no source offers any more can still be shown. Empty: "No hidden
graphs." A search for "hidden", "sources", "manage" or "connection" finds them.

### 3. Clearing: Settings › Storage

For each graph of the list, a row with its name and address and **Clear local workspace…**; the
page says "Clear saved tabs, layout and unsaved drafts on this computer. Saved queries and views
stay." The confirmation replaces the button in the row:

> **Clear notes?** http://127.0.0.1:8787 (graph notes). Deletes its saved tabs, layout and
> unsaved drafts. Saved queries and views stay. · **Clear workspace** · Cancel

It deletes the one file `workspaces/<hash>.json` (`graph_move::clear_workspace`) and nothing
else: not the queries folder, not any `.gq` file, not the settings file's entry (saved views,
per-graph settings), not the list entry, name, pin or hiding. It sends no request to any server.
It is **off** while a window has the graph open or is opening with it (the row says "Close notes
in its window first.") and while nothing is saved ("Nothing saved.", on the button's tooltip). It
is checked **again when confirmed** (`listed_graphs::clear_local_workspace`), since the graph may
have opened since it was asked, and an error is said in the page ("Not cleared: …") and deletes
nothing it did not name. Nothing is confirmed by typing.

### Narrow panes

The settings tab measures its width. Narrower than 480 px (a 640 px window with both docks open
leaves the tab about 360 px; a 1100 px one about 500 px, which keeps the column) its sections are chips above the page
instead of a 200 px column beside it, the page's side padding shrinks, and the header wraps: the
search keeps at least 70 % of its width and the folder and keyboard buttons wrap under it rather
than squeeze it to a stub. Setting rows already stack their control under the text when the page
is narrow. No dock changes.

### Retired

`RemoveListedGraph`, the Remove… buttons and their confirmation, `graph_move::delete_saved_state`
and the pin-and-recent forgetting that went with them, and `ConnectionRegistry::remove_entry`
(left for the registry's tests alone, behind `cfg(test)`). A list saved by an earlier Studio
reads as it was; `graph-picker.json` without `hidden` reads with none hidden.

### Layout

Settings' Connection and Storage use `setting_row`, which stacks its control under its text when
the page is narrow, and the picker's menu is the design system's, snapped to the window.

## Decisions

- **Hide over Remove.** The reason to remove was tidiness, which is a view's concern; deletion
  of work is a different act with a different cost. Trade: a hidden graph's entry and saved
  state stay on disk until the person clears them in Storage.
- **Hiding in `graph-picker.json`** over the list's entry: it applies to graphs no entry holds
  (offered), survives a source dropping and offering a graph, and is not a claim
  about the list. Trade: a second file read for rows (read once at start, as pins are).
- **The hidden list keeps names**, since it must be shown with nothing offering the graph.
  Trade: a name can go stale; the address key is what decides.
- **Clearing deletes the tabs file only.** Saved queries, views and settings are authored work.
  Trade: clearing does not free their space; deleting them is a file manager's job, by hand.
- **One menu, three openers** over a panel button each: the button row duplicated the keys and
  grew a verb per feature; a menu is where a fourth verb goes.
- **Confirmation in the row** over a modal: one place for the words, nothing to focus, and it
  fits a narrow page.
- **Rename of an offered graph keeps it in the list**, as opening does, over a second store of
  names. Trade: renaming adds an entry.
- **Settings reuses the picker's Connections** by opening it, over a second connections page, and
  adds to the existing Connection section over a section of its own with a near-identical name.
- **No cap on hidden graphs** over a bound: a cap either drops what a person chose or refuses
  the choice; a keyed set costs the same at any size.

## Deferred

- Showing and clearing from the status bar's graph menu.
- A per-graph size of what Storage would free.
- Deleting saved queries or views from Studio (by hand today).

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-12-31 | Hidden graphs are stored in order, held once and found by key, merged with none lost (5,000), follow a moved graph in place; an older file reads | `graph_prefs` `hidden_graphs_survive_a_restart`, `a_hidden_graph_is_held_once_and_found_by_its_key`, `hidden_graphs_merge_once_and_none_is_lost`, `a_moved_graph_stays_hidden_in_its_place`, `a_file_from_before_hiding_reads` | Pass |
| 2026-12-31 | The environment's graphs offer Copy address only | `graphs_lists_the_environment_servers_graphs_and_adds_none` | Pass |
| 2026-12-31 | `cargo deny` passes: zbus 5.19.1 and 6.9.0 (RUSTSEC-2026-0740) raised to 5.19.2 and 6.10.0 in `Cargo.lock` only | `cargo deny check` | Pass |
| 2026-12-30 | Hide leaves a graph out whichever source offers it, through a refresh and a search, changes nothing else, and Show restores it pinned | `command_palette` `hide_leaves_a_graph_out_and_changes_nothing_else`, `a_listed_graph_is_hidden_the_same_way` | Pass |
| 2026-12-30 | Pin and Copy address from the menu; the copy holds no credential | `the_menu_pins_and_copies_the_address`; `graph_store` `a_copied_address_holds_no_credential` | Pass |
| 2026-12-30 | Rename names an offered graph too | `rename_names_an_offered_graph_too` | Pass |
| 2026-12-30 | The menu opens by right click, ellipsis and key, with the keyboard in it; none on Connections' rows | `the_menu_opens_from_a_right_click_and_the_ellipsis` | Pass; fails without the deferred refocus |
| 2026-12-30 | No action removes a graph | `no_graph_is_removed_from_the_picker` | Pass |
| 2026-12-30 | Clearing deletes only the tabs file and keeps saved queries, files, settings and the list | `graph_move` `clearing_removes_only_one_graphs_tabs_and_drafts`; `studio` `clearing_a_local_workspace_asks_and_deletes_only_tabs` | Pass |
| 2026-12-30 | Clearing is refused for an open graph, for one a window is opening with, and checked again when confirmed | `clearing_waits_for_a_window_opening_with_the_graph`, `clearing_is_refused_for_an_open_graph_and_checked_again_at_the_end`, `the_lists_actions_run_from_a_window` | Pass |
| 2026-12-30 | A failed clearing says so and deletes nothing it did not name | `a_clearing_that_fails_says_so`, `a_workspace_that_cannot_be_cleared_says_so` | Pass |
| 2026-12-30 | A hidden graph no source offers is listed and shown again from Connections | `hidden_graphs_are_shown_again_from_connections` | Pass |
| 2026-12-30 | What the person sees | Offscreen snapshots before and after, synthetic servers only | See the PR's `…-screenshots` branch, `b7/visibility/` |
