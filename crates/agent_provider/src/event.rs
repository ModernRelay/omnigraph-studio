//! The one vocabulary between an agent and the panel: the events a session gives out. The
//! assembler ([`crate::Assembler`]) makes every one of them from the deltas an agent's protocol
//! reads ([`crate::Delta`]), so they come with ids it minted and in an order it keeps: a turn is
//! accepted, dispatched, started and ended once; an item starts before anything streams into
//! it and finishes once, before its turn ends.

use std::time::Duration;

/// A turn of the agent: one message of the person's, from when the session accepts it to when
/// the agent is done with it. Minted by the assembler, unique in Studio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TurnId(pub u64);

/// An item of a turn: a message, a thought, a tool call. Minted by the assembler, unique in
/// Studio, whatever ids the agent reuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(pub u64);

/// A message of the person's as the session took it, so the agent's protocol can say when the
/// program has it ([`crate::Delta::InputDispatched`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub u64);

/// What a tool does, in the small vocabulary the panel acts on: how a phase of them is
/// summed up ("Ran 3 commands"), and which tile it takes. Which of an agent's tools is which is
/// its protocol's to say; nothing here knows a tool's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolKind {
    Read,
    Edit,
    Write,
    Command,
    Search,
    Web,
    Plan,
    Task,
    Other,
}

/// The names of the icons items draw with, in Studio's design system (`ds::icon::named`): a
/// Nucleo drawing's name or one of Studio's own. Names, never bytes or paths, so an item saved
/// or recorded today still names its icon after a build changes the drawing.
pub mod glyph {
    pub const FILE: &str = "file-content";
    pub const EDIT: &str = "pencil";
    pub const WRITE: &str = "file";
    pub const COMMAND: &str = "terminal";
    pub const SEARCH: &str = "magnifier";
    pub const WEB: &str = "link";
    pub const PLAN: &str = "list-todo";
    pub const AGENT: &str = "bot";
    pub const TOOL: &str = "bolt";
    pub const MESSAGE: &str = "chat";
    pub const THINKING: &str = "brain";

    /// Every name above, for the test that holds each to a drawing.
    pub const ALL: &[&str] = &[
        FILE, EDIT, WRITE, COMMAND, SEARCH, WEB, PLAN, AGENT, TOOL, MESSAGE, THINKING,
    ];
}

/// The verb an item is drawn with while it runs, and once it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub pending: String,
    pub completed: String,
}

impl Label {
    pub fn verbs(pending: impl Into<String>, completed: impl Into<String>) -> Self {
        Self {
            pending: pending.into(),
            completed: completed.into(),
        }
    }
}

/// How an item draws itself: its verb, its icon, its headline and what it acts on, and
/// whether it is worth a row at all. The protocol that knows its program's dialect fills it in
/// when it opens or closes the item, and it is kept with the item, so the panel draws every
/// agent's items from them alone, with no table of tool names.
///
/// Ported from get-bb/bb `docs/provider-plugin-api.md`, "Presentation" @ 1df26c3 (MIT).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub label: Label,
    /// An icon's name in Studio's design system ([`glyph`]).
    pub icon: String,
    /// The headline the agent gave it ("Run the tests"), if any.
    pub title: Option<String>,
    /// What it acts on, in a line: the command, the file, the pattern.
    pub detail: Option<String>,
    /// Not worth a row (bookkeeping the agent does for itself).
    pub suppress: bool,
}

/// The longest detail a presentation keeps, in characters.
pub const DETAIL_CHARS: usize = 280;

impl Presentation {
    /// What a tool of `kind` draws with when its protocol says no more.
    pub fn of(kind: ToolKind) -> Self {
        let (pending, completed, icon) = match kind {
            ToolKind::Read => ("Reading", "Read", glyph::FILE),
            ToolKind::Edit => ("Editing", "Edited", glyph::EDIT),
            ToolKind::Write => ("Writing", "Wrote", glyph::WRITE),
            ToolKind::Command => ("Running", "Ran", glyph::COMMAND),
            ToolKind::Search => ("Searching", "Searched", glyph::SEARCH),
            ToolKind::Web => ("Fetching", "Fetched", glyph::WEB),
            ToolKind::Plan => ("Updating the plan", "Updated the plan", glyph::PLAN),
            ToolKind::Task => ("Running a subagent", "Ran a subagent", glyph::AGENT),
            ToolKind::Other => ("Calling", "Called", glyph::TOOL),
        };
        Self {
            label: Label::verbs(pending, completed),
            icon: icon.to_owned(),
            title: None,
            detail: None,
            suppress: false,
        }
    }

