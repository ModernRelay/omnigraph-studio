//! A conversation as the panel draws it: the person's messages, and for each turn of the agent a
//! trace of what it did and the reply it ends with. A trace is a run of steps: notes the agent
//! wrote between them, and phases, each the thinking and tool calls between two notes, titled by
//! what they did ([`crate::activity::summary`]). A phase is open while it is the step under way
//! and closes once the agent moves on, unless the person opened or closed it. Built from the provider's events alone
//! ([`Conversation::apply`]), so every agent draws the same way. No `gpui` views here: the panel
//! keeps the rendered markdown beside it.
//!
//! The events come from the session's assembler, with turn and item ids and in an order it
//! keeps, so nothing here guesses where a piece belongs: each item is found by its id, each
//! trace by its turn. A message's text goes to its turn's reply as it streams. When a tool
//! follows it, it was a note between steps, not the answer: it moves into the trace, and the
//! reply starts again.
//!
//! The rule that thinking and tools share a phase until the agent writes a note follows
//! hardbeat920/monocode `crates/monocode-gpui/src/transcript/phases.rs` @ 09d0443 (MIT); the
//! model built from the assembler's events is Studio's.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use agent_provider::{
    AgentEvent, Answer, Approval, Assembler, BUDGET, ContextUsage, Delta, InteractionId, ItemId,
    ItemKind, ItemShape, Outcome, Presentation, Question, RequestId, ToolKind, TurnEnd, TurnId,
};

use crate::motion::{ENTER, Folding, GLIDE};
use crate::pacer::Pacer;

/// How much of a tool's output is kept: its last lines, and at most its last bytes (a line
/// without an end is still bounded). What was not kept is said, in the output's first line
/// ([`TRIMMED`]), which a kept session keeps too (review of PR #232, finding 9).
const OUTPUT_LINES: usize = 200;
const OUTPUT_BYTES: usize = 64 * 1024;
pub(crate) const TRIMMED: &str = "… earlier output was not kept\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    /// Waiting for the person's approval.
    Waiting,
    Done,
    Failed,
    /// The person refused it.
    Declined,
    /// Cut off before it ended.
    Stopped,
}

/// A tool call as drawn: what kind of work it is, and how it draws itself (its protocol's
/// presentation, the close's once it has finished).
#[derive(Debug)]
pub struct ToolCall {
    pub kind: ToolKind,
    pub presentation: Presentation,
    pub output: String,
    pub status: ToolStatus,
    pub summary: Option<String>,
    pub finished: Option<Instant>,
}

impl ToolStatus {
    /// Still under way: running, or waiting on the person.
    pub fn live(self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }
}

impl ToolCall {
    /// The verb the call is drawn with, from how it stands: its protocol's "-ing" verb while it
    /// runs, its past verb once done or failed (a failure is marked as one beside it), and what
    /// happened to it when it did not run to its end. A refused edit never reads "Edited".
    pub fn verb(&self) -> &str {
        match self.status {
            ToolStatus::Running | ToolStatus::Waiting => &self.presentation.label.pending,
            ToolStatus::Done | ToolStatus::Failed => &self.presentation.label.completed,
            ToolStatus::Declined => "Declined",
            ToolStatus::Stopped => "Stopped",
        }
    }
}

/// A tool call in a phase, with its details' fold and when it arrived.
#[derive(Debug)]
pub struct Call {
    pub call: ToolCall,
    pub open: Folding,
    pub appeared: Instant,
}

#[derive(Debug)]
pub enum Item {
    Thought(Thinking),
    Call(Call),
}

/// The thinking and tool calls between two notes.
#[derive(Debug)]
pub struct Phase {
    pub items: Vec<Item>,
    /// Opened or closed by the person; else open while it is the step under way.
    pub toggled: Option<bool>,
    /// How open it is drawn: 0 closed, 1 open.
    pub shown: Folding,
    pub appeared: Instant,
    /// Only thinking, followed by a note: the note says it.
    pub hidden: bool,
}

impl Phase {
    pub fn calls(&self) -> Vec<&ToolCall> {
        self.items
            .iter()
            .filter_map(|item| match item {
                Item::Call(call) => Some(&call.call),
                Item::Thought(_) => None,
            })
            .collect()
    }

    pub fn is_running(&self) -> bool {
        self.calls()
            .iter()
            .any(|call| matches!(call.status, ToolStatus::Running | ToolStatus::Waiting))
    }

    /// Opens or closes it to follow whether it is under way, unless the person chose.
    fn follow(&mut self, active: bool, now: Instant) {
        if self.toggled.is_some() {
            return;
        }
        self.shown.set(if active { 1. } else { 0. }, now, true);
    }
}

#[derive(Debug)]
pub struct Thinking {
    pub text: String,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub open: Folding,
}

#[derive(Debug)]
pub enum Step {
    Phase(Phase),
    /// What the agent wrote between steps.
    Note {
        text: String,
        appeared: Instant,
        /// Each message item's text, in order, by its identity: `text` is made from them, and a
        /// correction replaces exactly its own item's (second review of PR #232, finding 13).
        parts: Vec<(ItemId, String)>,
    },
}

/// One turn of the agent: when it worked, what with, and the steps it took.
#[derive(Debug)]
pub struct Trace {
    pub started: Instant,
    pub ended: Option<Instant>,
    pub model: Option<String>,
    pub steps: Vec<Step>,
    /// Its steps shown: open while it works, folded to one line once it is done.
    pub open: Folding,
}

impl Trace {
    pub fn seconds(&self, now: Instant) -> u64 {
        self.ended
            .unwrap_or(now)
            .saturating_duration_since(self.started)
            .as_secs()
    }

    pub fn is_live(&self) -> bool {
        self.ended.is_none()
    }

    /// Whether step `index` is the one under way.
    pub fn is_active(&self, index: usize) -> bool {
        self.is_live() && index + 1 == self.steps.len()
    }

    fn phase_mut(&mut self) -> Option<&mut Phase> {
        match self.steps.last_mut() {
            Some(Step::Phase(phase)) => Some(phase),
            _ => None,
        }
    }

    /// The phase under way, made when its first thought or call comes.
    fn ensure_phase(&mut self, now: Instant) -> usize {
        if !matches!(self.steps.last(), Some(Step::Phase(_))) {
            self.steps.push(Step::Phase(Phase {
                items: Vec::new(),
                toggled: None,
                shown: Folding::at(1., now),
                appeared: now,
                hidden: false,
            }));
        }
        self.steps.len() - 1
    }

    /// A note follows the phase under way, which then is done; a phase that was only thinking
    /// is said by the note. Its step.
    fn push_note(&mut self, text: String, parts: Vec<(ItemId, String)>, now: Instant) -> usize {
        if let Some(phase) = self.phase_mut() {
            if phase.calls().is_empty() {
                phase.hidden = true;
            }
            phase.follow(false, now);
        }
        self.steps.push(Step::Note {
            text,
            appeared: now,
            parts,
        });
        self.steps.len() - 1
    }
}

/// The text a reply or note shows, made from its message items' texts in order.
fn joined(parts: &[(ItemId, String)]) -> String {
    let texts: Vec<&str> = parts
        .iter()
        .map(|(_, text)| text.as_str())
        .filter(|text| !text.trim().is_empty())
        .collect();
    texts.join("\n\n")
}

/// `text` kept within `bytes`, as its end, led by a line that says what went (finding 9).
pub(crate) fn bounded_end(text: &mut String, bytes: usize) {
    if text.len() <= bytes {
        return;
    }
    let mut cut = text.len() - bytes;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.drain(..cut);
    text.insert_str(
        0,
        &format!("… {} KB earlier not kept\n", cut.div_ceil(1024)),
    );
}

#[derive(Debug, Default)]
pub struct Reply {
    /// What is shown so far; the rest waits in the pacer.
    pub shown: String,
    pub pacer: Pacer,
    /// The agent marked it complete; more text starts a new paragraph.
    pub complete: bool,
    /// Each message item's text, in order, by its identity: what is shown is made from them,
    /// and a correction replaces exactly its own item's (second review, finding 13). Empty for
    /// a reply restored from history.
    pub parts: Vec<(ItemId, String)>,
}

impl Reply {
    /// Makes what is shown and what waits read as the parts do, joined in order: the one
    /// source of a live reply's text (third review of PR #232, finding 12). Text that only
    /// adds to the end waits its turn; a change earlier, in what still waits, replaces what
    /// waits; a change to what is already shown shows the parts at once.
    fn follow_parts(&mut self, now: Instant) {
        if self.parts.is_empty() {
            return;
        }
        let target = joined(&self.parts);
        let Some(rest) = target.strip_prefix(self.shown.as_str()) else {
            self.shown = target;
            self.pacer.replace(String::new(), now);
            return;
        };
        match rest.strip_prefix(self.pacer.peek()) {
            Some("") => {}
            Some(more) => {
                let more = more.to_owned();
                self.pacer.push(&more, now);
            }
            None => self.pacer.replace(rest.to_owned(), now),
        }
    }
}

