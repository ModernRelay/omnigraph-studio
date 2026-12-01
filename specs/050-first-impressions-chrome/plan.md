# 050: first impressions, quiet chrome, a labelled switcher, docks that yield

Status: landed in one pull request · 2026-12-01

From the Linear study (`report.md` top 10, items 1 and 2; `navigation.md` rules R7–R9 and
sections 5.1, 5.4, 5.6). The study's patterns, not Linear's look.

## What changes

| Area | Change |
|---|---|
| Filter field | The empty field reads "Filter in words…". Without an OpenRouter key its tooltip says what is missing, and a sentence sent without one fails with that reason. Before: "OpenRouter key needed · Filter in words" as the toolbar's first control |
| Inspector, nothing selected | "Select a row to see its fields" and a line on what the inspector is |
| Server name | A server from the environment reads "Local server" on this machine, else its address (`ServerEntry::display_name`). Before: "environment" |
| No tab open | The graph and branch, "265 nodes · 3 node types · 4 edge types", and one action: open the largest node type's table. Before the counts are read: Search |
| Start-up notices | Several server notices are one toast, "N servers could not be used", with "Show log"; each notice's words, with paths, go to the log. One notice keeps its own words |
| Quiet chrome (tokens in `studio_ui::ds`) | `surface::sidebar` dims the flat sidebar; `surface::rule` is one step softer; `opacity::HINT` softens column type hints; a control chip has no ring at rest, only under the pointer or while set |
| Panel switcher | Data, Queries, Branches, Commits, Conversations as words at the top of the sidebar, over a "Find" row. The status bar keeps only the sidebar toggle. `ActivatePanel` gets keys for `commits` and `agent-conversations` (`⌃⇧4`, `⌃⇧5`; `⌘⇧4`, `⌘⇧5` on macOS) |
| Docks yield | Below 960 px the inspector leaves the row; below 720 the sidebar does too. A dock that yielded is drawn over the document, under a scrim, while it is asked for (`ToggleSidebar`, `ToggleInspector`, a panel key); a tab picked in the overlaid sidebar closes it. The dock's own open state is kept |
| Inspector rail | The inspector starts hidden, as a 32 px rail with its button, in every window width |

## Where the constitution wins over the study

- **V (nothing moves under you) over `navigation.md` R7.** R7 opens the inspector on the first
  selection. A selection that opened a dock would move the table under the pointer, and a
  workspace test already pins "what is selected never opens it". So the inspector is a rail until
  the person opens it (button, `ToggleInspector`, `Space`'s existing peek), and a window restored
  with it open keeps it open.
- **Vocabulary over `navigation.md` §2.2.** The switcher says "Conversations", as the audit
  settled, not the study's "Chat"; the row wraps to a second line where it must.
- **VI (every control explains itself).** The switcher's tooltips show each panel's key; a
  disabled-feature message moved from the placeholder to the tooltip, where VI wants it.

## Known limits

- `⌘⇧3`, `⌘⇧4` and `⌘⇧5` are macOS's screenshot keys. A Mac that has them on may not deliver
  them to Studio; they are ordinary keymap entries and can be rebound. Not checked on a Mac.
- No minimum window size is set; below 480 px the document itself is the limit.

## Validation

Offscreen snapshots at 1440×900, 900×700 and 480×800 against `script/dev-server` (before and
after in the pull request). Tests: `docks_yield_in_steps_as_the_window_narrows`,
`the_empty_centre_names_the_largest_node_type_and_counts`,
`a_server_from_the_environment_reads_as_what_it_is`, and the inspector tests, which now open the
inspector first.