    /// What a text item draws with: a message or a thought.
    pub fn text(kind: ItemKind) -> Self {
        let (pending, completed, icon) = match kind {
            ItemKind::Reasoning => ("Thinking", "Thought", glyph::THINKING),
            _ => ("Writing", "Wrote", glyph::MESSAGE),
        };
        Self {
            label: Label::verbs(pending, completed),
            icon: icon.to_owned(),
            title: None,
            detail: None,
            suppress: false,
        }
    }

    pub fn label(mut self, label: Label) -> Self {
        self.label = label;
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        icon.clone_into(&mut self.icon);
        self
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into()).filter(|title: &String| !title.is_empty());
        self
    }

    /// What it acts on, cut to one line of at most [`DETAIL_CHARS`].
    pub fn detail(mut self, detail: Option<impl AsRef<str>>) -> Self {
        self.detail = detail
            .map(|detail| one_line(detail.as_ref(), DETAIL_CHARS))
            .filter(|detail| !detail.is_empty());
        self
    }

    pub fn suppressed(mut self) -> Self {
        self.suppress = true;
        self
    }
}

/// The first line of `text`, cut to `at_most` characters with an ellipsis.
pub(crate) fn one_line(text: &str, at_most: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= at_most {
        line.to_owned()
    } else {
        let cut: String = line.chars().take(at_most.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// What an item is: text the agent writes to the person, its thinking, or a tool it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Message,
    Reasoning,
    Tool(ToolKind),
}

/// An item as it opens or closes: what it is, and how it draws itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemShape {
    pub kind: ItemKind,
    pub presentation: Presentation,
}

impl ItemShape {
    /// A text item: a message or a thought.
    pub fn text(kind: ItemKind) -> Self {
        Self {
            kind,
            presentation: Presentation::text(kind),
        }
    }

    /// A tool of `kind`, drawn as `presentation`.
    pub fn tool(kind: ToolKind, presentation: Presentation) -> Self {
        Self {
            kind: ItemKind::Tool(kind),
            presentation,
        }
    }
}

/// How an item ended. An item that did not run to its end says why: the person refused it, or
/// it was stopped (the turn was interrupted or ended around it). Each is drawn as itself, never
/// with the verb of work that was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
    /// The person refused it when asked.
    Declined,
    /// It was cut off before it ended: an interrupt, or the turn ending around it.
    Stopped,
}

/// A run of an agent's program: one session's assembler, minted unique in Studio. An
/// interaction of one run is never answered in another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Generation(pub u64);

/// What an approval or a question is, for good: the run of the program that asked it, the turn
/// it was asked in, the program's own id for the request (opaque, never parsed), and for one of
/// several questions of a request, its place among them. A decision names the interaction it
/// answers, so it answers that one or none: a stale one is refused by the panel, by the
/// session, and by the protocol (review of PR #232, round 2, findings 2 and 14).
///
/// `instance` is unique in Studio for each interaction presented, stamped by the assembler: two
/// cards are never the same card, even when a program reuses a request id after settling it.
/// The panel names every control of a card by it, so a press begun on one card can never be
/// completed on the card that replaces it (third review of PR #232, finding 2).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InteractionId {
    pub generation: Generation,
    pub turn: Option<TurnId>,
    pub request: String,
    pub index: usize,
    pub instance: u64,
}

impl InteractionId {
    /// The program's request `request`, question `index` of it (0 for an approval), as a
    /// protocol names it; the assembler adds the run, the turn and the instance when it passes.
    pub fn of_program(request: impl Into<String>, index: usize) -> Self {
        Self {
            generation: Generation(0),
            turn: None,
            request: request.into(),
            index,
            instance: 0,
        }
    }