#[derive(Debug)]
pub enum EntryKind {
    /// The person's message, and what Studio shared of what they were looking at as they sent
    /// it, as its chip says it (spec 056, "The agent knows it's in Studio"); none when Studio
    /// shared nothing new.
    User {
        text: String,
        shared: Option<String>,
    },
    Trace(Trace),
    Reply(Reply),
    Notice {
        text: String,
        error: bool,
    },
}

#[derive(Debug)]
pub struct Entry {
    pub kind: EntryKind,
    pub appeared: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Idle,
    Running { since: Instant },
}

/// Something in the transcript that opens and closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fold {
    /// A turn's trace, folded under its "worked for" line.
    Trace(usize),
    /// A phase of a trace.
    Phase(usize, usize),
    /// A thought or a call in a phase.
    Item(usize, usize, usize),
}

impl Fold {
    pub fn entry(self) -> usize {
        match self {
            Fold::Trace(entry) | Fold::Phase(entry, _) | Fold::Item(entry, _, _) => entry,
        }
    }
}

/// Where a message item's text is: in a reply, or in the note a reply became.
#[derive(Debug, Clone, Copy)]
enum Written {
    Reply(usize),
    Note(usize, usize),
}

/// Where an item of the agent's is drawn.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// Text of its turn's reply.
    Message(TurnId),
    /// A thought or a call: its entry, step and item.
    Trace(usize, usize, usize),
    /// Not worth a row (its presentation is suppressed): what streams into it is dropped.
    Hidden,
}

#[derive(Debug, Default)]
pub struct Conversation {
    pub entries: Vec<Entry>,
    /// What the agent waits on, the first in front.
    pub approvals: VecDeque<(Approval, Instant)>,
    pub question: Option<(Question, Instant)>,
    /// Questions asked while one was in front, in the order asked: each comes forward in turn.
    later: VecDeque<(Question, Instant)>,
    pub usage: Option<ContextUsage>,
    pub model: Option<String>,
    pub turn: Option<Turn>,
    /// The program has ended; no more events will come.
    pub gone: bool,
    /// Turns accepted and not ended, the oldest first.
    live: Vec<TurnId>,
    /// Each started turn's trace.
    traces: HashMap<TurnId, usize>,
    /// Each turn's reply: a turn's text goes to its own reply, whatever was said since, so a
    /// message sent while the last turn still writes leaves that turn's words where they were
    /// (second review, finding 13).
    replies: HashMap<TurnId, usize>,
    /// Each item by its id.
    items: HashMap<ItemId, Place>,
    /// Where each message item's text is, by its identity.
    written: HashMap<ItemId, Written>,
    /// Entries whose height may have changed since the panel last measured them.
    changed: Vec<usize>,
    /// Entries whose kept form may have changed since the session last took it
    /// ([`Self::take_touched`]): a change to keep or to journal is made of these alone.
    touched: std::collections::BTreeSet<usize>,
    /// Replies whose words still wait to be shown: a tick visits these, not the history
    /// (second review, finding 16).
    streaming: std::collections::BTreeSet<usize>,
    /// Entries that may be moving (arriving, folding): what is drawn again each frame is found
    /// among these, and they go once they rest.
    unsettled: std::cell::RefCell<std::collections::BTreeSet<usize>>,
    /// How many entries the last tick and motion check visited, for the tests.
    #[cfg(test)]
    pub(crate) visited: std::cell::Cell<usize>,
}

impl Conversation {
    pub fn is_running(&self) -> bool {
        matches!(self.turn, Some(Turn::Running { .. }))
    }

    /// The entries changed since the last call, for the list to measure again.
    pub fn take_changed(&mut self) -> Vec<usize> {
        let mut changed = std::mem::take(&mut self.changed);
        changed.sort_unstable();
        changed.dedup();
        changed
    }

    /// Entry `index` changed: it is measured again, and its kept form taken again.
    fn touch(&mut self, index: usize) {
        self.changed.push(index);
        self.touched.insert(index);
    }

    /// The entries whose kept form may have changed since the last call.
    pub fn take_touched(&mut self) -> std::collections::BTreeSet<usize> {
        std::mem::take(&mut self.touched)
    }

    pub(crate) fn push(&mut self, kind: EntryKind, appeared: Instant) -> usize {
        let streaming = matches!(&kind, EntryKind::Reply(reply) if !reply.pacer.is_done());
        self.entries.push(Entry { kind, appeared });
        let index = self.entries.len() - 1;
        self.touched.insert(index);
        if streaming {
            self.streaming.insert(index);
        }
        self.unsettle(index);
        index
    }

    /// Entry `index` may move from now on.
    fn unsettle(&self, index: usize) {
        self.unsettled.borrow_mut().insert(index);
    }

    /// The first entry a turn still writes into (its trace, its reply) or that still streams:
    /// the entries before it may be let go.
    pub fn first_held(&self) -> usize {
        self.traces
            .values()
            .chain(self.replies.values())
            .chain(self.streaming.first())
            .copied()
            .min()
            .unwrap_or(self.entries.len())
    }

    /// Lets the first `count` entries go, whole, with `notice` in their place, to keep a
    /// session within its budget while it is open (fourth review of #235, finding 4). What was
    /// made from them goes with them: the places of their items and messages, and the marks of
    /// what changed, streams or moves; every later entry moves up. Only entries before
    /// [`Self::first_held`] go.
    pub fn release_front(&mut self, count: usize, notice: EntryKind, now: Instant) {
        let count = count.min(self.first_held());
        if count == 0 {
            return;
        }
        // Entry `index` after the release: `None` when it went.
        let moved = |index: usize| index.checked_sub(count).map(|index| index + 1);
        self.entries.splice(
            ..count,
            [Entry {
                kind: notice,
                appeared: now,
            }],
        );
        for map in [&mut self.traces, &mut self.replies] {
            map.retain(|_, index| match moved(*index) {
                Some(now) => {
                    *index = now;
                    true
                }
                None => false,
            });
        }
        let live = self.live.clone();
        self.items.retain(|_, place| match place {
            Place::Trace(entry, ..) => match moved(*entry) {
                Some(now) => {
                    *entry = now;
                    true
                }
                None => false,
            },
            // A message of a turn that ended takes no more text.
            Place::Message(turn) => live.contains(turn),
            Place::Hidden => true,
        });
        self.written.retain(|_, written| {
            let entry = match written {
                Written::Reply(entry) | Written::Note(entry, _) => entry,
            };
            match moved(*entry) {
                Some(now) => {
                    *entry = now;
                    true
                }
                None => false,
            }
        });
        self.changed = self
            .changed
            .iter()
            .filter_map(|&index| moved(index))
            .collect();
        self.changed.push(0);
        for set in [&mut self.touched, &mut self.streaming] {
            *set = set.iter().filter_map(|&index| moved(index)).collect();
        }
        let unsettled = self.unsettled.get_mut();
        *unsettled = unsettled.iter().filter_map(|&index| moved(index)).collect();
    }

    /// The person's message. What a turn writes after it starts below it; a turn that still
    /// writes keeps writing into its own reply.
    pub fn push_user(&mut self, text: String, now: Instant) {
        self.push_user_sharing(text, None, now);
    }

    /// The person's message, with what Studio shared with it (its chip's words), if anything.
    pub fn push_user_sharing(&mut self, text: String, shared: Option<String>, now: Instant) {
        self.push(EntryKind::User { text, shared }, now);
    }

    fn trace_mut(&mut self, turn: TurnId) -> Option<(usize, &mut Trace)> {
        let index = *self.traces.get(&turn)?;
        match &mut self.entries[index].kind {
            EntryKind::Trace(trace) => Some((index, trace)),
            _ => None,
        }
    }

    /// A turn's trace, made when the turn starts.
    fn ensure_trace(&mut self, turn: TurnId, now: Instant) -> usize {
        if let Some(index) = self.traces.get(&turn) {
            return *index;
        }
        let model = self.model.clone();
        let index = self.push(
            EntryKind::Trace(Trace {
                started: now,
                ended: None,
                model,
                steps: Vec::new(),
                open: Folding::at(1., now),
            }),
            now,
        );
        self.traces.insert(turn, index);
        index
    }

    fn end_reply(&mut self, index: usize) {
        if let Some(EntryKind::Reply(reply)) = self.entries.get_mut(index).map(|e| &mut e.kind) {
            reply.pacer.end();
            reply.complete = true;
        }
    }

    /// The reply `turn`'s text goes to, made when its first text comes.
    fn reply_of(&mut self, turn: TurnId, now: Instant) -> usize {
        if let Some(index) = self.replies.get(&turn) {
            return *index;
        }
        let index = self.push(EntryKind::Reply(Reply::default()), now);
        self.replies.insert(turn, index);
        index
    }

