//! The one place a conversation's order is kept. Every [`AgentEvent`] the panel sees is made
//! here, from the deltas an agent's protocol reads ([`Delta`]), so no view guesses where a piece
//! of text or a tool's output belongs:
//!
//! - **Turns** move `accepted → sent → dispatched → started → ended` (done, failed or
//!   interrupted), each step once, and every accepted turn ends exactly once, from whatever
//!   state it is in. The assembler alone decides when the program is given a message
//!   ([`Action`]): only once it accepts messages ([`Program`]) and has no turn, so it has at
//!   most one, by construction (review of PR #232, finding 6). A message sent while a turn runs
//!   waits for it to end. A message written to the program is *sent*; it is *dispatched* only
//!   once the program says it has read it ([`Delta::InputDispatched`]: Claude Code echoes it,
//!   Codex answers `turn/start`), never assumed on writing. A turn's start and end name the
//!   message they are for ([`RequestId`]) and are taken only for a message the program has
//!   read; one for any other is dropped. A message the program never read when it ends is said
//!   to be not delivered, and is never sent again. Stop ends every waiting message and asks the
//!   program, once, to stop the one it has, which is cancelling until it says it has stopped
//!   (finding 7).
//! - **Ids** of turns, items and requests are unique in all of Studio, so a conversation that
//!   outlives its program never meets one again (finding 8).
//! - **What a turn asked** the person (approvals, questions) is settled with it: what still
//!   waits when it ends is said to be over ([`AgentEvent::Resolved`]), as is what the program
//!   says it no longer waits on (finding 12).
//! - **Items** get ids minted here, unique in the session whatever keys the program reuses. An
//!   item starts before anything streams into it: text opens its item on first sight, output
//!   never does. It finishes once: a second close is dropped, and a close never opened opens and
//!   closes at once. When a turn ends, its open items finish first, then the turn.
//! - **The watchdog**: a message given to the program that it has not begun, or the oldest one
//!   while the program starts, is said to have stalled once it has waited [`STALL_AFTER`]
//!   ([`Assembler::check`]).
//!
//! A delta that breaks a rule is dropped with a warning naming it ([`Violation`]), before any
//! state changes. Pure: time is passed in, so tests drive it as they like.
//!
//! Ported from get-bb/bb `packages/provider-bridge-protocol/src/assembler/delta-assembler.ts`
//! and `thread-event-grammar.ts` @ 1df26c3 (MIT): the turn and item lifecycles, the rule names
//! and the turn-start watchdog of `docs/provider-bridge-protocol.md`, "Turn lifecycle" and "Item
//! lifecycle".

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{
    AgentEvent, BUDGET, Delta, Generation, InteractionId, ItemId, ItemKind, ItemShape, Outcome,
    Presentation, RequestId, TurnEnd, TurnId,
};

/// How long the program has to stop its turn once asked, before it is ended.
pub const STOP_WITHIN: Duration = Duration::from_secs(10);

/// How long a message may wait to start before the watchdog says so.
pub const STALL_AFTER: Duration = Duration::from_secs(30);

/// How many settled keys are remembered, to drop a second close or a late stream.
const REMEMBERED_KEYS: usize = 1024;

/// What a program that ended took with it, when it did not say.
const STOPPED: &str = "The agent's program stopped.";
/// What a Stop says of a program that had not started.
const NOT_STARTED_STOPPED: &str = "The agent had not started when you pressed Stop, so Studio \
                                   ended it. Your next message starts it again.";

/// How a message the program never read ends when the program does, failing with `why`: one
/// written to it was not delivered, one still waiting was not sent. Neither is ever sent again
/// (AGENTS.md: never retry a write automatically). A stop ends either as interrupted.
fn unread(end: &TurnEnd, written: bool) -> TurnEnd {
    match end {
        TurnEnd::Failed(why) if written => {
            TurnEnd::Failed(format!("Not delivered, and not sent again: {why}"))
        }
        TurnEnd::Failed(why) => TurnEnd::Failed(format!("Not sent: {why}")),
        other => other.clone(),
    }
}

/// Ids unique in all of Studio, not only in a session: a conversation that outlives its
/// program (another model, a restart) never sees an id again that it already holds (review of
/// PR #232, finding 8).
static NEXT_TURN: AtomicU64 = AtomicU64::new(1);
static NEXT_ITEM: AtomicU64 = AtomicU64::new(1);
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

fn mint(next: &AtomicU64) -> u64 {
    next.fetch_add(1, Ordering::Relaxed)
}

/// Where a turn is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnState {
    /// Taken, and waiting for the program to be free.
    Accepted,
    /// Written to the program, which has not said it read it.
    Sent,
    /// The program has said it read it, and has not begun it.
    Dispatched,
    Started,
    /// Stop was asked; the program has not ended it yet.
    Cancelling,
}

/// Whether the program can take a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Program {
    /// Not yet: it is starting (Codex's thread is being made).
    Starting,
    Accepting,
    /// Never again: it has ended, or could not start.
    Ended,
}

/// What the session does for the assembler: give the program its next message, or ask it to
/// stop its turn. Only the assembler decides either, so a program is never given a message
/// while it has one, and never asked to stop a turn it was not given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Dispatch {
        request: RequestId,
        message: crate::Message,
    },
    Interrupt,
    /// End the program: it did not stop when asked (round 2 of the PR #232 review, finding 8).
    End,
    /// Decline an approval, or skip a question, that the turn had no room left to ask: past
    /// [`crate::Budget::interactions_per_turn`] (second review, finding 9).
    Decline {
        id: InteractionId,
        question: bool,
    },
}

/// Holds what a text item streams, within its budget; past it, nothing more is held.
fn hold(written: &mut Option<String>, text: &str) {
    if let Some(held) = written {
        if held.len() + text.len() > BUDGET.live_text_bytes {
            *written = None;
        } else {
            held.push_str(text);
        }
    }
}

/// A rule a delta broke, by bb's names where it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Violation {
    /// Output for an item that never opened.
    ItemOpensBeforeDelta,
    /// A second open, a second close, or text for an item that has finished.
    ItemSettlesOnce,
    /// A turn opened while another runs.
    TurnStartsOnce,
    /// A boundary with no turn to end.
    TurnSettlesOnce,
    /// An item or stream with no turn running, or a turn for a message the program was not
    /// given.
    TurnKnown,
    /// The program says it read a message the session never gave it, or read one twice.
    InputKnown,
}

impl Violation {
    pub fn rule(self) -> &'static str {
        match self {
            Violation::ItemOpensBeforeDelta => "item/opens-before-delta",
            Violation::ItemSettlesOnce => "item/settles-once",
            Violation::TurnStartsOnce => "turn/starts-once",
            Violation::TurnSettlesOnce => "turn/settles-once",
            Violation::TurnKnown => "turn/known",
            Violation::InputKnown => "input/known",
        }
    }
}

/// A message the session has taken and the program has not been given.
struct Waiting {
    id: TurnId,
    request: RequestId,
    message: crate::Message,
    accepted: Instant,
    stalled: bool,
}

/// The one turn the program has.
struct Current {
    id: TurnId,
    request: RequestId,
    /// When it was written to the program, from when a turn that does not start stalls.
    sent: Instant,
    /// The program has said it read it ([`Delta::InputDispatched`]).
    dispatched: bool,
    started: bool,
    /// When Stop was asked, if it was.
    cancelling: Option<Instant>,
    stalled: bool,
    /// The approvals and questions asked in it that wait on the person.
    asked: Vec<InteractionId>,
}

struct Open {
    key: String,
    id: ItemId,
    kind: ItemKind,
    /// How it opened drawn, which it keeps when its close says no more.
    presentation: Presentation,
    /// What a text item has streamed, held against its whole text when the program gives it;
    /// `None` once it streamed past its budget, when only its whole text can settle it.
    written: Option<String>,
}

pub struct Assembler {
    stall_after: Duration,
    /// This run of the program, which every interaction it asks names.
    generation: Generation,
    stop_within: Duration,
    program: Program,
    /// Taken and not yet given, the oldest first.
    waiting: VecDeque<Waiting>,
    /// The turn the program has: at most one, by construction.
    current: Option<Current>,
    /// Asked with no turn running (a program may ask between turns).
    asked: Vec<InteractionId>,
    /// The current turn's open items, in the order they opened.
    open: Vec<Open>,
    /// Every key the session has seen, for an approval that names its item.
    ids: HashMap<String, ItemId>,
    settled: HashSet<String>,
    remembered: VecDeque<String>,
    /// When the last turn ended: a message that waited behind it waits from then.
    idle_since: Option<Instant>,
    violations: Vec<Violation>,
    /// Violations past the budget, counted only.
    violations_past: usize,
    /// Approvals and questions declined for want of room, waiting for the session to answer.
    declines: Vec<Action>,
    /// Why this program's authority was withdrawn, once it was: for good ([`Assembler::revoke`]).
    revoked: Option<String>,
}

