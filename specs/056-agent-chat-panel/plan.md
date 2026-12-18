# 056 Agent chat panel (prototype)

**Status**: prototype, 2026-12-11; revised after three reviews of PR #232 (2026-12-15), split
on 2026-12-16 into the conversation and its demo (#235) and live execution, which this
plan's "Live execution" adds: Claude Code and Codex run on this computer behind an
experimental setting that is on by default (since 2026-12-16), each session in a working folder
that needs no setup. Revised after a fourth review of each (2026-12-16): of #235 (Fourth
review, under Design) and of #232 (Corrections), #232 rebased onto #235's. 2026-12-16: the
agent is told it runs in Studio, and what the person is looking at, behind `control.enabled`
("The agent knows it's in Studio"), on #231's control socket, on main since 2026-12-17.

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
  stream-json --verbose --include-partial-messages --permission-prompt-tool stdio
  --replay-user-messages`, Claude Code 2.1.328), which the demo's recordings and two captures of a signed-in run are in, and `codex
  app-server` (codex-cli 0.170.0; protocol from `codex app-server generate-ts`).
- The removed panel's PATH resolution (`git show 4797874^:crates/agent_panel/src/program.rs`)
  is reused as `agent_provider::path`; nothing else of it.

## Design

Two crates:

- `agent_provider` (layer 2, no `gpui`): `AgentEvent` out, messages (`Session::say`) and
  `Command`s in, a `Provider` trait, `PROVIDERS` as data (label, program, context window). A
  `Protocol` reads a program's dialect as deltas and writes what Studio says back; `serve` runs
  one over any pair of lines. `ReplayProvider` plays recordings through it, and the demo
  (`DemoProvider`) is such a replay of Claude Code (`claude.rs`, its protocol). `PromptContext`
  is the one value of what the agent is told of Studio ("The agent knows it's in Studio").
- `agent_chat` (layer 5): the panel in the right dock (`agent-chat`), its actions forwarded from
  the workspace so keys and the palette reach them anywhere. `Conversation` folds events into
  entries; `Pacer` gives streamed text out at about 30 Hz in whole words (90 chars/s floor,
  220 ms catch-up); `motion` holds the curves, tweens, shimmer, dot spinner and context ring;
  `DrivenClock` moves the demo with GPUI's clock, so tests and offscreen recordings keep pace,
  and only while a pause of the demo waits on it, so a demo waiting on the person or played out
  wakes nothing.

The demo answers a message with its recordings, which part where the person allows or declines
an edit and answers a question, and say, once they run out, that this is a demo. With local
agents on, a session runs Claude Code or Codex instead (Live execution).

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
  with `TurnId`s and `ItemId`s it mints, and keeps the rules: a turn moves accepted → sent →
  dispatched → started → ended (done, failed or interrupted), each once (dispatched when the
  agent says it read the message, Delivery below); a message sent while a turn runs waits its
  turn; text opens its item, output never does; an item finishes once, and a turn's open items
  finish before it ends. A delta that breaks a rule is dropped with a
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
| `<id>.json` | One session whole: its version, head (title, times, its agent, the model and effort chosen and the one the agent named, usage, the agent's own conversation and the folder it ran in, the folder picked), its entries from the first it keeps (`earlier`: how many before it were let go), draft, whether its agent was working, and the state of its journal it holds (`journal`) | Whole and in one step (`write_atomic`), owner-only, on Studio's write thread, from the newest save of that session only |
| `<id>.journal` | While a turn runs: what it added since the file was written, one record per line (below) | Appended and synced on the write thread; the records the file holds leave it when the file is written, and the journal goes once none is left |
| `index.json` | A row per session: title, its agent, times, and its file's length and modification time | After the files it describes; derived from them |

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
work before the stop; a message the person sent and the agent was given is never lost. A live
agent's session is written ahead and journaled as the demo's is, and its head holds the agent's
own conversation from the first record after the agent names it, so the next message resumes
that conversation where it ran. Each window has a Sessions panel in its left dock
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
  accepted, sent, dispatched, started, ended, each once; one waits while another runs; Stop and its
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
  to the view's top, its options scrolling between its title line and its Skip. A plan
  (`Operation::Plan`) is an approval whose details are its plan, and a question that takes
  several options is the same card, its Answer in the footer beside Skip: both are bounded alike.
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
  An answer to a question is said within its turn (`Conversation::answer`, by
  `Question::chosen`, several options comma-separated): the turn's reply so far stays above it,
  and what the turn writes next is a reply of its own below it.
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
| 1. A question asked with the keyboard elsewhere drew its card at nothing and asked for no next frame | Held. Each part asks for its next frame after its content is built: the card, the approval and the send button start as the part under the transcript is drawn, a tile as the list builds its row. Live execution's cards are these: a plan is an approval, a question of several options the question's card | `what_starts_to_move_as_it_is_drawn_asks_for_its_frames`, `a_plan_and_a_question_of_several_options_keep_their_controls_in_a_short_dock` |
| 2. The agent's reply after an answer was drawn and kept above the answer | Held. `Conversation::answer` ends the question's turn's reply before the answer; a message for a later turn leaves the running reply alone. A live agent's answers go through it too, what was chosen read by `Question::chosen` | `the_demo_streams_runs_tools_and_waits_for_the_person` (now: message, trace, reply, answer, reply), `an_answer_of_several_options_ends_its_turns_reply` |
| 3. A background save's failure, or its retry landing, never reached the cached Sessions panel | Held. The write thread signals when what failed changes; the store is notified on the main thread, once a change | `a_failed_save_and_its_retry_are_told_to_the_sessions_panel` |
| 4. Only the saved copy was bounded; the open session held everything | Held in part: `f012d48e` had already ended the whole-conversation copy on every keep (`keeping_a_change_takes_the_changed_entries_alone`). The open session is now bounded by `live_session_bytes`, its earliest entries let go with their markdown and item places | `an_open_session_lets_its_earliest_entries_go_past_its_budget`, `letting_the_earliest_entries_go_keeps_the_running_turn_whole` |
| 5. An approval's details held to 320 px and a question's card unbounded, out of a short dock | Held. Both are bounded by the view's measured height; details and options scroll, controls stay in view; a plan's document and a question of several options with them | `in_a_short_dock_an_interactions_controls_stay_in_view`, `a_plan_and_a_question_of_several_options_keep_their_controls_in_a_short_dock` |
| 6. Two early answers were both waved through under the first's exception | Held. Each buffered line takes the next of Studio's places in turn, and only closing lines may come before it | `each_early_line_is_judged_in_its_own_place` |
| 7. Showing a view whose question waited focused the composer under the card | Held. `keyboard_focus` is the question's while one is asked: the dock, a tab brought forward and a switch use it | `showing_a_view_whose_question_waits_gives_the_question_the_keyboard` |
| 8. The demo's clock woke the main thread 60 times a second while idle | Held. It is moved only while a pause waits on it; the session's watchdog, which slept on it every second, sleeps on it only while a turn may stall or a Stop runs, for a live agent too (on the system's clock), and a withdrawal of a program's authority wakes it as a Stop does | `the_demos_clock_is_moved_only_while_the_demo_pauses`, `a_session_at_rest_takes_no_pause_on_its_clock` |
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
  it talks to; Claude Code, Codex and the demo are rows of the same vocabulary.
- **The demo is a provider**, so the panel's code path is the one a real agent takes; since v4
  it is a replay, so the protocol's is too: the demo's recordings are read by Claude Code's
  protocol, and two captures of a signed-in run are played strictly against it.
- **Order is the assembler's, drawing is the item's.** No view guesses which text or tool a
  piece belongs to, or keeps a table of an agent's tool names (bb's "the bridge knows the
  dialect, the runtime knows the timeline").
- **No graph context yet.** `PromptContext` exists so adding it changes no signature. (Since
  2026-12-16 it says that the agent runs in Studio and how it reaches it: "The agent knows it's
  in Studio". Graph data still goes only through the `omnigraph` CLI.)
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
- **Live execution is a step of its own**, reviewed and merged after the conversation and its
  demo: three reviews found that the conversation had converged while running agents kept
  finding new classes of defect.

## Live execution

What this adds to the conversation and its demo: Claude Code and Codex run on this computer
(`agent_provider::local`, `process::run` and one `Protocol` per agent). Settings, Agents
(experimental), Run local agents is on by default and is the off switch. Each session runs as a
generation with an immutable launch configuration (`launch.rs`); the composer chooses the agent,
its model, its effort and its access, the footer shows the folder and whether the session is
recorded, and the agent menu shows which agents Studio found. A session written before live
execution (the conversation and its demo's `agent-sessions/`) reads as a demo session
(`SavedSession`'s defaults).

### On by default, with no setup (2026-12-16)

After trying the combined build, local agents were made the default and the first message needs
no setup. What that changes, and what it does not:

- **On by default.** `agents.live` defaults to true; turning it off is the off switch, which
  ends every live generation as before. Consent is unchanged: nothing of an agent's session runs
  until the person sends a message, Ask first is the access every session starts with, and every
  approval card still asks.
- **What runs before the first message.** To show which agents are here, Studio looks for them
  (below): it reads the login shell's PATH, and runs each agent's program found there twice,
  briefly and read-only (its version command, and its sign-in check), each under a supervisor of
  its own and ended after 10 s, with the environment a launch would give it; each one found
  usable is then asked, as briefly and as contained, which models it has (below). It looks when a
  panel view is made, when the agent menu opens and the last look is older than 30 s, and when
  the person asks. Nothing is looked at while local agents are off.
- **What on by default trades away.** The containment gap of round 3 now ships on by default,
  where before it shipped behind a setting the person turned on: on macOS a descendant that
  makes its own process group or session leaves the contract and outlives its session. It runs
  nothing the person did not allow. Round 3's Windows gap, a program left suspended when Studio
  died between creating it and placing it in its job, is closed (From the evaluation of Diri,
  below). The rest of "What on by default trades away" below holds too.
- **A working folder with no setup.** A session's folder is one answer, resolved once at launch
  (`LocalAgents::asked`) and recorded in its launch configuration: the folder picked for the
  session, else the setting's (`agents.folder`, now the default for new sessions rather than a
  precondition), else Studio's own, Omnigraph Studio in the documents folder the platform names
  (`dirs::document_dir`: macOS's Documents, Windows' known Documents folder, XDG's on Linux; the
  home folder when there is none). Studio's own is made by the launch that first needs it, on the
  supervisor's thread, so a person who never runs an agent never gets one. Each folder asked for
  is checked off the main thread; the home folder itself and the file system's root are refused,
  said on the chip.
- **The folder picker.** The chip under the composer opens the system's folder picker
  (`prompt_for_paths`, directories only). The folder picked is the session's, kept with it
  (`SavedSession::folder`); another folder is another scope, so an elevated access returns to
  Ask first and the provider's conversation, which ran elsewhere, is not resumed there.
- **Which agents are here.** Each provider row says how to find its program (`Detect`: the
  version command, the oldest release Studio checked, a cheap sign-in check, how to sign in and
  where to get it); nothing outside the table names a provider. `agent_provider::detect` finds
  the program the way a launch does, on the PATH a launch runs with (one cached search, read again
  when the person asks) and with the environment a launch builds, so "found" is the program a
  launch starts and "signed in" is what it sees. The agent menu shows each agent as found (its
  path under the pointer), too old (with the minimum), not signed in (with the command), or not
  installed (which opens where to get it); only a usable agent's models can be picked, and
  picking or launching an unusable one says why in the conversation. With none found, the panel
  says so and offers the demo. Diri (`acp_catalog.odin`) only checks that files exist and spawns
  nothing; Studio runs the two probes because it reports a version and a sign-in, which a file
  cannot tell. On Windows the system finds the program at launch, as before; the look finds it
  the way the system does (`PATHEXT`), which can differ when a folder outside the PATH comes first
  in the system's search.

### Delivery, and what Claude Code asks (2026-12-16)

- **A message is dispatched when the agent says it read it, never on writing it.** Claude Code
  starts with `--replay-user-messages` and echoes each message it reads (`isReplay`), after its
  `init` and `status` lines; a command it answers itself (`/cost`) is never echoed, and its
  answer (`local_command_run`, `local_command`) says it read it (`claude.rs` `READ`). Codex says
  it by answering `turn/start`. A turn moves `accepted → sent → dispatched → started → ended`;
  only a message the agent read may start or end a turn, so a `result` before the echo is no
  turn of Studio's. When the program ends, a message written and never read ends "Not
  delivered, and not sent again", one still waiting "Not sent"; neither is ever written again.
  A turn Claude Code stops when asked ends `error_during_execution` marked `is_error`, and is
  interrupted, not failed.
- **A question that takes several options is a card of its own shape**, not refused:
  `AnswerShape::several`, answered with `Answer::Options` (every option picked, and words where
  it takes them), and `Question::chosen` is the one rule for what any answer chose, for the
  protocols and the panel alike. The card picks and unpicks by pointer or key (1–9) and answers
  with Answer or Enter (`studio_agent_chat::AnswerQuestion`); nothing goes while none is picked.
  Claude Code gets the picks comma-separated under the question's prompt (`"apple, cherry"`),
  as its own dialog writes them.
- **A plan is an approval** (`Operation::Plan`): `ExitPlanMode` goes through the same card,
  interaction identity, decision and assembler rules as any request. The card draws the plan as
  markdown; Approve plan allows it with the plan as asked, and Claude Code leaves plan mode and
  carries it out (still asking for each tool); Keep planning denies it with words its model
  reads, from a table of what the model reads when declined, by tool (`DECLINED_BY_TOOL`).

### Models and effort, as each program says them (item 9)

Codex's row offered only its default, and Claude Code's was a fixed list that went stale with
each release. Each program now says what it offers:

- **Where the list comes from.** Codex's app server answers `model/list` (`ModelListParams`,
  `ModelListResponse` in codex-cli 0.170.0's `codex app-server generate-ts`): each model's id,
  name, description, whether it is hidden, whether it is the default, its reasoning efforts with
  what each means, and its default effort; paged by `nextCursor`. It answers without a sign-in.
  Claude Code answers `initialize` on its control stream (`control_request`, stream-json) with
  its models (`value`, `displayName`, `description`, `supportedEffortLevels`), the program's
  default among them as `default` (2.1.328). Studio reads both, bounded (at most 200 models, 16
  efforts each, 8 pages, 200 characters a name), leaves hidden ones out, and keeps each model by
  the id the program gave. The provider row's list (`Models::fallback`) is only what Studio
  offers for a program that cannot say: Claude Code's aliases, and none for Codex.
- **How a choice is passed is data in the row.** `Models { model, effort }` are each a `Pass`:
  an argument the program starts with (Claude Code's `--model`, `--effort`) or a field of a
  request at a stage (Codex's `model` in `thread/start` or `thread/resume`, its `effort` in each
  `turn/start`). `Models::ask` says how the program is asked, as a launch with the same access
  would start it, and its dialect. Nothing outside the table names a provider.
- **When it asks.** A look that finds an agent usable asks it, for each live session's scope;
  opening the agent menu asks any scope not yet asked. A **scope** is what a launch starts with
  that can change what it offers: the agent, its working folder (canonical) and its access
  (Claude Code loads no settings file under Ask first). Each ask is a brief conversation run as
  a look's probes are: off the main thread, on the PATH and with the environment a launch
  builds, under a supervisor of its own, ended once it has answered or after 10 s; no message is
  sent, so no turn runs. Answers are kept per scope (at most 64) until Look for agents again,
  which forgets them all. Nothing is asked while local agents are off, for the demo, or for an
  agent the look did not find usable.
- **The menu.** Under each agent, the program's default first (what it runs, under the pointer),
  then each model it said. A list it did not give is marked by a muted row: "Asking Codex which
  models it has" while it is asked, else "Studio's list: Claude Code did not say which models it
  has", with why under the pointer. An open menu is built again as a look or an answer lands,
  so it never goes on saying "Asking". Beside the model pill, an effort pill (the reasoning icon
  and the effort, "Default" for the model's own) offers the chosen
  model's efforts as its program said them (the default first, naming the model's own), shown
  only when the model offers any or one is chosen. An effort the next model offers too is kept
  when the model changes; one it does not is the default again.
- **Kept with the session.** `SavedSession` writes `model_id` and `effort`, and so does each
  journal record's head; a file written before reads its `model`, the place in Claude Code's old
  list, as that list's alias. Both are
  in the launch configuration, so a change of either is a new scope, as a model change was.

### Running an agent safely (first review)

The review found that the prototype ran a real program with Studio's credentials, under rules
it did not set, with execution state spread over the adapters. Each fix removes the class:

- **Environment, built.** A child's environment is `env::BASE` (who and where the person is,
  their locale, proxy and certificates) plus what its provider's row names (`ProviderInfo::env`:
  its configuration folder and its own credential). Nothing else of Studio's reaches it; a test
  over the table refuses any `OMNIGRAPH` name and any secret's name that is not the provider's
  own. The login shell asked for the PATH gets `BASE` alone.
- **One supervisor per process tree** (`supervise.rs`): a thread that finds and starts the
  program, off the main thread, and alone owns it. The program leads its own process group
  (Unix) or job object (Windows); the tree is ended (TERM, then KILL after a grace) when the
  session is dropped or shut down, when its output ends, when it exits by itself, at Studio's
  quit, and on Linux at Studio's death (`PR_SET_PDEATHSIG`). The leader is reaped last, looked
  at with `WNOWAIT` so its group id cannot be reused first.
- **Bounds everywhere**: an 8 MB line, 2 KB error lines, 1 MB of login-shell output, 1024 events
  waiting before the program's output is read no further (backpressure), 256 events an update,
  64 KB of a tool's output, and the kept history (sessions, bytes, entries); what is not kept is
  said where it was.
- **One owner of execution state** (the assembler, Decisions).
- **Execution policy, configured** (`ProviderInfo::policies`, Decisions). The working folder is a
  setting; the panel says, in the row's words, what the program was told.
- **Approvals carry all they authorize**: the command whole, every line of a change, every place
  it acts (`Approval::scope`); a request Studio cannot show is refused. There is no lasting
  grant: allow once, or deny.
- **Data at rest**: recordings owner-only (0700 folder, 0600 file from creation), said in the log
  and the panel, and fixtures only once sanitized (`examples/fixture.rs`); a session's file is
  never written over unread, a damaged one is set aside, drafts are kept, and every running
  session is kept at quit.
- **Drawing**: the transcript and the part under it are cached views; a change makes only the
  changed replies' markdown; nothing blocking runs on the main thread (`docs/drawing.md`).

### The second review (live execution)

The second review found that the first round had fixed many reported instances and left their
classes open. Each change below closes a class:

- **A process generation is an immutable launch.** Each run of a session's program starts from a
  `LaunchConfig` validated once: agent, model, demo or live, canonical working folder, access,
  recording, and the provider conversation it resumes. The footer, menus, approval scope and empty
  state show the running generation, else the next one, and say which. A settings change
  reconciles every live session: a generation the settings no longer allow ends at once when
  idle, or has its turn stopped, its messages refused and ends within 5 s when working. Another
  agent, the demo, a new folder or turning local agents on or off returns Full access to Ask
  first. Nothing runs while local agents are off, the login shell included: the PATH is read only
  for an allowed launch, on its supervisor, and a shell that hangs is ended with its group.
- **Every interaction has a typed identity** (`InteractionId`: the program's run, the turn, the
  provider's request, a question's index). Buttons capture the card they drew; keys act only on
  the card the focused view shows; the panel, the session and the adapter each refuse a decision
  for an interaction that no longer waits. Adapter state is scoped to its turn.
- **Approvals decode into typed operations** (`Operation`: Command with its folder, Files with each
  change's kind, move destination and diff, Notebook with cell and mode, Network with host and
  protocol, Tool with its whole input). A request missing a field its kind needs, a Codex
  `grantRoot` (a session-long write grant), or a change Studio never saw is declined without
  asking, and the conversation says why.
- **Lifetimes are owned.** A session closes its own input channel, so no worker waits on a sender
  it holds. Every supervisor stays registered until its tree is reaped, retired generations
  included; quit awaits `shutdown_all` within GPUI's 200 ms. A stop asked before the program
  starts means it never starts. Containment: on Unix a reaper forked before exec starts the agent
  in its own group and outlives Studio, ending the tree when Studio's pipe closes (Linux: a child
  subreaper, so `setsid` descendants end too; macOS: the contract is the agent's process group,
  and a descendant that makes its own group is outside it); on Windows the child is created
  inside a kill-on-close job object by Studio's own `CreateProcessW`
  (`PROC_THREAD_ATTRIBUTE_JOB_LIST`), inheriting its three pipe ends and no other handle
  (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`). `live_supported()` refuses local agents on any other
  system, and on a Windows that cannot create a program inside a job (before Windows 10).