    /// The reply `turn` has written so far was a note between steps: it moves into the trace,
    /// its message items with it.
    fn reply_to_note(&mut self, turn: TurnId, now: Instant) {
        // The turn's reply entry stays its reply: what it writes next starts it afresh.
        let Some(&reply_index) = self.replies.get(&turn) else {
            return;
        };
        let EntryKind::Reply(reply) = &mut self.entries[reply_index].kind else {
            return;
        };
        let mut text = std::mem::take(&mut reply.shown);
        text.push_str(&reply.pacer.flush());
        let parts = std::mem::take(&mut reply.parts);
        *reply = Reply::default();
        self.touch(reply_index);
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let trace = self.ensure_trace(turn, now);
        if let EntryKind::Trace(trace_entry) = &mut self.entries[trace].kind {
            let ids: Vec<ItemId> = parts.iter().map(|(id, _)| *id).collect();
            let step = trace_entry.push_note(text, parts, now);
            for id in ids {
                self.written.insert(id, Written::Note(trace, step));
            }
        }
        self.unsettle(trace);
        self.touch(trace);
    }

    /// Text into message `item` of `turn`: into its own part of its turn's reply (bounded).
    fn write_message(&mut self, turn: TurnId, item: ItemId, text: &str, now: Instant) {
        let index = match self.written.get(&item).copied() {
            Some(Written::Reply(index)) => index,
            Some(Written::Note(entry, step)) => {
                // Written after its reply became a note: it goes on there.
                if let EntryKind::Trace(trace) = &mut self.entries[entry].kind
                    && let Some(Step::Note {
                        text: shown, parts, ..
                    }) = trace.steps.get_mut(step)
                    && let Some((_, part)) = parts.iter_mut().find(|(id, _)| *id == item)
                {
                    part.push_str(text);
                    bounded_end(part, BUDGET.live_text_bytes);
                    *shown = joined(parts).trim().to_owned();
                    self.touch(entry);
                }
                return;
            }
            None => self.reply_of(turn, now),
        };
        self.written.insert(item, Written::Reply(index));
        let EntryKind::Reply(reply) = &mut self.entries[index].kind else {
            return;
        };
        if reply.complete {
            reply.complete = false;
            let pending = reply.pacer.flush();
            reply.shown.push_str(&pending);
            reply.pacer = Pacer::default();
        }
        let part = match reply.parts.iter().position(|(id, _)| *id == item) {
            Some(at) => at,
            None => {
                reply.parts.push((item, String::new()));
                reply.parts.len() - 1
            }
        };
        let last = part + 1 == reply.parts.len();
        let earlier = reply.parts[..part]
            .iter()
            .any(|(_, text)| !text.trim().is_empty());
        let held = &mut reply.parts[part].1;
        let was_blank = held.trim().is_empty();
        held.push_str(text);
        let blank = held.trim().is_empty();
        if held.len() > BUDGET.live_text_bytes {
            // Past its budget, the item's text is kept as its end, and the reply is shown as
            // its items now are.
            bounded_end(held, BUDGET.live_text_bytes);
            reply.follow_parts(now);
        } else if last && !blank {
            // The last item grew at its end, so the reply grows at its end: what the parts
            // join to, without joining them again. An item's first words start a paragraph.
            if was_blank {
                let start = if earlier { "\n\n" } else { "" };
                let whole = format!("{start}{held}");
                reply.pacer.push(&whole, now);
            } else {
                reply.pacer.push(text, now);
            }
        } else if !last {
            // An earlier item wrote after a later one began: the reply is made again from its
            // items, in order (third review of PR #232, finding 12).
            reply.follow_parts(now);
        }
        self.streaming.insert(index);
        // The words wait in the pacer, which the kept form holds.
        self.touched.insert(index);
    }

    /// Message `item`'s whole text, as the agent gives it at its end: it replaces exactly that
    /// item's text, by its identity, in the reply or in the note the reply became (second
    /// review, finding 13).
    fn rewrite(&mut self, item: ItemId, whole: String, now: Instant) {
        let mut whole = whole;
        bounded_end(&mut whole, BUDGET.live_text_bytes);
        match self.written.get(&item).copied() {
            Some(Written::Reply(index)) => {
                let EntryKind::Reply(reply) = &mut self.entries[index].kind else {
                    return;
                };
                let Some((_, part)) = reply.parts.iter_mut().find(|(id, _)| *id == item) else {
                    return;
                };
                if *part == whole {
                    return;
                }
                *part = whole;
                reply.follow_parts(now);
                self.streaming.insert(index);
                self.touch(index);
            }
            Some(Written::Note(entry, step)) => {
                if let EntryKind::Trace(trace) = &mut self.entries[entry].kind
                    && let Some(Step::Note { text, parts, .. }) = trace.steps.get_mut(step)
                    && let Some((_, part)) = parts.iter_mut().find(|(id, _)| *id == item)
                {
                    *part = whole;
                    *text = joined(parts).trim().to_owned();
                    self.touch(entry);
                }
            }
            None => {}
        }
    }

