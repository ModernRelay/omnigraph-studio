//! What an agent's protocol reads from its program, as semantic units: a turn opened or ended,
//! an item opened or closed, text or output streamed into one. A protocol knows its program's
//! dialect; the assembler knows the timeline. Deltas carry the program's own keys (a tool call's
//! id, a stream's block); the assembler mints the ids the panel sees and keeps their order.
//!
//! Design from bb's provider bridge grammar (`thread/delta`, "the bridge knows the dialect, the
//! runtime knows the timeline"): get-bb/bb `docs/provider-bridge-protocol.md` @ 1df26c3 (MIT).

use crate::{
    Approval, ContextUsage, InteractionId, ItemKind, ItemShape, Outcome, Question, RequestId,
    TurnEnd,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delta {
    /// The program can take a message from now on (Claude Code at once, Codex once its thread
    /// is made). Until then messages wait.
    Accepting,
    /// The program can never take a message: it could not start its conversation. The session
    /// ends with why.
    SessionFailed {
        error: String,
    },
    Ready {
        model: Option<String>,
    },
    /// The program named its own conversation: `id`, which a later start may resume, and
    /// whether it continues the one it was asked to resume.
    Conversation {
        id: String,
        resumed: bool,
    },
    /// The program says it has read the message `request` it was given (Claude Code echoes it,
    /// Codex answers `turn/start`): only then is it dispatched. Never said on writing it: a
    /// message written and never read is not delivered.
    InputDispatched {
        request: RequestId,
    },
    /// The program refused the message `request` before beginning it: its turn ends, failed.
    DispatchFailed {
        request: RequestId,
        error: String,
    },
    /// The program began its turn on the message `request`. Item and stream deltas never open
    /// a turn.
    TurnOpen {
        request: RequestId,
    },
    /// The program is done with the message `request`, begun or not.
    TurnBoundary {
        request: RequestId,
        end: TurnEnd,
    },
    /// An item opens with its full shape.
    ItemOpen {
        key: String,
        shape: ItemShape,
    },
    /// An item closes with its full terminal shape; one never opened opens and closes at once.
    /// `content` is its whole output when the program says it, which wins over what streamed.
    ItemClose {
        key: String,
        shape: ItemShape,
        outcome: Outcome,
        summary: Option<String>,
        content: Option<String>,
    },
    /// Text into a message or a thought, keyed by the program's stream; the first piece opens
    /// the item.
    TextDelta {
        key: String,
        kind: ItemKind,
        text: String,
    },
    /// The stream `key` is complete. `full` is its whole text when the program says it, which
    /// wins over what streamed (a piece lost, or said twice); a stream never opened opens and
    /// closes with it.
    TextClose {
        key: String,
        kind: ItemKind,
        full: Option<String>,
    },
    /// A tool's output. Output never opens an item: a tool's line is its shape, which only its
    /// open carries.
    OutputDelta {
        key: String,
        text: String,
    },
    /// The program waits on the person's decision, about the item it keys `item_key`.
    Approval {
        approval: Approval,
        item_key: Option<String>,
    },
    Question(Question),
    /// The approval or question `id` (as the program names it, [`InteractionId::of_program`])
    /// no longer waits on the person: the program settled it.
    Resolved {
        id: InteractionId,
    },
    Usage(ContextUsage),
    Notice(String),
    /// The program has ended.
    Exited {
        error: Option<String>,
    },
}
