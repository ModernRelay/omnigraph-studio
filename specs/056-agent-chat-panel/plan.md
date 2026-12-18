# 056 Agent chat panel (prototype)

**Status**: prototype, 2026-12-11; revised after three reviews of PR #232 (2026-12-15), split
on 2026-12-16, and revised after a fourth review, of #235 (2026-12-16). This plan describes the conversation and its demo: the agent panel, sessions and
their tabs, the store, and a recorded Claude Code conversation played through Claude Code's own
protocol. Nothing runs on this computer. Running Claude Code or Codex here is the next step
(Live execution, below), in PR #232.

## Problem

PR #199 removed the agents panel (spec 011, 013): its Omnigraph CLI home, loopback TLS gateway
and UI tool server were more liability than they were worth. What people still want is a
conversation with the coding agent they already use, beside their graph, that reads well while
it works: text that streams evenly, tools whose state is plain at a glance, and the agent's
requests for approval and its questions where the hand already is. This first part settles how
that conversation looks, moves and is kept, with a demo that needs nothing installed.

## Principles

Constitution I (Studio reaches Omnigraph only over HTTP: the agent is given nothing of
Studio's), VI (every state says what it is: running, waiting for you, done, failed), VII (motion
only for changes the person should follow, none where the system reduces motion).

## What exists today (checked)

- Docks and panels: `studio_workspace::Workspace::add_panel`, `set_panel_focus`,
  `register_action` (`crates/studio_workspace/src/studio_workspace.rs`).