    fn call_mut(&mut self, id: ItemId) -> Option<(usize, &mut ToolCall)> {
        let Some(Place::Trace(entry, step, item)) = self.items.get(&id).copied() else {
            return None;
        };
        let EntryKind::Trace(trace) = &mut self.entries[entry].kind else {
            return None;
        };
        match trace.steps.get_mut(step) {
            Some(Step::Phase(phase)) => match phase.items.get_mut(item) {
                Some(Item::Call(call)) => Some((entry, &mut call.call)),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn apply(&mut self, event: AgentEvent, now: Instant) {
        self.take(event, now);
        // What an event changed may move from now on: only these are looked at each frame.
        let mut unsettled = self.unsettled.borrow_mut();
        unsettled.extend(self.changed.iter().copied());
    }

    fn take(&mut self, event: AgentEvent, now: Instant) {
        match event {
            // The session keeps it ([`crate::live`]); nothing to draw.
            AgentEvent::Conversation { .. } => {}
            AgentEvent::Ready { model } => {
                if model.is_some() {
                    self.model = model.clone();
                    for turn in self.live.clone() {
                        if let Some((_, trace)) = self.trace_mut(turn)
                            && trace.model.is_none()
                        {
                            trace.model = model.clone();
                        }
                    }
                }
            }
            AgentEvent::TurnAccepted { turn } => {
                if !self.is_running() {
                    self.turn = Some(Turn::Running { since: now });
                }
                self.live.push(turn);
            }
            AgentEvent::TurnDispatched { .. } => {}
            AgentEvent::TurnStarted { turn } => {
                self.ensure_trace(turn, now);
            }
            AgentEvent::TurnStalled { waited, .. } => {
                self.push(
                    EntryKind::Notice {
                        text: format!(
                            "The agent has not started after {}s. Stop it to try again.",
                            waited.as_secs()
                        ),
                        error: false,
                    },
                    now,
                );
            }
            AgentEvent::ItemStarted { turn, item, shape } => {
                self.start_item(turn, item, shape, now)
            }
            AgentEvent::ItemDelta { item, text } => match self.items.get(&item).copied() {
                Some(Place::Message(turn)) => self.write_message(turn, item, &text, now),
                Some(Place::Trace(entry, step, at)) => {
                    if let Some(item) = self.trace_item(entry, step, at) {
                        match item {
                            Item::Thought(thinking) => {
                                thinking.text.push_str(&text);
                                bounded_end(&mut thinking.text, BUDGET.live_text_bytes);
                            }
                            Item::Call(call) => push_output(&mut call.call.output, &text),
                        }
                        self.touch(entry);
                    }
                }
                Some(Place::Hidden) | None => {}
            },
            AgentEvent::ItemFinished {
                item,
                outcome,
                presentation,
                summary,
                content,
            } => {
                match self.items.get(&item).copied() {
                    Some(Place::Message(turn)) => {
                        if let Some(whole) = content {
                            self.rewrite(item, whole, now);
                        }
                        if let Some(Written::Reply(index)) = self.written.get(&item).copied()
                            && self.replies.get(&turn) == Some(&index)
                        {
                            self.end_reply(index);
                        }
                    }
                    Some(Place::Trace(entry, step, at)) => {
                        if let Some(item) = self.trace_item(entry, step, at) {
                            match item {
                                Item::Thought(thinking) => {
                                    if let Some(whole) = content {
                                        thinking.text = whole;
                                        bounded_end(&mut thinking.text, BUDGET.live_text_bytes);
                                    }
                                    thinking.ended = Some(now);
                                }
                                Item::Call(call) => {
                                    let call = &mut call.call;
                                    if let Some(whole) = content {
                                        call.output.clear();
                                        push_output(&mut call.output, &whole);
                                    }
                                    call.presentation = presentation;
                                    call.status = match outcome {
                                        Outcome::Done => ToolStatus::Done,
                                        Outcome::Failed => ToolStatus::Failed,
                                        Outcome::Declined => ToolStatus::Declined,
                                        Outcome::Stopped => ToolStatus::Stopped,
                                    };
                                    call.summary = summary.or_else(|| call.summary.take());
                                    call.finished = Some(now);
                                }
                            }
                            self.touch(entry);
                        }
                    }
                    Some(Place::Hidden) | None => {}
                }
                self.approvals
                    .retain(|(approval, _)| approval.item != Some(item));
            }
            AgentEvent::ApprovalRequested(approval) => {
                if let Some(item) = approval.item
                    && let Some((entry, call)) = self.call_mut(item)
                {
                    call.status = ToolStatus::Waiting;
                    self.touch(entry);
                }
                self.approvals.push_back((approval, now));
            }
            AgentEvent::QuestionAsked(question) => {
                if self.question.is_some() {
                    self.later.push_back((question, now));
                } else {
                    self.question = Some((question, now));
                }
            }
            AgentEvent::Resolved { id } => {
                self.approvals.retain(|(approval, _)| approval.id != id);
                self.later.retain(|(question, _)| question.id != id);
                if self
                    .question
                    .as_ref()
                    .is_some_and(|(question, _)| question.id == id)
                {
                    self.question = self.later.pop_front();
                }
            }
            AgentEvent::Usage(usage) => self.usage = Some(usage),
            AgentEvent::TurnEnded { turn, end } => {
                self.finish_turn(turn, now);
                match end {
                    TurnEnd::Done => {}
                    TurnEnd::Interrupted => {
                        self.push(
                            EntryKind::Notice {
                                text: "Stopped".to_owned(),
                                error: false,
                            },
                            now,
                        );
                    }
                    TurnEnd::Failed(text) => {
                        self.push(EntryKind::Notice { text, error: true }, now);
                    }
                }
            }
            AgentEvent::Notice(text) => {
                self.push(EntryKind::Notice { text, error: false }, now);
            }
            AgentEvent::Exited { error } => {
                for turn in std::mem::take(&mut self.live) {
                    self.finish_turn(turn, now);
                }
                self.gone = true;
                self.approvals.clear();
                self.question = None;
                self.later.clear();
                if let Some(text) = error {
                    self.push(EntryKind::Notice { text, error: true }, now);
                }
            }
        }
    }

    fn start_item(&mut self, turn: TurnId, item: ItemId, shape: ItemShape, now: Instant) {
        if shape.presentation.suppress {
            self.items.insert(item, Place::Hidden);
            return;
        }
        if shape.kind == ItemKind::Message {
            self.items.insert(item, Place::Message(turn));
            return;
        }
        if matches!(shape.kind, ItemKind::Tool(_)) {
            self.reply_to_note(turn, now);
        }
        let entry = self.ensure_trace(turn, now);
        let EntryKind::Trace(trace) = &mut self.entries[entry].kind else {
            return;
        };
        let step = trace.ensure_phase(now);
        let Some(Step::Phase(phase)) = trace.steps.get_mut(step) else {
            return;
        };
        phase.items.push(match shape.kind {
            ItemKind::Tool(kind) => Item::Call(Call {
                call: ToolCall {
                    kind,
                    presentation: shape.presentation,
                    output: String::new(),
                    status: ToolStatus::Running,
                    summary: None,
                    finished: None,
                },
                open: Folding::at(0., now),
                appeared: now,
            }),
            ItemKind::Message | ItemKind::Reasoning => Item::Thought(Thinking {
                text: String::new(),
                started: now,
                ended: None,
                open: Folding::at(0., now),
            }),
        });
        let at = phase.items.len() - 1;
        self.touch(entry);
        self.items.insert(item, Place::Trace(entry, step, at));
    }

    fn trace_item(&mut self, entry: usize, step: usize, at: usize) -> Option<&mut Item> {
        let EntryKind::Trace(trace) = &mut self.entries.get_mut(entry)?.kind else {
            return None;
        };
        match trace.steps.get_mut(step)? {
            Step::Phase(phase) => phase.items.get_mut(at),
            Step::Note { .. } => None,
        }
    }

    /// A turn is over: its reply ends, its last phase closes, and its trace folds under its
    /// one line ("worked for 24s"). A turn still waiting keeps the conversation running.
    fn finish_turn(&mut self, turn: TurnId, now: Instant) {
        if let Some(index) = self.replies.remove(&turn) {
            self.end_reply(index);
        }
        if let Some((index, trace)) = self.trace_mut(turn) {
            trace.ended = Some(now);
            if let Some(phase) = trace.phase_mut() {
                phase.follow(false, now);
            }
            trace.open.set(0., now, true);
            self.touch(index);
            self.unsettle(index);
        }
        self.traces.remove(&turn);
        self.live.retain(|live| *live != turn);
        if self.live.is_empty() {
            self.turn = Some(Turn::Idle);
        }
    }

    /// The person answered the question in front, which goes; the next asked comes forward.
    pub fn take_question(&mut self, id: &InteractionId) -> Option<Question> {
        // Only the question in front, and only if it is the one answered (round 2, finding 2).
        if self.question.as_ref().map(|(question, _)| &question.id) != Some(id) {
            return None;
        }
        let (question, _) = self.question.take()?;
        self.question = self.later.pop_front();
        Some(question)
    }

    /// The person decided on the approval in front: its tool runs (or is refused) from here.
    ///
    /// Only the approval in front, and only if it is the one decided: a decision captured for
    /// a card that has since gone (settled elsewhere, by another view or by the agent) decides
    /// nothing, rather than the card that took its place (round 2, finding 2).
    pub fn take_approval(&mut self, id: &InteractionId) -> Option<Approval> {
        if self.approvals.front().map(|(approval, _)| &approval.id) != Some(id) {
            return None;
        }
        let (approval, _) = self.approvals.pop_front()?;
        if let Some(item) = approval.item
            && let Some((entry, call)) = self.call_mut(item)
            && call.status == ToolStatus::Waiting
        {
            call.status = ToolStatus::Running;
            self.touch(entry);
        }
        Some(approval)
    }

    /// Moves streamed text along by `elapsed`; true when anything was shown. With `all`, every
    /// reply shows what waits at once.
    pub fn advance(&mut self, elapsed: Duration, now: Instant, all: bool) -> bool {
        let mut moved = false;
        #[cfg(test)]
        self.visited.set(0);
        for index in self.streaming.clone() {
            #[cfg(test)]
            self.visited.set(self.visited.get() + 1);
            let Some(EntryKind::Reply(reply)) = self.entries.get_mut(index).map(|e| &mut e.kind)
            else {
                self.streaming.remove(&index);
                continue;
            };
            let more = if all {
                Some(reply.pacer.flush()).filter(|text| !text.is_empty())
            } else {
                reply.pacer.take(elapsed, now)
            };
            if let Some(more) = more {
                reply.shown.push_str(&more);
                // What is shown moved; what is kept (shown and waiting) did not.
                self.changed.push(index);
                moved = true;
            }
            if reply.pacer.is_done() {
                self.streaming.remove(&index);
            }
        }
        moved
    }

    /// Whether streamed text still waits to be shown.
    pub fn is_streaming(&self) -> bool {
        self.streaming
            .iter()
            .any(|index| match self.entries.get(*index).map(|e| &e.kind) {
                Some(EntryKind::Reply(reply)) => !reply.pacer.is_done(),
                _ => false,
            })
    }

    /// Whether a reply is still being written (shown with a caret).
    pub fn is_writing(&self, index: usize) -> bool {
        match self.entries.get(index).map(|entry| &entry.kind) {
            Some(EntryKind::Reply(reply)) => !reply.pacer.is_done(),
            _ => false,
        }
    }

    /// How open a fold is, and where it is going.
    fn fold_mut(&mut self, fold: Fold) -> Option<&mut Folding> {
        let EntryKind::Trace(trace) = &mut self.entries.get_mut(fold.entry())?.kind else {
            return None;
        };
        match fold {
            Fold::Trace(_) => Some(&mut trace.open),
            Fold::Phase(_, step) => match trace.steps.get_mut(step)? {
                Step::Phase(phase) => Some(&mut phase.shown),
                Step::Note { .. } => None,
            },
            Fold::Item(_, step, item) => match trace.steps.get_mut(step)? {
                Step::Phase(phase) => match phase.items.get_mut(item)? {
                    Item::Thought(thinking) => Some(&mut thinking.open),
                    Item::Call(call) => Some(&mut call.open),
                },
                Step::Note { .. } => None,
            },
        }
    }

    /// Opens or closes a trace or one of its steps.
    pub fn toggle(&mut self, fold: Fold, now: Instant, animate: bool) {
        let Some(folding) = self.fold_mut(fold) else {
            return;
        };
        let open = !folding.is_open();
        folding.set(if open { 1. } else { 0. }, now, animate);
        if let Fold::Phase(entry, step) = fold
            && let Some(EntryKind::Trace(trace)) = self.entries.get_mut(entry).map(|e| &mut e.kind)
            && let Some(Step::Phase(phase)) = trace.steps.get_mut(step)
        {
            phase.toggled = Some(open);
        }
        self.unsettle(fold.entry());
        // A fold is how it is drawn, not what is kept.
        self.changed.push(fold.entry());
    }

    /// The person answers question `id` with `answer`, if it is the one in front and the answer
    /// is one it takes: the question goes, and what they chose is said as their message, several
    /// options comma-separated. An answer is said within its question's turn, so that turn's
    /// reply so far stays above it and what the turn writes next starts a reply of its own below
    /// it (fourth review of #235, finding 2); a message sent for a later turn leaves the running
    /// reply as it is ([`Self::push_user`]). The question, or `None` when refused.
    pub fn answer(
        &mut self,
        id: &InteractionId,
        answer: &Answer,
        now: Instant,
    ) -> Option<Question> {
        // What it chose, as the question takes answers ([`agent_provider::Question::chosen`]).
        let chosen = self
            .question
            .as_ref()
            .filter(|(question, _)| question.id == *id)
            .and_then(|(question, _)| question.chosen(answer))?;
        let question = self.take_question(id)?;
        if !chosen.is_empty() {
            let said = chosen.join(", ");
            if let Some(turn) = question.id.turn
                && let Some(index) = self.replies.remove(&turn)
            {
                self.end_reply(index);
                self.touch(index);
            }
            self.push_user(said, now);
        }
        Some(question)
    }

    /// Whether a fold is open (or opening).
    pub fn is_open(&mut self, fold: Fold) -> bool {
        self.fold_mut(fold).is_some_and(|folding| folding.is_open())
    }

    /// The entries that move now (opening, closing, arriving, settling), to be measured and
    /// drawn again each frame until they rest.
    ///
    /// Only entries that may move are visited (those that arrived, changed or were folded since
    /// they last rested), and those that rest leave the set (second review, finding 16).
    pub fn moving(&self, now: Instant) -> Vec<usize> {
        let recent = |at: Instant, span: Duration| now.saturating_duration_since(at) < span;
        let candidates: Vec<usize> = self.unsettled.borrow().iter().copied().collect();
        #[cfg(test)]
        self.visited.set(self.visited.get() + candidates.len());
        let moving: Vec<usize> = candidates
            .into_iter()
            .filter_map(|index| self.entries.get(index).map(|entry| (index, entry)))
            .filter(|(_, entry)| {
                recent(entry.appeared, ENTER)
                    || match &entry.kind {
                        EntryKind::Trace(trace) => {
                            trace.open.running(now)
                                || trace.steps.iter().any(|step| match step {
                                    Step::Phase(phase) => {
                                        phase.shown.running(now)
                                            || recent(phase.appeared, GLIDE)
                                            || phase.items.iter().any(|item| match item {
                                                Item::Call(call) => {
                                                    call.open.running(now)
                                                        || recent(call.appeared, GLIDE)
                                                }
                                                Item::Thought(thinking) => {
                                                    thinking.open.running(now)
                                                }
                                            })
                                    }
                                    Step::Note { appeared, .. } => recent(*appeared, GLIDE),
                                })
                        }
                        _ => false,
                    }
            })
            .map(|(index, _)| index)
            .collect();
        self.unsettled
            .borrow_mut()
            .retain(|index| moving.contains(index));
        moving
    }
}

/// A tool's output grows by `text`, keeping its last [`OUTPUT_LINES`] lines and at most
/// [`OUTPUT_BYTES`] of them, led by [`TRIMMED`] once anything was not kept.
fn push_output(output: &mut String, text: &str) {
    let mut trimmed = output.starts_with(TRIMMED);
    if trimmed {
        output.drain(..TRIMMED.len());
    }
    output.push_str(text);
    let lines = output.lines().count();
    if lines > OUTPUT_LINES {
        let cut = output
            .match_indices('\n')
            .nth(lines - OUTPUT_LINES - 1)
            .map_or(0, |(at, _)| at + 1);
        output.drain(..cut);
        trimmed = true;
    }
    if output.len() > OUTPUT_BYTES {
        let mut cut = output.len() - OUTPUT_BYTES;
        while !output.is_char_boundary(cut) {
            cut += 1;
        }
        output.drain(..cut);
        trimmed = true;
    }
    if trimmed {
        output.insert_str(0, TRIMMED);
    }
}

/// Deltas played through an assembler into a conversation, at the times the caller gives, as a
/// session plays them: the seeded sessions are made so, and the tests.
pub(crate) struct Feed {
    pub assembler: Assembler,
    pub conversation: Conversation,
    pub now: Instant,
    /// The message the program has, as a session gives it.
    given: Option<RequestId>,
    /// The last item that started.
    pub last_item: Option<ItemId>,
}

impl Feed {
    pub fn new(now: Instant) -> Self {
        let mut assembler = Assembler::default();
        assembler.apply(Delta::Accepting, now);
        Self {
            assembler,
            conversation: Conversation::default(),
            now,
            given: None,
            last_item: None,
        }
    }

    fn events(&mut self, events: Vec<AgentEvent>) {
        for event in events {
            if let AgentEvent::ItemStarted { item, .. } = &event {
                self.last_item = Some(*item);
            }
            self.conversation.apply(event, self.now);
        }
    }

    /// Gives the program its next message, as a session does once it is free.
    fn pump(&mut self) {
        let (action, events) = self.assembler.next(self.now);
        self.events(events);
        if let Some(agent_provider::Action::Dispatch { request, .. }) = action {
            self.given = Some(request);
            self.delta(Delta::InputDispatched { request });
        }
    }

    /// The person's message, accepted, and given to the program if it is free; the program's
    /// turn opens on it with `open`.
    pub fn say(&mut self, text: &str, open: bool) -> RequestId {
        self.conversation.push_user(text.to_owned(), self.now);
        let (request, events) = self.assembler.accept(text.to_owned(), self.now);
        self.events(events);
        self.pump();
        if open {
            self.open();
        }
        request
    }

    /// The program begins its turn on the message it has.
    pub fn open(&mut self) {
        if let Some(request) = self.given {
            self.delta(Delta::TurnOpen { request });
        }
    }

    /// The program ends its turn on the message it has; the next waiting is given.
    pub fn end(&mut self, end: TurnEnd) {
        if let Some(request) = self.given.take() {
            self.delta(Delta::TurnBoundary { request, end });
        }
        self.pump();
    }

    pub fn delta(&mut self, delta: Delta) {
        let events = self.assembler.apply(delta, self.now);
        self.events(events);
    }
}

/// A question with options, as a protocol asks it, for tests: presented, an instance of its
/// own.
#[cfg(test)]
pub(crate) fn asked(request: &str, options: &[&str]) -> Question {
    Question {
        id: InteractionId {
            instance: InteractionId::next_instance(),
            ..InteractionId::of_program(request, 0)
        },
        header: None,
        prompt: format!("{request}?"),
        options: options
            .iter()
            .map(|label| agent_provider::QuestionOption {
                label: (*label).to_owned(),
                detail: None,
            })
            .collect(),
        shape: agent_provider::AnswerShape {
            words: false,
            several: false,
        },
        place: None,
    }
}

/// An approval of a command, as a protocol asks it, for tests.
#[cfg(test)]
pub(crate) fn approval(request: &str) -> Approval {
    Approval {
        // Presented, as the assembler would: an instance of its own.
        id: InteractionId {
            instance: InteractionId::next_instance(),
            ..InteractionId::of_program(request, 0)
        },
        item: None,
        title: "Run?".to_owned(),
        reason: None,
        operation: agent_provider::Operation::Command {
            command: "ls".to_owned(),
            cwd: "/work".to_owned(),
            may_move: false,
            environment: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_provider::Violation;

    fn tool(key: &str, kind: ToolKind, detail: &str) -> Delta {
        Delta::ItemOpen {
            key: key.to_owned(),
            shape: ItemShape::tool(kind, Presentation::of(kind).detail(Some(detail))),
        }
    }

    fn finished(key: &str) -> Delta {
        Delta::ItemClose {
            key: key.to_owned(),
            shape: ItemShape::tool(ToolKind::Command, Presentation::of(ToolKind::Command)),
            outcome: Outcome::Done,
            summary: None,
            content: None,
        }
    }

    fn text(key: &str, kind: ItemKind, text: &str) -> Delta {
        Delta::TextDelta {
            key: key.to_owned(),
            kind,
            text: text.to_owned(),
        }
    }

    fn close(key: &str) -> Delta {
        Delta::TextClose {
            key: key.to_owned(),
            kind: ItemKind::Message,
            full: None,
        }
    }

    fn trace(conversation: &Conversation, index: usize) -> &Trace {
        match &conversation.entries[index].kind {
            EntryKind::Trace(trace) => trace,
            other => panic!("not a trace: {other:?}"),
        }
    }

    fn shape(trace: &Trace) -> Vec<String> {
        trace
            .steps
            .iter()
            .map(|step| match step {
                Step::Note { text, .. } => format!("note: {text}"),
                Step::Phase(phase) if phase.hidden => "hidden".to_owned(),
                Step::Phase(phase) => crate::activity::summary(&phase.calls(), false).title,
            })
            .collect()
    }

    #[test]
    fn a_turn_is_a_trace_of_phases_and_notes_then_its_reply() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Fix it", true);
        feed.delta(text("r1", ItemKind::Reasoning, "Hm"));
        feed.delta(close("r1"));
        feed.delta(text("m1", ItemKind::Message, "Looking first."));
        feed.delta(close("m1"));
        for (key, command) in [("c1", "ls"), ("c2", "cargo test"), ("c3", "git diff")] {
            feed.delta(tool(key, ToolKind::Command, command));
            feed.delta(finished(key));
        }
        feed.delta(text(
            "m2",
            ItemKind::Message,
            "The schema already supports this.",
        ));
        feed.delta(close("m2"));
        feed.delta(tool("c4", ToolKind::Command, "omnigraph query"));
        feed.delta(finished("c4"));
        feed.delta(text("m3", ItemKind::Message, "Done: **one pin**."));
        feed.delta(close("m3"));
        let now = feed.now;
        feed.conversation
            .advance(Duration::from_secs(5), now + Duration::from_secs(5), true);
        feed.end(TurnEnd::Done);
        let conversation = &mut feed.conversation;

        assert_eq!(conversation.entries.len(), 3, "message, trace, reply");
        assert_eq!(
            shape(trace(conversation, 1)),
            [
                "hidden",
                "note: Looking first.",
                "Ran 3 commands",
                "note: The schema already supports this.",
                "Ran a command",
            ]
        );
        let EntryKind::Reply(reply) = &conversation.entries[2].kind else {
            unreachable!()
        };
        assert_eq!(reply.shown, "Done: **one pin**.");
        assert!(
            !conversation.is_open(Fold::Trace(1)),
            "the finished trace folds"
        );
        assert!(!conversation.is_running());
    }

    #[test]
    fn a_phase_is_open_while_under_way_and_closes_when_the_agent_moves_on() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Go", true);
        feed.delta(tool("c1", ToolKind::Command, "ls"));
        assert!(feed.conversation.is_open(Fold::Phase(1, 0)));
        feed.delta(finished("c1"));
        feed.delta(text("m1", ItemKind::Message, "Next."));
        feed.delta(tool("c2", ToolKind::Edit, "a.rs"));
        assert!(
            !feed.conversation.is_open(Fold::Phase(1, 0)),
            "done, it closes"
        );
        // The person's choice holds.
        let now = feed.now;
        feed.conversation.toggle(Fold::Phase(1, 0), now, false);
        feed.end(TurnEnd::Done);
        assert!(feed.conversation.is_open(Fold::Phase(1, 0)));
    }

    #[test]
    fn an_approval_holds_its_tool_until_decided() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Edit", true);
        feed.delta(tool("t1", ToolKind::Edit, "a.rs"));
        feed.delta(Delta::Approval {
            approval: approval("a1"),
            item_key: Some("t1".to_owned()),
        });
        let conversation = &mut feed.conversation;
        let item = conversation.approvals[0].0.item.expect("it names its item");
        let id = conversation.approvals[0].0.id.clone();
        let status =
            |conversation: &mut Conversation| conversation.call_mut(item).unwrap().1.status;
        assert_eq!(status(conversation), ToolStatus::Waiting);
        assert_eq!(conversation.take_approval(&id).unwrap().id, id);
        assert_eq!(status(conversation), ToolStatus::Running);
        assert!(conversation.approvals.is_empty());
    }

    /// Round 2, finding 2: a decision captured for a card takes that card or nothing. With
    /// A in front and B behind, A settled elsewhere, a decision for A does not take B.
    #[test]
    fn a_decision_for_a_card_that_went_takes_nothing() {
        let now = Instant::now();
        let mut conversation = Conversation::default();
        conversation.apply(AgentEvent::ApprovalRequested(approval("a")), now);
        conversation.apply(AgentEvent::ApprovalRequested(approval("b")), now);
        let a = conversation.approvals[0].0.id.clone();
        let b = conversation.approvals[1].0.id.clone();
        assert!(
            conversation.take_approval(&b).is_none(),
            "b is not in front"
        );
        conversation.apply(AgentEvent::Resolved { id: a.clone() }, now);
        assert!(conversation.take_approval(&a).is_none(), "a went");
        assert_eq!(conversation.approvals.front().unwrap().0.id, b, "b waits");
    }

    #[test]
    fn a_long_output_keeps_its_last_lines() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Yes", true);
        feed.delta(tool("t1", ToolKind::Command, "yes"));
        for line in 0..(OUTPUT_LINES + 50) {
            feed.delta(Delta::OutputDelta {
                key: "t1".to_owned(),
                text: format!("line {line}\n"),
            });
        }
        let output = feed
            .conversation
            .call_mut(feed.last_item.unwrap())
            .unwrap()
            .1
            .output
            .clone();
        assert_eq!(output.lines().count(), OUTPUT_LINES + 1);
        assert!(output.starts_with(&format!("{TRIMMED}line 50\n")));
    }

    /// A line without an end, streamed for long, is kept as its last bytes, and what was not
    /// kept is said (finding 9).
    #[test]
    fn an_output_without_line_ends_keeps_its_last_bytes() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Yes", true);
        feed.delta(tool("t1", ToolKind::Command, "yes"));
        for _ in 0..100 {
            feed.delta(Delta::OutputDelta {
                key: "t1".to_owned(),
                text: "é".repeat(1000),
            });
        }
        let output = &feed
            .conversation
            .call_mut(feed.last_item.unwrap())
            .unwrap()
            .1
            .output;
        assert!(output.starts_with(TRIMMED));
        assert!(output.len() <= TRIMMED.len() + OUTPUT_BYTES + 1);
        assert!(output.ends_with('é'));
    }