    /// A new instance, never given before in this Studio.
    pub fn next_instance() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// Whether `other` names the same request and question as the program sees it.
    pub fn same_request(&self, other: &InteractionId) -> bool {
        self.request == other.request && self.index == other.index
    }
}

/// How a file is changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChangeKind {
    /// A new file.
    Add,
    /// The file is removed.
    Delete,
    /// Lines of the file change; with `move_to`, it is also moved there.
    Update { move_to: Option<String> },
    /// The whole file is written: made, or replaced if it is there.
    Write,
}

/// One file an approval changes, with every line of the change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub kind: FileChangeKind,
    /// The change, a line per line: `-` removed, `+` added, `@@` a part of it.
    pub diff: String,
    /// It replaces every match of what it removes, not the first.
    pub every_match: bool,
}

/// How a notebook's cell is edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotebookMode {
    Replace,
    Insert,
    Delete,
}

/// What a notebook's cell holds, which an edit may set or change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellType {
    Code,
    Markdown,
}

/// What an approval would do, decoded by the protocol into a kind of operation that holds
/// every field needed to explain its effect. A request that cannot be decoded into one, or
/// lacks one of its fields, is refused by its protocol with why, never shown to be allowed
/// (round 2, finding 3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    /// A shell command, whole, and the folder it starts in. With `may_move`, the agent's shell
    /// keeps its folder between commands, so a command may run where an earlier one moved.
    /// `environment` names the environment it runs in when the program has more than its own.
    Command {
        command: String,
        cwd: String,
        may_move: bool,
        environment: Option<String>,
    },
    /// Changes to files, each whole.
    Files { changes: Vec<FileChange> },
    /// One cell of a notebook; `cell_type` is what the cell will hold, when the edit sets it.
    Notebook {
        path: String,
        cell: Option<String>,
        mode: NotebookMode,
        cell_type: Option<CellType>,
        source: String,
    },
    /// Network access to one destination, for a command; `offered` lists the decisions the
    /// program offered beyond allowing it once and denying it, which Studio does not offer.
    Network {
        host: String,
        protocol: String,
        command: Option<String>,
        cwd: Option<String>,
        environment: Option<String>,
        offered: Vec<String>,
    },
    /// A plan the agent made, in markdown, to carry out once the person approves it; it keeps
    /// planning when they reject it.
    Plan { plan: String },
    /// Any other tool, named, with its whole input.
    Tool { name: String, input: String },
}