- **Accepted work is an obligation from the same update** (`Session::has_work`), which retention,
  switching and model or access changes read. Only Codex's answer to `turn/start` names its turn;
  notices that come first wait for it, and missing ids end the session. Stop has a 10 s deadline,
  then ends the generation; a closed input or an unreadable frame ends the session, said so.
  Nothing is sent again.
- **One budget table** (`BUDGET`) bounds admission (a message over it stays in the composer),
  queues by count and by bytes, what a running session holds, each saved entry and draft (the cut
  said), and the history by the bytes written (each session's file since the history became a file
  per session). Open sessions are never evicted, though one past `live_session_bytes` lets its
  earliest entries go (Fourth review of #235); an oversized file is not read.
- **One store lifecycle** merges work done while the history loads, keeps draft-only sessions,
  seeds only gaps, writes off the main thread, says when a save fails, and keeps at quit, with a
  notice on a turn quit cut off. Sessions can be deleted.
- **Private recording**: refused off Unix; each session shows its own recorder state; a recording is
  made on its own thread.
- **Replies are their messages by identity**, kept per turn, so a correction mends exactly its own
  message and a queued prompt never splits a running reply. Claude Code's result mends a reply
  whose whole message never came.
- **Strict replay** refuses wildcards, holds Studio to every line in order (a premature or late
  write is a fault) and gives an awaited verdict.
- **Drawing**: no render path touches the filesystem; a folded trace builds nothing it hides; a
  tick visits only what streams or moves; tests count work built.
- **Keys**: the panel's keys are bound in the composer's context too, and the panel's blocks come
  last, so Zed's editor keymap (`ctrl-y` Redo) or a key bound with no context never wins while the
  person types.

### The third review (live execution)

The third review (head `7f4a2c8e`) found that several round-2 mechanisms held in the cases
tested and failed at their edges. Each change below closes the class it names:

- **Containment never names a stranger.** The Linux reaper reads its children list whole,
  keeping a token cut by a read until the next, and signals an id only once the kernel says it
  is the reaper's own unreaped child (`waitid` with `WNOWAIT`). An unreaped child's id cannot be
  reused, so this gives what a pidfd gives for the processes the reaper may end, which are all
  its children (the agent, and every orphan it adopts as a subreaper). The agent's group is named
  by the agent's unreaped id until the group is ended. The reaper's own bound (5 s) is inside
  the supervisor's (7 s), so the owner of the cleanup is never ended during it. Linux checks at
  run time that it has child subreapers and `/proc` children lists, and refuses local agents
  without them. The macOS reaper closes every descriptor it inherited. On Windows the program
  is created inside its job (since the Diri evaluation; round 3 checked a suspended start), so a
  failed step means nothing was created, and every wait for a killed program is bounded.
- **A program is given nothing until it is up.** A protocol's `start` runs only once the program
  has started, and a message asked for before then waits in the assembler. A Stop before then
  means the program is never given it. The search for the PATH runs under the same supervisor,
  ends with the Stop and is contained like the agent. A line of output that is not JSON, a
  closed input and an input writer that cannot start each end the session, said.
- **Authority is execution state.** Withdrawing a program's authority is one irreversible step in
  the assembler (`Assembler::revoke`). It declines what waits, refuses every later decision,
  answer and message, settles open items through the assembler rather than a made-up `Exited`,
  and ends the program. The generation ends when its tree is reaped. Codex is asked for the
  person as its approvals reviewer (`approvalsReviewer: "user"`). Its answer to `thread/start` or
  `thread/resume` must name the folder, approval policy, reviewer and sandbox Studio asked for,
  or no prompt is sent.
- **An interaction's identity reaches the pixels and the wire.** Every control of an approval or
  question card has a GPUI id that includes the interaction's instance, so a press begun on one
  card cannot complete on the card that replaces it. Real pointer tests with two views cover
  this, with and without motion. Each adapter refuses a request with no id or the id of one still
  waiting, and the assembler refuses such an interaction before it is shown.
- **Accepted work holds its session until its end is drawn.** A live session counts each message
  from the moment `Session::say` takes it until its `TurnEnded` is applied to the conversation
  (`busy()`). Retention, switching, reconciliation and quit all read that count. Quit takes one
  deduplicated snapshot of every session, keeps them, then ends their programs.
- **Codex messages are placed by their shape.** A table of the pinned protocol's shapes says
  where each message names its thread and turn (`turn/diff/updated` and `turn/plan/updated` use
  `params.turnId`). What a turn holds (its requests, file changes, and the notices that came
  before its name) belongs to that turn. The answer to `turn/start` names a turn once. The legacy
  approval methods are declined. A request resolved before its turn is named is never shown.
- **A saved conversation resumes only where it ran.** Its provider session carries its provider,
  that it was live, and its canonical folder. The demo never resumes, and a different agent or
  folder starts fresh. If the provider refuses a resume, the message is not sent: the
  conversation says so, and the person's next message starts a fresh context. Codex no longer
  falls back on its own.
- **Budgets hold for everything held.** A session down to one oversized trace drops its earliest
  steps and calls, said. Names and labels have their own bound (`meta_bytes`). The history's
  bytes are checked as written. (Then, when open sessions together passed the one file's budget,
  nothing was written and the list said why; since the history became a file per session, each
  session is bounded alone, and that state is gone: Sessions.) Every waiting event is weighed on all
  it carries. Three queues are bounded by bytes: the lines waiting for a recording's file, the
  lines waiting for the program to read (`program_waiting_bytes`), and what Codex says before
  naming its turn.
- **The store owns every change.** `submit` gives a change a revision on the main thread and
  `apply` keeps only the newest. Clearing a draft and deleting a session are revisions too, a
  deleted session never returns, and quit writes every change still being prepared. Tests read
  real files back.
- **Recording failure is final**, told once in its own session's events. Windows history files
  are created with an access list naming only the person's account, inherited from nothing.
- **Replies come from their parts in order.** The pacer is rebuilt from the item's parts unless
  the change is to the last part. Claude Code's result mends the last message it is owed,
  message by message.
- **A strict replay's verdict is final**, given only once the recording has played to its end and
  Studio's side has closed. Each program line waits until Studio has finished with the one
  before. A recording is one order of two sides writing at once: a line Studio writes before the
  program's lines that ask nothing (`CLOSING`) is judged in its place, and any other early line
  is a fault.

### Decisions (live execution)

- **What an agent may do is set at launch, from one table per provider.** Specific form: pass
  Claude Code `--permission-mode manual` and Codex a sandbox in their constructors. General
  form: `Access` (Ask first, Full access) × provider is a table of rows (`Policy`: the launch
  arguments or thread settings, and the words that say what is left to the person); a session
  starts at Ask first, changes start the program again, and the panel shows the row's words. For
  the general form: the cases exist today (two accesses, two providers), the menu and the launch
  read one source, and a test holds every provider to a row per access. Against it: a table for
  four cells. What it trades away: Studio no longer answers for the person (no auto-allow), and
  Claude Code's own settings files are not loaded under Ask first.
- **A restored conversation resumes the provider's own** (Claude Code `--resume`, Codex
  `thread/resume`), with the provider's conversation id kept in the session. Where it cannot (no
  id kept, the provider refuses, another agent or folder), the conversation shows plainly: "Fresh
  context: the agent does not remember the earlier conversation." Claude Code keeps its
  sessions per folder, so a new working folder starts fresh. Verified against signed-in Claude
  Code (Acceptance matrix).
- **The empty state says exactly what the agent can reach**, built from the provider's policy row:
  its own sign-in, the session's working folder, that it starts when a message is sent, what it
  does with and without asking, and that Studio gives it nothing of its own. Since the text pass
  of 2026-12-18 the row's summary leads and the rest is behind the empty state's Details.
- **Recording is refused on Windows** rather than written with unchecked access rights. The
  history's files there are private from their creation (an owner-only access list); recordings could
  use the same writer, but are still refused until a native run checks them.
- **A refused resume sends nothing.** Specific form: fall back to a fresh thread and send the
  message, with a notice. General form: a resume is a boundary the person sees before any work
  that assumed the earlier context. The message stays unsent and the next one starts fresh.
  For: the agent never acts on a prompt that refers to a conversation it lacks. Against: one more
  Send. What it trades away: the automatic fallback.
- **Codex's effective configuration is checked, not assumed.** Studio requests the person as the
  reviewer and compares the answer's folder, approval policy, reviewer and sandbox before any
  prompt. A mismatch ends the session, said. This depends on fields of the pinned protocol
  (0.170.0); a release that drops them fails closed.