impl Default for Assembler {
    fn default() -> Self {
        Self::new(STALL_AFTER)
    }
}

impl Assembler {
    pub fn new(stall_after: Duration) -> Self {
        Self {
            stall_after,
            generation: Generation(mint(&NEXT_GENERATION)),
            stop_within: STOP_WITHIN,
            program: Program::Starting,
            waiting: VecDeque::new(),
            current: None,
            asked: Vec::new(),
            open: Vec::new(),
            ids: HashMap::new(),
            settled: HashSet::new(),
            remembered: VecDeque::new(),
            idle_since: None,
            violations: Vec::new(),
            violations_past: 0,
            declines: Vec::new(),
            revoked: None,
        }
    }

    /// How long the program has to honour a Stop (tests shorten it).
    pub fn stop_within(mut self, within: Duration) -> Self {
        self.stop_within = within;
        self
    }

    /// The rules deltas broke, in order, for tests and diagnostics.
    pub fn violations(&self) -> &[Violation] {
        &self.violations
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Whether a message it accepted has not ended yet: waiting, given, or running.
    pub fn has_work(&self) -> bool {
        self.current.is_some() || !self.waiting.is_empty()
    }

    /// Where `turn` is; `None` once it has ended.
    pub fn state(&self, turn: TurnId) -> Option<TurnState> {
        if let Some(current) = self.current.as_ref().filter(|current| current.id == turn) {
            return Some(if current.cancelling.is_some() {
                TurnState::Cancelling
            } else if current.started {
                TurnState::Started
            } else if current.dispatched {
                TurnState::Dispatched
            } else {
                TurnState::Sent
            });
        }
        self.waiting
            .iter()
            .any(|waiting| waiting.id == turn)
            .then_some(TurnState::Accepted)
    }

    /// The session takes a message of the person's: a turn is accepted for it, and waits until
    /// the program is free ([`Assembler::next`]). A program that has ended takes nothing: the
    /// turn ends at once.
    pub fn accept(
        &mut self,
        message: impl Into<crate::Message>,
        now: Instant,
    ) -> (RequestId, Vec<AgentEvent>) {
        let message = message.into();
        let request = RequestId(mint(&NEXT_REQUEST));
        let turn = TurnId(mint(&NEXT_TURN));
        let mut out = vec![AgentEvent::TurnAccepted { turn }];
        if let Some(why) = &self.revoked {
            // Its authority was withdrawn: nothing more is given to it.
            out.push(AgentEvent::TurnEnded {
                turn,
                end: TurnEnd::Failed(format!("Not sent: {why}")),
            });
        } else if self.program == Program::Ended {
            out.push(AgentEvent::TurnEnded {
                turn,
                end: TurnEnd::Failed(STOPPED.to_owned()),
            });
        } else if self.waiting.len() >= crate::BUDGET.waiting_messages {
            // The queue behind the turn is bounded (round 2, finding 9): one more is refused,
            // said, and never sent.
            out.push(AgentEvent::TurnEnded {
                turn,
                end: TurnEnd::Failed(format!(
                    "{} messages already wait for the agent; this one was not sent.",
                    self.waiting.len()
                )),
            });
        } else {
            self.waiting.push_back(Waiting {
                id: turn,
                request,
                message,
                accepted: now,
                stalled: false,
            });
        }
        (request, out)
    }

    /// What the program is to be given next: the oldest waiting message, when it accepts
    /// messages and has no turn. Its turn is sent; it is dispatched once the program says it
    /// read it.
    pub fn next(&mut self, now: Instant) -> (Option<Action>, Vec<AgentEvent>) {
        if self.revoked.is_some() {
            // Withdrawn: once its turn has stopped, the program is ended, and nothing more is
            // ever given to it.
            if self.current.is_none() && self.program != Program::Ended {
                self.program = Program::Ended;
                return (Some(Action::End), Vec::new());
            }
            return (None, Vec::new());
        }
        if self.program != Program::Accepting || self.current.is_some() {
            return (None, Vec::new());
        }
        let Some(waiting) = self.waiting.pop_front() else {
            return (None, Vec::new());
        };
        self.current = Some(Current {
            id: waiting.id,
            request: waiting.request,
            sent: now.max(waiting.accepted),
            dispatched: false,
            started: false,
            cancelling: None,
            stalled: waiting.stalled,
            asked: Vec::new(),
        });
        (
            Some(Action::Dispatch {
                request: waiting.request,
                message: waiting.message,
            }),
            Vec::new(),
        )
    }

    /// The person stops the agent: every message still waiting ends as interrupted, and the
    /// program is asked, once, to stop its turn. The turn ends when the program says it has,
    /// or, if it has not within [`STOP_WITHIN`] ([`Assembler::overdue`]) or the person asks
    /// again, the program is ended ([`Action::End`]) and so is the turn. A program still
    /// starting has no turn to stop and may never be ready: it is ended, so the next message
    /// starts it again rather than waiting on it (fourth review of PR #232, finding 6).
    pub fn interrupt(&mut self, now: Instant) -> (Option<Action>, Vec<AgentEvent>) {
        let mut out = Vec::new();
        for waiting in std::mem::take(&mut self.waiting) {
            out.push(AgentEvent::TurnEnded {
                turn: waiting.id,
                end: TurnEnd::Interrupted,
            });
        }
        if !out.is_empty() {
            self.idle_since = Some(now);
        }
        let action = match &mut self.current {
            Some(current) if current.cancelling.is_none() => {
                current.cancelling = Some(now);
                Some(Action::Interrupt)
            }
            Some(_) => Some(self.abandon(now, &mut out)),
            None if self.program == Program::Starting => {
                self.program = Program::Ended;
                out.push(AgentEvent::Notice(NOT_STARTED_STOPPED.to_owned()));
                Some(Action::End)
            }
            None => None,
        };
        (action, out)
    }

    /// The authority this program ran with is withdrawn (the settings no longer allow what it
    /// runs): one transition, for good (third review of PR #232, finding 3). At once, every
    /// approval and question it asked no longer waits, so no decision or answer reaches it from
    /// then on; every message still waiting ends; and the program is asked to stop its turn, or
    /// ended if it has none. What the turn leaves settles as any turn's does, through this
    /// assembler; past [`STOP_WITHIN`] it is ended ([`Assembler::overdue`]). Once its turn has
    /// stopped the program is ended ([`Assembler::next`]). A second call changes nothing.
    pub fn revoke(&mut self, why: String, now: Instant) -> (Option<Action>, Vec<AgentEvent>) {
        if self.revoked.is_some() {
            return (None, Vec::new());
        }
        self.revoked = Some(why.clone());
        let mut out = vec![AgentEvent::Notice(why)];
        let asked: Vec<InteractionId> = self
            .current
            .iter_mut()
            .flat_map(|current| std::mem::take(&mut current.asked))
            .chain(std::mem::take(&mut self.asked))
            .collect();
        out.extend(asked.into_iter().map(|id| AgentEvent::Resolved { id }));
        for waiting in std::mem::take(&mut self.waiting) {
            out.push(AgentEvent::TurnEnded {
                turn: waiting.id,
                end: TurnEnd::Interrupted,
            });
            self.idle_since = Some(now);
        }
        let action = match &mut self.current {
            Some(current) if current.cancelling.is_none() => {
                current.cancelling = Some(now);
                Some(Action::Interrupt)
            }
            // Already asked to stop: its deadline holds.
            Some(_) => None,
            None if self.program != Program::Ended => {
                self.program = Program::Ended;
                Some(Action::End)
            }
            None => None,
        };
        (action, out)
    }

    /// Whether this program's authority was withdrawn.
    pub fn revoked(&self) -> bool {
        self.revoked.is_some()
    }

    /// A Stop the program has not honoured within its deadline ends the program, and the turn
    /// with it; `None` while none is overdue.
    pub fn overdue(&mut self, now: Instant) -> Option<(Action, Vec<AgentEvent>)> {
        let asked = self.current.as_ref()?.cancelling?;
        if now.saturating_duration_since(asked) < self.stop_within {
            return None;
        }
        let mut out = Vec::new();
        let action = self.abandon(now, &mut out);
        Some((action, out))
    }

    /// The program would not stop: it is ended, every turn ends as interrupted, and the
    /// conversation says why. It takes nothing more; the next message starts another.
    fn abandon(&mut self, now: Instant, out: &mut Vec<AgentEvent>) -> Action {
        out.push(AgentEvent::Notice(format!(
            "The agent did not stop when asked, so Studio ended it (after {} s or a second Stop).",
            self.stop_within.as_secs()
        )));
        self.end_all(TurnEnd::Interrupted, now, out);
        Action::End
    }

    /// The watchdog: a turn given to the program that has not begun, or the oldest message
    /// while the program is still starting, stalls once it has waited long enough. Said once.
    pub fn check(&mut self, now: Instant) -> Vec<AgentEvent> {
        let Some((turn, since)) = self.stalling() else {
            return Vec::new();
        };
        let waited = now.saturating_duration_since(since);
        if waited < self.stall_after {
            return Vec::new();
        }
        if let Some(current) = &mut self.current {
            current.stalled = true;
        } else if let Some(head) = self.waiting.front_mut() {
            head.stalled = true;
        }
        vec![AgentEvent::TurnStalled { turn, waited }]
    }

    /// Whether the watchdog has anything to watch: a turn that may stall, or a Stop whose
    /// deadline runs. With neither, nothing is due, and the watchdog waits on no clock.
    pub fn watching(&self) -> bool {
        self.stalling().is_some()
            || self
                .current
                .as_ref()
                .is_some_and(|current| current.cancelling.is_some())
    }

    /// When [`Assembler::check`] next has something to say, if anything waits.
    pub fn deadline(&self) -> Option<Instant> {
        self.stalling().map(|(_, since)| since + self.stall_after)
    }

    /// The turn that may stall, and since when it has waited.
    fn stalling(&self) -> Option<(TurnId, Instant)> {
        if let Some(current) = &self.current {
            return (!current.started && !current.stalled).then_some((current.id, current.sent));
        }
        if self.program != Program::Starting {
            return None;
        }
        let head = self.waiting.front().filter(|head| !head.stalled)?;
        let since = self
            .idle_since
            .map_or(head.accepted, |idle| idle.max(head.accepted));
        Some((head.id, since))
    }

    pub fn apply(&mut self, delta: Delta, now: Instant) -> Vec<AgentEvent> {
        let mut out = Vec::new();
        match delta {
            Delta::Accepting => {
                if self.program == Program::Starting {
                    self.program = Program::Accepting;
                }
            }
            Delta::Ready { model } => out.push(AgentEvent::Ready { model }),
            Delta::Conversation { id, resumed } => {
                out.push(AgentEvent::Conversation { id, resumed })
            }
            Delta::Usage(usage) => out.push(AgentEvent::Usage(usage)),
            Delta::Notice(text) => out.push(AgentEvent::Notice(text)),
            Delta::Question(mut question) => {
                if self.room_to_ask(&question.id, true, &mut out) {
                    self.ask(&mut question.id);
                    out.push(AgentEvent::QuestionAsked(question));
                }
            }
            Delta::Approval {
                mut approval,
                item_key,
            } => {
                if self.room_to_ask(&approval.id, false, &mut out) {
                    approval.item = item_key.and_then(|key| self.ids.get(&key).copied());
                    self.ask(&mut approval.id);
                    out.push(AgentEvent::ApprovalRequested(approval));
                }
            }
            Delta::Resolved { id } => {
                if let Some(id) = self.resolve(&id) {
                    out.push(AgentEvent::Resolved { id });
                }
            }
            // The program says it read the message: only now is it dispatched, once.
            Delta::InputDispatched { request } => match &mut self.current {
                Some(current) if current.request == request && !current.dispatched => {
                    current.dispatched = true;
                    out.push(AgentEvent::TurnDispatched { turn: current.id });
                }
                Some(current) if current.request == request => {
                    self.violate(Violation::InputKnown, "a message read twice")
                }
                _ => self.violate(Violation::InputKnown, "a message the program was not given"),
            },
            Delta::DispatchFailed { request, error } => match &self.current {
                Some(current) if current.request == request && !current.started => {
                    self.end_current(TurnEnd::Failed(error), now, &mut out);
                }
                _ => self.violate(Violation::TurnKnown, "a failure for a message not given"),
            },
            Delta::SessionFailed { error } => {
                if self.program != Program::Ended {
                    self.end_all(TurnEnd::Failed(error.clone()), now, &mut out);
                    out.push(AgentEvent::Exited { error: Some(error) });
                }
            }
            Delta::TurnOpen { request } => match &mut self.current {
                Some(current) if current.request == request && !current.dispatched => self.violate(
                    Violation::TurnKnown,
                    "a turn opened for a message the program has not said it read",
                ),
                Some(current) if current.request == request => {
                    if current.started {
                        self.violate(Violation::TurnStartsOnce, "a turn opened twice");
                    } else {
                        current.started = true;
                        out.push(AgentEvent::TurnStarted { turn: current.id });
                    }
                }
                _ => self.violate(
                    Violation::TurnKnown,
                    "a turn opened for a message the program was not given",
                ),
            },
            Delta::TurnBoundary { request, end } => match &self.current {
                Some(current) if current.request == request && !current.dispatched => self.violate(
                    Violation::TurnKnown,
                    "an end for a message the program has not said it read",
                ),
                Some(current) if current.request == request => {
                    self.end_current(end, now, &mut out);
                }
                Some(_) => self.violate(Violation::TurnKnown, "a boundary for another turn"),
                None => self.violate(Violation::TurnSettlesOnce, "a boundary with no turn"),
            },
            Delta::ItemOpen { key, shape } => {
                if let Some(turn) = self.live_turn("an item") {
                    if self.open.iter().any(|open| open.key == key) {
                        self.violate(Violation::ItemSettlesOnce, "an item opened twice");
                    } else if self.settled.contains(&key) {
                        self.violate(Violation::ItemSettlesOnce, "an item opened after it closed");
                    } else {
                        let item = self.open_item(key, &shape);
                        out.push(AgentEvent::ItemStarted { turn, item, shape });
                    }
                }
            }
            Delta::ItemClose {
                key,
                shape,
                outcome,
                summary,
                content,
            } => {
                if let Some(at) = self.open.iter().position(|open| open.key == key) {
                    // The close carries the item's full terminal shape: its presentation wins.
                    let open = self.open.remove(at);
                    self.settle(open.key);
                    out.push(AgentEvent::ItemFinished {
                        item: open.id,
                        outcome,
                        presentation: shape.presentation,
                        summary,
                        content,
                    });
                } else if self.settled.contains(&key) {
                    self.violate(Violation::ItemSettlesOnce, "an item closed twice");
                } else if let Some(turn) = self.live_turn("an item") {
                    // Closed, never opened: it opens and closes at once, with all it carries.
                    let item = self.open_item(key.clone(), &shape);
                    self.open.pop();
                    self.settle(key);
                    let presentation = shape.presentation.clone();
                    out.push(AgentEvent::ItemStarted { turn, item, shape });
                    out.push(AgentEvent::ItemFinished {
                        item,
                        outcome,
                        presentation,
                        summary,
                        content,
                    });
                }
            }
            Delta::TextDelta { key, kind, text } => {
                if let Some(open) = self.open.iter_mut().find(|open| open.key == key) {
                    hold(&mut open.written, &text);
                    if !text.is_empty() {
                        out.push(AgentEvent::ItemDelta {
                            item: open.id,
                            text,
                        });
                    }
                } else if self.settled.contains(&key) {
                    self.violate(Violation::ItemSettlesOnce, "text for a closed item");
                } else if !text.is_empty()
                    && let Some(turn) = self.live_turn("a stream")
                {
                    let shape = ItemShape::text(kind);
                    let item = self.open_item(key, &shape);
                    if let Some(open) = self.open.last_mut() {
                        hold(&mut open.written, &text);
                    }
                    out.push(AgentEvent::ItemStarted { turn, item, shape });
                    out.push(AgentEvent::ItemDelta { item, text });
                }
            }
            Delta::TextClose { key, kind, full } => {
                if let Some(at) = self.open.iter().position(|open| open.key == key) {
                    let open = self.open.remove(at);
                    self.settle(open.key);
                    // The whole text wins (finding 11): what streamed short of it streams in
                    // now; what streamed otherwise (a piece lost, or said twice) is replaced.
                    let content = match (full, &open.written) {
                        (Some(full), Some(written)) if full == *written => None,
                        (Some(full), Some(written)) if full.starts_with(written.as_str()) => {
                            out.push(AgentEvent::ItemDelta {
                                item: open.id,
                                text: full[written.len()..].to_owned(),
                            });
                            None
                        }
                        (other, _) => other,
                    };
                    out.push(AgentEvent::ItemFinished {
                        item: open.id,
                        outcome: Outcome::Done,
                        presentation: open.presentation,
                        summary: None,
                        content,
                    });
                } else if self.settled.contains(&key) {
                    // Closed already; a completion that says it again changes nothing.
                } else if let Some(full) = full.filter(|full| !full.is_empty())
                    && let Some(turn) = self.live_turn("a stream")
                {
                    // Its whole text, never streamed: it streams in at once, and closes.
                    let shape = ItemShape::text(kind);
                    let item = self.open_item(key.clone(), &shape);
                    self.open.pop();
                    self.settle(key);
                    let presentation = shape.presentation.clone();
                    out.push(AgentEvent::ItemStarted { turn, item, shape });
                    out.push(AgentEvent::ItemDelta { item, text: full });
                    out.push(AgentEvent::ItemFinished {
                        item,
                        outcome: Outcome::Done,
                        presentation,
                        summary: None,
                        content: None,
                    });
                }
            }
            Delta::OutputDelta { key, text } => {
                match self.open.iter().find(|open| open.key == key) {
                    Some(open) => {
                        if !text.is_empty() {
                            out.push(AgentEvent::ItemDelta {
                                item: open.id,
                                text,
                            });
                        }
                    }
                    None => {
                        self.violate(Violation::ItemOpensBeforeDelta, "output for no open item")
                    }
                }
            }
            Delta::Exited { error } => {
                // A session that already ended, and said why (it failed, or would not stop),
                // says only that its program is gone.
                let said_why = self.program == Program::Ended;
                let why = error.clone().unwrap_or_else(|| STOPPED.to_owned());
                let ended = self.end_all(TurnEnd::Failed(why), now, &mut out);
                out.push(AgentEvent::Exited {
                    error: if ended || said_why { None } else { error },
                });
            }
        }
        out
    }

    /// An approval or question waits on the person, in the current turn if there is one: its
    /// identity takes this run and that turn, for good.
    fn ask(&mut self, id: &mut InteractionId) {
        id.generation = self.generation;
        id.turn = self.current.as_ref().map(|current| current.id);
        id.instance = InteractionId::next_instance();
        match &mut self.current {
            Some(current) => current.asked.push(id.clone()),
            None => self.asked.push(id.clone()),
        }
    }

    /// The approval or question the program names `id` no longer waits: its full identity,
    /// or `None` if none waited.
    fn resolve(&mut self, id: &InteractionId) -> Option<InteractionId> {
        let lists = self
            .current
            .iter_mut()
            .map(|current| &mut current.asked)
            .chain(std::iter::once(&mut self.asked));
        for list in lists {
            if let Some(at) = list.iter().position(|asked| asked.same_request(id)) {
                return Some(list.remove(at));
            }
        }
        None
    }

    /// The person decides or answers interaction `id`: true, and it no longer waits, only if it
    /// is exactly one that waits now (this run, its turn, its request). A decision for anything
    /// else (an earlier run, a turn that ended, a request settled) is refused here, before the
    /// program is written to (round 2, finding 2).
    pub fn take_interaction(&mut self, id: &InteractionId) -> bool {
        let lists = self
            .current
            .iter_mut()
            .map(|current| &mut current.asked)
            .chain(std::iter::once(&mut self.asked));
        for list in lists {
            if let Some(at) = list.iter().position(|asked| asked == id) {
                list.remove(at);
                return true;
            }
        }
        false
    }

    /// This run of the program.
    pub fn generation(&self) -> Generation {
        self.generation
    }

    /// The program will take nothing more: every turn ends with `end`, and so does every
    /// question it asked. A message it never read, written to it or still waiting, fails as not
    /// delivered or not sent ([`unread`]) rather than as the agent's own failure. Whether any
    /// turn ended.
    fn end_all(&mut self, end: TurnEnd, now: Instant, out: &mut Vec<AgentEvent>) -> bool {
        self.program = Program::Ended;
        let mut ended = false;
        if let Some(current) = &self.current {
            let end = if current.dispatched {
                end.clone()
            } else {
                unread(&end, true)
            };
            self.end_current(end, now, out);
            ended = true;
        }
        for waiting in std::mem::take(&mut self.waiting) {
            out.push(AgentEvent::TurnEnded {
                turn: waiting.id,
                end: unread(&end, false),
            });
            ended = true;
        }
        for id in std::mem::take(&mut self.asked) {
            out.push(AgentEvent::Resolved { id });
        }
        ended
    }

    /// Ends the current turn: its open items finish first (text as written, a tool as
    /// stopped, or failed with a failed turn), then what it asked that still waits, then the
    /// turn.
    fn end_current(&mut self, end: TurnEnd, now: Instant, out: &mut Vec<AgentEvent>) {
        let Some(turn) = self.current.take() else {
            return;
        };
        for open in std::mem::take(&mut self.open) {
            let outcome = match (open.kind, &end) {
                (ItemKind::Message | ItemKind::Reasoning, _) => Outcome::Done,
                (ItemKind::Tool(_), TurnEnd::Failed(_)) => Outcome::Failed,
                (ItemKind::Tool(_), _) => Outcome::Stopped,
            };
            self.settle(open.key);
            out.push(AgentEvent::ItemFinished {
                item: open.id,
                outcome,
                presentation: open.presentation,
                summary: None,
                content: None,
            });
        }
        for id in turn.asked {
            out.push(AgentEvent::Resolved { id });
        }
        self.idle_since = Some(now);
        out.push(AgentEvent::TurnEnded { turn: turn.id, end });
    }

    fn live_turn(&mut self, what: &str) -> Option<TurnId> {
        let turn = self
            .current
            .as_ref()
            .filter(|current| current.started)
            .map(|current| current.id);
        if turn.is_none() {
            self.violate(
                Violation::TurnKnown,
                &format!("{what} with no turn running"),
            );
        }
        turn
    }

    fn open_item(&mut self, key: String, shape: &ItemShape) -> ItemId {
        let id = ItemId(mint(&NEXT_ITEM));
        self.ids.insert(key.clone(), id);
        self.open.push(Open {
            key,
            id,
            kind: shape.kind,
            presentation: shape.presentation.clone(),
            written: Some(String::new()),
        });
        id
    }

    fn settle(&mut self, key: String) {
        if self.settled.insert(key.clone()) {
            self.remembered.push_back(key);
        }
        while self.remembered.len() > REMEMBERED_KEYS {
            if let Some(old) = self.remembered.pop_front() {
                self.settled.remove(&old);
                self.ids.remove(&old);
            }
        }
    }

    fn violate(&mut self, violation: Violation, what: &str) {
        log::warn!("agent events: {} ({what}); dropped", violation.rule());
        // Kept up to a budget; past it only their number grows (second review, finding 9).
        if self.violations.len() < BUDGET.violations {
            self.violations.push(violation);
        } else {
            self.violations_past += 1;
        }
    }

    /// How many rules deltas broke, those kept and those only counted.
    pub fn violation_count(&self) -> usize {
        self.violations.len() + self.violations_past
    }

    /// Whether the turn has room to ask the person one more thing; if not, it is declined
    /// at once, said so (second review, finding 9).
    fn room_to_ask(
        &mut self,
        id: &InteractionId,
        question: bool,
        out: &mut Vec<AgentEvent>,
    ) -> bool {
        if self.revoked.is_some() {
            // Its authority was withdrawn: what it asks now is declined, never shown.
            self.declines.push(Action::Decline {
                id: id.clone(),
                question,
            });
            return false;
        }
        // Two waiting interactions with one request id could only be answered as each other:
        // the second is never shown, whatever its protocol let through (third review of PR #232,
        // finding 2).
        let duplicate = self
            .current
            .iter()
            .flat_map(|current| current.asked.iter())
            .chain(self.asked.iter())
            .any(|asked| asked.same_request(id));
        if id.request.is_empty() || duplicate {
            self.violate(
                Violation::InputKnown,
                "a request with no id, or the id of one still waiting",
            );
            out.push(AgentEvent::Notice(
                "The agent asked with no request id, or one still waiting; Studio did not show \
                 it."
                .to_owned(),
            ));
            return false;
        }
        let waiting = match &self.current {
            Some(current) => current.asked.len(),
            None => self.asked.len(),
        };
        if waiting < BUDGET.interactions_per_turn {
            return true;
        }
        self.declines.push(Action::Decline {
            id: id.clone(),
            question,
        });
        out.push(AgentEvent::Notice(format!(
            "The agent asked more than {} things at once; Studio declined the rest.",
            BUDGET.interactions_per_turn
        )));
        false
    }

    /// What the assembler declined for want of room, for the session to answer.
    pub fn take_declines(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.declines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolKind;

    fn ls() -> ItemShape {
        ItemShape::tool(
            ToolKind::Command,
            Presentation::of(ToolKind::Command).detail(Some("ls")),
        )
    }

    fn tool(key: &str) -> Delta {
        Delta::ItemOpen {
            key: key.to_owned(),
            shape: ls(),
        }
    }

    fn close(key: &str) -> Delta {
        Delta::ItemClose {
            key: key.to_owned(),
            shape: ls(),
            outcome: Outcome::Done,
            summary: None,
            content: None,
        }
    }

    fn text(key: &str, text: &str) -> Delta {
        Delta::TextDelta {
            key: key.to_owned(),
            kind: ItemKind::Message,
            text: text.to_owned(),
        }
    }

    fn turn_of(events: &[AgentEvent]) -> TurnId {
        let Some(AgentEvent::TurnAccepted { turn }) = events.first() else {
            panic!("{events:?}")
        };
        *turn
    }

    fn item_of(events: &[AgentEvent]) -> ItemId {
        events
            .iter()
            .find_map(|event| match event {
                AgentEvent::ItemStarted { item, .. } => Some(*item),
                _ => None,
            })
            .expect("an item started")
    }

    /// An assembler whose program accepts messages.
    fn accepting() -> Assembler {
        let mut assembler = Assembler::default();
        assembler.apply(Delta::Accepting, Instant::now());
        assembler
    }

    /// A message taken, given to the program and begun: its turn and its request.
    fn started(assembler: &mut Assembler, now: Instant) -> (TurnId, RequestId) {
        let (request, events) = assembler.accept("Hi".to_owned(), now);
        let turn = turn_of(&events);
        assert!(matches!(
            assembler.next(now).0,
            Some(Action::Dispatch { request: given, .. }) if given == request
        ));
        assembler.apply(Delta::InputDispatched { request }, now);
        assembler.apply(Delta::TurnOpen { request }, now);
        (turn, request)
    }

    fn done(request: RequestId) -> Delta {
        Delta::TurnBoundary {
            request,
            end: TurnEnd::Done,
        }
    }

    /// Round 2, finding 9: the messages waiting behind a turn are bounded; one more ends at
    /// once, said, and is never given to the program.
    #[test]
    fn the_waiting_queue_is_bounded() {
        let now = Instant::now();
        let mut assembler = accepting();
        started(&mut assembler, now);
        for _ in 0..crate::BUDGET.waiting_messages {
            let (_, events) = assembler.accept("more".to_owned(), now);
            assert_eq!(events.len(), 1, "accepted and waiting");
        }
        let (_, events) = assembler.accept("one too many".to_owned(), now);
        assert!(matches!(
            events.as_slice(),
            [
                AgentEvent::TurnAccepted { .. },
                AgentEvent::TurnEnded {
                    end: TurnEnd::Failed(_),
                    ..
                }
            ]
        ));
    }

    #[test]
    fn a_turn_moves_through_its_states_once() {
        let now = Instant::now();
        let mut assembler = Assembler::default();
        let (request, events) = assembler.accept("Hi".to_owned(), now);
        let turn = turn_of(&events);
        assert_eq!(assembler.state(turn), Some(TurnState::Accepted));
        assert_eq!(
            assembler.next(now),
            (None, Vec::new()),
            "nothing is given to a program that is starting"
        );
        assembler.apply(Delta::Accepting, now);
        assert_eq!(
            assembler.next(now),
            (
                Some(Action::Dispatch {
                    request,
                    message: "Hi".to_owned().into()
                }),
                Vec::new()
            ),
            "written, not yet read"
        );
        assert_eq!(assembler.state(turn), Some(TurnState::Sent));
        assert_eq!(
            assembler.apply(Delta::InputDispatched { request }, now),
            [AgentEvent::TurnDispatched { turn }],
            "dispatched once the program says it read it"
        );
        assert_eq!(assembler.state(turn), Some(TurnState::Dispatched));
        assert!(
            assembler
                .apply(Delta::InputDispatched { request }, now)
                .is_empty(),
            "read once"
        );
        assert_eq!(assembler.violations(), [Violation::InputKnown]);
        assert_eq!(
            assembler.apply(Delta::TurnOpen { request }, now),
            [AgentEvent::TurnStarted { turn }]
        );
        assert_eq!(assembler.state(turn), Some(TurnState::Started));
        assert_eq!(
            assembler.apply(done(request), now),
            [AgentEvent::TurnEnded {
                turn,
                end: TurnEnd::Done
            }]
        );
        assert_eq!(assembler.state(turn), None);
        assert!(assembler.apply(done(request), now).is_empty(), "once");
        assert_eq!(
            assembler.violations(),
            [Violation::InputKnown, Violation::TurnSettlesOnce]
        );
    }

    /// A message is dispatched only once the program says it read it, never on writing: its
    /// turn neither starts nor ends before then, and one the program never read when it exits
    /// is said to be not delivered (with a message still waiting behind it), never sent again.
    #[test]
    fn a_message_is_dispatched_only_once_the_program_has_read_it() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (request, events) = assembler.accept("Hi".to_owned(), now);
        let turn = turn_of(&events);
        let (_, events) = assembler.accept("Then this".to_owned(), now);
        let behind = turn_of(&events);
        assert!(matches!(
            assembler.next(now).0,
            Some(Action::Dispatch { .. })
        ));
        assert!(
            assembler.apply(Delta::TurnOpen { request }, now).is_empty(),
            "not begun before it is read"
        );
        assert!(assembler.apply(done(request), now).is_empty());
        assert_eq!(assembler.state(turn), Some(TurnState::Sent));
        assert_eq!(
            assembler.violations(),
            [Violation::TurnKnown, Violation::TurnKnown]
        );
        let events = assembler.apply(Delta::Exited { error: None }, now);
        let ends: Vec<(TurnId, String)> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::TurnEnded {
                    turn,
                    end: TurnEnd::Failed(why),
                } => Some((*turn, why.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(ends.len(), 2, "{events:?}");
        assert_eq!(ends[0].0, turn);
        assert_eq!(ends[1].0, behind);
        assert_eq!(
            ends[0].1,
            format!("Not delivered, and not sent again: {STOPPED}"),
            "written, never read"
        );
        assert_eq!(ends[1].1, format!("Not sent: {STOPPED}"), "never written");
        assert_eq!(
            assembler.next(now),
            (None, Vec::new()),
            "nothing sent again"
        );
    }

    /// A message the program read before it exited ended as the program's failure, not as
    /// undelivered.
    #[test]
    fn a_message_read_before_the_program_exits_fails_with_its_error() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (turn, _) = started(&mut assembler, now);
        let events = assembler.apply(
            Delta::Exited {
                error: Some("It crashed.".to_owned()),
            },
            now,
        );
        assert!(events.contains(&AgentEvent::TurnEnded {
            turn,
            end: TurnEnd::Failed("It crashed.".to_owned())
        }));
    }

    /// Finding 6 of PR #232's review: both adapters gave the program a second message while
    /// it ran the first. The program is given the next message only once its turn has ended.
    #[test]
    fn a_message_sent_while_a_turn_runs_is_given_when_it_ends() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (first, request) = started(&mut assembler, now);
        let (second_request, events) = assembler.accept("And then?".to_owned(), now);
        let second = turn_of(&events);
        assert_eq!(
            assembler.next(now),
            (None, Vec::new()),
            "one turn at a time"
        );
        assert_eq!(assembler.state(second), Some(TurnState::Accepted));
        assembler.apply(done(request), now);
        assert_eq!(assembler.state(first), None);
        assert_eq!(
            assembler.next(now).0,
            Some(Action::Dispatch {
                request: second_request,
                message: "And then?".to_owned().into()
            })
        );
    }

    /// Finding 6: a failure to give the program a message ends that message's turn, and only
    /// it; an end for a turn the program does not have changes nothing.
    #[test]
    fn a_failure_or_an_end_is_for_the_turn_it_names() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (first, request) = started(&mut assembler, now);
        let stale = RequestId(u64::MAX);
        assert!(assembler.apply(done(stale), now).is_empty());
        assert!(
            assembler
                .apply(
                    Delta::DispatchFailed {
                        request: stale,
                        error: "no".to_owned()
                    },
                    now
                )
                .is_empty()
        );
        assert_eq!(assembler.state(first), Some(TurnState::Started));
        assert_eq!(
            assembler.violations(),
            [Violation::TurnKnown, Violation::TurnKnown]
        );
        assembler.apply(done(request), now);

        let (second_request, events) = assembler.accept("Again".to_owned(), now);
        let second = turn_of(&events);
        assembler.next(now);
        let failed = TurnEnd::Failed("Codex: busy".to_owned());
        assert_eq!(
            assembler.apply(
                Delta::DispatchFailed {
                    request: second_request,
                    error: "Codex: busy".to_owned()
                },
                now
            ),
            [AgentEvent::TurnEnded {
                turn: second,
                end: failed
            }]
        );
    }

