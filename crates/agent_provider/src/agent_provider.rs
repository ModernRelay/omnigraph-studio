//! A local coding agent as a stream of events (prototype, spec 056): one conversation with
//! Claude Code or Codex, run as a child process on this computer, or a scripted stand-in that
//! plays a realistic conversation without either installed or signed in.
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
mod codex;
#[cfg(windows)]
mod create_process;
mod delta;
mod demo;
mod detect;
mod env;
mod event;
mod lines;
mod models;
mod path;
mod process;
mod questions;
mod record;
mod replay;
mod session;
mod supervise;

pub use assembler::{Action, Assembler, Program, STALL_AFTER, TurnState, Violation};
pub use budget::{BUDGET, Budget};
pub use clock::{Clock, SystemClock};
pub use delta::Delta;
pub use demo::{DEMO_PROMPT, DemoProvider, demo_recordings};
pub use detect::{Detect, Found, Version, detect};
pub use event::{
    AgentEvent, Answer, AnswerShape, Approval, ApprovalKind, CellType, Command, ContextUsage,
    DETAIL_CHARS, Decision, FileChange, FileChangeKind, Generation, InteractionId, ItemId,
    ItemKind, ItemShape, Label, NotebookMode, Operation, Outcome, Presentation, Question,
    QuestionOption, RequestId, ToolKind, TurnEnd, TurnId, glyph,
};
pub use models::{Effort, FallbackModel, Model, Models, Offered, Pass, Stage, ask as ask_models};
pub use record::{
    Direction, Entry, Flag, Origin, RECORD_DIR, Recording, RecordingState, RecordingStatus,
    describe, recording_dir, scan,
};
pub use replay::{Matching, ReplayProvider, Verdict};
pub use session::Session;
pub use supervise::{live_supported, shutdown_all};

use std::path::PathBuf;

/// Which agent a conversation runs, as the header's switcher lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProviderId {
    ClaudeCode,
    Codex,
}

/// What the agent may do without asking the person, as the panel offers it. A session starts
/// with [`Access::Ask`], whatever another session had (finding 2 of PR #232's review).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Access {
    #[default]
    Ask,
    Full,
}

impl Access {
    pub const ALL: [Access; 2] = [Access::Ask, Access::Full];

    pub fn label(self) -> &'static str {
        match self {
            Access::Ask => "Ask first",
            Access::Full => "Full access",
        }
    }
}

/// How a provider's program is told, at launch, what it may do: the arguments it starts with,
/// or the settings of the conversation it makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Arguments its program starts with (Claude Code).
    Args(&'static [&'static str]),
    /// Its conversation's approval policy and sandbox (Codex's `thread/start`).
    Thread {
        approval: &'static str,
        sandbox: &'static str,
    },
}

/// One access as a provider enforces it: what its program is told at launch, and what that
/// leaves to the person, in the words the panel shows. Set at launch, never inferred from how
/// Studio answers: the program itself decides what to ask, so it is told (finding 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub access: Access,
    pub launch: Launch,
    /// What the access leaves to the person, in one short sentence: the access pill's tooltip
    /// and the access menu's row say it. Never more reassuring than [`Self::details`].
    pub summary: &'static str,
    /// The rest of it, behind a Details disclosure: every exception to the summary (what runs
    /// without asking) and where the agent can act.
    pub details: &'static str,
}

/// The most words a policy's summary takes: it is a tooltip, one short sentence.
pub const SUMMARY_WORDS: usize = 12;

/// What a provider is, as data: its name, its program, and how it offers models.
pub struct ProviderInfo {
    pub id: ProviderId,
    pub label: &'static str,
    pub program: &'static str,
    /// How its program says which models it offers, how a choice is passed, and what Studio
    /// offers when it does not say.
    pub models: Models,
    /// The size of the model's context window when the agent does not report one.
    pub context_window: u64,
    /// The variables of Studio's environment its program may read besides the ones every
    /// program may (`env::BASE`): its configuration folder and its credentials. Nothing else of
    /// Studio's environment reaches it (finding 1 of PR #232's review).
    pub env: &'static [&'static str],
    /// Which of [`Self::env`] are its credentials: a secret's name may be listed only here, for
    /// the provider it belongs to.
    pub credentials: &'static [&'static str],
    /// Each access, as this provider enforces it: one row per [`Access`] (a test checks).
    pub policies: &'static [Policy],
    /// How Studio tells whether its program is here and usable ([`detect`]).
    pub detect: Detect,
}

impl ProviderInfo {
    /// How this provider enforces `access`.
    pub fn policy(&self, access: Access) -> &'static Policy {
        self.policies
            .iter()
            .find(|policy| policy.access == access)
            .expect("every provider has a row for every access")
    }
}