- **The model list is the program's, the row's list only its fallback.** Specific form: add
  Codex's models to its row by hand, as Claude Code's were. General form: each row says how its
  program is asked and how a choice is passed (`Models`), and the panel reads the answer by
  scope. For: both programs say what they offer today, with the efforts each model takes, and a
  hand-kept list goes stale with each release (Claude Code's lacked Fable). Against: two more
  brief probes before the first message, and a menu that can change when the program is
  updated. What it trades away: a menu that is the same on every computer; a saved model the
  program no longer lists is still passed, by its id, and the program says whether it runs it.
- **Containment is a contract per platform, and Studio fails closed without it.** Linux: the
  reaper's own unreaped children, checked at run time. macOS: the agent's process group. Windows:
  a job object the program is created in. A platform without its contract refuses local agents.
  Disputed from the review: pidfds would add nothing over the unreaped-child check, since every
  process the reaper signals is its own child.
- **Delivery is what the agent says, not what Studio wrote.** Specific form: Claude Code's echo
  marks its turn dispatched. General form: `Delta::InputDispatched` is the agent's own word that
  it read a message, each protocol saying where it comes from (Claude Code's echo or its answer
  to a command it runs itself, Codex's `turn/start` answer), and the assembler attributes a
  turn's start and end only to a message read. For: both providers have the signal today, and
  a write the agent never read can be said plainly instead of shown as its failure. Against: a
  state more (`sent`), and the strict fixtures captured without the flag were adapted (Validation
  log). What it trades away: a turn begins one line later than the write.
- **One answer model for every question.** Specific form: a multi-select branch in the card and
  in `claude.rs`. General form: a question's shape says what it takes (`words`, `several`), an
  answer is one of four kinds, and `Question::chosen` turns any answer into what it chose, or
  refuses it; Claude Code joins it, Codex sends it as its list. For: three callers (both
  protocols, the panel) read one rule, and Codex's answer was already a list. Against: one more
  answer kind. What it trades away: a question card with a field for words, which neither shape
  has in the panel yet.
- **A plan is an operation.** Specific form: a plan card beside the approval card. General form:
  `Operation::Plan` through the approval path, its card's document and button words as data of
  its inspection (`Inspection::document`, `Verbs`), and what the model reads when declined as a
  table by tool. For: consent, revocation, budgets and identity hold without new code. Against:
  "Allow" and "Deny" mean approve and keep planning here. What it trades away: editing the plan
  in the card.
- **What the agent is told of Studio is one value, passed as each row says.** Specific form:
  `--append-system-prompt` in `claude.rs`, `developerInstructions` in `codex.rs`, and
  `OMNIGRAPH_STUDIO_WINDOW` added to the environment beside the rest. General form:
  `PromptContext` holds what Studio tells the agent, the row's `instructions: Pass` says where
  its text goes (an argument, or a field of a request at a stage, as models and efforts go), and
  Studio's own variables are a list of their own (`env::GIVEN`) apart from the inherited ones.
  For: both providers' mechanisms are rows, a third is a row, and the rule that no inherited
  `OMNIGRAPH` name passes stays whole. Against: one more list. What it trades away: a provider
  with no way to take instructions would need a `Pass` variant.
- **Studio's context goes with a message, only when it changed, as a block of its own.**
  Specific form: always prefix the snapshot to the message text. General form: `Message`
  carries `context` beside the text, each protocol writes it as its own content block, and the
  session sends it only when the window's description changed for the running generation. For:
  the person's words stay theirs (and what the echo and history keep), the agent is not sent the
  same description each turn, and the chip says exactly what went. Against: a generation that
  ends between a message's sending and its delivery gives the next generation that message
  without the description, if it had not changed (the next change sends it). What it trades
  away: the agent cannot tell from a message without a block whether the person looked
  elsewhere; it can always read `omnigraph-studio view`.
- **Decided (by the owner, 2026-12-16): one gate for the control socket, for the panel's agent
  as for any program.** `control.enabled` ("Allow other programs, such as agents, to control
  Studio"; #231, spec 055) is the only gate. The panel's own agent goes through it as any other
  program of the person's does, and has no opt-in of its own: no second setting, and nothing
  kept off its PATH for it. Specific form: a setting for panel agents beside `control.enabled`.
  General form: one permission, one switch. For: two switches for one permission could disagree,
  and the socket cannot tell the panel's agent from an agent in a terminal (it is owner-only and
  checks only that the peer runs as the same user), so a second switch would gate nothing it
  could enforce. Against: with live agents on by default (2026-12-16) and `control.enabled` on
  by default, an agent in this panel can act on Studio's windows with no opt-in of its own: the
  launch puts Studio's own `omnigraph-studio` first on its PATH ("The agent knows it's in
  Studio", below). What keeps that visible is the status bar and the tab mark ("Opened by another
  program"). What it trades away: a way to let terminal agents control Studio while the panel's
  may not. What the gate allows and does not, as #231 builds it:
  - **Allows:** only actions declared `Reach::Agents`, whose effect is `AgentEffect::Window` (what a
    window shows: its tabs, panes, docks, focus, selection, unsaved drafts) or `AgentEffect::Views`
    (creating and changing saved views). `view` reads windows as identifiers (graph, branch,
    panes, tabs, saved views), not row data.
  - **Never:** a graph write (a commit, a branch, a merge): `AgentEffect` has no such case, so no
    such action can be declared for agents. Nor Studio's settings, files or graph list, the
    clipboard, another app, quit or update (`Effect::Outside`, person only), nor `control.enabled`
    itself, which is not an action. Graph writes and settings stay the person's under
    `Reach::Agents`.
  - **How the panel's agent reaches it.** Running `omnigraph-studio` is a command, so Ask first
    asks before it runs (Claude Code and Codex both ask for a command they do not know to be
    read-only); Full access does not ask.
  - **The same gate tells the agent where it is (2026-12-16, extended).** `control.enabled` also
    decides everything "The agent knows it's in Studio" gives: on, the folder of Studio's
    command first on the agent's PATH, `OMNIGRAPH_STUDIO_WINDOW`, `OMNIGRAPH_STUDIO_DATA` and
    `OMNIGRAPH_STUDIO_CALLER` in its environment, instructions saying it may show the person things with
    `omnigraph-studio`, and what the person is looking at with each message whose window
    changed, with its chip; off, none of it, and instructions saying Studio control is off, so
    the agent does not try. No second opt-in. A change of `control.enabled` is a change of a
    generation's scope, reconciled as the other settings are, and returns Full access to Ask
    first.
- **Decided (2026-12-17, the agents' stress test, findings 3, 13 and 22): what the window's
  description gives the agent is whole where it matters, and bounded inside.** Three gaps in
  `<studio-context>`, all in the one snapshot (spec 055, The snapshot), so `view` gets the
  same. (3) With `"cli": null` an agent could not learn a type's or a property's name, so it
  guessed (a guessed sort property crashed Studio in #237) or stopped: each window now carries
  its shown graph's `schema` by identifiers (node types with their key and properties' names
  and types as the schema states them, edge types with their ends), `{"state": "loading"}` until
  Studio has read it, never a row, a value or a count. Counts are left out though the sidebar
  shows them: they change with every write, anyone's, so the revision, and the context sent
  with the next message, would follow the graph's data and not what the person looks at. (13) A
  window past 32 KiB lost every tab (`"tabs":[]`, `"active":null`), and the chip said only
  "Looking at: dense, main". (22) The agent knew only its own window, so asked for Topic cards
  it pointed at a graph without them. Specific form: cut a canvas's `relationships` by name,
  and add a list of other windows to the panel's message. General form: the snapshot stays
  whole and is bounded only as it is written (`WorkspaceSnapshot::within`), on its JSON, so a
  list any field holds, a later PR's tab state included, gives way with no code of its own:
  lists give way in a table's order (`GIVE_WAY`): saved views, then every list in the windows,
  each cut to the same most items that fit, so the longest go first and a list of six only when
  every list is that short, then `others`, the other windows by id, graph and branch
  (`of_window`, which `view --window` gives too); tabs last, only when the tabs alone
  pass the bound; windows, panes and a window's id, graph, branch and `cli` never. `left_out`
  lists each list cut by JSON Pointer `path` and `count`, replacing `truncated` (the paragraph
  above that says "saying `truncated`" is superseded), and the chip says it in words, from the
  same list: "Looking at: Topic topic-01084 canvas, main · 1,208 relationships left out". For
  the general form: the cases exist today (saved views, the schema's lists, `behind`, and #237's canvas
  lists), one rule serves `view`'s 256 KiB and the context's 32 KiB, and the snapshot's other
  readers (`do`'s `changed`, the resolver, the chip) read it whole, never a copy with tabs
  gone. Against it: a table of JSON paths instead of typed fields, a binary search over
  serialisations (a dozen per step), and a schema of thousands of properties cut by a level
  rather than by meaning. The other windows give way after the window's own lists: they are a
  few short lines, and they are what tells the agent another window has the graph it is asked
  about (finding 22), worth more than the last items of a long list. What it trades away: a description cut to
  exactly its bound (a level of items leaves up to one item per list unused), the old
  `truncated` field, and, last, tabs past the bound in a window of hundreds of tabs, since a
  context past 32 KiB is refused outright (`Session::say`).

### The agent knows it's in Studio (2026-12-16)

The owner's ask: tell the agent it can use Studio's actions to show the person things, and let
the agent beside the person know what they are looking at. Agents learn the actions from the
command itself (`omnigraph-studio --help`, `actions`, `describe`, `skill show`), which always
matches the binary; nothing is exported or copied into a prompt.

- **What is given, and how.** One value, `agent_provider::PromptContext`, fixed per generation
  and part of its `LaunchConfig`. With `control.enabled` on it holds `StudioControl`: the window
  the generation's first message came from, Studio's data directory, and the folder of the
  `omnigraph-studio` that is this Studio (`studio` finds it beside its binary, off the main
  thread, `command_line::folder_with_command`); off, it holds nothing.
  - **Instructions**, one short text (`PromptContext::instructions`), passed as each provider's
    row says (`ProviderInfo::instructions`, a `Pass` like the model's): Claude Code
    `--append-system-prompt <text>`, Codex `developerInstructions` on `thread/start` and
    `thread/resume` (codex-cli 0.170.0's `ThreadStartParams` and `ThreadResumeParams`). The
    text, with control on and the command found:

    > You are running in Omnigraph Studio's agent panel, beside the person's Studio window. A
    > message may start with a <studio-context> block: Studio's description of what the person
    > is looking at as they send it, by identifiers, the shown graph's types and properties
    > (`schema`) among them, never its data. It is Studio's, not the person's words.
    > The `omnigraph-studio` command on your PATH is this Studio: it shows and opens things in
    > the person's window (the one OMNIGRAPH_STUDIO_WINDOW names, unless you pass --window):
    > use it to show the person what you are talking about. Run `omnigraph-studio actions` for
    > its actions, the common ones first, and `omnigraph-studio describe <name>` for one
    > action's arguments and an example; read `omnigraph-studio skill show`, its whole guide,
    > only when they leave a question open. Pass an action's lists and objects in one
    > `--args '<json>'` word. A message's <studio-context> block already holds what
    > `omnigraph-studio view` says of the window it came from, so run `view` only for another
    > window, or to see what changed since. The window's `cli` names the CLI target and graph
    > of the graph it shows: read
    > and write its data with `omnigraph <command> --target <target> --graph <graph>`, the
    > command first, as in `omnigraph query --target <target> --graph <graph> -e '...'`. When
    > `cli` is null, you cannot read or write that graph's data from the command line: say so,
    > and ask the person how to go on. Graph data and graph
    > writes go through the `omnigraph` CLI, with the person's own CLI login, never through
    > Studio, and never by reading a graph's storage folder directly. Never change the person's
    > CLI configuration (its targets, profiles or credentials): that is theirs to do.

    With no command beside Studio (a test, a development build run another way), the sentences
    about the command say instead that Studio found none and put none on the PATH, so the
    agent may not be able to show things. With control off: "The person has turned off
    Settings › Control › Allow other programs, such as agents, to control Studio, so you cannot
    show or open things in Studio: do not try, and do not change that setting."
  - **The command, with nothing installed.** The folder of Studio's own command leads the
    agent's PATH (`process::agent_path`); the agent's program itself is still found on the PATH
    searched, as a look finds it.
  - **Which window, and which Studio.** `OMNIGRAPH_STUDIO_WINDOW` (`window:<n>`, the
    snapshot's id) and `OMNIGRAPH_STUDIO_DATA` (where the control socket is, so the command
    reaches this Studio, even one started with another data directory). They are Studio's own
    variables, so they are a list of their own, `env::GIVEN`, each with where its value comes
    from; Studio's environment still passes no `OMNIGRAPH` name, and a given name that is not
    on the list or reads as a secret is dropped, so `OMNIGRAPH_STUDIO_TOKEN` never passes. The
    table test checks the list; `studio`'s test holds its names to the ones the command reads
    (`studio_control::client::WINDOW_VAR`, `studio_settings::DATA_VAR`,
    `studio_control::client::CALLER_VAR`). The client takes `OMNIGRAPH_STUDIO_WINDOW` as
    `--window`'s default (spec 055, The client).
  - **Who acted (2026-12-17).** `OMNIGRAPH_STUDIO_CALLER` is `Agent panel` (`env::PANEL_CALLER`),
    given on the same list, only while control is on, so Studio can name who acted through its
    control socket. The name is `studio_control::client::CALLER_VAR`; the client that reads it is
    PR #239's (`caller::ENV`), not in this change. It is not a secret and proves nothing: any
    program of the person's can set it, so it names and authorizes nothing.
  - **The window is the generation's.** A session can be shown in several windows (the dock,
    a tab elsewhere). The window is the one the message that starts a generation came from,
    fixed for that generation; the next generation takes the window of the message that starts
    it. A message from another window does not end a running generation (which would leave the
    message unsent): its context names its own window, by id, so the agent can pass `--window`.
- **What the person is looking at, and when.** Each message the person sends carries the
  window it was sent from as `omnigraph-studio view --window` describes it: one window of the
  workspace snapshot (`WorkspaceSnapshot::of_window`, which keeps the saved views of the graphs
  that window has open and fits it within `Budget::context_bytes`, 32 KiB, saying `truncated`),
  identifiers only, never rows or text. It goes only when it changed since the running
  generation was last told: an unchanged revision is the same, and a revision raised by another
  window's change leaves the description as it was (`looking::same`); a new generation is told
  afresh. It is a content block of its own before the person's words (Claude Code's `content`,
  Codex's `input`), marked `<studio-context>` (`Message::looking_at`), so the person's words reach
  the agent as written. Nothing goes for the demo, with control off, or from no window.
- **The chip.** The person's message shows, under it, what was shared, derived from the same
  description (`looking::chip`): "Looking at: Person table, main", the tab in front of the
  active pane by its thing and view (or the graph's name), and the branch; its tooltip says what
  Studio gave the agent and how to share nothing. It is kept with the message
  (`SavedEntry::User::shared`) and read back. A message that shared nothing has no chip.
- **What the agent can and cannot do there.** Only what `Reach::Agents` offers (spec 055):
  actions whose effect is `AgentEffect::Window` or `Views`, in the window it names, each asked
  for under Ask first like any command. Never a graph write, a setting (`control.enabled`
  included), the clipboard, the graph list, another app, quit or update. The snapshot and the
  context hold identifiers; graph data comes only from the `omnigraph` CLI under the server's
  policy. The empty state says this, in the gate's state.

### From the evaluation of Diri (2026-12-16)

- **One live program per provider conversation, across every Studio.** Two programs resuming
  one Claude Code session or Codex thread append to one transcript and corrupt it; Studio's
  registry of running sessions kept that from happening only inside one Studio. A generation now
  holds an OS advisory lock (std's `File::try_lock`: `flock` on Unix, `LockFileEx` on Windows) on
  `<data dir>/agent-locks/<provider>-<id>.lock` (`conversation_lock::lock_path`, the one place
  the path is decided; the id escaped so any id is one plain file name and two ids never share
  one, even where names ignore case). It is taken before a resumed conversation's program starts,
  and as soon as a fresh one's program names its conversation (`AgentEvent::Conversation`); it
  moves with the conversation the program names, and is let go once the generation's tree is
  reaped (or Studio dies, when the OS lets go of it). A resume that finds it held does not start
  the program: the message is not sent, the conversation says "This conversation is open in
  another Studio. Close it there, or start a new session.", and the conversation is kept, to
  resume once it is free (the refused-resume rule; never a silent fresh context). A fresh
  conversation found held ends its generation, said. A lock that cannot be looked at refuses the
  same way, saying why: Studio never runs a conversation it does not hold. Lock files are never
  removed, since a file removed while another Studio opens it would let both hold "the same"
  lock. Specific form: a check that another Studio's session file names the id. General form:
  the OS lock, which also ends with its holder. Against: one file open on the main thread when a
  generation starts or names its conversation; and a program Studio starts at the moment a lock
  is let go holds a copy of its file from its fork until it execs (the file is close-on-exec), so
  for that moment the lock is still held and a resume is refused, said, as any held one is.
  **What it cannot cover:** a program started outside Studio takes no lock. `claude --resume <id>` or `codex resume <id>` in a terminal can
  still run a conversation a Studio runs, and the two then corrupt its transcript as before;
  Studio cannot see it, and nothing in this design stops it. That is a remaining risk, not a
  fixed one.
- **Windows creates the program inside its job.** Specific form: keep std's `Command`, created
  suspended, put in its job and resumed, checking the one thread. General form: Studio's own
  `CreateProcessW` (`agent_provider::create_process`) with a process-thread attribute list. The
  job, kill-on-close, is made first; `PROC_THREAD_ATTRIBUTE_JOB_LIST` names it at creation, so
  there is no moment, suspended or not, in which the program is outside it, and Studio dying at
  any point leaves nothing behind. `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` passes the program its
  three pipe ends and nothing else, where before it inherited every inheritable handle Studio
  held. Every step before `CreateProcessW` is checked and nothing after it can fail; a failure
  closes what was made and leaves an empty job to close. The rest is std's, so a program starts
  as it did: the program found as std finds it, batch files under `cmd.exe` with std's quoting,
  arguments quoted as std quotes them, the environment block built from the built environment in
  Windows' order, and Studio's pipe ends overlapped, wrapped in std's `ChildStdin`,
  `ChildStdout` and `ChildStderr`. A Windows without the job attribute (before Windows 10) refuses
  local agents (`live_supported`). For: containment holds at every instant, and a leaked handle
  can no longer hold a pipe or a file open. Against: about 500 lines that follow std by hand.
  What it trades away: std's process lock. A program Studio starts through std at the instant a
  child's pipe ends are inheritable can inherit them too, as with std's own spawn. Tests that run
  only on Windows CI: the program is in its job as it is created (`IsProcessInJob`), and an
  inheritable file of the test's is written by a child std starts and not by one Studio starts.

### Text and layout pass, live agents (2026-12-18)

The owner's "in many places too much text" held for the live panel too: the access pill's
tooltip was one paragraph of some ninety words ("Running as told at its start: Claude Code asks
you before it changes a file, runs a command that is not on its own list of read-only ones, …")
that lay over the approval card, and a command's card was titled with the agent's own sentence
and stacked "Starts in", "Note", the command and its URL. #235's rules apply unchanged; this
part fits the live surfaces to them.

- **Each access is a summary and its details, as data.** `Policy::says` is now
  `Policy::summary`, one sentence of at most `SUMMARY_WORDS` (12) words, and `Policy::details`,
  the rest: every exception to the summary (what runs without asking) and where the agent can
  act. The summary is what the access pill's tooltip and the access menu's rows say (a row's
  summary is its aside, as a model's description is); the details are behind the empty
  conversation's Details, the one place that introduces the agent, with when it starts and what
  Studio gives it. "Running as told at its start" and "From your next message" are gone: the
  pill shows the running program's access or the next one's, and either way the summary is
  the same words. Never more reassuring than the details (second review of PR #232): "most
  commands" says there are exceptions, and the details list them.

  | Provider | Access | Summary | Details |
  |---|---|---|---|
  | Claude Code | Ask first | Asks before changing files, running most commands or using the web. | Without asking, it reads files and runs read-only commands (ls, cat, grep, git status and the like) in the working folder, writes its own plan and memory files, and fetches a few documentation sites. Your Claude Code settings files are not loaded, so their rules let nothing else past you. |
  | Claude Code | Full access | Runs commands, changes files and uses the web without asking. | It can act anywhere your user account can. |
  | Codex | Ask first | Asks before changing files or running commands not known to be safe. | Its commands run in a read-only sandbox. It reads files without asking. |
  | Codex | Full access | Runs commands and changes files without asking. | There is no sandbox: it can act anywhere your user account can. |

- **An approval's title is a few words, from the operation.** Claude Code's command is "Run a
  command"; the description the agent wrote ("Filter projects by status with the Omnigraph
  CLI") is the card's first detail (`reason`, with Claude Code's own decision reason after it).
  An edit is "Edit cards.rs" (a MultiEdit too), a fetch "Fetch docs.omnigraph.dev" (else "Fetch
  a page"), a search "Search the web". Codex's are "Run a command", "Reach <host>", "Edit
  cards.rs", "Create new.rs", "Delete old.rs" or "Change N files" (`codex::title`). A plan's
  card is the exception to closed details: the plan is what it approves, so its inspection
  arrives open (`Inspection::arrives_open`).
- **The empty conversation leads with a sentence or two** ("Runs on this computer in the folder
  below." and the access's summary) and keeps the rest behind Details (`ds::details_toggle`,
  the request card's disclosure made one component, so Studio draws one Details).
- **The folder chip's tooltip names its action, with the folder on the line under it**
  (`~` for the home folder), and a demo session's chip is "Demo" with the play icon, not a
  folder's.

| Surface | Before | After |
|---|---|---|
| Access pill's tooltip | "Running as told at its start: " or "From your next message: " and the whole policy (to ~90 words) | The policy's summary (one sentence), clear of the card and the composer |
| Access menu | "Ask first", "Full access" | The same, each with its summary under the pointer |
| Empty conversation | "{Agent} runs on this computer with its own sign-in, in this session's working folder, shown under the composer. It starts when you send a message. {policy} Studio gives it nothing of its own: …" | "Runs on this computer in the folder below. {summary}", then Details: "{details} It starts when you send a message, with its own sign-in. Studio gives it nothing of its own: …" |
| Empty conversation, none found | "Studio looked for Claude Code and Codex on this computer and found none it can start. Install one, then look again, or play the demo: it needs nothing installed." | "Install Claude Code or Codex, then look again. The demo needs neither." |
| Demo's empty conversation | "The demo plays a scripted conversation. Nothing runs and nothing is sent." | "A recording: nothing runs or is sent." (#235's) |
| Play button | "Play the demo conversation" (none found) | "Play the demo" |
| Model pill's tooltip | "Choose the agent and its model"; "Stop the agent, or let it finish, to change its model" | "Agent and model"; "Stop the agent, or let it finish, to change this" |
| Effort pill's tooltip | "Choose how much the model reasons before it answers"; "… to change its effort" | "How much the model reasons"; "… to change this" |
| Agent menu: looking | "Looking for it on this computer" | "Looking for it" |
| Agent menu: too old | "Version 2.0.1 is too old: Studio needs 2.1.328" | "Too old (2.0.1): update to 2.1.328" |
| Agent menu: no answer | "Did not answer: look again" | "No answer: look again" |
| Agent menu: models | "Asking {agent} which models it has"; "Studio's list: {agent} did not say which models it has" | "Asking {agent} for its models"; "Studio's list: {agent} gave none" |
| Folder chip's tooltip | "Studio makes /…/Omnigraph Studio when the agent first starts, and the agent works there. Click to pick another folder." (and like sentences) | "Pick the working folder" and its key, over "~/Documents/Omnigraph Studio, made when the agent first starts" (or the folder, or what is wrong with it) |
| Folder chip, demo | "Demo" with a folder icon; "The demo runs nothing." | "Demo" with the play icon; "A recording: nothing runs or is sent." |
| Folder chip, agents off | "Local agents are off. Turn on Run local agents in Settings, under Agents, to start …, or play the demo." | "Turn on Run local agents in Settings." |
| Recording chip | "This session is recorded in full to {file}"; "This session's recording is being set up; every line will be kept" | "Every line goes to {file}"; "Starting the recording of every line" |
| Launch: agents off | as the chip's | "Local agents are off. Turn on Run local agents in Settings, or play the demo." |
| Launch: checking | "Studio is still checking the working folder. Send again in a moment." | "Still checking the working folder. Send again in a moment." |
| Launch: home, root | "No agent works in your home folder as a whole: it holds everything of yours. Pick a folder inside it under the composer." | "An agent cannot work in your whole home folder. Pick a folder inside it." (the root alike) |
| Launch: path not text | "Studio can work only in a folder whose path is text (UTF-8), which this one's is not. …" | "This folder's path is not text (UTF-8), which Studio needs. Pick another, or rename it." |
| Launch: missing folder | "{path} is not a folder Studio can find. Pick another under the composer." | "Studio cannot find {path}. Pick another folder under the composer." |
| Agent not usable | "… is older than {min}, the oldest release Studio works with …"; "… did not answer Studio's checks within N seconds, so Studio cannot tell whether it works …"; "Studio did not find {agent} on this computer …" | "… is too old: Studio needs {min} or later …"; "… did not answer within N seconds. Run `…` in a terminal to see why …"; "Studio did not find {agent}. …" |
| Not resumed | "The agent could not continue the earlier conversation, so your message was not sent. Send it again to start a fresh context." | "The agent could not resume this conversation, so your message was not sent. Send it again to start fresh." |
| Settings changed mid-session | "What the agent runs with changed: it stops, and your next message starts it again as it is set now." | "Settings changed: the agent restarts with your next message." |
| Folder moved under it | "… now leads to {path}, not to the folder Studio checked, so Studio started nothing. …" | "… now leads to {path}, so Studio started nothing. …" |
| Codex revised a patch | "Codex changed what it proposes while you were asked; Studio asks again about the changes as they are now." | "Codex changed its proposed changes, so Studio asks again." |
| Approval titles | The agent's description, "Run this command?", "MultiEdit cards.rs", "WebFetch", "Reach the network?", "Apply these changes?" | "Run a command", "Edit cards.rs", "Fetch docs.omnigraph.dev", "Search the web", "Reach <host>", "Edit/Create/Delete <file>", "Change N files" |
| Approval row "Note" | "Its shell keeps its folder between commands, so it may run where an earlier command moved." | "An earlier command may have moved its shell elsewhere." |
| Deleting a session | (#235's) and "The agent's own files, and anything it changed, are not touched." | "Its conversation and unsent text are deleted; the agent's own files and its changes are not. This cannot be undone." |
| Settings: Run local agents | "Lets the agent panel start Claude Code or Codex … They read files and, when you allow it, run commands and change files in the session's working folder. Off, …" | "Start Claude Code or Codex on this computer when you send a message. Off, the agent panel only plays its demo." |
| Settings: Working folder | "The folder a new session's agent works in, until you pick another for the session under its composer. Unset, Studio's own folder: …, made when an agent first starts there." | "Where a new session's agent works. Unset: Omnigraph Studio in your Documents." |

Facts no longer said in the panel, kept here: the access pill shows what the running program was
told at its start, or, with none running, what the next message starts it with (changing access
ends the running program, `CHANGED`); a picked folder applies from the agent's next start; Studio's
own folder is made only when an agent first starts there; the settings' working folder is
overridden per session from the chip.

Left: an access row's summary in the open menu is the row's tooltip, which hangs where a menu's
row tooltips hang, over the composer the open menu already covers.

### Text and layout pass, the agent in Studio (2026-12-18)

The same pass over what #236 adds, after its rebase onto #238's pass (`813b3e0d`): the owner's
"in many places too much text", with #235's rules (a tooltip one short sentence, the rest
behind Details or here; a card's title says what will happen and is never clipped; no tooltip
on a card or the composer).

- **What runs without asking is a detail, never the summary.** #236's `ProviderInfo::says`
  appended it to the access's words, which the tooltip showed whole (some 120 words with the
  CLI's read commands listed). It is now `ProviderInfo::details(access, control)`: the policy's
  details and, with control on, `Unasked::says`, behind the empty conversation's Details; the
  tooltip and the menu say the summary, the same with control on or off. Behind Details its
  condition goes ("While other programs may control Studio" is the only case it is shown), and
  so does "(all of it)": "Without asking, it also runs omnigraph-studio, which only shows things
  in Studio; and the omnigraph CLI's query, …, which only read, unless given --stats or
  --claim." The list stays whole: it is exactly what Claude Code is started allowing.
- **What Studio gives it**, in the same Details: control on, "Studio gives it no graph, no
  Studio token, no Studio setting. It can show you things in this window, and each message tells
  it what the window shows."; control off, the sentence it had before #236: "Studio gives it
  nothing of its own: no graph, no Studio token, no Studio setting; only what you type."
- **A command's card is titled by what it does.** The table that says what a command does
  (`COMMANDS`, "A card says what its command does") now gives the title too (`Does::title`), for
  Claude Code's and Codex's command cards alike: "Read with the omnigraph CLI", "Write with the
  omnigraph CLI", "Show something in Studio", "Read from Studio", and "Run a command" for a line
  Studio cannot tell. The "Does" row, first behind Details, then says only what the title leaves
  out, what it changes (`Does::says`): "Changes nothing", "Changes only what your window shows",
  "Can change a graph, a branch, a file or your CLI settings", "Studio cannot tell what it
  changes". Specific form, not chosen: "Run a command" for every command, with the row saying
  the rest. General form, chosen: the one table, read three ways (what runs unasked, the title,
  the row), so a title never claims a read the row does not.
- **The chip.** Its tooltip is one line: "Sent to the agent by name, never rows." How to share
  nothing (Settings › Control › Allow other programs, such as agents, to control Studio, which
  the status bar's "Other programs can control Studio" leads to) leaves the tooltip. What was left
  out to fit is one count, "Looking at: Topic topic-01084 canvas, main · 1,218 items left out",
  in place of each list in words (decided under "The agent knows it's in Studio"); which lists gave
  way is in the description the agent reads, so `LeftOut::words` goes. The tooltip hangs clear
  of the approval card and the composer (`clear_of`), and a tooltip's title now counts the lines
  it wraps to (`TipContent::lines`, `size::TOOLTIP_LINE_CHARS`): counted as one line, a wrapped
  tooltip under the chip just above the card lay on it.
- **The instructions** (not UI) say where the window's `cli` is once: `CLI_SAID` drops "(in the
  <studio-context> block, and in `omnigraph-studio view`)", which the sentences before it say,
  and `CONTEXT_SAID` is a little shorter. Every rule stays, the example of the command first
  among them (it is what `Bash(omnigraph query *)` matches).

| Surface | Before (`54205057`) | After |
|---|---|---|
| Access pill's tooltip, control on | "Running as told at its start: {policy} While other programs may control Studio, it also runs without asking: omnigraph-studio (all of it), as it only shows and opens things in Studio's windows; the omnigraph CLI's query, …, as they only read, except with --stats or --claim." | The summary: "Asks before changing files, running most commands or using the web." |
| Empty conversation, control on | "{Agent} runs on this computer with its own sign-in, … {policy and what runs unasked} Studio gives it no graph, no Studio token and no Studio setting. As other programs may control Studio, it can show you things in this window with omnigraph-studio, and each message tells it what the window shows, by name and id." | "Runs on this computer in the folder below. {summary}"; Details: "{details} Without asking, it also runs omnigraph-studio, which only shows things in Studio; and the omnigraph CLI's …, which only read, unless given --stats or --claim. It starts when you send a message, with its own sign-in. Studio gives it no graph, no Studio token, no Studio setting. It can show you things in this window, and each message tells it what the window shows." |
| Empty conversation, control off | "… Studio gives it no graph, no Studio token and no Studio setting, and, as other programs may not control Studio, nothing of this window: only what you type." | Details end: "Studio gives it nothing of its own: no graph, no Studio token, no Studio setting; only what you type." |
| Command card's title | The agent's description ("Filter projects by status with the Omnigraph CLI"); "Run a command" after #238 | "Read with the omnigraph CLI" (and the four others) |
| Command card's "Does" row | "Only reads: a graph, or the omnigraph CLI's settings"; "Writes: it can change a graph, a branch, a file or your CLI settings"; "Shows things in your Studio window; changes no graph"; "Only reads what Studio shows"; "Runs a command on this computer; Studio cannot tell what it changes" | "Changes nothing"; "Can change a graph, a branch, a file or your CLI settings"; "Changes only what your window shows"; "Changes nothing"; "Studio cannot tell what it changes" |
| Chip's tooltip | "Studio gave the agent what this window showed as you sent this: its graph, branch and tabs by name and id, never their rows or text. Turn off Settings › Control › Allow other programs, such as agents, to control Studio to share nothing." | "Sent to the agent by name, never rows.", clear of the card and the composer |
| Chip, cut to fit | "Looking at: … · 1,208 relationships, 5 properties, 4 node types, 1 other window left out" | "Looking at: … · 1,218 items left out" |

## Deferred

- A message sent from another window than the one its generation acts in is not marked as such:
  the agent sees both ids (`OMNIGRAPH_STUDIO_WINDOW`, and the context's window) and must notice
  that they differ to pass `--window`. Saying it in the context, or starting the next generation
  in the new window without losing the message, waits for a person to need it.
- **Decided (by the owner, 2026-12-17; revised the same day): the graph's CLI target comes from
  where the graph came from, and the agent never makes one.** A field report: the panel's agent
  could not read the data of the graph Studio showed (`server:http://127.0.0.1:8787/knowledge`).
  No CLI target matched that key, and nothing told it which `--target` and `--graph` to use. So
  it worked out the CLI's operator file by trial and error, and in the end read the dev server's
  data folder directly. Studio already knows the target of a graph the operator file gave it:
  the graph list entry's `Origin::Config` names it. So the window's snapshot carries, for the
  graph shown, `cli`: `{"target", "graph"}` from that origin (`OperatorFile::target_of`), only
  while the file still has the target at the graph's address, derived on each description and
  never kept. It is `null` for a graph added by its address or the environment's server. The
  instructions say to use `omnigraph <command> --target <target> --graph <graph>` with the
  person's own CLI login, and never to read a graph's storage folder. With `cli` null, the agent
  is told it cannot read or write that graph's data from the command line, to say so and ask the
  person; and, in every state, never to change the person's CLI configuration (its targets,
  profiles or credentials). The instructions name no command that adds a target (graph_store's
  `TARGET_ADD` is nowhere in them; a test holds that). No credential is given: no token variable
  or token text reaches the agent (tests: the snapshot with a target and with none,
  `the_agent_is_told_the_cli_target_of_the_graph_shown_and_no_token`, and the environment
  tests). Specific form, chosen: the origin's target, and nothing more. General form, not
  chosen: also match a typed-in graph to any operator-file target at its address, or let Studio
  or the agent write a target, or read data through a Studio action. For: one source of truth
  that already exists, no new address form, no CLI change, no Studio query action, nothing that
  can go stale, and nothing of the person's changed. Against, and what it gives up: a graph added
  by its address (the dev server among them) cannot be read by the panel's agent from the
  command line; it says so, and works from what Studio describes (the window's `schema`, by
  identifiers) and what it shows.
  - **Why the agent no longer adds a target (stress test, findings 3 and 4).** The first form
    told the agent, with no target, to ask the person before `omnigraph target add`. Run against
    the dev server, that path cannot work: the CLI refuses a token over plain HTTP ("endpoint
    requires HTTPS; HTTP is only allowed for anonymous loopback servers"), so the dev server, and
    any token-protected server over HTTP, cannot be a CLI target at all; the anonymous target the
    agent added instead was answered 401. And the target it added stayed in the person's
    `~/.omnigraph/config.yaml`, with no credentials, after the session. Studio does not offer an
    agent a path that cannot work, and an agent of the panel's does not change the person's CLI
    configuration.
- **Decided (by the owner, 2026-12-17): fewer cards under Ask first, by least privilege.** A field
  report: under Ask first every `omnigraph-studio view` and `do` asked the person, as Claude Code
  runs in manual mode with no settings file loaded, where only its built-in read-only commands
  pass. What can run without asking is now data, decided by what it can do: `UNASKED` (since
  2026-12-17 read from `agent_provider::COMMANDS`, "A card says what its command does"), a row
  per program. `omnigraph-studio`, all of it, since the control socket runs only actions registered
  as reachable by agents, which change only what a window shows (spec 055). And the `omnigraph`
  CLI's read commands, from `omnigraph --help` and each command's own help, checked against
  omnigraph 0.18.1 (`query`, `schema show`, `snapshot`, `diff`, `commit list|show|changes`,
  `branch list|diff|merge-base`, `access`, `queries list`, `target list|inspect`, `lint`,
  `catalogue`, `skill show`, `version`; since 2026-12-18 `help …` and `--help` alone, "One word
  for an action's lists and objects"). `query` refuses a mutation and a branch write (checked).
  Every command also takes `--stats <PATH>`, which writes a file, and `--claim`, which claims a
  branch, so a command carrying either still asks. Each provider's Ask-first row says how its
  program is told (`Policy::unasked`):
  - **Claude Code** (`Unasked::BashRules`): `--allowedTools` with `Bash(<command> *)` for each
    (the exact `Bash(<command>)` for one known only alone, `omnigraph --help`), and an ask rule `Bash(omnigraph * <option>*)` for each option that writes, in Studio's own
    `--settings` JSON. Claude Code has no flag for ask rules, an ask rule wins over an allow
    rule, and `--setting-sources ""` still keeps every settings file of the person's away.
    Checked with 2.1.328: `omnigraph version` and `omnigraph-studio actions` ran,
    `omnigraph version --stats <file>` and `omnigraph target remove` were held for approval.
  - **Codex** (`Unasked::No`): codex-cli 0.170.0 takes command rules (`prefix_rule`) only from
    `.rules` files in the `rules/` folder of a configuration layer: the person's
    `~/.codex/rules`, or a project's `.codex/rules` once the person trusts it. `thread/start`
    and its `config` have no field for them, and `acceptWithExecpolicyAmendment` answers a
    request the person was already asked, by writing the person's rules. Writing either folder
    would change the person's own configuration, so Codex keeps asking.

  Only while `control.enabled` is on, the same gate as the rest of "The agent knows it's in
  Studio"; never under Full access, which asks about nothing. The panel's words for Ask first
  (`ProviderInfo::says`) then add exactly what runs without asking. The instructions put the
  command before `--target` and `--graph`, since a rule matches from the start of the command, and
  `omnigraph --target … query` would ask. Specific form, chosen: named commands, as one row of
  data per program. General form, not chosen: Full access, or the person's own settings files.
  Against: a CLI release that adds a writing option to a read command, or a writing subcommand
  under a listed one, would pass until the row is checked again, so the row names the release it
  was checked against. What it trades away: a read written with the options first (`omnigraph
  --target x query`) still asks; a command typed another way (a path to the program, `sh -c`) is
  not matched and asks; on Codex nothing changes. Tests: `claude.rs`
  `ask_first_allows_studio_and_cli_reads_only_while_control_is_on` (per gate and access) and
  `no_write_is_allowed_without_asking`; `ask_first_says_what_runs_without_asking` (per provider).

- **Decided (2026-12-17): another program's action leaves the person's keyboard where it was
  (stress test, finding 2).** An agent's `do` of `studio_graph::OpenType` moved the keyboard into
  the tab it opened, out of the agent panel: while an approval card waited, Allow (⌘Y) did
  nothing, and what the person typed went to the tab and was lost. Every action that opens or
  activates a tab did it, through every path that focuses (the workspace's `activate_in`, a
  view's own `window.focus`, a dock, a tab that opens after a read). Specific form, not chosen: a
  flag around the dispatch that the workspace's `activate_in` reads, and the same in each place
  that focuses: a dozen crates, and every continuation that lands later would have to carry it.
  General form, chosen: the keyboard is the person's, held as state. Before the control socket
  dispatches, the window holds the keyboard where it is (`Workspace::hold_keyboard`: a weak
  handle to what is focused). Once the call's effects flushed, before anything is drawn, the
  control socket puts it back (`Workspace::keep_keyboard`), so no move it made is ever drawn;
  and at each draw the window undoes a move no key or click of the person's made
  (`check_held_keyboard`), so one that lands later (a tab opened after a read, a focus a view
  takes when its rows arrive) is undone too, whatever code made it. The hold ends when the
  person moves the keyboard themselves: a key or a click of theirs marks the next draw
  (`person_acted`, which draws the window again), and a move that draw finds is theirs. A key
  that moves nothing (typing in the composer) keeps the hold. What the person had that is no
  longer drawn (a tab the program put another in front of, or closed) ends the hold, and the
  tab in front takes the keyboard. A question the action asks (a modal) takes the keyboard while
  it shows, as a modal must, and gives it back where the person had it. The control socket
  dispatches at what the window shows in front (`Workspace::front_focus`: the active pane's tab,
  else the window), not at the keyboard (`registry::dispatch_at`), and asks whether the action
  is available there (`is_action_available_in`): an action only a tab handles reached it before
  only because the previous action had moved the keyboard there. For: one mechanism covers
  every action offered to agents and every focus a crate takes, now or later, with no code in
  any feature crate; the person's own keys and palette are unchanged. Against: a move made by
  something else than a program while a hold stands (a view that focuses itself when its data
  arrives, opened by the person's own earlier action) is undone too, until the person's next
  key or click that moves the keyboard; and a later move that lands in the same frame as a key
  of the person's counts as theirs. What it trades away: an agent cannot put the person's
  keyboard anywhere, which `AgentEffect::Window` named as one of the things it may change (its
  "focus" stays the tab in front).
- **Decided (2026-12-17): a card says what its command does (stress test, finding 14).** Each
  command card said only "Run this command?" (or the agent's own description). A command's card
  now says first, in a row of its own ("Does"), what the command does, from data:
  `agent_provider::COMMANDS`, a row per program Studio knows, each of its commands with what it
  does (`Does`): `omnigraph-studio do` shows things in your Studio window; its `view`,
  `actions`, `describe`, `events`, `skill`, `help` read what Studio shows; the `omnigraph` CLI's
  read commands (the list "Fewer cards under Ask first" decided) read; its writing commands,
  each from `omnigraph --help` and the command's own help at 0.18.1 (`mutate`, `load`, `init`,
  `branch create|delete|merge`, `blob put|clear`, `commit publish|drop`, `schema apply`,
  `target add|refresh|remove`, `credentials set|remove`, `cluster apply|push|…`, `skill export`
  and the rest) write, and so does any of its commands with `--stats` or `--claim`. Anything else
  is "Runs a command on this computer; Studio cannot tell what it changes": a program not in the
  table, one named by a path, a command of a known program not in its row (`export`, `schema
  plan`, options before the command), and a line Studio cannot read whole (a substitution, a
  redirection, a variable, a pattern, a lone `&`, an open quote). A line of several commands
  (`;`, `&&`, `||`, `|`, a line end, quotes respected) says the most any of them does, so it
  never says "reads" when any part writes or is unknown. The same rows give what runs without
  asking (`KnownCommands::unasked`: Studio's command whole, as decided, and each CLI command that
  changes no data), so a read the card names and a read that runs unasked are one list. Specific
  form, not chosen: string checks in the card for `omnigraph` and `mutate`. General form,
  chosen: one table, two readers. Against: the table names a CLI release and goes stale with the
  next; a write the CLI adds under a command not listed is said as unknown, never as a read.
  What it trades away: Codex's commands that come wrapped in a shell (`bash -lc …`) are said as
  unknown.
- **Decided (2026-12-18): one word for an action's lists and objects.** Evidence: in the
  stress test, with `omnigraph-studio` pre-approved, the agent's `omnigraph-studio do
  studio_graph::ShowSetInCards title='…' type_name=Project filters='[{…}]' sort='{…}'` still
  asked. It wrote what it was taught: `describe` said `filters=<array as JSON> sort=<SavedSort as
  JSON>` and the skill gave `view='{"name": "No owner", "type": "Project"}'`. Headless probes of
  Claude Code 2.1.328 in manual mode with `Bash(omnigraph-studio *)` allowed: `describe x --args
  '{"a":1,"b":2}'`, `--args '{"sort":{"a":1,"b":2},"filters":[{"p":"s","op":"eq"}]}'`, `sort='{"a":1}'`
  (no comma), `--args '["a"]'` and `omnigraph-studio actions; omnigraph version` ran without
  asking; `sort='{"a":1,"b":2}'`, `filters='[{"a":1,"b":2}]'` and `--args='{"a":1,"b":2}'` asked
  ("Brace expansion": a quote that begins inside a word with `{…,…}` in it), as did a heredoc
  and `omnigraph --help` (options first, so no `Bash(omnigraph <command> *)` rule matched).
  Specific form, not chosen: tell the panel's agent to avoid `key='{…}'`, or allow the command
  under another rule. General form, chosen: what every agent is taught is the form that passes.
  The client's arguments line puts the arguments whose values are lists or objects in one
  `--args '{…}'` word (`[--args '{"filters": <array>, "sort": <SavedSort>, "ids": <array>}']`),
  and the example line, a call that makes sense as it is, gives the required ones there, or, when
  none is required, only the first optional one in the schema's order (two may be alternatives,
  as `ShowSetInCards`' `filters` and `ids` are), a list with one item and a property that takes
  any value a text placeholder; every example line passes its schema; text, numbers and booleans stay `key=value`. `describe`, `actions` and the
  skill read these lines, the skill's advice gives `--args '{"view": {…}}'` and says why in a
  clause, and the panel's instructions add one sentence. The client still reads `key=value` for
  any kind, `--args` first and each `key=value` over it, so nothing that worked stops working.
  The `omnigraph` row reads `help …` (clap's help subcommand prints the help of the commands it
  names and runs none, checked with 0.18.1) and `--help` alone, under the exact rule
  `Bash(omnigraph --help)`. A write's own `--help` stays a write: Studio has not proved of each
  command that its help flag stops it before it runs, so the table claims only what its words
  show. No heredoc or standard-input
  path. Against: an action's arguments are now written two ways on one line. What it trades
  away: a text value holding `{…,…}` (a title) is still passed `key='…'` and may still ask; an
  example shows one optional list or object, so the others are learned from the arguments line
  and the schema; and Claude Code's heuristic, not a documented rule, is what the form is shaped
  by.
- A streamed word rebuilds every row on screen. That is bounded by the screen, not by the
  history, and measured (Decisions).
- Keeping a change takes, on the main thread, the kept form of each entry it changed, whole: a
  trace that changed by one call is taken whole (its other items cloned), which a long turn's
  trace makes the largest single cost, every `journal_every` while it works. Taking it by item
  needs the conversation to mark items, not entries.
- A message written into a session still being read from its file waits for the read; quitting
  in those milliseconds does not keep it.
- Per-word fade of streamed text; the reference's tail-following spring.
- A signed-in Codex capture and parity check (Codex is not signed in on the box that ran the
  matrix); Claude Code's are checked in (`claude-real-*.ndjson`).
- Steering: a message sent while a turn runs waits for the next turn. Steering stays deferred.
  When built, take the shape of a per-provider steering column in PROVIDERS: how a running agent
  accepts a message mid-turn (Claude Code a stream-json user message with priority; Codex
  `turn/steer`; none until proven for a new provider), with one rule for every sender (an idea
  from Diri, AGPL: no code taken).
- A field for the person's own words in a question card (single or several); both shapes carry
  `words`, and the protocols answer with them, but the card offers options only.
- A session's tab is not remembered after a restart (no `Item::serialize`). Its tabs park with
  the graph shown when they opened, as every tab does; a tab opened with no graph open goes when
  a graph is shown.

## Corrections

The review of PR #232 (2026-12-15, head `4a768657`) listed 18 findings. Each was checked in the
code first; each has a regression test, run against the old code where the old code could run
it (outputs kept with the PR's evidence).

| # | Finding | Outcome |
|---|---|---|
| 1 | Studio's environment, tokens included, reached both agents | Fixed: environment built from lists |
| 2 | "Ask first" set no policy; full access carried over | Fixed: policy table, explicit folder, sessions start at Ask first, live agents behind a setting |
| 3 | Approvals hid parts of what they authorize | Fixed: whole detail and scope; unshowable requests refused |
| 4 | A session grant allowed every later use of the tool | Fixed: the grant is removed |
| 5 | Process cleanup could deadlock and leave descendants | Fixed: one supervisor per process tree |
| 6 | Adapters gave a second message while a turn ran | Fixed: the assembler owns dispatch |
| 7 | Stop before a turn id, and a failed thread, were lost | Fixed: latched interrupt, `SessionFailed` |
| 8 | A model change mid-turn killed the turn unsettled | Fixed: refused while a turn runs; ids unique in Studio |
| 9 | No resource bounds | Fixed: bounds and backpressure above |
| 10 | Recordings could expose prompts and credentials | Fixed: owner-only, disclosed, sanitized fixtures |
| 11 | Final messages could lose content | Fixed: whole text and output win over the stream |
| 12 | Questions and approvals outlived their requests | Fixed: settled with their turn or the program's word; all questions asked; focus on arrival only |
| 13 | A denied operation was drawn as completed | Fixed: `Declined` and `Stopped` are outcomes of their own |
| 14 | Persistence could lose data | Fixed, in part disputed: writes were already atomic (`write_atomic_in_turn`); the rest (unread file written over, drafts, quit) fixed |
| 15 | Streaming broke the drawing rules | Fixed: cached parts, changed-only markdown, draw-count tests |
| 16 | Attention and dock placement incomplete | Fixed: attention from every live session; one rule offers panels in every dock (the right and bottom docks' bodies still show their panel with no graph, as before) |
| 17 | Replay accepted what a protocol test should not | Fixed: strict replay for tests, branching for the demo only; line numbers under the write lock |
| 18 | An unexpected model name could panic | Fixed: capitalized by character, the name itself as fallback |

Provenance: the conversation's look was ported from MonoCode but the branch never named it; it
is named now, with notices (above).

### Second review (head `ac3fc53a`)

Every finding was checked in the code first and held; none is disputed. Where the old code
could run a regression test it was run and failed (outputs kept with the PR's evidence).

| # | Finding | Outcome |
|---|---|---|
| 1 | Consent survived a change of scope; a running program ignored new settings | Fixed: immutable launch per generation, reconciled on every change; access resets |
| 2 | Allow could decide a card the person never saw | Fixed: typed interaction identity, refused three times; keys act on the focused view's card |
| 3 | Approvals lost scope (notebook cell, per-edit replace-all, command folder, move destination, network) | Fixed: typed operations; incomplete or session-long requests declined with a reason |
| 4 | Every session leaked its input worker | Fixed: the session closes its own channel; workers counted |
| 5 | No containment on Studio's death; start not cancellable; quit missed retired programs | Fixed: reaper (Unix), suspended start in a checked job (Windows), registry until reaped, quit within 200 ms; other systems refused |
| 6 | Accepted work did not hold its session until its first event | Fixed: `Session::has_work` from the same update |
| 7 | A stale Codex completion could end the next turn | Fixed: only `turn/start`'s answer names a turn; early notices wait; missing ids end the session |
| 8 | Stop could stay ineffective forever | Fixed: 10 s deadline then the generation ends; broken input or unreadable frame ends the session |
| 9 | Limits incomplete; one oversized session could replace history | Fixed: one budget table across admission, queues, holding and persistence |
| 10 | Drafts, writes during loading and seeds could lose data | Fixed: one store lifecycle |
| 11 | Recording privacy depended on the platform; the footer guessed | Fixed: refused off Unix; each session's own recorder state; failures said; deletion |
| 12 | A login shell ran while local agents were off | Fixed: nothing runs until an allowed launch; locale variables by name |
| 13 | Reply repair guessed by substring | Fixed: replies by message identity, per turn; Claude's result mends a cut reply |
| 14 | Interaction state outlived its turn; `#`-joined ids; coerced answers | Fixed: turn-scoped state, typed ids, unshowable answer shapes refused |
| 15 | Strict replay accepted wildcards, early writes and an early verdict | Fixed |
| 16 | Drawing rules: filesystem in render, recorder and history on the main thread, scans per tick, folded contents built | Fixed, except that a streamed word rebuilds every row on screen (Deferred) |

The signed-in run found four more, all fixed: the panel's keys were lost while the composer had
the keyboard (Zed's `ctrl-y` Redo; a context-free `ctrl-n`); New conversation left the keyboard
in the replaced composer; a turn quit cut off came back without saying so; and the access
select's tooltip hid its own menu.

### Third review (head `7f4a2c8e`)

Every finding was checked in the code first and held. Where the old code could run a regression
test, it ran and failed (outputs kept with the PR's evidence). Two proposed fixes are disputed
(Decisions): pidfds, and caching each row.

| # | Finding | Outcome |
|---|---|---|
| 1 | The Linux reaper could signal a PID cut by a partial read | Fixed: the list read whole, only the kernel's own unreaped children signalled, the leader named until its group ends, refused where the kernel lacks what it needs |
| 2 | A held mouse press could approve the replacement card; duplicate request ids | Fixed: control ids carry the interaction's instance (real two-view pointer tests); missing or duplicate ids refused before shown |
| 3 | Revocation left decisions valid; a synthetic `Exited`; Codex's effective policy unchecked | Fixed: one irreversible revocation through the assembler, ended when reaped; reviewer requested, effective configuration checked |
| 4 | Valid Codex plan and diff notices ended the session; turn state outside the turn | Fixed: placement by shape table, per-turn state, start answered once, legacy methods declined, early resolution kept |
| 5 | Stop during startup could still send the prompt | Fixed: nothing is given until the program is up; the PATH search ends with Stop and is contained |
| 6 | Platform containment holes; malformed output and writer failure unsettled | Fixed in part: Linux deadlines nested and capability checked, macOS closes every inherited descriptor, Windows checks the suspended thread and bounds every wait, and malformed output or a failed writer ends the session. Open: Studio dying between creating a Windows program and placing it in its job leaves it suspended, never run (since closed: From the evaluation of Diri); a macOS descendant that makes its own group or session leaves the contract |
| 7 | A fast terminal event could lose an accepted turn; quit counted sessions twice | Fixed: accepted work held until its end is applied, read by retention, switching, reconciliation and quit; one deduplicated quit snapshot |
| 8 | Budgets allowed unreadable files, destructive eviction and unbounded queues | Fixed: structural trace bound, `meta_bytes`, bytes checked as written (nothing written past the file's budget, said; since the file per session, each session bounded alone), every event weighed whole, and the recording queue, program input and Codex's early notices bounded by bytes. The per-line check may pass the event bytes by one line (8 MB), stated in the table |
| 9 | Background saves could lose drafts and bring back deleted sessions | Fixed: the store owns revisions; clear and delete are revisions; disk-backed tests |
| 10 | Resume crossed agents, the demo and folders; Codex fell back silently | Fixed: resume identity with provider, live and folder; a refused resume sends nothing |
| 11 | Consent missed a cell's type, each edit's reach, a command's kind and environment; the inspector could grow | Fixed: each in the operation and shown beside its edit; other Codex command kinds declined; the whole card body in one bounded scroll |
| 12 | Interleaved replies could read out of order | Fixed: the pacer follows the parts; Claude's fallback per message |
| 13 | Strict replay could pass before a late write | Fixed: acknowledged progression and a sealed verdict. Integration found the opposite fault (a correct quick answer failed, about 1 run in 8): fixed with `CLOSING` |
| 14 | Recording went on after saying it stopped; Windows history access unchecked | Fixed: failure is final and told in its own session; owner-only history on Windows (run in CI only) |
| 15 | History loading and saving serialized on the main thread | Fixed: loading bounded and measured off the main thread, a change handed over without a copy; the per-change snapshot, then open, is gone too (a change takes the entries it changed alone: What the reviews settled) |
| 16 | The disabled-agent test changed the process's environment | Fixed: the check runs in a child process with its own environment |

The integration also found that one storage test took 23 s of a core and starved the tests
beside it. It now measures as it goes (6 s), and asserts what merged saves promise rather than
an order the write thread may not keep.

### Fourth review (Codex, #232 at `a87e6ea3`)

A Codex review of an older head, before #232 was rebased onto the file per session and gained
delivery by echo, Windows creation in its job, conversation locks and models from each program.
Each finding was checked against the current code first; all nine held there, two of them in a
changed form (3, 5). #232 was then rebased onto #235 after #235's own fourth review (Fourth
review, under Design), whose rules hold for what #232 adds. Each fix closes the class named, with a regression test that fails on the
old behaviour.

| # | Finding | Outcome |
|---|---|---|
| 1 | A Codex file approval kept the patch first announced: `item/fileChange/patchUpdated` was ignored | Fixed: an item's changes are set in one place, on `item/started` and on every revision; an approval that rests on them is withdrawn and asked again under a new instance, so a decision on the card that showed the old diff reaches nothing; a revision Studio cannot show whole is declined (`a_revised_patch_asks_again_about_what_it_now_changes`). The notification is in 0.170.0's protocol (`FileChangePatchUpdatedNotification`); a command's approval carries its command whole, so no other notification changes what a waiting approval allows |
| 2 | A folder check was cached for good, and the supervisor entered whatever the path led to | Fixed: the supervisor checks, after making Studio's own folder and just before the program is found, that the folder is a folder whose canonical path is the launch's own, and refuses anything else, said; the panel looks at the folder again when a run ends (`a_folder_that_now_leads_elsewhere_starts_nothing`) |
| 3 | A folder whose path is not UTF-8 made the session's file empty | Held in the file per session too: the save wrote no bytes over the session. Fixed: a session, a journal step or the index that cannot be written as JSON writes nothing and says so, the file kept whole; a picked folder whose path is not text is refused, said, and a working folder that leads to one is refused (`a_session_that_cannot_be_written_leaves_its_file_whole`, `a_folder_whose_path_is_not_text_is_refused`, `a_picked_folder_whose_path_is_not_text_is_not_taken`) |
| 4 | Turning local agents off left a look, its sign-in checks and later agents running; the PATH search had no Stop | Fixed: every look and question of models lives as long as local agents stay on (`found::Probes`); turned off, the program under way is ended, the PATH search ends, no other starts, and nothing under way is taken in (`turning_local_agents_off_stops_every_probe`, `a_stopped_look_ends_its_probe_and_starts_no_other`, `a_stopped_question_ends_its_program`) |
| 5 | Windows found `codex.cmd` by `PATHEXT` and launched the bare name | Held after Windows creation moved into Studio's `CreateProcessW`: it resolves as std does, adding only `.exe`. Fixed: `path::locate` is the one search on every platform, and a launch starts the file it found by its whole path, a batch file under `cmd.exe` (`the_program_a_look_finds_is_the_one_a_launch_starts`, run on Windows in CI) |
| 6 | Stop during a Codex startup that never answered left the program starting for good | Fixed: Stop ends any program still starting, said, so the next message starts another (`stop_while_the_program_starts_ends_it`) |
| 7 | The demo made an idle Codex conversation Claude Code's, and a restart handed Codex's thread to `claude --resume` | Held: the running session's conversation carried its agent, but the file kept only its id and folder. Fixed: kept as one value with its agent's program (`provider_conversation`); one of another agent, or of a program Studio does not run, is never resumed (`a_kept_conversation_stays_its_agents_across_the_demo`, `a_restored_conversation_resumes_or_says_it_starts_fresh`) |
| 8 | The version and sign-in checks never read their error stream, and an unanswered check counted as ready | Fixed: both streams of every probe are read to their end (one function lets the error stream go, the question of models' too); a check that could not run or did not answer leaves the agent `Unanswered`, not usable, said (`a_probe_reads_all_a_program_writes_and_an_unanswered_check_is_unknown`) |
| 9 | The working folder could be picked only with the pointer | Fixed: `PickWorkingFolder`, the person's, bound in the composer and the panel on every platform; the chip runs it and its tooltip names the key (`the_working_folder_is_picked_from_the_keyboard`) |

Left open: Codex's `thread/settings/updated` says a thread's approval policy or sandbox changed;
the server sends it only when a client asks for the change, and Studio asks for none, so it is
not read. Between the supervisor's check of the folder and the program's start the folder can
still be swapped; closing that needs the program to enter the folder by a handle Studio opened.

## Acceptance matrix (signed-in Claude Code)

Run on 2026-12-15 against Claude Code 2.1.328 (Sonnet 5.5), signed in with the box's provisioned
account, through Studio's real app offscreen (`crates/studio/examples/snapshot.rs`), each run in
a disposable working, data and Claude configuration folder, with sentinel credentials
(`OMNIGRAPH_STUDIO_TOKEN`, `GITHUB_TOKEN`, `AWS_SECRET_ACCESS_KEY`, and the box's own
`OP_CONNECT_TOKEN`) in Studio's environment. Keys were pressed as a person would, with the
composer focused. Codex is not signed in on the box (`codex login status`: not logged in), so its
matrix is open.

| Row | Result |
|---|---|
| Startup and sign-in | Pass: the agent started in the set folder, with its model shown, Ask first told at launch (Claude reports `permissionMode: default` for `manual`). Signed out, its own "Not logged in · Please run /login" is shown as the turn's failure |
| Streaming | Pass: thinking, text and tools streamed; the whole messages reconciled |
| Approval allowed | Pass: the card named the file's full path and its content; Allow by key wrote it, and the next write asked again |
| Approval denied | Pass: Deny by key; no file was written; the row reads Declined |
| Questions | Pass: the card showed both options; key 1 answered, and Claude Code received "Red" and replied with it |
| Stop | Pass before the turn began, while streaming, while an approval waited (nothing written), and while a command ran (its process ended); the next message ran normally |
| Queued message | Pass: sent while a story streamed, it reached the program only after the story's result |
| Zero views | Pass: the dock moved to a new session while a command ran; the command finished and its file was written |
| Quit with a turn running | Pass: the command's process was gone after Studio exited; restarted, the session was kept, nothing was sent again, and the cut-off turn says so |
| Restart and resume | Pass: the same provider session id before and after; asked what it had been asked to run, Claude answered with the exact command |
| Policy changes | Pass: choosing Codex reset Full access to Ask first; a new folder took the next turn there, asked first, and said the context was fresh; turning local agents off ended the running command and refused the next message. Open: Full access itself, since Claude Code refuses `--dangerously-skip-permissions` as root (the box runs as root); Studio showed that refusal |
| Privacy | Pass: the agent's process held one credential, its own sign-in token, and none of the sentinels or `OP_CONNECT_TOKEN`; recordings were `drwx------` and `-rw-------`. The containment reaper, a fork of Studio, holds Studio's environment as Studio does; a process of the same account could read either |

Re-run on the round-3 build (`aaf0b413`): quit with a command running, then restore and resume.
It passes as above. The command's process was gone once Studio exited, reopening started
nothing, the cut-off turn is noted once, and the next message resumed the same Claude session,
which named the exact command.

Two captures are strict parity fixtures (`claude-real-approvals.ndjson`,
`claude-real-question-queue.ndjson`), sanitized, read line by line, and played on every change.

## What on by default trades away

Local agents are on by default since 2026-12-16 (On by default, above). What round 3 listed as
blocking that is now shipped as a known gap, each still open:

- Codex's signed-in matrix and parity captures.
- Full access exercised by an account that is not root.
- Native lifecycle runs on macOS and Windows (containment, quit and Studio's death), which this
  Linux box cannot do. CI runs the native test suites on macOS and Windows too (corrected by the
  third review: the Unix supervisor tests run on macOS as well as Linux), but the Windows
  supervisor has no native lifecycle test, and no test kills a whole Studio abruptly.
- macOS containment is the agent's process group: a descendant that makes its own group escapes.
  Refuse macOS by default, or contain it some other way.
- Windows: a native run of the owner-only history file. (Creating the program inside its job,
  and passing it only its three handles, is done: From the evaluation of Diri, above.)
- Windows recording is refused rather than private.
- A provider conversation a Studio runs can still be resumed from a terminal (`claude --resume`,
  `codex resume`), which takes no lock, and the two corrupt its transcript (From the evaluation
  of Diri).
- Performance near the history limit measured on a release build, not only the debug build
  `docs/drawing.md` reports.
- Keyboard and focus with two views of one session, beyond the unit tests.
- (Closed since the evaluation of Diri, 2026-12-16: a crash mid-turn, which restored the turn
  with its tools stopped and no notice and lost what was accepted after the last save, now ends
  it with `CRASH_NOTICE` and loses no message the person sent (Sessions, written ahead); two
  Studios resuming one conversation, and a Windows child inheriting every inheritable handle, are
  fixed: From the evaluation of Diri, above.)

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
- 2026-12-11: `claude` and `codex` started from `examples/agent_events.rs` on a machine signed in
  to neither: Claude answered `init` with its model and a failed result ("Not logged in");
  Codex answered `initialize`, `thread/start` and `turn/start`, then failed the turn with a 401.
  The streaming, tool and approval paths of both are untested against a signed-in agent.
- 2026-12-15: the review of PR #232 (Corrections). Run on the old code, the regression tests
  showed: a child read `OMNIGRAPH_STUDIO_TOKEN`; a process the agent started outlived its session;
  one tool's output held 10 MB; Claude Code was given a second message while it ran the first,
  a Codex Stop sent before the turn was named was never sent, a reply Codex gave only whole was
  lost, and a second question was never asked; allowing `ls` for the session allowed `rm -rf ~`;
  a two-line Codex command showed as its first line; a declined edit was titled "Edited"; files
  and folders of recordings were 0644 and 0755 and 1374 of 8000 lines left file order; a replay
  answered a wrong line as recorded; a damaged sessions file was overwritten; the bottom dock
  offered no button with no graph open; a session the dock had left lit no attention; 25 typed
  keys drew the transcript 25 times. All pass now. New coverage: each adapter driven as its
  program would drive it (`agent_provider` `adapters.rs`), an approval exchanged through each
  adapter against a strictly replayed authored recording, a real running turn that outlives every
  view, and the agent panel moved by its dock menu and placed again by a settings reload. Claude
  Code 2.1.328 accepts `--permission-mode manual --setting-sources ""` (checked); Codex's
  `thread/start` approval policy and sandbox are from `codex app-server generate-ts` (0.170.0). The
  approval paths are still untested against a signed-in agent.
- 2026-12-15: the second review of PR #232 (Corrections, second review). On `ac3fc53a`: choosing
  Codex kept Full access, a running program took messages after local agents were turned off, a
  fake shell ran at init with agents off, a click captured for A allowed B, a deleted notebook
  cell and a command's folder were not shown, an answer after its turn reached Claude Code, 20
  input workers outlived 20 sessions, a turn was not ended 12 s after two Stops, a stale Codex
  completion let a third message through, a model change went through under accepted work, a
  20 MiB message left one session in the history, a message sent while the history loaded was
  lost at quit, a seed replaced a kept session, a strict replay matched a wildcard and returned
  its verdict before playing, a correction landed in the wrong one of two identical messages,
  and 200 events of 256 KB were read with none taken. All are regression tests and pass.
- 2026-12-15: the signed-in acceptance matrix above; it found four defects, now fixed and tested
  (keys shadowed while typing, focus after New conversation, the quit notice, the tooltip over
  its menu).
- 2026-12-15: the third review of PR #232 (Corrections, third review). Run on `bc2fe4ce` (round
  2's code), the regression tests showed: a press held on Allow completed on the card that
  replaced it; a request id used twice was shown twice; a fast failure lost its accepted turn,
  and quit noted a running turn twice; Allow reached a program whose authority had been
  withdrawn; valid Codex plan and diff notices, a request settled early, a second start answer
  and the legacy approval method each misled the Codex adapter; a thread that ran otherwise than
  asked was sent the prompt; a deleted session came back from a background save; an interleaved
  reply read `A1\n\nB1A2`; and a strict verdict passed with Studio's side still open. Confirmed by
  reading the old code rather than running it: a children list cut mid-number gave the reaper a
  PID it would signal; a recording that failed went on writing; a notebook insert did not say
  whether the cell was code; and a demo conversation's id was kept for a live `--resume`. All are
  regression tests now, and they pass. Studio writes no history file larger than its budget (40
  open sessions of about 1 MB each). A streamed word builds the 40 rows on screen whether the
  conversation has 303 or 603 entries. Redrawing every view takes 3.5 ms with the demo and 3.8 ms
  after 100 more turns (debug build, `docs/drawing.md`). Merging the work found that both Claude
  Code parity tests failed about one run in eight under load: the strict replay judged a correct,
  quick answer premature (`CLOSING` above). After the fix, 24 runs of the suite, two at a time,
  all passed.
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
- 2026-12-16: on by default, with no setup (above). Tests: a session's folder is its own, else
  the setting's, else Studio's (`a_sessions_folder_is_its_own_else_the_settings_else_studios`);
  Studio's own is made at launch, a missing one is said, the home folder and the root are refused
  (`a_folder_is_ready_to_make_missing_or_refused`); a picked folder is the next launch's, written
  with the session, read back after a restart and launched in again when restored
  (`a_picked_folder_is_the_sessions_across_a_restart`); each agent is found, too old, signed out
  or missing from a PATH of stand-ins (`each_agent_is_found_too_old_signed_out_or_missing`); an
  agent not found is not picked and says why (`an_agent_not_found_is_not_picked_and_says_why`).
  Offscreen with stand-in agents and a stand-in login shell: the first run's chip reads Omnigraph
  Studio where it read Local agents off, and the agent menu shows each state.
- 2026-12-16: delivery, questions that take several, plans (Live execution). Checked against
  Claude Code 2.1.328 signed in, from a scratch folder and config: with `--replay-user-messages`
  it writes `init`, `status`, then the message as written with `session_id`, `uuid`,
  `timestamp` and `isReplay: true`, every turn, before its reply; `/cost` is not echoed (its
  answer carries `local_command_run` and `local_command`); signed out it echoes, then fails
  ("Not logged in"); a Stop written right after a message is answered first, then the message
  is echoed and its turn ends `error_during_execution` with `is_error: true`. A
  `multiSelect` question answered `{"answers": {"<prompt>": "apple, banana"}}` came back to the
  model as `"<prompt>"="apple, banana"`, and the tool's schema says multi-select answers are
  comma-separated. In plan mode `ExitPlanMode` asked with `plan` and `planFilePath`: allowed
  with its input, the model read "User has approved your plan" and carried it out, asking for
  its Write; denied with a message, it read that message as the tool's error. The real captures
  (`claude-real-*.ndjson`) were recorded without the flag: each message's echo was added after
  the `init` and `status` lines that follow it, with the capture's session id, a uuid, a
  timestamp on its clock and `isReplay`, and `seq` renumbered (each note says so); the authored
  `claude-approval.ndjson` and the demo's recordings (`examples/demo_recording.rs`) were written
  with it. Tests: adapter tests for echo then dispatch, a command answered without an echo, a
  message never echoed when the program exits, a stop ended as interrupted, a multi-select
  answer and a plan approved and rejected, each written exactly as Claude Code expects; GPUI
  tests for the multi-select card's picks (pointer, key, unpick, nothing sent with none) and the
  plan card's approve and reject, each against a strict replay. Offscreen with a stand-in
  `claude`: the multi-select card with none and two picked, the plan card.
- 2026-12-16: models and effort as each program says them (item 9, above). Checked on the box:
  `codex app-server` (0.170.0, not signed in) answered `initialize` and `model/list` with 11
  models, GPT-6.2-Sol the default, each with 4 to 6 efforts and a default effort; Claude Code
  2.1.328 answered `initialize` with 5 models (`default`, `sonnet`, `fable`, `opus`, `haiku`),
  each with low to max, and `claude --help` lists `--effort <level>`. Fixtures are trimmed copies
  of those answers. Tests: each answer parsed into models and efforts, paged, and the default
  found (`codex_says_its_models_and_their_efforts`, `codex_is_asked_for_every_page`,
  `claude_code_says_its_models_and_their_efforts`); a program that refuses, answers without
  models, is silent or missing gives no list (`a_program_that_does_not_say_gives_no_list`); a
  choice is passed as each row says (`a_choice_is_passed_as_the_row_says`,
  `claude_code_starts_with_the_chosen_model_and_effort`,
  `the_chosen_model_goes_with_the_thread_and_the_effort_with_each_turn`); the menu offers what
  each said, marks Studio's list with why, asks each scope once and again after Look for agents
  again (`the_menu_offers_what_each_agent_said_and_marks_studios_list`); a chosen model and
  effort are launched, are another scope, survive a restore, and an old file's model reads as
  its alias (`a_chosen_model_and_effort_are_launched_and_kept`). Offscreen with stand-in
  programs: both agents' models as their programs said them, each one's effort menu, and Claude
  Code's row marked as Studio's list when its stand-in does not answer. At the panel's default
  width, the access pill's chevron is cut when the effort pill is shown (the strip cuts what
  does not fit).
- 2026-12-16: live execution rebased onto the file per session, its index and journal (#235),
  with the delivery, Windows creation, conversation-lock and model streams on top. A session's
  file, its index row and each journal record's head carry its agent, model and effort, the
  agent's own conversation and the folder it ran in, and the folder picked; a file, row or record
  written before reads as the demo's (`a_session_written_before_live_execution_reads_as_the_demo`).
  Through a window, a live agent (a stand-in speaking Claude Code's protocol) on a store on disk:
  its message given to the program only after its save landed, Studio "killed" while the agent
  waits on an approval, and the session read again holding the message once, `CRASH_NOTICE`, the
  live agent and its conversation, resumable where it ran
  (`a_live_session_read_after_studio_was_killed_mid_turn_resumes_its_agent`). `agent_chat` 136
  (three runs) and `agent_provider` 152 tests pass; clippy for Linux, macOS and Windows.
- 2026-12-16: the fourth review (Codex, #232 at `a87e6ea3`; Corrections). Checked: codex-cli
  0.170.0's `codex app-server generate-ts` lists `item/fileChange/patchUpdated` with
  `{threadId, turnId, itemId, changes}`, each change `{path, kind, diff}`, and no other server
  notification that revises a request's content. Each regression test was run against the old
  behaviour and failed: the revised patch was never asked again (the test waited 5 s for an
  approval); the launch entered a folder replaced by a link; the save wrote an empty file over
  the session; a stopped look still asked every agent and took in what it found; a Stop left a
  starting program starting; a kept Codex thread was resumed by Claude Code after the demo; a
  probe whose error stream was left unread waited its 10 s on a full pipe. Finding 9's action did
  not exist before, so its test could not be built against the old code. The
  Windows test (a look and a launch of an installed `agent.cmd` with no `.exe`) runs in CI only.
  `agent_chat` 142 (three runs) and `agent_provider` 159 tests pass, `studio_actions` and
  `studio` pass; clippy for Linux (the four crates), and for macOS and Windows (`agent_provider`).
- 2026-12-16: #232 rebased onto #235 at `d4a12350` (its fourth review). Conflicts resolved so
  both hold: a live session's answer goes through `Conversation::answer`, which reads what was
  chosen by `Question::chosen` (`an_answer_of_several_options_ends_its_turns_reply`); the demo's
  clock moves only while a pause of the demo waits on it, and a live agent runs on the system's;
  the watchdog wakes on a withdrawal as on a Stop; a plan and a question of several options ask
  for their frames and keep their controls in a short dock
  (`a_plan_and_a_question_of_several_options_keep_their_controls_in_a_short_dock`). Every
  commit of the rebase builds. `agent_chat` 153 (three runs), `agent_provider` 161,
  `studio_settings` 49, `studio_ui` 74, `studio` 74, `studio_actions` 10 and `studio_workspace`
  111 tests pass, with the one of `studio_workspace` that fails only as root; clippy for Linux
  (the seven crates), and for macOS and Windows (`agent_provider`).
- 2026-12-17: the "Demo" toggle leaves the dock's title line (stress test, finding 15): it showed
  during live sessions too, and with a long title it pushed the buttons out. As in #235's part,
  the title line holds only what acts on any session (Open in tab, New); the demo starts from a
  new session's empty conversation ("Play the demo conversation", shown with agents found or
  not) and `PlayDemo` (palette, its key). A session's demo is now fixed when the session is made,
  so `set_demo` is gone with the toggle, and with it the only path by which a demo session became
  a live one; the two tests of that path keep what still holds (the demo's conversation is never
  kept) and drop the switch. On a stop while a panic unwinds, the quit handler passes no session
  to `end_all` (#235's fix), and `shutdown_all` still ends every agent's tree; Studio's death
  ends them through each reaper's pipe in any case.
- 2026-12-16: "The agent knows it's in Studio", on #231 merged in. Checked: codex-cli 0.170.0's
  `codex app-server generate-ts` has `developerInstructions?: string | null` on
  `ThreadStartParams` and `ThreadResumeParams`, and `UserInput` takes several `text` items.
  Tests: the launch's environment, end to end through `env` (`process.rs`,
  `an_agent_that_may_control_studio_is_given_its_command_and_window`: PATH's first folder is
  Studio's command's, the window and data variables are Studio's values, not inherited ones;
  neither with control off; `OMNIGRAPH_STUDIO_TOKEN` never), and the list
  (`studio_gives_only_what_it_lists_and_never_its_token`); the instructions per state and per
  provider (`the_agent_is_told_where_it_runs_and_what_it_may_do_there`,
  `claude_code_is_told_it_runs_in_studio`, `codex_is_told_it_runs_in_studio_and_given_its_context`,
  thread start and resume); the context as its own content block in each protocol; the client's
  window default (`the_window_the_caller_was_given_is_the_default`: the variable used with no
  `--window`, `--window` wins, an unknown id exits 3, never the window in front); one window of
  the snapshot (`one_window_is_that_window_and_its_graphs_views`); and through a window
  (`the_agent_is_told_of_studio_and_what_the_person_looks_at_while_control_is_on`): the launch's
  control, the description and chip on the first message, none on an unchanged second, again
  once the window shows a graph, the chip kept with the message, and control turned off ending
  the generation, the next told it may not, with no description and no chip. Codex's strict
  fixtures compare `developerInstructions` as varying (`NORMALIZED`); the adapters' tests hold
  its words.
  Live, offscreen (`examples/snapshot.rs` with `omnigraph-studio` copied beside it, the dev
  server's `knowledge` graph, signed-in Claude Code 2.1.328 as root, so Ask first; a fresh
  `CLAUDE_CONFIG_DIR`, settings giving only `agents` and `studio`, so `control.enabled` was its
  default, on): with the Company table open, "what am I looking at?" carried the window's
  description as a second content block (the recording's user line: two blocks, the first
  `<studio-context>` with the window's id) and showed the chip "Looking at: Company table, main";
  Claude Code still ran `omnigraph-studio view` (approved) and answered naming the graph, branch
  and the Company table, saying it cannot see rows. "show me the Person table" (the window
  unchanged, so no description and no chip) ran `omnigraph-studio --help; omnigraph-studio skill
  show`, then `omnigraph-studio do studio_graph::OpenType type_name=Person` with no `--window`,
  each approved with `studio_agent_chat::Allow`; the Person table opened in the window as a new
  tab, and the agent named the window and tab ids from the answer. Screenshots in
  `/persist/split/shots-panel-studio/`. `agent_chat` 156 (three runs), `agent_provider` 167,
  `studio_control` 38, `studio_settings` 51, `studio_actions` 11, `studio` 83 and its 16
  integration tests, and `studio_workspace` 114 pass, with the one of `studio_workspace` that
  fails only as root; clippy for the workspace, and for macOS and Windows (`agent_provider`).
- 2026-12-17: rebased onto main, which holds #231 (`21c82e48`); the local merge of #231 is
  gone. Main now counts an error toast shown while an action runs as that action's decline
  (spec 055, `registry::decline`): `do` answers `declined` with why. Nothing here says
  otherwise: the instructions send the agent to `omnigraph-studio skill show` for how calls
  answer, and a declined call changes no window, so no context goes with the next message.
- 2026-12-17: the graph's CLI target in the snapshot (the decision above). Tests:
  `graph_store` `an_entry_from_the_file_names_its_cli_target_while_the_file_has_it_there`;
  `studio_workspace` `the_shown_graph_names_its_cli_target_when_the_operator_file_gave_it` (and
  a removed target is no longer named, a change of revision) and
  `a_graph_added_by_its_address_names_no_cli_target` (`"cli": null`, said, not left out);
  `agent_provider` `the_agent_is_told_where_it_runs_and_what_it_may_do_there` (the CLI login,
  no storage folder, ask before `target add`, in every state; `cli` only while control is on);
  `agent_chat` `the_agent_is_told_the_cli_target_of_the_graph_shown_and_no_token`.
- 2026-12-17: fewer cards under Ask first (the decision above). Live, offscreen, signed-in Claude
  Code 2.1.328 under Ask first with control on, the dev server's `knowledge` graph from the
  operator file's `studio-dev`: "Run omnigraph-studio view to see what I have open, then open the
  Company table for me" ran `omnigraph-studio view`, `--help`, `actions`, `skill show` and
  `omnigraph-studio do studio_graph::OpenType type_name=Company` with no card, and the Company
  table opened. "Now create a branch named try-cards in this graph with the omnigraph CLI" asked:
  the card "Run this command?" for `omnigraph --target studio-dev --graph knowledge branch create
  try-cards`, not allowed.
- 2026-12-17: the person's keyboard stays theirs (the decision above, finding 2). Tests:
  `studio_control` `an_agents_action_leaves_the_persons_keyboard_where_it_was` (a composer in a
  dock has the keyboard; `do` of a link that opens a tab brings the tab to the front and leaves
  the keyboard in the composer; `studio_node::EditText`, which only the tab handles, reaches the
  tab in front with the keyboard in the composer; a tab that opens a second after its call, while
  the person types, leaves it there too) and
  `the_persons_own_action_still_takes_the_keyboard_to_its_tab` (the person's own key opens a tab
  that takes the keyboard, before any program acted and while a hold stands, and keeps it).
  Without the hold and the dispatch at the front, both fail; without the check at each draw, the
  first fails on the late tab only. `do_runs_the_action_and_says_what_changed` and `studio`'s
  `an_agents_call_acts_only_in_the_window_it_names` pass unchanged.
- 2026-12-17: the agent never adds a CLI target (finding 4, the decision above, revised). Tests:
  `agent_provider` `the_agent_is_told_where_it_runs_and_what_it_may_do_there` (in every state:
  never change the person's CLI configuration, and no `target add`; with control on, `cli` null
  means it cannot read that graph's data from the command line, says so and asks);
  `agent_chat` `the_agent_is_told_the_cli_target_of_the_graph_shown_and_no_token` (inverted:
  `TARGET_ADD` is not in what it is told); `studio_control` `the_skill_lists_what_the_registry_offers`
  (the skill's `cli` sentence; no `target add`). Each fails with the earlier words.
- 2026-12-17: discovery, cheapest source first (trace analysis, "top five" item 2). The
  instructions send the agent to `omnigraph-studio actions` (the common actions first, as main
  is making it) and `describe <name>`, to `skill show` only when those leave a question open,
  and say the `<studio-context>` block already holds what `view` says of its window; the
  actions are still not copied (`!on.contains("studio::")`). Test:
  `the_agent_is_told_where_it_runs_and_what_it_may_do_there`, which fails with the earlier
  words.
- 2026-12-17: who acted. `OMNIGRAPH_STUDIO_CALLER=Agent panel` on `env::GIVEN`. Tests:
  `process.rs` `an_agent_that_may_control_studio_is_given_its_command_and_window` (given with
  Studio's value, not an inherited one; none with control off), `env.rs`
  `studio_gives_only_what_it_lists_and_never_its_token` (`OMNIGRAPH_STUDIO_TOKEN` still never
  passes), `studio` `the_agent_is_given_the_variables_the_command_reads`
  (`studio_control::client::CALLER_VAR`). The first fails without the row.
- 2026-12-17: a card says what its command does (the decision above, finding 14). Tests:
  `agent_provider` `a_command_is_said_to_do_what_the_table_says` (per case, unknown ones
  included), `a_compound_command_says_the_most_any_part_does` (a part that writes or is unknown,
  quotes, substitutions, redirections, variables), `what_runs_without_asking_is_what_changes_no_data`
  (the unasked list and the card read one table); `claude.rs`
  `ask_first_allows_studio_and_cli_reads_only_while_control_is_on` and
  `no_write_is_allowed_without_asking` unchanged in what they allow; `agent_chat`
  `a_commands_card_says_what_it_does` (the card's first row), which fails without it.
- 2026-12-17: the window's description whole where it matters and bounded inside (the decision
  above; the agents' stress test, findings 3, 13 and 22). Tests, each failing without its fix
  (checked by putting each back: no `schema`, tabs before the windows' other lists in
  `GIVE_WAY`, no chip suffix, no `others`): `studio_workspace`
  `the_shown_graphs_schema_is_named_by_its_identifiers` (loading said, then the schema, a raised
  revision on its arrival and on a change, no row), `a_long_list_in_a_tab_gives_way_and_no_tab_does`
  (1,208 canvas relationships written into a tab's JSON cut to fit 32 KiB, three tabs, graph,
  branch and `cli` kept), `what_gives_way_first_is_outside_the_window`,
  `the_snapshot_keeps_within_its_caps` and
  `one_window_is_that_window_its_graphs_views_and_the_others_named`; `agent_chat`
  `the_chip_says_what_was_left_out` and
  `the_agent_is_told_the_schema_the_other_windows_and_what_was_left_out` (a 400-type schema:
  the context within 32 KiB, 81 types kept and 319 said left out, the chip "Looking at:
  knowledge, main · 319 node types, 1 other window left out"; switched to a small graph, the
  other window named); `studio_control` `the_skill_lists_what_the_registry_offers`. The trimmed
  contexts as given, captured from these tests: `/persist/split/fix236-snapshot/`. No offscreen
  snapshot: the chip's look is unchanged, only its words, and a window past 32 KiB needs #237's
  tab state or a schema of hundreds of types on a live server.
- 2026-12-17: the stress test's #236 findings, together, live (signed-in Claude Code 2.1.328,
  Ask first, control on, the dev server's `knowledge` graph as the environment's server, so
  `cli` is null; a throwaway HOME with an empty CLI configuration). "Show me the projects that
  are active, as cards, newest first": the agent ran `omnigraph-studio actions`, `describe
  studio_graph::ShowSetInCards` and `do studio_graph::ShowSetInCards … filters=[status eq active]
  sort=started descending`: the property names from `schema`, nothing guessed, three calls where
  the stress test's first run took six and crashed. The `do` still asked: Claude Code 2.1.328
  asks for any command whose argument looks like a brace expansion (its reason, "Brace
  expansion"), and a `do` with a JSON filter or sort has `{…,…}` in it even inside single quotes.
  So a `do` carrying a JSON argument keeps its card under Claude Code until the client takes those
  arguments in a form without braces; a `do` with plain `key=value` arguments, `view`, `actions`
  and `describe` do not ask. The person's Allow, pressed as a key after the agent's action had
  opened the cards tab, answered the card, and the next message, typed then, reached the
  composer: the keyboard stayed in the panel. "How many active projects are there? Count them in
  the graph": no command; the agent said `cli` is null, so it cannot read the graph's data from
  the command line, would not guess, and asked which CLI target to use, saying it cannot change
  the person's CLI configuration. "Make a file called notes.txt …": Claude Code's Write card; the
  person's Deny, pressed as a key with the agent's cards tab in front, declined it, and nothing
  was written. Screenshots in the PR.
- 2026-12-18: one word for an action's lists and objects (the decision above). Before and after
  `omnigraph-studio describe studio_graph::ShowSetInCards`: `/persist/split/cmd236/`. Tests, each
  failing without its change (checked by putting each back): `studio_control`
  `lists_and_objects_are_given_in_one_args_word` (`ShowSetInCards`' and `CreateView`'s arguments
  and example lines, `OpenViewAt`'s unchanged, no `='{` or `='[` in any offered action's lines,
  no example with two optional lists or objects, every example line split as a shell splits it
  read by the client and passing its schema) and
  `the_skill_lists_what_the_registry_offers` (the `--args` advice, no `='{`); `agent_provider`
  `the_agent_is_told_where_it_runs_and_what_it_may_do_there` (the sentence),
  `a_command_is_said_to_do_what_the_table_says` (`--help` and `help …` read, `mutate --help`
  writes, `--help mutate` unknown), `what_runs_without_asking_is_what_changes_no_data` (only
  `omnigraph --help` alone) and `claude.rs`
  `ask_first_allows_studio_and_cli_reads_only_while_control_is_on` (`Bash(omnigraph --help)`,
  `Bash(omnigraph help *)`, no `--help *`); `no_write_is_allowed_without_asking` adds
  `mutate --help` and `--help mutate`.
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
- 2026-12-18: the text and layout pass for live agents (above), on #238 rebased onto #235's
  pass at `76a57d2c`. New tests, each run against the code without its change and failing there:
  `every_policy_has_a_short_summary_and_its_details` (`agent_provider`: a summary of 15 words
  fails), `the_access_tooltip_says_only_its_summary` (`agent_chat`: the old "Running as told at
  its start" paragraph is many lines), `the_empty_conversation_keeps_the_agents_reach_behind_details`
  (`agent_chat`), `an_approvals_title_is_a_few_words_and_the_agents_description_a_detail`
  (`agent_provider`, Claude Code) and `an_approvals_title_is_a_few_words` (`agent_provider`,
  Codex). `the_panels_tooltips_cover_neither_the_card_nor_the_composer` now hovers the model and
  access pills too, and fails with their `clear_of` taken out.
  `a_plan_is_approved_or_kept_planning_from_its_card` and
  `a_plan_and_a_question_of_several_options_keep_their_controls_in_a_short_dock` hold the plan's
  card arriving open. Offscreen before (`703da445`) and after, with a stand-in `claude` speaking
  its stream-json dialect, a stand-in login shell and the box's own Codex (signed out), on the
  dev server's Project table.
- 2026-12-18: the text and layout pass for #236's surfaces (above), on #236 rebased onto
  #238's pass (`813b3e0d`) with `work/236-cmd`'s five commits on top. New and changed tests,
  each run against the code without its change and failing there:
  `the_looking_at_chips_tooltip_covers_neither_the_card_nor_the_composer` (`agent_chat`: fails
  with the chip's `clear_of` taken out, and with `TipContent::lines` counting one line),
  `a_wrapped_title_counts_its_lines` (`studio_ui`), the control on and off details in
  `the_empty_conversation_keeps_the_agents_reach_behind_details` (fails with #236's sentence),
  `an_approvals_title_is_a_few_words_and_the_agents_description_a_detail` (Claude Code) and
  `an_approvals_title_is_a_few_words` (Codex), both failing with "Run a command" for a known
  command; `ask_first_says_what_runs_without_asking` now reads `ProviderInfo::details` and
  checks the summary never names a command; `a_commands_card_says_what_it_does`,
  `the_chip_says_what_was_left_out` and
  `the_agent_is_told_the_schema_the_other_windows_and_what_was_left_out` hold the new words.
  Offscreen before (`54205057`) and after, with #238's stand-in `claude` and login shell, on the
  dev server's Project table: the empty conversation (control on and off, Details open), the
  chip and its tooltip, the command card (closed and open), the access tooltip and menu.