    /// Finding 7: Stop before the program has begun the turn is not lost: the program is asked
    /// once, the turn is cancelling, and messages that wait end as interrupted.
    #[test]
    fn stop_before_the_turn_begins_is_asked_of_the_program_once() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (request, events) = assembler.accept("Go".to_owned(), now);
        let turn = turn_of(&events);
        assembler.next(now);
        assembler.apply(Delta::InputDispatched { request }, now);
        let (_, events) = assembler.accept("Then this".to_owned(), now);
        let behind = turn_of(&events);
        let (action, events) = assembler.interrupt(now);
        assert_eq!(action, Some(Action::Interrupt));
        assert_eq!(
            events,
            [AgentEvent::TurnEnded {
                turn: behind,
                end: TurnEnd::Interrupted
            }]
        );
        assert_eq!(assembler.state(turn), Some(TurnState::Cancelling));
        assert_eq!(
            assembler.overdue(now + Duration::from_secs(9)),
            None,
            "not yet"
        );
        assert_eq!(
            assembler.apply(
                Delta::TurnBoundary {
                    request,
                    end: TurnEnd::Interrupted
                },
                now
            ),
            [AgentEvent::TurnEnded {
                turn,
                end: TurnEnd::Interrupted
            }]
        );
        assert_eq!(assembler.next(now), (None, Vec::new()), "nothing was left");
    }

    /// Round 2, finding 8: a Stop the program never honours (no turn id, a refused interrupt,
    /// a program that stopped reading) left the turn cancelling for good. Past its deadline, or
    /// asked a second time, the program is ended and the turn ends interrupted, said so; the
    /// session takes nothing more, and nothing is sent again.
    #[test]
    fn a_stop_not_honoured_ends_the_program() {
        let now = Instant::now();
        let within = Duration::from_secs(10);
        let mut assembler = accepting().stop_within(within);
        let (turn, _) = started(&mut assembler, now);
        assembler.accept("Queued".to_owned(), now);
        assert_eq!(assembler.interrupt(now).0, Some(Action::Interrupt));
        assert_eq!(assembler.overdue(now + within / 2), None);
        let (action, events) = assembler.overdue(now + within).unwrap();
        assert_eq!(action, Action::End);
        assert!(
            matches!(events.first(), Some(AgentEvent::Notice(why)) if why.contains("did not stop"))
        );
        assert!(events.contains(&AgentEvent::TurnEnded {
            turn,
            end: TurnEnd::Interrupted
        }));
        assert_eq!(assembler.program(), &Program::Ended);
        assert_eq!(
            assembler.next(now + within),
            (None, Vec::new()),
            "nothing is resent"
        );

        let mut again = accepting();
        let (turn, _) = started(&mut again, now);
        again.interrupt(now);
        let (action, events) = again.interrupt(now);
        assert_eq!(action, Some(Action::End), "a second Stop ends it at once");
        assert!(events.contains(&AgentEvent::TurnEnded {
            turn,
            end: TurnEnd::Interrupted
        }));
    }

    /// Fourth review of PR #232, finding 6: Codex is starting until its thread is made; one
    /// whose app server never answers had no turn to stop, so Stop cleared the message and left
    /// the program starting for good, and the next message waited on it too. Stop while a
    /// program starts ends it, said, so the next message starts another.
    #[test]
    fn stop_while_the_program_starts_ends_it() {
        let now = Instant::now();
        let mut assembler = Assembler::default();
        assert_eq!(assembler.program(), &Program::Starting);
        let (_, events) = assembler.accept("Hi".to_owned(), now);
        let turn = turn_of(&events);
        let (action, events) = assembler.interrupt(now);
        assert_eq!(action, Some(Action::End));
        assert!(events.contains(&AgentEvent::TurnEnded {
            turn,
            end: TurnEnd::Interrupted
        }));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::Notice(why) if why.contains("had not started"))),
            "{events:?}"
        );
        assert_eq!(assembler.program(), &Program::Ended);
        assert_eq!(assembler.interrupt(now), (None, Vec::new()), "once");
        // A program that accepts messages and has no turn is not ended by a Stop.
        let mut idle = accepting();
        assert_eq!(idle.interrupt(now), (None, Vec::new()));
        assert_eq!(idle.program(), &Program::Accepting);
    }

    /// Finding 7: a program that cannot start (Codex refusing its thread) ends the session:
    /// every message ends with why, and a later one ends at once instead of waiting forever.
    #[test]
    fn a_program_that_cannot_start_ends_every_message() {
        let now = Instant::now();
        let mut assembler = Assembler::default();
        let (_, events) = assembler.accept("Hi".to_owned(), now);
        let turn = turn_of(&events);
        let why = "Codex: not logged in".to_owned();
        assert_eq!(
            assembler.apply(Delta::SessionFailed { error: why.clone() }, now),
            [
                AgentEvent::TurnEnded {
                    turn,
                    end: TurnEnd::Failed(format!("Not sent: {why}"))
                },
                AgentEvent::Exited {
                    error: Some(why.clone())
                }
            ]
        );
        assert_eq!(assembler.program(), &Program::Ended);
        let (_, events) = assembler.accept("Again".to_owned(), now);
        assert!(matches!(
            events.as_slice(),
            [
                AgentEvent::TurnAccepted { .. },
                AgentEvent::TurnEnded {
                    end: TurnEnd::Failed(_),
                    ..
                }
            ]
        ));
        assert_eq!(assembler.next(now), (None, Vec::new()));
    }

    /// Finding 12: what a turn asked the person and they never answered goes with the turn,
    /// and a program's own word that a request is settled clears it.
    #[test]
    fn a_turns_questions_end_with_it() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (turn, request) = started(&mut assembler, now);
        let approval = approval("r1");
        let asked = |events: Vec<AgentEvent>| match events.as_slice() {
            [AgentEvent::ApprovalRequested(approval)] => approval.id.clone(),
            other => panic!("{other:?}"),
        };
        let r1 = asked(assembler.apply(
            Delta::Approval {
                approval: approval.clone(),
                item_key: None,
            },
            now,
        ));
        assert_eq!(
            (r1.generation, r1.turn),
            (assembler.generation(), Some(turn)),
            "its identity names this run and this turn"
        );
        let r2 = asked(assembler.apply(
            Delta::Approval {
                approval: crate::Approval {
                    id: InteractionId::of_program("r2", 0),
                    ..approval
                },
                item_key: None,
            },
            now,
        ));
        assert_eq!(
            assembler.apply(
                Delta::Resolved {
                    id: InteractionId::of_program("r1", 0)
                },
                now
            ),
            [AgentEvent::Resolved { id: r1 }]
        );
        let events = assembler.apply(
            Delta::TurnBoundary {
                request,
                end: TurnEnd::Interrupted,
            },
            now,
        );
        assert_eq!(events[0], AgentEvent::Resolved { id: r2 });
    }

    fn approval(request: &str) -> crate::Approval {
        crate::Approval {
            id: InteractionId::of_program(request, 0),
            item: None,
            title: "Run?".to_owned(),
            reason: None,
            operation: crate::Operation::Command {
                command: "ls".to_owned(),
                cwd: "/work".to_owned(),
                may_move: false,
                environment: None,
            },
        }
    }

    /// Round 2, finding 2: a decision is taken only for an interaction that waits now, exactly
    /// as it was asked: once, of this run, of its turn. Anything else is refused before the
    /// program is written to.
    #[test]
    fn a_decision_is_taken_only_for_the_interaction_that_waits() {
        let now = Instant::now();
        let mut assembler = accepting();
        started(&mut assembler, now);
        let events = assembler.apply(
            Delta::Approval {
                approval: approval("r1"),
                item_key: None,
            },
            now,
        );
        let [AgentEvent::ApprovalRequested(asked)] = events.as_slice() else {
            panic!()
        };
        let other_run = InteractionId {
            generation: Generation(asked.id.generation.0 + 1_000_000),
            ..asked.id.clone()
        };
        let other_turn = InteractionId {
            turn: None,
            ..asked.id.clone()
        };
        assert!(!assembler.take_interaction(&other_run));
        assert!(!assembler.take_interaction(&other_turn));
        assert!(!assembler.take_interaction(&InteractionId::of_program("r1", 0)));
        assert!(assembler.take_interaction(&asked.id));
        assert!(!assembler.take_interaction(&asked.id), "once");
    }

    /// Third review of PR #232, finding 3: withdrawing the program's authority while an
    /// approval waits left that approval decidable until the program stopped. Revocation is
    /// one transition, for good: what was asked no longer waits, a decision for it is refused,
    /// what is asked later is declined unshown, messages are refused, the turn is asked to
    /// stop, and once it has the program is ended.
    #[test]
    fn revoking_settles_everything_the_program_was_allowed_at_once() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (turn, request) = started(&mut assembler, now);
        let events = assembler.apply(
            Delta::Approval {
                approval: approval("r1"),
                item_key: None,
            },
            now,
        );
        let [AgentEvent::ApprovalRequested(asked)] = events.as_slice() else {
            panic!()
        };
        let (_, behind) = assembler.accept("Then this".to_owned(), now);
        let behind = match behind.as_slice() {
            [AgentEvent::TurnAccepted { turn }] => *turn,
            other => panic!("{other:?}"),
        };

        let (action, events) = assembler.revoke("Local agents were turned off.".to_owned(), now);
        assert_eq!(action, Some(Action::Interrupt));
        assert!(events.contains(&AgentEvent::Resolved {
            id: asked.id.clone()
        }));
        assert!(events.contains(&AgentEvent::TurnEnded {
            turn: behind,
            end: TurnEnd::Interrupted
        }));
        assert!(
            !assembler.take_interaction(&asked.id),
            "a decision after revocation is refused"
        );
        assert_eq!(
            assembler.revoke("again".to_owned(), now),
            (None, Vec::new()),
            "once, for good"
        );

        // What the program asks now is declined, never shown.
        let later = assembler.apply(
            Delta::Approval {
                approval: approval("r2"),
                item_key: None,
            },
            now,
        );
        assert!(
            !later
                .iter()
                .any(|event| matches!(event, AgentEvent::ApprovalRequested(_)))
        );
        assert!(matches!(
            assembler.take_declines().as_slice(),
            [Action::Decline {
                question: false,
                ..
            }]
        ));

        // A message after it is not sent.
        let (_, refused) = assembler.accept("More".to_owned(), now);
        assert!(matches!(
            refused.as_slice(),
            [
                AgentEvent::TurnAccepted { .. },
                AgentEvent::TurnEnded {
                    end: TurnEnd::Failed(_),
                    ..
                }
            ]
        ));
        assert_eq!(
            assembler.next(now),
            (None, Vec::new()),
            "nothing is given while its turn runs"
        );

        // Its turn stops as any does; then the program is ended.
        let ended = assembler.apply(
            Delta::TurnBoundary {
                request,
                end: TurnEnd::Interrupted,
            },
            now,
        );
        assert!(ended.contains(&AgentEvent::TurnEnded {
            turn,
            end: TurnEnd::Interrupted
        }));
        assert_eq!(assembler.next(now), (Some(Action::End), Vec::new()));
        assert_eq!(assembler.next(now), (None, Vec::new()));
        assert!(!assembler.has_work());
    }

    /// With no turn to stop, revocation ends the program at once.
    #[test]
    fn revoking_an_idle_program_ends_it() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (action, _) = assembler.revoke("The working folder changed.".to_owned(), now);
        assert_eq!(action, Some(Action::End));
        assert_eq!(assembler.program(), &Program::Ended);
    }

    #[test]
    fn text_opens_its_item_and_output_never_does() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (turn, _) = started(&mut assembler, now);
        let events = assembler.apply(text("m1", "Hi"), now);
        let item = item_of(&events);
        assert_eq!(
            events,
            [
                AgentEvent::ItemStarted {
                    turn,
                    item,
                    shape: ItemShape::text(ItemKind::Message),
                },
                AgentEvent::ItemDelta {
                    item,
                    text: "Hi".to_owned()
                },
            ]
        );
        let output = Delta::OutputDelta {
            key: "t9".to_owned(),
            text: "x".to_owned(),
        };
        assert!(assembler.apply(output, now).is_empty());
        assert_eq!(assembler.violations(), [Violation::ItemOpensBeforeDelta]);
    }

    /// Finding 11: a text's completion carries its whole text, which wins over what streamed;
    /// one that never streamed opens and closes with it.
    #[test]
    fn a_completion_carries_the_whole_text() {
        let now = Instant::now();
        let mut assembler = accepting();
        started(&mut assembler, now);
        assembler.apply(text("m1", "The ans"), now);
        let events = assembler.apply(
            Delta::TextClose {
                key: "m1".to_owned(),
                kind: ItemKind::Message,
                full: Some("The answer.".to_owned()),
            },
            now,
        );
        assert!(
            matches!(
                events.as_slice(),
                [
                    AgentEvent::ItemDelta { text, .. },
                    AgentEvent::ItemFinished { content: None, .. }
                ] if text == "wer."
            ),
            "what never streamed streams in: {events:?}"
        );
        assembler.apply(text("m3", "The"), now);
        assembler.apply(text("m3", "The"), now);
        let events = assembler.apply(
            Delta::TextClose {
                key: "m3".to_owned(),
                kind: ItemKind::Message,
                full: Some("The answer.".to_owned()),
            },
            now,
        );
        assert!(
            matches!(
                events.as_slice(),
                [AgentEvent::ItemFinished { content: Some(full), .. }] if full == "The answer."
            ),
            "a piece said twice is replaced: {events:?}"
        );
        let events = assembler.apply(
            Delta::TextClose {
                key: "m2".to_owned(),
                kind: ItemKind::Message,
                full: Some("Only at the end.".to_owned()),
            },
            now,
        );
        assert!(matches!(
            events.as_slice(),
            [
                AgentEvent::ItemStarted { .. },
                AgentEvent::ItemDelta { text, .. },
                AgentEvent::ItemFinished { content: None, .. }
            ] if text == "Only at the end."
        ));
        assert!(
            assembler
                .apply(
                    Delta::TextClose {
                        key: "m2".to_owned(),
                        kind: ItemKind::Message,
                        full: Some("Only at the end.".to_owned()),
                    },
                    now
                )
                .is_empty(),
            "said again, it changes nothing"
        );
        assert_eq!(assembler.violations(), []);
    }

    #[test]
    fn an_item_settles_once_and_a_bare_close_opens_it() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (turn, _) = started(&mut assembler, now);
        assembler.apply(tool("t1"), now);
        assert_eq!(assembler.apply(close("t1"), now).len(), 1);
        assert!(assembler.apply(close("t1"), now).is_empty());
        assert!(assembler.apply(tool("t1"), now).is_empty(), "no reopen");
        let bare = assembler.apply(close("t2"), now);
        assert!(matches!(
            bare.as_slice(),
            [
                AgentEvent::ItemStarted { turn: t, item: a, .. },
                AgentEvent::ItemFinished { item: b, outcome: Outcome::Done, .. },
            ] if *t == turn && a == b
        ));
        assert_eq!(
            assembler.violations(),
            [Violation::ItemSettlesOnce, Violation::ItemSettlesOnce]
        );
    }

    #[test]
    fn an_ending_turn_finishes_its_open_items_first() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (turn, request) = started(&mut assembler, now);
        let message = item_of(&assembler.apply(text("m1", "Looking"), now));
        let command = item_of(&assembler.apply(tool("t1"), now));
        let events = assembler.apply(
            Delta::TurnBoundary {
                request,
                end: TurnEnd::Interrupted,
            },
            now,
        );
        assert_eq!(
            events,
            [
                AgentEvent::ItemFinished {
                    item: message,
                    outcome: Outcome::Done,
                    presentation: Presentation::text(ItemKind::Message),
                    summary: None,
                    content: None,
                },
                AgentEvent::ItemFinished {
                    item: command,
                    outcome: Outcome::Stopped,
                    presentation: ls().presentation,
                    summary: None,
                    content: None,
                },
                AgentEvent::TurnEnded {
                    turn,
                    end: TurnEnd::Interrupted
                },
            ]
        );
        assert!(
            assembler.apply(text("m1", "late"), now).is_empty(),
            "nothing streams into an ended turn"
        );
    }

    /// Finding 8: ids are unique across sessions, so a conversation that outlives one program
    /// never meets an id again that it already holds.
    #[test]
    fn ids_are_unique_across_sessions() {
        let now = Instant::now();
        let mut first = accepting();
        let (turn, _) = started(&mut first, now);
        let item = item_of(&first.apply(tool("t1"), now));
        let mut second = accepting();
        let (again, _) = started(&mut second, now);
        let other = item_of(&second.apply(tool("t1"), now));
        assert_ne!(turn, again);
        assert_ne!(item, other);
    }

    #[test]
    fn the_watchdog_says_once_that_a_turn_has_not_started() {
        let now = Instant::now();
        let mut assembler = Assembler::new(Duration::from_secs(10));
        assert!(assembler.check(now).is_empty());
        let (request, events) = assembler.accept("Hi".to_owned(), now);
        let turn = turn_of(&events);
        assert_eq!(assembler.deadline(), Some(now + Duration::from_secs(10)));
        assert!(assembler.check(now + Duration::from_secs(9)).is_empty());
        assert_eq!(
            assembler.check(now + Duration::from_secs(11)),
            [AgentEvent::TurnStalled {
                turn,
                waited: Duration::from_secs(11)
            }]
        );
        assert!(assembler.check(now + Duration::from_secs(60)).is_empty());
        assert_eq!(assembler.deadline(), None);
        // It started late after all.
        let later = now + Duration::from_secs(61);
        assembler.apply(Delta::Accepting, later);
        assembler.next(later);
        assembler.apply(Delta::InputDispatched { request }, later);
        assert_eq!(
            assembler.apply(Delta::TurnOpen { request }, later),
            [AgentEvent::TurnStarted { turn }]
        );
    }

    #[test]
    fn a_message_the_program_has_not_begun_stalls_from_when_it_was_given() {
        let now = Instant::now();
        let mut assembler = Assembler::new(Duration::from_secs(10));
        assembler.apply(Delta::Accepting, now);
        let (_, request) = started(&mut assembler, now);
        assembler.accept("Next".to_owned(), now);
        let later = now + Duration::from_secs(60);
        assert!(assembler.check(later).is_empty(), "a turn runs");
        assembler.apply(done(request), later);
        assembler.next(later);
        assert!(assembler.check(later + Duration::from_secs(5)).is_empty());
        assert_eq!(assembler.check(later + Duration::from_secs(10)).len(), 1);
    }

    #[test]
    fn an_exit_ends_every_turn_with_its_error() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (turn, _) = started(&mut assembler, now);
        let item = item_of(&assembler.apply(tool("t1"), now));
        let events = assembler.apply(
            Delta::Exited {
                error: Some("killed".to_owned()),
            },
            now,
        );
        assert_eq!(
            events,
            [
                AgentEvent::ItemFinished {
                    item,
                    outcome: Outcome::Failed,
                    presentation: ls().presentation,
                    summary: None,
                    content: None,
                },
                AgentEvent::TurnEnded {
                    turn,
                    end: TurnEnd::Failed("killed".to_owned())
                },
                AgentEvent::Exited { error: None },
            ]
        );
        let mut idle = Assembler::default();
        assert_eq!(
            idle.apply(Delta::Exited { error: None }, now),
            [AgentEvent::Exited { error: None }]
        );
    }

    /// A close carries the item's terminal shape, so its presentation wins; a close that has
    /// none to carry (a turn's end) keeps the one the item opened with.
    #[test]
    fn the_close_draws_the_item_from_then_on() {
        let now = Instant::now();
        let mut assembler = accepting();
        let (_, request) = started(&mut assembler, now);
        assembler.apply(tool("t1"), now);
        let finished = ItemShape::tool(
            ToolKind::Command,
            Presentation::of(ToolKind::Command)
                .title("Listed the folder")
                .detail(Some("ls")),
        );
        let events = assembler.apply(
            Delta::ItemClose {
                key: "t1".to_owned(),
                shape: finished.clone(),
                outcome: Outcome::Done,
                summary: Some("4 files".to_owned()),
                content: None,
            },
            now,
        );
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::ItemFinished { presentation, .. }] if *presentation == finished.presentation
        ));
        assembler.apply(tool("t2"), now);
        let events = assembler.apply(done(request), now);
        assert!(matches!(
            events.first(),
            Some(AgentEvent::ItemFinished { presentation, .. }) if *presentation == ls().presentation
        ));
    }

    #[test]
    fn an_approval_names_the_item_it_holds() {
        let now = Instant::now();
        let mut assembler = accepting();
        started(&mut assembler, now);
        let item = item_of(&assembler.apply(tool("toolu_1"), now));
        let events = assembler.apply(
            Delta::Approval {
                approval: approval("r1"),
                item_key: Some("toolu_1".to_owned()),
            },
            now,
        );
        let [AgentEvent::ApprovalRequested(approval)] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(approval.item, Some(item));
    }

    /// Second review, finding 9: what a text item streamed was held whole for the length of
    /// the item, and every violation was kept. Past its budget an item's text is no longer
    /// held, and its whole text, when it comes, replaces what streamed; past theirs, violations
    /// are only counted.
    #[test]
    fn what_the_assembler_holds_is_bounded() {
        let now = Instant::now();
        let mut assembler = accepting();
        started(&mut assembler, now);
        let piece = "x".repeat(64 << 10);
        for _ in 0..((BUDGET.live_text_bytes >> 16) + 2) {
            assembler.apply(text("m1", &piece), now);
        }
        assert!(assembler.open[0].written.is_none(), "no longer held");
        let events = assembler.apply(
            Delta::TextClose {
                key: "m1".to_owned(),
                kind: ItemKind::Message,
                full: Some("whole".to_owned()),
            },
            now,
        );
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::ItemFinished { content: Some(whole), .. }] if whole == "whole"
        ));
        for _ in 0..(BUDGET.violations + 10) {
            assembler.apply(close("never-opened-twice"), now);
            assembler.apply(close("never-opened-twice"), now);
        }
        assert_eq!(assembler.violations().len(), BUDGET.violations);
        assert!(assembler.violation_count() > BUDGET.violations);
    }

    /// Second review, finding 9: a turn could have any number of approvals waiting. Past its
    /// budget, one more is declined at once and said so.
    #[test]
    fn a_turn_asks_at_most_its_budget_at_once() {
        let now = Instant::now();
        let mut assembler = accepting();
        started(&mut assembler, now);
        let ask = |n: usize| Delta::Approval {
            approval: crate::Approval {
                id: InteractionId::of_program(format!("r{n}"), 0),
                item: None,
                title: "Run?".to_owned(),
                reason: None,
                operation: crate::Operation::Tool {
                    name: "t".to_owned(),
                    input: "{}".to_owned(),
                },
            },
            item_key: None,
        };
        let mut asked = 0;
        for n in 0..BUDGET.interactions_per_turn {
            let events = assembler.apply(ask(n), now);
            asked += events
                .iter()
                .filter(|event| matches!(event, AgentEvent::ApprovalRequested(_)))
                .count();
        }
        assert_eq!(asked, BUDGET.interactions_per_turn);
        assert!(assembler.take_declines().is_empty());
        let events = assembler.apply(ask(999), now);
        assert!(matches!(events.as_slice(), [AgentEvent::Notice(_)]));
        assert!(matches!(
            assembler.take_declines().as_slice(),
            [Action::Decline {
                question: false,
                ..
            }]
        ));
    }

    /// Third review, finding 2: whatever an adapter lets through, a second interaction with the
    /// request id of one still waiting, or with none, is never shown, and nothing is declined,
    /// since declining by that id would answer the first.
    #[test]
    fn an_interaction_with_a_waiting_or_missing_id_is_never_shown() {
        let now = Instant::now();
        let mut assembler = accepting();
        started(&mut assembler, now);
        let ask = |request: &str| Delta::Approval {
            approval: crate::Approval {
                id: InteractionId::of_program(request, 0),
                item: None,
                title: "Run?".to_owned(),
                reason: None,
                operation: crate::Operation::Tool {
                    name: "t".to_owned(),
                    input: "{}".to_owned(),
                },
            },
            item_key: None,
        };
        let first = assembler.apply(ask("r1"), now);
        let Some(AgentEvent::ApprovalRequested(shown)) = first.first() else {
            panic!("the first is shown: {first:?}");
        };
        let shown = shown.id.clone();
        for request in ["r1", ""] {
            let events = assembler.apply(ask(request), now);
            assert!(
                matches!(events.as_slice(), [AgentEvent::Notice(_)]),
                "{request:?}: {events:?}"
            );
        }
        assert!(assembler.take_declines().is_empty());
        assert_eq!(assembler.violations(), &[Violation::InputKnown; 2]);
        // The first still waits, under the id it was shown with.
        assert!(assembler.take_interaction(&shown));
    }
}