pub const PROVIDERS: &[ProviderInfo] = &[
    ProviderInfo {
        id: ProviderId::ClaudeCode,
        label: "Claude Code",
        program: "claude",
        models: Models {
            // Its own aliases for the latest of each family (`claude --help`, 2.1.328).
            fallback: &[
                FallbackModel {
                    id: "opus",
                    label: "Opus",
                },
                FallbackModel {
                    id: "sonnet",
                    label: "Sonnet",
                },
                FallbackModel {
                    id: "haiku",
                    label: "Haiku",
                },
            ],
            model: Pass::Arg("--model"),
            effort: Pass::Arg("--effort"),
            ask: Some(claude::models_query),
        },
        context_window: 200_000,
        env: &[
            "CLAUDE_CONFIG_DIR",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
        ],
        credentials: &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
        ],
        policies: &[
            Policy {
                access: Access::Ask,
                // Every tool that needs permission asks, and no settings file's rules allow
                // one past the person.
                launch: Launch::Args(&["--permission-mode", "manual", "--setting-sources", ""]),
                // Claude Code's own table for its manual mode (code.claude.com/docs/en/
                // permissions, 2026-12): reads, a built-in set of read-only commands, its plan
                // and memory files and preapproved documentation sites need no approval.
                summary: "Asks before changing files, running most commands or using the web.",
                details: "Without asking, it reads files and runs read-only commands (ls, cat, \
                          grep, git status and the like) in the working folder, writes its own \
                          plan and memory files, and fetches a few documentation sites. Your \
                          Claude Code settings files are not loaded, so their rules let nothing \
                          else past you.",
            },
            Policy {
                access: Access::Full,
                launch: Launch::Args(&["--dangerously-skip-permissions"]),
                summary: "Runs commands, changes files and uses the web without asking.",
                details: "It can act anywhere your user account can.",
            },
        ],
        detect: Detect {
            version: &["--version"],
            // The release its launch flags and stream were checked against (spec 056).
            minimum: Version(2, 1, 328),
            signed_in: Some(&["auth", "status"]),
            sign_in: "claude auth login",
            install: "https://docs.claude.com/en/docs/claude-code/setup",
        },
    },
    ProviderInfo {
        id: ProviderId::Codex,
        label: "Codex",
        program: "codex",
        models: Models {
            fallback: &[],
            // `ThreadStartParams.model` and `TurnStartParams.effort` (codex-cli 0.170.0).
            model: Pass::Field(Stage::Thread, "model"),
            effort: Pass::Field(Stage::Turn, "effort"),
            ask: Some(codex::models_query),
        },
        context_window: 272_000,
        env: &["CODEX_HOME", "OPENAI_BASE_URL", "OPENAI_API_KEY"],
        credentials: &["OPENAI_API_KEY"],
        policies: &[
            Policy {
                access: Access::Ask,
                launch: Launch::Thread {
                    approval: "untrusted",
                    sandbox: "read-only",
                },
                summary: "Asks before changing files or running commands not known to be safe.",
                details: "Its commands run in a read-only sandbox. It reads files without asking.",
            },
            Policy {
                access: Access::Full,
                launch: Launch::Thread {
                    approval: "never",
                    sandbox: "danger-full-access",
                },
                summary: "Runs commands and changes files without asking.",
                details: "There is no sandbox: it can act anywhere your user account can.",
            },
        ],
        detect: Detect {
            version: &["--version"],
            // The app server's protocol Studio reads, and checks its configuration in (spec 056).
            minimum: Version(0, 170, 0),
            signed_in: Some(&["login", "status"]),
            sign_in: "codex login",
            install: "https://github.com/openai/codex",
        },
    },
];

#[cfg(test)]
#[test]
fn every_provider_says_how_it_enforces_every_access() {
    for provider in PROVIDERS {
        for access in Access::ALL {
            let rows = provider
                .policies
                .iter()
                .filter(|policy| policy.access == access)
                .count();
            assert_eq!(rows, 1, "{} {access:?}", provider.label);
        }
    }
}

/// Every access of every provider has a summary and its details (spec 056, text pass of
/// 2026-12-18): the summary one short sentence, which a tooltip can hold, and the details
/// saying more than it, never repeating it.
#[cfg(test)]
#[test]
fn every_policy_has_a_short_summary_and_its_details() {
    for provider in PROVIDERS {
        for policy in provider.policies {
            let at = format!("{} {:?}", provider.label, policy.access);
            let summary = policy.summary;
            let words = summary.split_whitespace().count();
            assert!(
                (1..=SUMMARY_WORDS).contains(&words),
                "{at}: the summary takes {words} words, more than {SUMMARY_WORDS}: {summary}"
            );
            let sentences = summary
                .trim_end_matches('.')
                .split(['.', '!', '?', ':', ';'])
                .count();
            assert!(
                summary.ends_with('.') && sentences == 1,
                "{at}: the summary is one sentence: {summary}"
            );
            assert!(!policy.details.trim().is_empty(), "{at}: it has details");
            assert!(
                !policy.details.contains(summary.trim_end_matches('.')),
                "{at}: the details do not repeat the summary"
            );
        }
    }
}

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
    /// The model chosen, by the id its program gave; `None`: the program's own default.
    pub model: Option<String>,
    /// The effort chosen, by the id its program gave; `None`: the model's own default.
    pub effort: Option<String>,
    /// The folder the agent works in: the session's, the setting's or Studio's own, as the panel
    /// resolved it, never a guess. Canonical: a live program starts only if it still leads
    /// here when it starts (`process::enter`).
    pub cwd: PathBuf,
    /// Whether `cwd` is Studio's own folder, not made yet: the launch that first needs it makes
    /// it, on the supervisor's thread, so a person who never runs an agent never gets one.
    pub make_cwd: bool,
    /// What it may do without asking, which its program is told at launch.
    pub access: Access,
    /// The provider's own conversation to continue (Claude Code's session, Codex's thread), so
    /// the agent remembers what was said before; `None` starts a fresh one. Whether it was
    /// continued is said by [`AgentEvent::Conversation`].
    pub resume: Option<String>,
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

/// The provider that runs `id`'s program on this computer.
pub fn local(id: ProviderId) -> Box<dyn Provider> {
    match id {
        ProviderId::ClaudeCode => Box::new(claude::ClaudeCode),
        ProviderId::Codex => Box::new(codex::Codex),
    }
}
