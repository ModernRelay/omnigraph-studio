//! What an agent's conversation may hold, in one table (review of PR #232, round 2, finding 9).
//! Every limit on what a conversation takes in, holds while it runs and keeps at rest is a row
//! here, so admission, the queues, what accumulates and what is written to disk are bounded by
//! one set of numbers that agree with each other: a message the person may send fits in an
//! entry, an entry fits in a session and in a step of its journal, a session fits in the
//! history, and every file of the history fits in what Studio reads.
//!
//! Nothing is cut silently. What would go over a limit is refused where the person is (a message
//! too long to send stays in the composer, said), or let go whole and said where it was (the
//! earliest entries of a session, the oldest sessions of the history).

/// The limits, as data. [`BUDGET`] is Studio's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// The longest message the person may send, in bytes. A longer one is refused at Send.
    pub message_bytes: usize,
    /// The longest unsent text a session keeps for its composer; a longer one is not kept, and
    /// the last one that fitted stays.
    pub draft_bytes: usize,
    /// How many messages may wait behind the turn the agent is on. One more is refused.
    pub waiting_messages: usize,
    /// The most text one entry keeps at rest (a reply, a note, a thought, a tool's output); the
    /// earliest of a longer one goes, and a line in its place says how much.
    pub entry_bytes: usize,
    /// The most one session keeps at rest, in its own file; its earliest entries go first,
    /// whole.
    pub session_bytes: usize,
    /// The most a session holds of its conversation while it is open, weighed as its kept form
    /// (the text it would keep): past it, its earliest entries are let go whole, with what was
    /// made from them, down to three quarters of it, and a notice in their place says how many,
    /// as a kept session's does. The turn the agent is on is never let go.
    pub live_session_bytes: usize,
    /// The most sessions the history keeps; the least recently used go first.
    pub sessions: usize,
    /// The most bytes the history's sessions take together, each measured as written; the
    /// least recently used go first. Sessions open in Studio are never let go, and may pass it.
    pub history_bytes: usize,
    /// The most bytes of one of the history's files (a session, its journal, the index) Studio
    /// reads; a larger one is left as it is, unread.
    pub file_read_bytes: usize,
    /// How often a running turn's progress is appended to its session's journal, at most.
    pub journal_every: std::time::Duration,
    /// The most one step of a journal holds; a larger step is not appended, and the session
    /// is written whole instead.
    pub journal_step_bytes: usize,
    /// The most a session's journal holds before the session is written whole, which folds the
    /// journal in.
    pub journal_bytes: usize,
    /// The most text one item holds while a session runs (a reply's message, a thought, what
    /// an item has streamed): past it, its end is kept, and a line says how much went.
    pub live_text_bytes: usize,
    /// The most events that wait for the panel to take them, and their bytes: past either,
    /// the program's output is read no further until the panel catches up. Every event is
    /// weighed on all it carries. Room is looked for before each line of output, so the events
    /// of one line may pass the bytes by at most what one line makes, a line being at most
    /// 8 MB (`lines::MAX_LINE`).
    pub waiting_events: usize,
    pub waiting_event_bytes: usize,
    /// The most approvals and questions one turn may have waiting; one more is refused, said.
    pub interactions_per_turn: usize,
    /// The most rule violations a session keeps; past it, only their count grows.
    pub violations: usize,
    /// The most bytes of lines that wait for a recording's file; past it the recording stops,
    /// said, rather than hold more or skip lines.
    pub recording_waiting_bytes: usize,
    /// The most bytes of lines that wait for the program to read them. A program that leaves
    /// this much unread has stopped reading: its session ends, said, rather than hold more.
    pub program_waiting_bytes: usize,
    /// The most one name or label keeps at rest (a title, a model's name, a tool's headline,
    /// detail or summary); past it, its start is kept.
    pub meta_bytes: usize,
    /// The most Studio adds to a message of the person's as its context (what they are looking
    /// at, spec 056): the window's description is cut to fit, and says so (`truncated`).
    pub context_bytes: usize,
}

/// Studio's budget.
pub const BUDGET: Budget = Budget {
    message_bytes: 128 << 10,
    draft_bytes: 128 << 10,
    waiting_messages: 16,
    entry_bytes: 128 << 10,
    session_bytes: 1 << 20,
    live_session_bytes: 4 << 20,
    sessions: 200,
    history_bytes: 32 << 20,
    file_read_bytes: 4 << 20,
    journal_every: std::time::Duration::from_millis(500),
    journal_step_bytes: 512 << 10,
    journal_bytes: 2 << 20,
    live_text_bytes: 1 << 20,
    waiting_events: 1024,
    waiting_event_bytes: 16 << 20,
    interactions_per_turn: 32,
    violations: 256,
    recording_waiting_bytes: 16 << 20,
    program_waiting_bytes: 16 << 20,
    meta_bytes: 4 << 10,
    context_bytes: 32 << 10,
};

impl Budget {
    /// Why `text` may not be sent, in the person's words, or `None` when it may.
    pub fn refuse_message(&self, text: &str) -> Option<String> {
        (text.len() > self.message_bytes).then(|| {
            format!(
                "This message is {} KB, more than the {} KB an agent is sent at once. Shorten it, \
                 or put the long part in a file and point the agent at it.",
                text.len().div_ceil(1024),
                self.message_bytes / 1024
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows agree: a message fits an entry, many entries fit a session, many sessions fit
    /// the history; a step of a journal holds a message or a changed entry with its session's
    /// head; and Studio reads every file it writes: a session, its journal, the index.
    #[test]
    fn the_limits_nest() {
        let budget = BUDGET;
        assert!(budget.message_bytes <= budget.entry_bytes);
        assert!(budget.draft_bytes <= budget.entry_bytes);
        assert!(budget.entry_bytes * 4 <= budget.session_bytes);
        assert!(budget.session_bytes * 8 <= budget.history_bytes);
        // An open session shows at least what its file keeps.
        assert!(budget.session_bytes * 2 <= budget.live_session_bytes);
        assert!(budget.session_bytes + 1024 <= budget.file_read_bytes);
        assert!(budget.entry_bytes + budget.meta_bytes * 8 <= budget.journal_step_bytes);
        assert!(budget.journal_step_bytes * 2 <= budget.journal_bytes);
        assert!(budget.journal_bytes <= budget.file_read_bytes);
        // The index: a row per session, each a title and a few numbers.
        assert!(budget.sessions * (budget.meta_bytes + 256) <= budget.file_read_bytes);
        assert!(!budget.journal_every.is_zero());
        assert!(budget.entry_bytes <= budget.live_text_bytes);
        assert!(budget.live_text_bytes <= budget.waiting_event_bytes);
        assert!(budget.waiting_messages >= 1 && budget.sessions >= 1);
        // A message with its context is one line the program may leave unread.
        assert!(
            (budget.message_bytes + budget.context_bytes) * budget.waiting_messages
                <= budget.program_waiting_bytes
        );
        assert!(budget.meta_bytes * 16 <= budget.entry_bytes);
        // The longest line there is can wait for a recording, and stretch the events' bytes.
        assert!(crate::lines::MAX_LINE <= budget.recording_waiting_bytes);
        assert!(crate::lines::MAX_LINE <= budget.waiting_event_bytes);
        assert!(
            budget
                .refuse_message(&"x".repeat(budget.message_bytes))
                .is_none()
        );
        assert!(
            budget
                .refuse_message(&"x".repeat(budget.message_bytes + 1))
                .is_some()
        );
    }
}
