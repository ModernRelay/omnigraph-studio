# 067: Choosing a graph, hiding it, and clearing what Studio keeps of it

Status: built 2026-12-30 (branch `feat/graph-visibility-b7`). Builds on [053](../053-graph-list/plan.md)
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

### 2. Hiding: local presentation, Settings › Connections

`graph-picker.json` (spec 059's file, beside pins and recents) holds `hidden`: for each graph its
address key, the name it was shown by and where it lives. The picker leaves every hidden key out
of all its sources (the list, the environment's, a source's offer, a cluster's) before it ranks
or sections, and a key still counts as seen so no other source lists it in its place. Pins and
recents are not touched, so a graph shown again is where it was. A move to another address (053)
carries the hiding with it (`graph_prefs::rekey`). Up to 512 hidden; past that the menu says so.

Hiding closes no window, deletes no entry, connection, setting or saved work, and sends nothing.
A graph opened by a link or by its ID still opens: hiding is about the picker's rows.

**Settings › Connections** has two things. *Connection sources*: Manage connections… opens the
picker's own Connections view (`OpenConnections`), where a server or control plane is connected,
signed in to and tried again; there is one such place, not a copy. *Hidden graphs*: each hidden
graph by name and place with **Show**, listed from what was saved, so a graph no source offers
any more (a server gone, a cluster deleted) can still be shown or forgotten. Empty: "No graphs
are hidden."

### 3. Clearing: Settings › Storage

For each graph of the list, a row with its name and address and **Clear local workspace…**. The
confirmation replaces the button in the row:

> **Clear local workspace?** *notes* at *https://server.test (graph notes)*. This
> deletes the open tabs, their layout and the unsaved drafts Studio keeps for it on this
> computer. It keeps your saved queries and files, saved views and settings, and does not change
> the graph or its server. · **Clear workspace** · Cancel

It deletes the one file `workspaces/<hash>.json` (`graph_move::clear_workspace`) and nothing
else: not the queries folder, not any `.gq` file, not the settings file's entry (saved views,
per-graph settings), not the list entry, name, pin or hiding. It sends no request to any server.
It is **off** while a window has the graph open or is opening with it ("Close notes in its
window first. Its tabs are saved as it closes.") and while nothing is saved ("Nothing is saved
for this graph."), each on the button's tooltip. It is checked **again when confirmed**
(`listed_graphs::clear_local_workspace`), since the graph may have opened since it was asked, and
an error (a window opened, a file that cannot be removed) is said in the page ("Not cleared: …")
and deletes nothing it did not name. Nothing is confirmed by typing.

### Retired

`RemoveListedGraph`, the Remove… buttons and their confirmation, `graph_move::delete_saved_state`
and the pin-and-recent forgetting that went with them, and `ConnectionRegistry::remove_entry`
(left for the registry's tests alone, behind `cfg(test)`). A list saved by an earlier Studio
reads as it was; `graph-picker.json` without `hidden` reads with none hidden.

### Layout

Settings' Connections and Storage use `setting_row`, which stacks its control under its text when
the page is narrow, and the picker's menu is the design system's, snapped to the window.

## Decisions

- **Hide over Remove.** The reason to remove was tidiness, which is a view's concern; deletion
  of work is a different act with a different cost. Trade: a hidden graph's entry and saved
  state stay on disk until the person clears them in Storage.
- **Hiding in `graph-picker.json`** over the list's entry: it applies to graphs no entry holds
  (offered, environment), survives a source dropping and offering a graph, and is not a claim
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
- **Settings reuses the picker's Connections** by opening it, over a second connections page.

## Deferred

- Showing and clearing from the status bar's graph menu.
- A per-graph size of what Storage would free.
- Deleting saved queries or views from Studio (by hand today).

## Validation log

| Date | Claim | Check | Result |
|---|---|---|---|
| 2026-12-30 | Hidden graphs are stored, read back, merged once, bounded, follow a moved graph; an older file reads | `graph_prefs` `hidden_graphs_survive_a_restart`, `hidden_graphs_merge_once_and_are_bounded`, `a_moved_graph_stays_hidden`, `a_file_from_before_hiding_reads` | Pass |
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