- Zed's `markdown` crate renders replies (`markdown::MarkdownElement`, `MarkdownFont::Agent`).
- GPUI's `ListState` with `FollowMode::Tail` keeps a list at its end while it grows.
- Claude Code's streaming JSON dialect (`claude -p --input-format stream-json --output-format
  stream-json --verbose --include-partial-messages --permission-prompt-tool stdio`, Claude Code
  2.1.328), which the demo's recordings and two captures of a signed-in run are in.

## Design

Two crates:

- `agent_provider` (layer 2, no `gpui`): `AgentEvent` out, messages (`Session::say`) and
  `Command`s in, a `Provider` trait, `PROVIDERS` as data (label, program, context window). A
  `Protocol` reads a program's dialect as deltas and writes what Studio says back; `serve` runs
  one over any pair of lines. `ReplayProvider` plays recordings through it, and the demo
  (`DemoProvider`) is such a replay of Claude Code (`claude.rs`, its protocol). `PromptContext`
  is the one seam for what a later version tells the agent (the graphs open); it is empty.
- `agent_chat` (layer 5): the panel in the right dock (`agent-chat`), its actions forwarded from
  the workspace so keys and the palette reach them anywhere. `Conversation` folds events into
  entries; `Pacer` gives streamed text out at about 30 Hz in whole words (90 chars/s floor,
  220 ms catch-up); `motion` holds the curves, tweens, shimmer, dot spinner and context ring;
  `DrivenClock` moves the demo with GPUI's clock, so tests and offscreen recordings keep pace,
  and only while a pause of the demo waits on it, so a demo waiting on the person or played out
  wakes nothing.

Every session plays the demo: a message is answered by the recordings, which part where the
person allows or declines an edit and answers a question, and say, once they run out, that this
is a demo. The panel shows "Demo" where a running agent would show its folder.

Motion is Studio's (`studio_ui::motion`): rows and cards arrive over `ENTER` (150 ms), folds
and the send button's width glide over `GLIDE` (220 ms) and retarget mid-flight; the chat's
own curves (`agent_chat::motion`) are the shimmer over live labels (a band across the letters
every 1.6 s) and the stream's tick. Agent work shows Studio's working mark (`ds::working_mark`,
a 3 × 3 dot wave); I/O shows `ds::spinner`. All of it is still where the system reduces motion.

Icons are Zed's (`IconName`): its brand mark for Claude, and drawings of Studio's own under
`assets/icons/studio/` (lock, lock-open, terminal, bot, chat; see its `NOTICE`) served in place
of Zed's at the same names. A timeline's branch is painted.

### Turns and items (v4, from bb)

Ported in design from bb (get-bb/bb @ `1df26c3`, MIT): its provider bridge grammar and delta
assembler (`docs/provider-bridge-protocol.md`), its item presentation
(`docs/provider-plugin-api.md`) and its record mode.

- **Deltas, then one assembler.** A protocol reads its program's dialect as `Delta`s that
  carry the program's own keys: a turn opened or ended (`TurnOpen`, `TurnBoundary`, which may
  claim a turn that never started), an item opened or closed with its full shape, text or
  output streamed into one. One `Assembler` per session makes every `AgentEvent` from them,
  with `TurnId`s and `ItemId`s it mints, and keeps the rules: a turn moves accepted →
  dispatched → started → ended (done, failed or interrupted), each once; a message sent while a
  turn runs waits its turn; text opens its item, output never does; an item finishes once, and
  a turn's open items finish before it ends. A delta that breaks a rule is dropped with a
  warning naming it (`Violation`, bb's rule names). A watchdog says once when the oldest
  waiting message has not started after `STALL_AFTER` (30 s); the turn stays live, so the
  person can stop it. `Conversation` finds each item by its id and each trace by its turn.
- **Items draw themselves.** An item carries a `Presentation`: its verb running and done
  (`Label`), an icon by its name in Studio's design system (`glyph`, resolved by
  `ds::icon::named`, a dash when unknown), its headline, what it acts on in a line (at most
  `DETAIL_CHARS`), and `suppress` for bookkeeping. The protocols fill it in, so each tool name
  lives in its own agent's protocol and nowhere else (`ToolKind::from_name` is gone; `ToolKind`
  stays as the vocabulary a phase is summed up by). The close's presentation wins, the open's
  survives one that carries none; saved sessions keep it.
- **Record and replay.** A recording is every line that crossed a program's standard input and
  output, in order, as NDJSON (`record.rs`). `ReplayProvider` plays recordings back through the
  protocol: the program's lines at their
  pace (capped), waiting where Studio wrote; recordings that part where the person chose
  differently play as one, the person's choice picking; an interrupt no recording made is
  answered in the program's dialect; `afterwards` answers what is said once they run out. The
  demo is the replay of `agent_provider/fixtures/demo/`, recordings authored in Claude Code's
  stream-json dialect by `examples/demo_recording.rs`.

### On Studio's design system

What is not particular to a chat is a design-system primitive, shown in the design gallery's
"Agent work" section:

- `studio_theme::agent`: the ink ramp (`Ink`: eight strengths of the theme's text, from
  strong to a wash), the tiles (`Tile`, `TileFace`) light and dark, the rail, and the working mark's palette.
- `studio_ui::ds::timeline`: a tile with a mark that trades places with a chevron
  (`tile_morph`), the rail and its painted branch (`step`, `rail_from_heading`).
- `ds::working_mark`, `ds::gauge_ring` (`size::GAUGE`), `ds::floating_card` over
  `ds::bottom_fade` (`size::BOTTOM_FADE`), `ds::request_card` (an approval: its title, one
  Details disclosure, its answers; Text and layout pass, below), and `ds::icon::chevron` (a
  chevron turned by a fold's progress).

Radii come from `ds::radii(cx)`, so `studio.corner_radius` (0 included) reaches the panel;
type from `ds::text`'s roles; colour from the ink ramp, `surface::*` and `Color`. The panel's
title line is the dock's: `Workspace::set_panel_title` names the session shown, and
`set_panel_actions` carries Open in tab and New session. The title line holds only what acts on
any session: its title is the one part that gives way (it ends in an ellipsis), and nothing
particular to the demo is there; the demo starts from a new session's empty conversation ("Play
the demo") and `PlayDemo` (its key, the palette). Chat-only pieces stay in `agent_chat`: the message
bubble, the markdown tuning, the send button's morph, the shimmer and the pacer.

### The conversation's look (ported)

The conversation was first ported from MonoCode (hardbeat920/monocode @ `09d0443`, MIT,
"Copyright (c) 2026 Nick"), from its source rather than from screenshots; the table records
where each part came from. Each copied or ported item names its source in a comment, and the
notices are in `crates/agent_chat/NOTICE` (MonoCode) and `crates/agent_provider/NOTICE` (bb),
which `script/generate-licenses` copies into the shipped third-party notices. Its sizes, inks and
timings have since been moved onto Studio's tokens (above), so the panel follows the theme, the
corner radius and the reduced-motion setting as every other view does.

| Part | Ported from (reference source) | Approximated with stock GPUI |
|---|---|---|
| Working header, shimmer | `transcript.rs` `work_title` and the work line; `activity.rs` `shimmer` (1.6 s sweep from −0.25 to 1.25 of the line, triangle half-width 2/7, sampled a quarter em into each glyph, ink 0.4 → 1.0); `pulse.rs` (every other 33 ms tick) | The reference paints each glyph through a fork-only line accessor; here the line is shaped once for glyph positions and drawn again with a colour run per letter, which in stock GPUI colours glyphs without reshaping them |
| Worked-for trace | the work line's fold; `phase_tile.rs` (300 ms push of mark and chevron, chevron turn 200 ms on `(.4,0,.2,1)`); `tab_tile.rs` `surface` (lift, gradient, sheen, rim) and `ACTIVITY_TILE` 22 × 18 r5; `activity.rs` `tile_rail`, `TILE_RAIL_X`, `TILE_RAIL_INDENT`, `tool-branch.svg`; `transcript/phases.rs` grouping; `activity.rs` `summary` and the dominant glyph; `reveal.rs` `Disclosure`, `Motion::phase` (320/220 ms) and step arrival (480 ms) | The work fold is open while the turn runs and folds when it ends (the reference's `fold_work` preference, on); a tool row expands to its output lines in the steps' style, where the reference expands only a chained command's steps or an error |
| Person's message | `transcript.rs` prompt bubble: 14/20, `px 12 py 8`, max 576, inset 56, pill under 37 px else r12, `content(0.1)`; entrance 16 px / 360 ms | No "Show more" clamp |
| Reply | `markdown.rs` tones (prose 0.78), 14/24 body, headings 22/18/16 semibold, inline chips `content(0.08)` | Zed's markdown renders it; its chips, list markers and paragraph gaps are Zed's own; bold takes the heading weight but not the reference's full ink |
| Composer | `conversation.rs` composer (r12, `content(0.1/0.2)` edge, light two-layer drop, `px 12 pt 10 pb 14`, toolbar pills 26 px), `theme.rs` composer fill and shadow, `send_morph.rs` (26 px, r7, 320 ms width, 240 ms roll, ring, gradient, bevel), the workspace bar and `context_meter.rs` ring, the jump button (30 px) | No backdrop blur (fork-only); the 40 px bottom fade is a gradient overlay to the page colour, where the reference masks alpha with a fork-only Metal shader; the input is Zed's editor |
| Approval ledge, question card | `conversation/approvals.rs`, `composer_shelf.rs` (r10 ledge, `content(0.03)`, buttons 26 px), `pane_motion.rs` `PaneSlide` spring (ω 34, v₀ 12, 40 px/unit); `questions.rs` (r12 card, options, badges, footer, 200 ms crossfade over the composer) | The diff in an approval keeps red and green lines, whole, folded after 12 with the count said; a request's questions are asked one at a time, each with its place ("2 of 3") |
| Sessions | `shell/sidebar_list.rs` `age_label`, `section_label`, the session row (32 px, `px 9`, mark 16, 14 medium, age 11/16 at 0.4), the New row; its core crate's `time::relative` | A panel of the left dock (`agent-sessions`) on `ds::SidebarRow`; no filter, folders or pins |

### Sessions

One store for all of Studio. Its key is the session's own id; no graph, branch, tab or window
takes part in it. On disk it is a folder, `agent-sessions/` in Studio's data directory
(`history.rs`), only the person may open on Unix:

| File | What it holds | Written |
|---|---|---|
| `<id>.json` | One session whole: its version, head (title, times, model, usage), its entries from the first it keeps (`earlier`: how many before it were let go), draft, whether its agent was working, and the state of its journal it holds (`journal`) | Whole and in one step (`write_atomic`), owner-only, on Studio's write thread, from the newest save of that session only |
| `<id>.journal` | While a turn runs: what it added since the file was written, one record per line (below) | Appended and synced on the write thread; the records the file holds leave it when the file is written, and the journal goes once none is left |
| `index.json` | A row per session: title, times, and its file's length and modification time | After the files it describes; derived from them |

The Sessions list is drawn from the index, so starting Studio reads no session in full; a
session is read when it is opened (`SessionStore::open`, on the write thread, so after every
write of it), and shown under its title until it is. The index is derived, never a second
source of truth: a row is used only while its file still has the length and time it records;
a file with no row or another one is read and its row made again, a row whose file is gone
goes, and a missing, damaged or other-version index is made again from every file. Nothing
is only in the index but the count of sessions let go, which a rebuilt index starts again from
nothing.

Each session is bounded alone (`BUDGET.session_bytes`, its file as written), so Studio never
writes a file it would refuse to read, and the history keeps at most `sessions` sessions and
`history_bytes` of files together: the least recently used go first, files and all, counted in
the list; an open session never goes. One damaged session fails alone: its file and journal are
set aside beside it (`<id>.damaged-<ms>.json`, `.journal`), the list says where, and the others
load. A session another release wrote, or one too large or unreadable, is left as it is and
never written over; only a folder that cannot be listed stops the whole history being written.

#235 never shipped, so there is no migration: nothing reads an `agent-sessions.json`, the single
file the history was before this layout.

**Written ahead.** A message the person sends is in its session's file before any agent is
given it: `LiveSession::say` keeps the session and waits for that save to land
(`SessionStore::landing`, by revision: a save of an older change never answers for a newer one);
only then is it given to the agent, in the order sent. One that cannot be written is not sent,
and the conversation says why. While it waits, the message holds the session (`busy`), and
Stop withdraws it. While the agent works, what changed is appended to the session's journal at
most every `journal_every` (500 ms), one record per step, each at most `journal_step_bytes`; a
larger step, or a journal past `journal_bytes`, is not appended and the session is written
whole instead.

The journal is a chain (`journal.rs`). The file says which state of it it holds; each record
says the state it follows and the one it makes, its head, and what changed as operations on the
entries' kept form: an entry whole, text added at a text's end, a trace's time, a step or an
item of a trace, each addressed by its ordinal from the session's first entry ever, so bounds
that let the earliest go never move what a record names. Reading a session replays, over its
file, the records that follow it one after another; a record the file holds is passed over, a
line cut short is passed over, and after a gap (a step written whole whose write did not land)
nothing later is applied, so what is read is always a state the session was in.

**Crash semantics.** Studio quitting ends a turn it cuts off with `QUIT_NOTICE` and keeps the
session as no longer working. An app shut down while a panic unwinds did not quit: the quit
handler keeps nothing then, and waits only for the writes already asked for. Studio stopping any
other way (a crash, a kill, the power) leaves
the session's file, or its journal's last record, saying its agent was working. Read again,
such a session ends with "Studio stopped before this turn finished. Nothing was sent again."
(`journal::CRASH_NOTICE`), never a silent stop: its tools still
running show as stopped, nothing of the turn is sent again, and it is written back with its
journal folded in, so it says so once. Lost is at most the last `journal_every` of the agent's
work before the stop; a message the person sent and the agent was given is never lost. Each window has a Sessions panel in its left dock
(`agent-sessions`), which shows with no graph open (`Workspace::set_panel_works_without_graph`, as
the agent panel does)
and whose button carries a dot while the agent works or waits on the person; it and the
agent panel belong to the window, not to a graph or a tab, and show the store; switching sessions keeps the one left and restores the
other's conversation. The dock's view starts on the session last worked in, the newest the
history keeps (the first of the Sessions list): after a stop mid-turn, the one cut off, read back
with its notice; while the history is still being read, on a new session that gives way to it
once the read lands, unless something was said, written or sent in it meanwhile. A session nothing was said in is not kept. The demo adds
four sessions (dated minutes, a day, three days and twelve days ago) the first time it plays.
Groups are the days on this computer's calendar: Today, Yesterday, Last 7 days, Older; ages read
`now`, `15m`, `2h 59m`, `1d`, then the date.

### Sessions as tabs (v5)

A session can also open as a tab of the center, beside the graph's tabs, as well as show in the
agent panel's dock. One session, any number of views:

- `live::LiveSession`, one entity per running session, holds what the conversation is: its agent's
  program and events, the conversation, the replies' markdown, and the composer's draft (a `MultiBuffer` every view's composer edits). `AgentChatPanel` is a view
  of one: the dock's moves between sessions; a tab's (`tab::SessionTab`, an `Item`) shows one for
  good. A view keeps only how it draws it: its list's scroll and measures, its tiles' and cards'
  motion, its own `Editor` over the shared draft (Zed's split editors over one buffer). A view
  follows `LiveEvent::Changed { changed, rows }`; `LiveEvent::Named` alone updates a tab's title
  and icon.
- A registry (`live::LiveSessions`) finds a running session by id: weakly while views hold it,
  strongly while its agent works with no view. Closing a tab or the dock moving to another
  session no longer ends a running turn; the entity goes, ending the program, once nothing shows
  it and it is idle, and the session is kept either way.
- The tab is named for its session as it is renamed, marked with its agent's brand, keyed
  `agent-session:<id>`, and reads nothing of the graph. Opening a session that has a tab brings
  that tab to the front (`Workspace::open_item`, as Zed's `AgentDiffPane::deploy_in_workspace`
  finds its pane first). It opens from a session row with the command key, from the row's menu
  (Open in Tab), from the dock's title line (`IconName::ArrowUpRight`), and with
  `studio_agent_chat::OpenSessionInTab`.
- Each view's keys and buttons act on its own session: the view handles Send, Stop, the
  approvals and the question itself, and its buttons call it rather than dispatching through the
  keyboard's focus.
- Zed v1.32.0 shows a live thread only in its panel and gives it the center's room by zooming the
  panel; no thread opens as an item there (its only thread item is a test's). Studio's tab is the
  item Zed has not made, built on Zed's patterns.
- Panels move as Zed's do, by a menu of docks: a panel at home in the right dock (the inspector,
  the agent) is now offered Dock Right, and the right and bottom docks' titles carry the menu, the
  right dock having no buttons. Placement is `panels.<id>.dock`. Studio's agent may go to the
  bottom dock; Zed's may not.

### What the reviews settled (PR #232)

Three reviews of PR #232 found defects in what this part ships as well as in live execution.
Each fix here closes a class:

- **The assembler owns execution state**, as a typed state machine (Decisions): a turn moves
  accepted, dispatched, started, ended, each once; one waits while another runs; Stop and its
  deadline go through it. Work the session accepted holds the session, its program and its events
  until its end is drawn (`LiveSession::busy`), which retention, switching and quit read.
- **Every interaction has a typed identity** (`InteractionId`: the run, the turn, the request, a
  question's place, and the instance the assembler stamps). Buttons capture it; every control of a
  card has a GPUI id that includes the instance, so a press begun on one card never completes on
  the card that replaces it; keys act only on the focused view's card; a request with no id or the
  id of one still waiting is refused before it is shown.
- **Approvals decode into typed operations** (`Operation`): a command with its folder and
  environment, file changes each with its kind, move destination, diff and reach, a notebook's
  cell, mode and type, a network host, a tool's whole input. A request Studio cannot show whole is
  refused, never asked blind; the card's body scrolls within one bound, which the view's height
  lowers: the details take what the rest of the part under the transcript leaves of it (at least
  three lines), so its controls stay in view in a short dock. A question's card rises at most
  to the view's top, its options scrolling between its title line and its Skip.
- **One budget table** (`BUDGET`) bounds admission (a message over it stays in the composer),
  what waits for the panel by count and by bytes (each event weighed on all it carries), what a
  running session holds, each saved entry, label and draft, each session's file by its bytes as
  written, the history's sessions together, and each step and whole of a journal. An open
  session is bounded too (`live_session_bytes`, its entries weighed as their kept form): past
  it its earliest entries go whole, with their markdown and their items' places, down to three
  quarters of it, a notice in their place as a kept session has, and the turn the agent is on
  stays (`LiveSession::keep_within_budget`, `Conversation::release_front`).
- **The store owns every change** of a session by revision, newest kept; clearing a draft and
  deleting a session are revisions, and a deleted session never returns: its files are removed
  after every write of it asked for before, and no later save or journal record of it is taken.
  Each session's file is read bounded and measured off the main thread, written whole on
  Studio's write thread, never larger than the reader takes (each session is bounded alone),
  and private to the person on every platform (owner-only mode on Unix, an access list naming
  only them on Windows).
- **A change is the work of what changed** (the open item of round 3). The conversation marks
  the entries whose kept form may have changed (`Conversation::take_touched`); keeping a change
  takes the kept form of those alone, on the main thread, and shares every other entry with the
  store (`Arc<SavedEntry>`); bounding, measuring and writing are off the main thread, and only
  that session's file is written. Nothing compares a whole snapshot with the last.
- **Replies are their messages by identity**, per turn, and drawn from their parts in order, so a
  correction mends exactly its own message and a queued message never splits a running reply.
  An answer to a question is said within its turn (`Conversation::answer`): the turn's reply so
  far stays above it, and what the turn writes next is a reply of its own below it.
- **A strict replay holds Studio to every line**: no wildcard; each program line waits until
  Studio has finished with the one before; the verdict is given only once the recording has played
  to its end and Studio's side has closed. A line Studio writes before the program's lines that
  ask nothing (`CLOSING`) is judged in its place, each early line in its own, after those
  already waiting; any other early line is a fault.
- **Drawing**: no render path touches the filesystem; the transcript and the part under it are
  cached views; a change makes only the changed replies' markdown; a folded trace builds nothing
  it hides; a tick visits only what streams or moves; tests count work built (`docs/drawing.md`).
  A part asks for its next frame after its content is built (`frames_while`, a canvas
  prepainted last), since a card, a tile or the send button starts to move as it is drawn; with
  motion reduced a fold is drawn where it is going (`Folding::shown`).
- **Keys**: the panel's keys are bound in the composer's context too, and its blocks come last,
  so Zed's editor keymap never wins while the person types.
- **Quit** keeps every session once, and a turn quit cut off says so when it is shown again;
  a turn a crash cut off says so too (`CRASH_NOTICE`), from what was written ahead.

### Fourth review (Codex, #235 at be2adca4)

A review of #235 at `be2adca4`, before the file per session and the journal (`f012d48e`), found
eleven defects. Each was checked against the code after `40c391ee`; all held, the fourth in
part. Each fix closes its class and has a regression test that fails without it.

| Finding | Outcome | Regression test |
|---|---|---|
| 1. A question asked with the keyboard elsewhere drew its card at nothing and asked for no next frame | Held. Each part asks for its next frame after its content is built: the card, the approval and the send button start as the part under the transcript is drawn, a tile as the list builds its row | `what_starts_to_move_as_it_is_drawn_asks_for_its_frames` |
| 2. The agent's reply after an answer was drawn and kept above the answer | Held. `Conversation::answer` ends the question's turn's reply before the answer; a message for a later turn leaves the running reply alone | `the_demo_streams_runs_tools_and_waits_for_the_person` (now: message, trace, reply, answer, reply) |
| 3. A background save's failure, or its retry landing, never reached the cached Sessions panel | Held. The write thread signals when what failed changes; the store is notified on the main thread, once a change | `a_failed_save_and_its_retry_are_told_to_the_sessions_panel` |
| 4. Only the saved copy was bounded; the open session held everything | Held in part: `f012d48e` had already ended the whole-conversation copy on every keep (`keeping_a_change_takes_the_changed_entries_alone`). The open session is now bounded by `live_session_bytes`, its earliest entries let go with their markdown and item places | `an_open_session_lets_its_earliest_entries_go_past_its_budget`, `letting_the_earliest_entries_go_keeps_the_running_turn_whole` |
| 5. An approval's details held to 320 px and a question's card unbounded, out of a short dock | Held. Both are bounded by the view's measured height; details and options scroll, controls stay in view | `in_a_short_dock_an_interactions_controls_stay_in_view` |
| 6. Two early answers were both waved through under the first's exception | Held. Each buffered line takes the next of Studio's places in turn, and only closing lines may come before it | `each_early_line_is_judged_in_its_own_place` |
| 7. Showing a view whose question waited focused the composer under the card | Held. `keyboard_focus` is the question's while one is asked: the dock, a tab brought forward and a switch use it | `showing_a_view_whose_question_waits_gives_the_question_the_keyboard` |
| 8. The demo's clock woke the main thread 60 times a second while idle | Held. It is moved only while a pause waits on it; the session's watchdog, which slept on it every second, sleeps on it only while a turn may stall or a Stop runs | `the_demos_clock_is_moved_only_while_the_demo_pauses`, `a_session_at_rest_takes_no_pause_on_its_clock` |
| 9. With no graph, the sidebar toggle hid an already hidden sidebar | Held. Toggles flip whether the dock is drawn, and opening a dock over a panel that cannot be drawn shows one that can | `the_sidebar_toggle_shows_a_usable_panel_with_no_graph_open` |
| 10. With motion reduced, a turn's trace stayed drawn open after it folded | Held. Folds are drawn at their target with motion reduced | `with_motion_reduced_a_turn_that_ends_is_drawn_folded_at_once` |
| 11. A row's Delete kept whether its session was open from the row's last draw | Held. The menu reads the store as it opens | `a_rows_menu_offers_delete_as_the_session_is_now` |

### Stress test (2026-12-17)

An agent stress test of the stacked branches (`agent-stress-2026-12-17-screenshots`:
`findings.md` row 15, `trace-analysis.md` "top five changes" 1 and "What the person saw") found
three defects in this part. Each fix closes its class and has a regression test that fails
without it.

| Finding | Cause and fix | Regression test |
|---|---|---|
| A long session title pushed the dock's buttons (Open in tab, New, zoom, close) off its edge (finding 15) | Zed's `right_click_menu`, which carries the title, lays itself out at its content's width, so the title never gave way. In `Workspace::render_dock_header` the title sits in the header's one flexible box (`flex_1`, `min_w_0`) and ends in an ellipsis; the panel's buttons, zoom and close do not shrink. The other title rows of the panel (a trace's heading, a call's line, a question's title line) already give way; a tab's title and a session's row are Zed's tab and `ds::SidebarRow`, which truncate. The "Demo" toggle the finding also names is #238's: this part never had one, and its title line holds only what acts on any session (Design system, above), so the demo's entry is the empty conversation's button and `PlayDemo`, an action already in `studio_actions` with its key | `a_long_title_leaves_the_docks_buttons_in_view`; offscreen, `agent-panel-long-title` in `script/snapshot-set` |
| After Studio stopped mid-turn, the panel began a new session, so the next message reached an agent that had lost the conversation (s1/04, s1/05, s1/07) | `AgentChatPanel::new` always made a new session. It now starts on the newest session the history keeps; with the history still being read, on a new session that gives way to the newest once the read lands, unless it was used meanwhile | `started_again_after_a_stop_mid_turn_the_dock_shows_the_interrupted_session` |
| The session cut off by that stop said "Studio quit while the agent was working" | The run was the offscreen tool, whose headless context shuts the app down as it is dropped, and a panic's unwinding dropped it: the quit handler kept each running session with `QUIT_NOTICE`. Shut down while the thread panics, the handler keeps nothing and waits for the writes already asked for; the files and journals written ahead say the agents were working, and are read back with `CRASH_NOTICE`. A windowed Studio runs no quit handler at a panic; the same rule holds wherever one does | `a_session_cut_off_by_a_panic_says_studio_stopped_not_quit` |

### Text and layout pass (2026-12-18)

The owner's review of the stacked branches, on the Project table while an agent ran: "in many
places too much text". An approval card's title was cut to one line ("Show the Project type in
t…"), a tooltip lay over its buttons, and its body stacked every row and the raw command. Three
rules came of it, each held by construction:

- **A tooltip is one short sentence**, and it never covers the card or the composer. Studio
  hangs a tooltip under its control (`ds::Tipped`), which put Allow's over the approval's
  details and the footer's over the composer. A tooltip may now name a region to keep clear of
  (`TipContent::clear_of`): a control in the region hangs it over or under the whole region,
  and a control beside it goes over itself when under would reach in. The panel records the
  part under the transcript (`AgentChatPanel::foot`) and every tooltip of the panel keeps clear
  of it; a request card's own tooltips keep clear of the card, or of the region it is given
  (`RequestCard::tips_clear_of`).
- **A card's title says what will happen in a few words** ("Edit cards.rs") and is never cut
  to nothing: it wraps to two lines (`ds::TITLE_LINES`), then ends in an ellipsis, and once it
  is cut its whole text is its tooltip. Its answers moved from beside the title to the card's
  foot, so the title has the card's width.
- **Everything else about a request is behind one Details disclosure, closed by default**:
  why it asks, where it acts (Runs in, Environment, Reaches), and every line it runs or changes.
  `ds::request_card(id, icon, tone, title)` is the slot the stack fills: `detail_text` (a
  sentence), `detail_row(label, value)` (the value in the code font), and `detail(element)`
  (anything else), drawn in the order added under one disclosure; `details_open(open, toggle)`
  (the view keeps whether it is open), `details_max_h`, `on_details_bounds`, `details_tip`,
  `tips_clear_of` and `actions`. A later part adds its own rows to the same disclosure; it adds
  no second one. The disclosure opens with its button or `ToggleApprovalDetails` (⌘I, Ctrl-I),
  for this view's card only, as Allow and Deny are.

What moved, and where the facts went:

| Surface | Before | After |
|---|---|---|
| Approval card | Title beside Deny and Allow once, cut to a line; reason, rows and every line always shown | Title in two lines, then an ellipsis and a tooltip; Details (closed) holds the reason, rows and lines; Deny and Allow once at the foot; "Show all N more lines" is "Show N more lines" |
| Question card | × (Dismiss) in its header and Skip in its footer, doing the same; "Choose an option" under a single option | Skip alone, its key in its tooltip; the footer names keys only when there are several options |
| Empty conversation | "The demo plays a recorded Claude Code conversation. Nothing runs and nothing is sent." and "Play the demo conversation" | "A recording: nothing runs or is sent." under the agent's name, and "Play the demo" |
| Demo line's tooltip | The same two sentences, wrapping over the composer | "A recording: nothing runs or is sent.", over the panel's foot |
| Attach button's tooltip | "Attach files and context (not in this prototype)" | "Attaching files is not available yet" |
| Crash notice | "Studio stopped while the agent was working: this turn did not finish, and nothing was sent again." | "Studio stopped before this turn finished. Nothing was sent again." |
| Quit notice | "Studio quit while the agent was working: …" | "Studio quit before this turn finished. Nothing was sent again." |
| A message that could not be kept | "This message was not sent: Studio could not keep it on disk first. {why}" | "Not sent: Studio could not save it first. {why}" |
| A failed save (Sessions panel) | "… What you see is kept while Studio runs, and saved again with your next change." | "… It tries again at your next change." |
| An unreadable history | "… They are left as they are, and new ones are not saved until Studio is restarted and can read them." | "… Nothing is saved until Studio restarts and can read them." |
| Another release's session | "A session was saved by another release of Studio (format N). This one leaves it as it is." | "A session from another release of Studio (format N) is left as it is." |
| Deleting a session | "Its conversation and unsent text leave Studio's sessions." | "Its conversation and unsent text are deleted. This cannot be undone." (constitution IV) |

Facts no longer said in the panel, kept here: a failed save loses nothing while Studio runs
(the conversation is in memory, and the next change writes the whole session); a history Studio
cannot read is never written over; the demo's recording is of Claude Code (the empty state's
title names the agent); attaching files is not built.

## Decisions

- **A provider trait over events, not a panel per agent.** The panel never learns which program
  it talks to; the demo and, next, each agent are rows of the same vocabulary.
- **The demo is a provider**, so the panel's code path is the one a real agent takes; since v4
  it is a replay, so the protocol's is too. That is why Claude Code's protocol is part of this
  step though nothing starts Claude Code: the demo's recordings are read by it, and two captures
  of a signed-in run are played strictly against it.
- **Order is the assembler's, drawing is the item's.** No view guesses which text or tool a
  piece belongs to, or keeps a table of an agent's tool names (bb's "the bridge knows the
  dialect, the runtime knows the timeline").
- **No graph context yet.** `PromptContext` exists so adding it changes no signature.
- **The assembler owns execution state, as a typed state machine.** Specific form: fix each
  adapter where the review found it. General form: the program is `Starting`, `Accepting` or
  `Ended`; the session holds a queue of waiting messages and at most one current turn; only the
  assembler decides to give the program a message or ask it to stop (`Action`). For the general
  form: one place answers "may the program be given this now", for every protocol, and the
  protocols shrink to their dialect. Against it: a larger assembler. What it trades away:
  steering (a message sent mid-turn reaching the running turn), deferred.
- **No lasting grant.** "Allow for this session" is removed rather than narrowed: allow once, or
  deny.
- **An approval that cannot be shown is refused**, never asked blind.
- **Which program lines ask nothing is a table** (`CLOSING`: Claude Code's `content_block_stop`,
  `message_delta`, `message_stop`): a recording is one order of two sides writing at once, and a
  program takes an answer any time after it asks.
- **A streamed word's rows are measured, not cached.** Each row draws inside the transcript's
  cached part, which a word redraws, and a cached view inside a redrawn part is redrawn too. The
  cost is bounded by the screen (40 rows per word at 303 and at 603 entries) and measured in
  `docs/drawing.md`.
- **One file per session, an index derived from them.** Specific form: keep the single file and
  write it less often. General form: a file per session, bounded alone, and an index that only
  says what the list draws and is checked against the files. For the general form: a change
  writes the work of its session alone, one damaged session fails alone, the list draws without
  reading every session, and the bound a session must fit is the reader's, so no history is
  ever written that Studio would refuse to read; the cross-file budget (`file_bytes`) and the
  "too large to write" state go. Against it: more files, a rule for when the index is believed,
  and a session opened from the index is read before it is shown. What it trades away: one
  atomic step for the whole history; nothing reads two sessions together.
- **Written ahead, as a chain.** Specific form: write the whole session on every step of a
  turn. General form: the message in the session's file before the agent is given it, and the
  turn's progress as records that each name the state they follow, addressed by ordinal. For
  the general form: steps are bounded by what changed, a record can never apply to a state it
  was not made for, and the file and its journal can be written in either order without losing
  or doubling anything. Against it: a diff of the kept form, and a replay. What it trades away:
  the last `journal_every` of a turn, at a crash.
- **The dock starts on the newest session.** Specific form: the newest session the history
  keeps, which the list already orders by. General form: remember what each window's dock
  showed, in a file of its own. For the specific form: no new state, nothing only in the index
  (which stays derived), the same answer for every window, and the interrupted session by
  construction, since its message and work were written ahead and so made it the newest. Against
  it: a session only looked at before quitting, or a new one nothing was said in, is not the
  one shown again. What it trades away: a window remembering a session of its own; windows are
  not remembered across runs either.
- **A panic is a stop, not a quit.** Specific form: choose the notice by how Studio ends. General
  form: keep nothing at a panic and let what was written ahead say it. For the general form:
  `CRASH_NOTICE` has one source (reading the history), and nothing is taken from state a panic
  may have left half changed. Against it: a draft typed since the last keep is lost at a crash,
  as it is at a kill.
- **One Details disclosure per request card, as a slot.** Specific form: fold the approval's
  command behind a button in `agent_chat`. General form: `ds::request_card` owns the title rule,
  one disclosure and the answers, and each part of the stack adds its rows to it. For the general
  form: the later parts (where a command starts, notes, what a tool does) have their cases today
  in #238 and #236, and one disclosure cannot grow a second; the rule for a title lives once.
  Against it: a component with a builder where a function was. What it trades away: a part
  cannot show one row of its own outside the disclosure; the title is where that goes.
- **No migration from `agent-sessions.json`.** #235 never shipped, so no person has that file.
- **Live execution is a step of its own.** This part ships no way to run a program: no
  supervisor, no environment, no launcher, no setting. Three reviews found that the conversation
  had converged while running agents kept finding new classes of defect, so the two are
  reviewed and merged apart.

## Live execution (next step)

PR #232 adds, on top of this: Claude Code and Codex run on this computer, behind an experimental
setting (off by default) and in a working folder the person sets; one supervisor per process
tree with platform containment (a Linux subreaper, a macOS process group, a Windows job); an
environment built from lists; the Codex app-server protocol; launch generations that withdraw
authority when settings change; resume of the provider's own conversation where it ran;
private recordings of a running program; and the native test suites. What it still has open is
listed there. This part's history (`agent-sessions/`) is read by it as a set of demo sessions.

## Deferred

- A streamed word rebuilds every row on screen. That is bounded by the screen, not by the
  history, and measured (Decisions).
- Keeping a change takes, on the main thread, the kept form of each entry it changed, whole: a
  trace that changed by one call is taken whole (its other items cloned), which a long turn's
  trace makes the largest single cost, every `journal_every` while it works. Taking it by item
  needs the conversation to mark items, not entries.
- A message written into a session still being read from its file waits for the read; quitting
  in those milliseconds does not keep it.
- Per-word fade of streamed text; the reference's tail-following spring.
- Steering: a message sent while a turn runs waits for the next turn.
- A session's tab is not remembered after a restart (no `Item::serialize`). Its tabs park with
  the graph shown when they opened, as every tab does; a tab opened with no graph open goes when
  a graph is shown.

## Validation log

- 2026-12-11: the demo recorded offscreen at 30 fps (`examples/snapshot.rs` `record:`), with
  the demo's clock driven by GPUI's.
- 2026-12-11: the conversation ported from the reference's source; light and dark stills and a
  30 fps film recorded offscreen. `agent_chat`'s window tests make sessions, switch them, and
  show the panel's session and conversation unchanged while the window shows another graph.
- 2026-12-11: v3 moved onto the design system (above). Window tests: the Sessions panel shows
  in the left dock with no graph open, choosing a session shows it in the agent panel and names
  the dock's title line; `studio_workspace` tests a panel that works without a graph.
- 2026-12-14: v4, from bb: turn and item ids kept by one assembler, items drawn from their
  presentation, NDJSON record and replay; the demo is a replay. Recordings replayed through the
  assembler and `Conversation` (`agent_chat` `replays.rs`): the demo streaming, its tools, its
  approval and question, declined, and stopped mid-turn. Each keeps the grammar
  (`Session::violations` empty).
- 2026-12-14: v5, sessions as tabs. `agent_chat` window tests: a session opens in one tab that
  shows the dock's session (one entity, two views), opened again its tab comes to the front; the
  dock and the tab grow by the same entry and edit one draft; closing the tab keeps the session,
  an idle session no view shows goes, one shown in a tab outlives the dock moving on; a
  command-click on a row and the dock's button open a tab once. Recorded offscreen with the demo's
  replay: the tab and the dock stream the same words, a second tab from the row's menu, the first
  brought back by a command-click and by the button with no tab added.
- 2026-12-15: three reviews of PR #232, in its validation log. The regression tests for what
  this part ships (interaction identity, typed operations, budgets, the store's revisions and
  private file, replies by identity, strict replay, drawing counts, keys, quit) run here.
- 2026-12-16: split from PR #232. Live execution was taken out of the code, not turned off:
  the supervisor, the environment, the PATH search, the Codex protocol, the recorder, the
  launcher and the setting are gone, with their tests (15 in `agent_chat`, the process and
  recorder tests in `agent_provider`). The demo's closing line no longer points at an agent
  picker. `agent_chat` 99 and `agent_provider` 68 tests pass, three runs each, and Studio's whole
  check list passes.
- 2026-12-16: a file per session, a derived index and a write-ahead journal (above). Tests on
  disk: the index drawn without reading sessions and a session read when opened; the index made
  again when missing, damaged or behind a changed file; a damaged session set aside while the
  others load; another release's session left alone; the history's bounds over files, the
  evicted files removed; a deleted session's files gone and no late record bringing them back;
  a failed save told to whoever waits; the journal's diff, chain, gaps and ordinals
  (`journal.rs`); a crash mid-turn read back from the records alone, with its notice, once
  (`sessions.rs`); and through a window, the demo played on a store on disk, the message
  given to the agent only after its save landed, Studio "killed" while the agent waits on an
  approval, and the session read again from disk holding the message, every entry shown and
  `CRASH_NOTICE`. A change of one entry in a session of 300 takes one entry's kept form
  (`docs/drawing.md`). Offscreen shots of a restored crashed session are in the PR.
- 2026-12-16: the fourth review (Codex, #235 at `be2adca4`), eleven findings, each checked
  against the code after `40c391ee` and each held (the fourth in part): the table above. Each
  regression test was run against the code before its fix and failed there. `agent_chat` 115
  (three runs), `agent_provider` 71, `studio_ui` 74, `studio` 74 and `studio_workspace` 111
  tests pass, with the one of `studio_workspace` that fails only as root. Its dispatch test now
  watches the drawn sidebar, since a toggle of a dock with no panel draws nothing either way.
- 2026-12-17: the stress test's three findings for this part (above). Each regression test was
  run against the code without its fix and failed there: the dock's buttons out of the header
  (title laid out at its width), the dock still on its new session after the history was read,
  and `QUIT_NOTICE` read back after a shutdown during a panic. Offscreen, the panel named for a
  long message before and after, at 1100 × 760 and at the default 1440 × 900 (in the PR): before,
  zoom and close are past the dock's edge; after, the title ends in an ellipsis and all four
  buttons show. Two runs of the new `snapshot-set` view draw the same picture. `agent_chat` 118
  (three runs), `studio` 81 and `studio_workspace` 114 tests pass, with the one of
  `studio_workspace` that fails only as root.
- 2026-12-18: the text and layout pass (above). New tests, each run against the code without
  its change and failing there: `a_tooltip_hangs_clear_of_its_region` (`studio_ui`, the
  placement), `a_title_wraps_to_two_lines_then_ends_with_its_whole_text_on_hover` and
  `the_details_are_closed_until_opened` (`studio_ui`, the card: without the clamp the title is
  one line, without the tooltip none shows, without `clear_of` it lies on the card, and open by
  default the details show), `an_approvals_details_are_closed_until_opened_and_hold_its_command`
  and `the_panels_tooltips_cover_neither_the_card_nor_the_composer` (`agent_chat`: Allow's
  tooltip lay on the card and the composer without it). `in_a_short_dock_an_interactions_controls_stay_in_view`
  opens the details with `ToggleApprovalDetails` before measuring them. Offscreen before and
  after, on the Project table with the demo running, at the default width and with the dock
  narrowed to 240 px, and the design gallery's narrow card with a long title (in the PR).