impl Operation {
    /// The kind of work, for its icon and its keys.
    pub fn kind(&self) -> ApprovalKind {
        match self {
            Operation::Command { .. } | Operation::Network { .. } => ApprovalKind::Command,
            Operation::Files { .. } | Operation::Notebook { .. } => ApprovalKind::Edit,
            Operation::Plan { .. } | Operation::Tool { .. } => ApprovalKind::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalKind {
    Command,
    Edit,
    Other,
}

/// What the program waits on the person to allow: the operation, decoded whole, and the
/// interaction a decision names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub id: InteractionId,
    /// The item it holds, when the agent names one the assembler has seen.
    pub item: Option<ItemId>,
    pub title: String,
    pub reason: Option<String>,
    pub operation: Operation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub detail: Option<String>,
}

/// How a question is answered: one of its options, or any number of them when it takes
/// several, and the person's own words where it takes them. A question asking for a secret is
/// refused by its protocol with why: the panel cannot show that faithfully yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnswerShape {
    /// It takes the person's own words, besides any option.
    pub words: bool,
    /// It takes any number of its options at once ([`Answer::Options`]), not one.
    pub several: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub id: InteractionId,
    pub header: Option<String>,
    pub prompt: String,
    pub options: Vec<QuestionOption>,
    pub shape: AnswerShape,
    /// Its place among the questions of one request ("2 of 3"), when there are several.
    pub place: Option<(usize, usize)>,
}

impl Question {
    /// What `answer` chose of this question, in the order of its options, then the person's
    /// words: empty when it was skipped, `None` when this question does not take that answer
    /// (an option it lacks, words it does not take, one option of a question that takes
    /// several or several of one that takes one, an option twice, or nothing picked).
    pub fn chosen(&self, answer: &Answer) -> Option<Vec<String>> {
        let label = |index: &usize| self.options.get(*index).map(|option| option.label.clone());
        match answer {
            Answer::Option(index) if !self.shape.several => Some(vec![label(index)?]),
            Answer::Text(words) if self.shape.words && !self.shape.several => {
                Some(vec![words.clone()])
            }
            Answer::Options { picked, words } if self.shape.several => {
                let mut sorted = picked.clone();
                sorted.sort_unstable();
                sorted.dedup();
                let words = words.as_ref().filter(|words| !words.trim().is_empty());
                if sorted.len() != picked.len() || (words.is_some() && !self.shape.words) {
                    return None;
                }
                let mut chosen = sorted.iter().map(label).collect::<Option<Vec<_>>>()?;
                chosen.extend(words.cloned());
                (!chosen.is_empty()).then_some(chosen)
            }
            Answer::Skip => Some(Vec::new()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUsage {
    pub used: u64,
    pub window: u64,
}

impl ContextUsage {
    pub fn fraction(self) -> f32 {
        if self.window == 0 {
            return 0.;
        }
        (self.used as f64 / self.window as f64).clamp(0., 1.) as f32
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    Done,
    Interrupted,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    Ready {
        model: Option<String>,
    },
    /// The session took the person's message; this turn carries it.
    TurnAccepted {
        turn: TurnId,
    },
    /// The agent's program said it read the message.
    TurnDispatched {
        turn: TurnId,
    },
    /// The agent began work on it.
    TurnStarted {
        turn: TurnId,
    },
    /// An accepted turn has waited this long without starting (the watchdog). Said once per
    /// turn; the turn stays live, so the person can stop it.
    TurnStalled {
        turn: TurnId,
        waited: Duration,
    },
    /// The turn is over, from any state: a turn stopped before it started ends too.
    TurnEnded {
        turn: TurnId,
        end: TurnEnd,
    },
    ItemStarted {
        turn: TurnId,
        item: ItemId,
        shape: ItemShape,
    },
    /// Text into a message or a thought, or output into a tool call.
    ItemDelta {
        item: ItemId,
        text: String,
    },
    /// It ended, drawn as `presentation` from now on (what its close carried, else what its
    /// open did).
    ItemFinished {
        item: ItemId,
        outcome: Outcome,
        presentation: Presentation,
        summary: Option<String>,
        /// Its whole text or output, when the program said it: it replaces what streamed.
        content: Option<String>,
    },
    /// The program named its own conversation, which a later start may resume; `resumed` says
    /// whether it continues the one it was asked to (else the agent remembers nothing before).
    Conversation {
        id: String,
        resumed: bool,
    },
    ApprovalRequested(Approval),
    QuestionAsked(Question),
    /// The approval or question `id` no longer waits on the person: its turn ended, or the
    /// program settled it.
    Resolved {
        id: InteractionId,
    },
    Usage(ContextUsage),
    Notice(String),
    /// The program has ended; no more events will come. A turn it left live has ended first,
    /// with the error, which then is not repeated here.
    Exited {
        error: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Allow what was shown, once. There is no lasting grant: a request is allowed only as
    /// the person saw it (finding 4 of PR #232's review).
    Allow,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// One option, of a question that takes one.
    Option(usize),
    /// The person's own words instead, of a question that takes one and words.
    Text(String),
    /// Every option picked, and the person's own words where it takes them, of a question that
    /// takes several ([`AnswerShape::several`]).
    Options {
        picked: Vec<usize>,
        words: Option<String>,
    },
    Skip,
}

/// Something the person asks of the agent besides a message ([`crate::Session::say`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// The person decides the approval `approval` names, and no other.
    Decide {
        approval: InteractionId,
        decision: Decision,
    },
    /// The person answers the question `question` names, and no other.
    Answer {
        question: InteractionId,
        answer: Answer,
    },
    Interrupt,
}