    /// Two text streams of one turn, written at once (a thought and the reply), each go to
    /// their own place, whatever order their pieces come in.
    #[test]
    fn interleaved_streams_each_go_to_their_item() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Explain", true);
        feed.delta(text("r", ItemKind::Reasoning, "First "));
        feed.delta(text("m", ItemKind::Message, "The answer "));
        feed.delta(text("r", ItemKind::Reasoning, "thought."));
        feed.delta(text("m", ItemKind::Message, "is 42."));
        feed.delta(close("m"));
        feed.delta(close("r"));
        feed.end(TurnEnd::Done);
        let now = feed.now;
        let conversation = &mut feed.conversation;
        conversation.advance(Duration::from_secs(5), now, true);
        let Step::Phase(phase) = &trace(conversation, 1).steps[0] else {
            panic!()
        };
        let Item::Thought(thought) = &phase.items[0] else {
            panic!()
        };
        assert_eq!(thought.text, "First thought.");
        let EntryKind::Reply(reply) = &conversation.entries[2].kind else {
            panic!()
        };
        assert_eq!(reply.shown, "The answer is 42.");
    }

    /// The person writes while a turn runs: the second turn waits, then has its own trace
    /// below the second message, and the conversation runs until both end.
    #[test]
    fn a_message_during_a_turn_gets_its_own_turn() {
        let mut feed = Feed::new(Instant::now());
        feed.say("One", true);
        feed.delta(tool("c1", ToolKind::Command, "ls"));
        feed.say("Two", false);
        feed.delta(finished("c1"));
        feed.end(TurnEnd::Done);
        assert!(feed.conversation.is_running(), "the second waits");
        feed.open();
        feed.delta(text("m", ItemKind::Message, "Second."));
        feed.end(TurnEnd::Done);
        let conversation = &feed.conversation;
        assert!(!conversation.is_running());
        let kinds: Vec<&str> = conversation
            .entries
            .iter()
            .map(|entry| match &entry.kind {
                EntryKind::User { .. } => "user",
                EntryKind::Trace(_) => "trace",
                EntryKind::Reply(_) => "reply",
                EntryKind::Notice { .. } => "notice",
            })
            .collect();
        assert_eq!(kinds, ["user", "trace", "user", "trace", "reply"]);
    }

    /// Stopped mid-tool: the tool is cancelled, then the turn ends, and output that comes
    /// after is dropped, not drawn into a finished call.
    #[test]
    fn an_interrupted_turn_cancels_its_tool_and_takes_nothing_after() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Run", true);
        feed.delta(tool("c1", ToolKind::Command, "sleep 60"));
        feed.end(TurnEnd::Interrupted);
        feed.delta(Delta::OutputDelta {
            key: "c1".to_owned(),
            text: "late".to_owned(),
        });
        let call = feed
            .conversation
            .call_mut(feed.last_item.unwrap())
            .unwrap()
            .1;
        assert_eq!(call.status, ToolStatus::Stopped);
        assert!(call.output.is_empty());
        assert_eq!(
            feed.assembler.violations(),
            [Violation::ItemOpensBeforeDelta]
        );
        assert!(matches!(
            feed.conversation.entries.last().map(|e| &e.kind),
            Some(EntryKind::Notice { error: false, .. })
        ));
    }

    /// An item its protocol marks not worth a row is never drawn, and nothing it streams is.
    #[test]
    fn a_suppressed_item_takes_no_row() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Find it", true);
        feed.delta(Delta::ItemOpen {
            key: "s1".to_owned(),
            shape: ItemShape::tool(
                ToolKind::Other,
                Presentation::of(ToolKind::Other).suppressed(),
            ),
        });
        feed.delta(Delta::OutputDelta {
            key: "s1".to_owned(),
            text: "found 3 tools".to_owned(),
        });
        feed.delta(tool("c1", ToolKind::Command, "ls"));
        let Step::Phase(phase) = &trace(&feed.conversation, 1).steps[0] else {
            panic!()
        };
        assert_eq!(phase.items.len(), 1, "only the command");
    }

    /// Events of one turn, written by hand, so a test can say exactly what the agent sent.
    struct Script {
        conversation: Conversation,
        turn: TurnId,
        now: Instant,
    }

    impl Script {
        fn new() -> Self {
            let mut conversation = Conversation::default();
            let now = Instant::now();
            let turn = TurnId(9_000_001);
            conversation.apply(AgentEvent::TurnAccepted { turn }, now);
            conversation.apply(AgentEvent::TurnStarted { turn }, now);
            Self {
                conversation,
                turn,
                now,
            }
        }

        fn start(&mut self, item: u64, kind: ItemKind) {
            let shape = match kind {
                ItemKind::Tool(tool) => ItemShape::tool(tool, Presentation::of(tool)),
                kind => ItemShape::text(kind),
            };
            self.conversation.apply(
                AgentEvent::ItemStarted {
                    turn: self.turn,
                    item: ItemId(item),
                    shape,
                },
                self.now,
            );
        }

        fn write(&mut self, item: u64, text: &str) {
            self.conversation.apply(
                AgentEvent::ItemDelta {
                    item: ItemId(item),
                    text: text.to_owned(),
                },
                self.now,
            );
        }

        fn whole(&mut self, item: u64, whole: &str) {
            self.conversation.apply(
                AgentEvent::ItemFinished {
                    item: ItemId(item),
                    outcome: Outcome::Done,
                    presentation: Presentation::text(ItemKind::Message),
                    summary: None,
                    content: Some(whole.to_owned()),
                },
                self.now,
            );
        }

        fn replies(&mut self) -> Vec<String> {
            let now = self.now;
            self.conversation
                .advance(Duration::from_secs(60), now, true);
            self.conversation
                .entries
                .iter()
                .filter_map(|entry| match &entry.kind {
                    EntryKind::Reply(reply) if !reply.shown.is_empty() => Some(reply.shown.clone()),
                    _ => None,
                })
                .collect()
        }
    }

    /// Fourth review of #235, finding 2, for a question that takes several options: what is
    /// picked is said once, comma-separated in the options' order, below the reply that asked,
    /// and what the turn writes next is a reply of its own below it. An answer of one option,
    /// or of a pick twice, is refused and the question stays.
    #[test]
    fn an_answer_of_several_options_ends_its_turns_reply() {
        let now = Instant::now();
        let mut conversation = Conversation::default();
        let turn = TurnId(1);
        let message = |item| AgentEvent::ItemStarted {
            turn,
            item: ItemId(item),
            shape: ItemShape::text(ItemKind::Message),
        };
        let delta = |item, text: &str| AgentEvent::ItemDelta {
            item: ItemId(item),
            text: text.to_owned(),
        };
        let mut question = asked("several", &["Red", "Green", "Blue"]);
        question.shape.several = true;
        question.id.turn = Some(turn);
        let id = question.id.clone();
        conversation.push_user("Pick".to_owned(), now);
        for event in [
            AgentEvent::TurnAccepted { turn },
            AgentEvent::TurnStarted { turn },
            message(1),
            delta(1, "Which?"),
            AgentEvent::QuestionAsked(question),
        ] {
            conversation.apply(event, now);
        }
        for refused in [
            Answer::Option(0),
            Answer::Options {
                picked: vec![2, 2],
                words: None,
            },
        ] {
            assert!(conversation.answer(&id, &refused, now).is_none());
            assert!(
                conversation.question.is_some(),
                "{refused:?} leaves it asked"
            );
        }
        let picked = Answer::Options {
            picked: vec![2, 0],
            words: None,
        };
        assert!(conversation.answer(&id, &picked, now).is_some());
        conversation.apply(message(2), now);
        conversation.apply(delta(2, "Red and blue."), now);
        conversation.advance(Duration::from_secs(60), now, true);
        let shown: Vec<String> = conversation
            .entries
            .iter()
            .map(|entry| match &entry.kind {
                EntryKind::User { text: said, .. } => format!("user {said}"),
                EntryKind::Reply(reply) => format!("reply {}", reply.shown),
                EntryKind::Trace(_) => "trace".to_owned(),
                EntryKind::Notice { text, .. } => format!("notice {text}"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "user Pick",
                "trace",
                "reply Which?",
                "user Red, Blue",
                "reply Red and blue.",
            ]
        );
    }

    /// Fourth review of #235, finding 4: an open session lets its earliest entries go to stay
    /// within its budget. The turn the agent is on stays whole, and what it writes next, into
    /// its reply, its tools and its trace, lands where they now are.
    #[test]
    fn letting_the_earliest_entries_go_keeps_the_running_turn_whole() {
        let now = Instant::now();
        let mut conversation = Conversation::default();
        let (one, two) = (TurnId(1), TurnId(2));
        let message = |turn, item| AgentEvent::ItemStarted {
            turn,
            item: ItemId(item),
            shape: ItemShape::text(ItemKind::Message),
        };
        let delta = |item, text: &str| AgentEvent::ItemDelta {
            item: ItemId(item),
            text: text.to_owned(),
        };
        conversation.push_user("one".to_owned(), now);
        for event in [
            AgentEvent::TurnAccepted { turn: one },
            AgentEvent::TurnStarted { turn: one },
            message(one, 1),
            delta(1, "first"),
            AgentEvent::TurnEnded {
                turn: one,
                end: TurnEnd::Done,
            },
        ] {
            conversation.apply(event, now);
        }
        // Its reply shown whole: no longer streaming, it may go.
        conversation.advance(Duration::from_secs(60), now, true);
        conversation.push_user("two".to_owned(), now);
        for event in [
            AgentEvent::TurnAccepted { turn: two },
            AgentEvent::TurnStarted { turn: two },
            AgentEvent::ItemStarted {
                turn: two,
                item: ItemId(2),
                shape: ItemShape::tool(ToolKind::Command, Presentation::of(ToolKind::Command)),
            },
            message(two, 3),
            delta(3, "second"),
        ] {
            conversation.apply(event, now);
        }
        let held = conversation.first_held();
        assert!(
            matches!(conversation.entries[held].kind, EntryKind::Trace(_)),
            "the running turn's trace is the first held"
        );
        conversation.take_changed();
        conversation.release_front(
            usize::MAX,
            EntryKind::Notice {
                text: "gone".to_owned(),
                error: false,
            },
            now,
        );
        assert_eq!(
            conversation.entries.len(),
            3,
            "the notice, the trace, the reply"
        );
        assert!(
            conversation.items.len() <= 2,
            "the places of what went went too"
        );
        assert_eq!(conversation.take_changed(), [0], "the notice is measured");

        for event in [
            delta(3, " and more"),
            AgentEvent::ItemFinished {
                item: ItemId(2),
                outcome: Outcome::Done,
                presentation: Presentation::of(ToolKind::Command),
                summary: None,
                content: None,
            },
            AgentEvent::TurnEnded {
                turn: two,
                end: TurnEnd::Done,
            },
        ] {
            conversation.apply(event, now);
        }
        conversation.advance(Duration::from_secs(60), now, true);
        let EntryKind::Reply(reply) = &conversation.entries[2].kind else {
            panic!("the reply moved up")
        };
        assert_eq!(reply.shown, "second and more");
        let EntryKind::Trace(trace) = &conversation.entries[1].kind else {
            panic!("the trace moved up")
        };
        assert!(trace.ended.is_some(), "and the turn ended in it");
        let done = trace.steps.iter().any(|step| {
            matches!(step, Step::Phase(phase)
                if phase.calls().iter().any(|call| call.status == ToolStatus::Done))
        });
        assert!(done, "its tool finished where it is");
    }

    /// Second review of PR #232, finding 13: a correction found its text by searching the
    /// reply, so two messages that wrote the same words were mended in the wrong place. It is
    /// addressed by the message's identity.
    #[test]
    fn a_correction_mends_its_own_message_whatever_others_wrote() {
        let mut script = Script::new();
        script.start(1, ItemKind::Message);
        script.write(1, "Yes.");
        script.start(2, ItemKind::Message);
        script.write(2, "Yes.");
        script.whole(1, "Maybe.");
        script.whole(2, "Yes.");
        assert_eq!(script.replies(), ["Maybe.\n\nYes."]);
    }

    /// Third review of PR #232, finding 12: the pacer took every delta as text for the end of
    /// the reply, so an earlier message that wrote after a later one began (A1, B1, A2) put its
    /// words after the later one's. The reply reads as its messages do, in order, before and
    /// after a correction.
    #[test]
    fn a_reply_reads_as_its_messages_in_order_whichever_writes() {
        let mut script = Script::new();
        script.start(1, ItemKind::Message);
        script.write(1, "A1");
        script.start(2, ItemKind::Message);
        script.write(2, "B1");
        script.write(1, " A2");
        assert_eq!(script.replies(), ["A1 A2\n\nB1"]);
        script.whole(1, "A, whole.");
        assert_eq!(script.replies(), ["A, whole.\n\nB1"]);
        script.write(2, " B2");
        script.whole(2, "B, whole.");
        assert_eq!(script.replies(), ["A, whole.\n\nB, whole."]);
    }

    /// Finding 12, as it is paced: at every tick what is shown begins what the messages say,
    /// in order, and in the end is all of it, whether the earlier message wrote again before
    /// any of the later one was shown or after.
    #[test]
    fn a_paced_reply_never_shows_words_out_of_order() {
        let mut script = Script::new();
        let tick = Duration::from_millis(33);
        let mut now = script.now;
        let expect = |script: &mut Script, now: &mut Instant, target: &str| {
            for _ in 0..200 {
                *now += tick;
                script.conversation.advance(tick, *now, false);
                let EntryKind::Reply(reply) = &script.conversation.entries[1].kind else {
                    panic!()
                };
                assert!(
                    target.starts_with(&reply.shown),
                    "shown {:?} is not the start of {target:?}",
                    reply.shown
                );
            }
            let EntryKind::Reply(reply) = &script.conversation.entries[1].kind else {
                panic!()
            };
            assert_eq!(reply.shown, target);
        };
        script.start(1, ItemKind::Message);
        script.write(1, "One two ");
        script.start(2, ItemKind::Message);
        script.write(2, "Later words ");
        // Before any of it is shown, the first message writes again.
        script.write(1, "three ");
        expect(&mut script, &mut now, "One two three \n\nLater words ");
        // After all of it is shown, the first message writes again.
        script.write(1, "four ");
        expect(&mut script, &mut now, "One two three four \n\nLater words ");
        script.write(2, "go on ");
        expect(
            &mut script,
            &mut now,
            "One two three four \n\nLater words go on ",
        );
    }

    /// Finding 13: a message sent while the last turn still writes leaves that turn's words in
    /// its own reply, above the new message, rather than starting a second reply below it.
    #[test]
    fn a_turn_still_writing_keeps_its_own_reply_after_a_new_message() {
        let mut script = Script::new();
        script.start(1, ItemKind::Message);
        script.write(1, "First");
        let now = script.now;
        script.conversation.push_user("And then?".to_owned(), now);
        script.write(1, " part");
        assert_eq!(script.replies(), ["First part"]);
        let kinds: Vec<&str> = script
            .conversation
            .entries
            .iter()
            .map(|entry| match &entry.kind {
                EntryKind::User { .. } => "user",
                EntryKind::Trace(_) => "trace",
                EntryKind::Reply(_) => "reply",
                EntryKind::Notice { .. } => "notice",
            })
            .collect();
        assert_eq!(kinds, ["trace", "reply", "user"]);
    }

    /// Finding 13: a reply that became a note between steps is mended there, by its message's
    /// identity.
    #[test]
    fn a_reply_turned_note_is_mended_in_the_note() {
        let mut script = Script::new();
        script.start(1, ItemKind::Message);
        script.write(1, "Looking");
        script.start(2, ItemKind::Tool(ToolKind::Command));
        script.whole(1, "Looking at cards.rs");
        let EntryKind::Trace(trace) = &script.conversation.entries[0].kind else {
            panic!()
        };
        let notes: Vec<&str> = trace
            .steps
            .iter()
            .filter_map(|step| match step {
                Step::Note { text, .. } => Some(text.as_str()),
                Step::Phase(_) => None,
            })
            .collect();
        assert_eq!(notes, ["Looking at cards.rs"]);
    }

    /// Finding 9: an item's text has a budget while it streams; past it, its end is kept and a
    /// line says how much went.
    #[test]
    fn a_message_past_its_budget_keeps_its_end() {
        let mut script = Script::new();
        script.start(1, ItemKind::Message);
        let piece = "x".repeat(64 << 10);
        for _ in 0..((BUDGET.live_text_bytes >> 16) + 4) {
            script.write(1, &piece);
        }
        let reply = script.replies().remove(0);
        assert!(reply.starts_with("… "), "{}", &reply[..40]);
        assert!(reply.len() <= BUDGET.live_text_bytes + 64);
    }

    /// Second review, finding 16: a tick visited every entry of the history to find the one
    /// streaming. It visits only what streams or moves.
    #[test]
    fn a_tick_visits_only_what_streams_or_moves() {
        let mut script = Script::new();
        let long_ago = script.now - Duration::from_secs(3600);
        for n in 0..500 {
            script.conversation.push(
                EntryKind::User {
                    text: format!("message {n}"),
                    shared: None,
                },
                long_ago,
            );
        }
        script.start(1, ItemKind::Message);
        script.write(1, "Streaming");
        let later = script.now + Duration::from_secs(5);
        // The first look lets everything that rests go.
        script.conversation.moving(later);
        script
            .conversation
            .advance(Duration::from_millis(33), later, false);
        script.conversation.is_streaming();
        script.conversation.moving(later);
        assert!(
            script.conversation.visited.get() <= 3,
            "a tick visited {} entries",
            script.conversation.visited.get()
        );
    }

    /// Finding 11 of PR #232's review: a message whose stream lost a piece is shown as the
    /// agent gave it whole, not as it streamed.
    #[test]
    fn a_message_that_lost_a_piece_is_mended_by_its_whole_text() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Hi", true);
        feed.delta(text("m", ItemKind::Message, "The "));
        feed.delta(text("m", ItemKind::Message, "is 42."));
        feed.delta(Delta::TextClose {
            key: "m".to_owned(),
            kind: ItemKind::Message,
            full: Some("The answer is 42.".to_owned()),
        });
        feed.end(TurnEnd::Done);
        let now = feed.now;
        feed.conversation
            .advance(Duration::from_secs(60), now, true);
        let reply = feed
            .conversation
            .entries
            .iter()
            .find_map(|entry| match &entry.kind {
                EntryKind::Reply(reply) => Some(reply.shown.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(reply, "The answer is 42.");
    }

    fn question(id: &str) -> Question {
        Question {
            id: InteractionId::of_program(id, 0),
            header: None,
            prompt: format!("{id}?"),
            options: Vec::new(),
            shape: agent_provider::AnswerShape {
                words: false,
                several: false,
            },
            place: None,
        }
    }

    /// Finding 12: a question asked while another is in front waits its turn rather than
    /// replacing it, and a question or approval the agent settles goes, with its turn or
    /// alone.
    #[test]
    fn questions_wait_their_turn_and_go_when_settled() {
        let now = Instant::now();
        let mut conversation = Conversation::default();
        conversation.apply(AgentEvent::QuestionAsked(question("a")), now);
        conversation.apply(AgentEvent::QuestionAsked(question("b")), now);
        conversation.apply(AgentEvent::QuestionAsked(question("c")), now);
        let front = |conversation: &Conversation| {
            conversation
                .question
                .as_ref()
                .map(|(question, _)| question.id.request.clone())
        };
        let id = |request: &str| InteractionId::of_program(request, 0);
        assert_eq!(front(&conversation).as_deref(), Some("a"));
        conversation.apply(AgentEvent::Resolved { id: id("b") }, now);
        assert!(
            conversation.take_question(&id("c")).is_none(),
            "only the one in front"
        );
        assert_eq!(conversation.take_question(&id("a")).unwrap().id, id("a"));
        assert_eq!(front(&conversation).as_deref(), Some("c"), "b was settled");
        conversation.apply(AgentEvent::Resolved { id: id("c") }, now);
        assert_eq!(front(&conversation), None);

        let asked = approval("r1");
        let presented = asked.id.clone();
        conversation.apply(AgentEvent::ApprovalRequested(asked), now);
        conversation.apply(AgentEvent::Resolved { id: presented }, now);
        assert!(conversation.approvals.is_empty());
    }

    /// A message that never starts is said to have stalled, and the person can still stop it.
    #[test]
    fn a_turn_that_never_starts_is_said_to_have_stalled() {
        let mut feed = Feed::new(Instant::now());
        feed.say("Hello?", false);
        let later = feed.now + agent_provider::STALL_AFTER;
        let events = feed.assembler.check(later);
        for event in events {
            feed.conversation.apply(event, later);
        }
        assert!(feed.conversation.is_running());
        assert!(matches!(
            &feed.conversation.entries.last().unwrap().kind,
            EntryKind::Notice { text, .. } if text.contains("not started after 30s")
        ));
    }
}
