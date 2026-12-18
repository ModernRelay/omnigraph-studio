//! A coding agent's conversation as a stream of events (prototype, spec 056). Today one
//! provider exists: the demo, a recording of Claude Code played back through Claude Code's own
//! protocol, so it plays a realistic conversation with nothing installed or signed in. Running
//! an agent on this computer is the next step (spec 056, "Live execution").
//!
//! Every provider speaks the same small vocabulary: [`AgentEvent`] out, messages
//! ([`Session::say`]) and [`Command`]s in. A provider's protocol reads its program's dialect as
//! [`Delta`]s; one [`Assembler`] per session turns those into the events, with turn and item ids
//! it mints and an order it keeps (spec 056, "Turns and items"). The panel that draws a
//! conversation never learns which program it talks to, so a new agent is a new [`Provider`],
//! not a new branch in the view.
//!
//! The agent is given nothing of Studio's: no graph, no token, no CLI and no tool server. What a
//! later version may pass is one value, [`PromptContext`], which is empty today.
//!
//! Layer 2 (`docs/architecture.md`). **No `gpui`**: the panel awaits [`Session::events`].

#[cfg(test)]
mod adapters;
mod assembler;
mod budget;
mod claude;
mod clock;
mod delta;
mod demo;
mod event;
mod process;
mod questions;
mod record;
mod replay;
mod session;

pub use assembler::{Action, Assembler, Program, STALL_AFTER, TurnState, Violation};
pub use budget::{BUDGET, Budget};
pub use clock::{Clock, SystemClock};
pub use delta::Delta;
pub use demo::{DEMO_PROMPT, DemoProvider, demo_recordings};
pub use event::{
    AgentEvent, Answer, AnswerShape, Approval, ApprovalKind, CellType, Command, ContextUsage,
    DETAIL_CHARS, Decision, FileChange, FileChangeKind, Generation, InteractionId, ItemId,
    ItemKind, ItemShape, Label, NotebookMode, Operation, Outcome, Presentation, Question,
    QuestionOption, RequestId, ToolKind, TurnEnd, TurnId, glyph,
};
pub use record::{Direction, Entry, Flag, Origin, Recording, describe, scan};
pub use replay::{Matching, ReplayProvider, Verdict};
pub use session::Session;

use std::path::PathBuf;

/// Which agent a conversation is in the dialect of. The demo plays Claude Code's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProviderId {
    ClaudeCode,
}

/// What a provider is, as data: its name and its program, whose dialect its recordings speak.
pub struct ProviderInfo {
    pub id: ProviderId,
    pub label: &'static str,
    pub program: &'static str,
    /// The size of the model's context window when the agent does not report one.
    pub context_window: u64,
}

pub const PROVIDERS: &[ProviderInfo] = &[ProviderInfo {
    id: ProviderId::ClaudeCode,
    label: "Claude Code",
    program: "claude",
    context_window: 200_000,
}];

impl ProviderId {
    pub fn info(self) -> &'static ProviderInfo {
        PROVIDERS
            .iter()
            .find(|info| info.id == self)
            .expect("every provider has a row")
    }
}

/// What a later version may tell the agent about where it is (the graphs Studio has open, for
/// one). Empty: a conversation is given nothing of Studio's today. Providers already take it, so
/// adding a field changes no signature.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptContext {}

/// How a conversation starts.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// The folder the agent works in, which a command's approval shows.
    pub cwd: PathBuf,
    pub context: PromptContext,
}

/// Why a conversation could not start, in words the panel shows as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartError(pub String);

/// Something that runs conversations.
pub trait Provider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn start(&self, config: SessionConfig) -> Result<Session, StartError>;
}
