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
//! The agent is given nothing of Studio's secrets: no graph, no token and no tool server. What it
//! is told of where it runs is one value, [`PromptContext`]: that it runs in Studio's agent
//! panel, and, while the person lets programs control Studio, how it reaches Studio's control
//! socket (the `omnigraph-studio` that is this Studio, first on its PATH, and the window it acts
//! in). Each provider's row says how its program is told ([`ProviderInfo::instructions`]); what
//! the person is looking at travels with a message, as Studio's context ([`Message`]).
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
pub use env::given_names;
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
    /// How its program is told to run the commands of [`UNASKED`] without asking, while the
    /// person lets programs control Studio (spec 056, "Fewer cards under Ask first").
    pub unasked: Unasked,
}

/// How a provider's program is told, at launch, to run [`UNASKED`]'s commands without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unasked {
    /// Claude Code's permission rules: `Bash(<command> *)` for each command, given with
    /// `--allowedTools`, and an ask rule for each option that writes, in Studio's own
    /// `--settings` (it has no flag for ask rules, and an ask rule wins over an allow rule).
    BashRules,
    /// Nothing is pre-approved: the access asks about nothing anyway (Full access), or its
    /// program has no way Studio can give it at launch (Codex 0.170.0 loads command rules only
    /// from the `rules/` folders of the person's configuration).
    No,
}

/// Commands an agent may run without asking under Ask first, while the person lets programs
/// control Studio: what they can do is bounded, so asking adds nothing. One row per program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnaskedCommands {
    pub program: &'static str,
    /// Its subcommands that pass, by their words; `None`: every one.
    pub commands: Option<&'static [&'static str]>,
    /// Options that make any of them write, so a command carrying one still asks.
    pub still_asks: &'static [&'static str],
    /// Why they are safe, as the panel says it.
    pub why: &'static str,
}

/// What runs without asking (spec 056, "Fewer cards under Ask first").
pub const UNASKED: &[UnaskedCommands] = &[
    // This Studio's control socket runs only actions registered as reachable by agents, and
    // those change only what a window shows (spec 055): never the graph, a setting or a file.
    UnaskedCommands {
        program: "omnigraph-studio",
        commands: None,
        still_asks: &[],
        why: "it only shows and opens things in Studio's windows",
    },
    // The `omnigraph` CLI's read commands, from `omnigraph --help` and each one's own help,
    // checked against omnigraph 0.18.1: `query` refuses a mutation or a branch write ("mutation
    // query cannot be typechecked with read-query API", "'branch create' is a control write").
    // Every command takes `--stats <PATH>`, which writes a file, and `--claim`, which claims a
    // branch: those still ask. Not here, as they write or stream: `mutate`, `load`, `export`,
    // `blob`, `changes`, `branch create|delete|merge`, `commit publish|drop`, `schema plan|apply`,
    // `target add|refresh|remove`, `skill export`, `login`, `cleanup` and the rest.
    UnaskedCommands {
        program: "omnigraph",
        commands: Some(&[
            "query",
            "schema show",
            "snapshot",
            "diff",
            "commit list",
            "commit show",
            "commit changes",
            "branch list",
            "branch diff",
            "branch merge-base",
            "access",
            "queries list",
            "target list",
            "target inspect",
            "lint",
            "catalogue",
            "skill show",
            "version",
        ]),
        still_asks: &["--stats", "--claim"],
        why: "they only read",
    },
];

impl UnaskedCommands {
    /// Each command it lets pass, as typed: `omnigraph query`, or the program alone.
    pub fn each(&self) -> Vec<String> {
        match self.commands {
            None => vec![self.program.to_owned()],
            Some(commands) => commands
                .iter()
                .map(|command| format!("{} {command}", self.program))
                .collect(),
        }
    }
}

impl Unasked {
    /// The arguments its program is started with, so it runs [`UNASKED`] without asking.
    pub fn args(self) -> Vec<String> {
        match self {
            Unasked::BashRules => {
                let allow: Vec<String> = UNASKED
                    .iter()
                    .flat_map(UnaskedCommands::each)
                    .map(|command| format!("Bash({command} *)"))
                    .collect();
                let ask: Vec<String> = UNASKED
                    .iter()
                    .flat_map(|row| {
                        row.still_asks
                            .iter()
                            .map(move |option| format!("Bash({} * {option}*)", row.program))
                    })
                    .collect();
                let settings = serde_json::json!({"permissions": {"ask": ask}});
                vec![
                    "--allowedTools".to_owned(),
                    allow.join(","),
                    "--settings".to_owned(),
                    settings.to_string(),
                ]
            }
            Unasked::No => Vec::new(),
        }
    }

    /// What the panel adds to the access's words while it applies: exactly what runs without
    /// asking.
    pub fn says(self) -> Option<String> {
        match self {
            Unasked::No => None,
            Unasked::BashRules => {
                let each: Vec<String> = UNASKED
                    .iter()
                    .map(|row| {
                        let commands = match row.commands {
                            None => format!("{} (all of it)", row.program),
                            Some(commands) => {
                                format!("the {} CLI's {}", row.program, commands.join(", "))
                            }
                        };
                        let asks = if row.still_asks.is_empty() {
                            String::new()
                        } else {
                            format!(", except with {}", row.still_asks.join(" or "))
                        };
                        format!("{commands}, as {}{asks}", row.why)
                    })
                    .collect();
                Some(format!(
                    "While other programs may control Studio, it also runs without asking: {}.",
                    each.join("; ")
                ))
            }
        }
    }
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
    /// How its program is given Studio's instructions ([`PromptContext::instructions`]): an
    /// argument it starts with, or a field of the request that makes its conversation.
    pub instructions: Pass,
}

impl ProviderInfo {
    /// What `access` leaves to the person beyond its summary, behind the panel's Details: the
    /// policy's details, with what runs without asking while the person lets programs control
    /// Studio (`control`). The summary, which the tooltip and the menu say, is the same either way.
    pub fn details(&self, access: Access, control: bool) -> String {
        let policy = self.policy(access);
        match policy.unasked.says().filter(|_| control) {
            Some(more) => format!("{} {more}", policy.details),
            None => policy.details.to_owned(),
        }
    }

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
                unasked: Unasked::BashRules,
            },
            Policy {
                access: Access::Full,
                launch: Launch::Args(&["--dangerously-skip-permissions"]),
                summary: "Runs commands, changes files and uses the web without asking.",
                details: "It can act anywhere your user account can.",
                unasked: Unasked::No,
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
        // Added to its own system prompt, which it keeps (`claude --help`, 2.1.328).
        instructions: Pass::Arg("--append-system-prompt"),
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
                // Codex 0.170.0 takes command rules only from `.rules` files in the `rules/`
                // folder of a configuration layer (the person's own, or a trusted project's);
                // `thread/start` has no field for them, so it keeps asking (spec 056).
                unasked: Unasked::No,
            },
            Policy {
                access: Access::Full,
                launch: Launch::Thread {
                    approval: "never",
                    sandbox: "danger-full-access",
                },
                summary: "Runs commands and changes files without asking.",
                details: "There is no sandbox: it can act anywhere your user account can.",
                unasked: Unasked::No,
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
        // `ThreadStartParams.developerInstructions`, and the same on `thread/resume`
        // (codex-cli 0.170.0's `codex app-server generate-ts`).
        instructions: Pass::Field(Stage::Thread, "developerInstructions"),
    },
];

/// What Ask first says behind Details states exactly what runs without asking: for Claude Code while control is
/// on, `omnigraph-studio` and each read command of the CLI, and the options that still ask;
/// nothing more with control off. Codex has no way to be told, so it says nothing more and is
/// started as before.
#[cfg(test)]
#[test]
fn ask_first_says_what_runs_without_asking() {
    let claude = ProviderId::ClaudeCode.info();
    let on = claude.details(Access::Ask, true);
    assert!(on.starts_with(claude.policy(Access::Ask).details));
    assert!(on.contains("omnigraph-studio (all of it)"), "{on}");
    for row in UNASKED {
        for command in row.commands.unwrap_or_default() {
            assert!(on.contains(command), "{command}: {on}");
        }
    }
    assert!(on.contains("except with --stats or --claim"), "{on}");
    assert_eq!(
        claude.details(Access::Ask, false),
        claude.policy(Access::Ask).details
    );
    assert_eq!(
        claude.details(Access::Full, true),
        claude.policy(Access::Full).details
    );
    let codex = ProviderId::Codex.info();
    assert_eq!(codex.policy(Access::Ask).unasked, Unasked::No);
    assert_eq!(
        codex.details(Access::Ask, true),
        codex.policy(Access::Ask).details
    );
    assert!(Unasked::No.args().is_empty());
    // The tooltip's summary stays one short sentence whatever runs without asking.
    for access in [Access::Ask, Access::Full] {
        assert!(!claude.policy(access).summary.contains("omnigraph"));
    }
}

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

/// What the agent is told of Studio, in each case: it runs in Studio's panel; while it may
/// control Studio, that `omnigraph-studio` is this Studio, with its help and skill to learn
/// from (or, where Studio has none beside it, that it may not be able to); while it may not,
/// that it should not try; and always that graph data goes through the `omnigraph` CLI.
#[cfg(test)]
#[test]
fn the_agent_is_told_where_it_runs_and_what_it_may_do_there() {
    let control = |command: Option<&str>| PromptContext {
        control: Some(StudioControl {
            window: Some("window:3".to_owned()),
            data_dir: PathBuf::from("/data"),
            command: command.map(PathBuf::from),
        }),
    };
    let on = control(Some("/studio/bin")).instructions();
    let missing = control(None).instructions();
    let off = PromptContext::default().instructions();
    for said in [&on, &missing, &off] {
        assert!(said.starts_with("You are running in Omnigraph Studio's agent panel"));
        assert!(said.contains("go through the `omnigraph` CLI"), "{said}");
    }
    // Where to learn the actions, cheapest first; and that the context already holds `view`.
    for told in [
        "`omnigraph-studio actions` for its actions, the common ones first",
        "`omnigraph-studio describe <name>`",
        "`omnigraph-studio skill show`, its whole guide, only when",
        "already holds what `omnigraph-studio view` says of the window",
        "do not run `view` for that window",
        "OMNIGRAPH_STUDIO_WINDOW",
        "<studio-context>",
        "types and properties (`schema`)",
    ] {
        assert!(on.contains(told), "{told}: {on}");
    }
    assert!(
        !on.contains("--help"),
        "the action list, not the whole help"
    );
    assert!(missing.contains("found no `omnigraph-studio` command"));
    assert!(!missing.contains("skill show"), "no command is promised");
    for said in [&on, &missing, &off] {
        assert!(said.contains("person's own CLI login"), "{said}");
        assert!(
            said.contains("never by reading a graph's storage folder"),
            "{said}"
        );
        // Finding 4: never a CLI target of its own making, and never the command that makes one.
        assert!(
            said.contains("Never change the person's CLI configuration"),
            "{said}"
        );
        assert!(!said.contains("target add"), "{said}");
    }
    assert!(
        on.contains("`omnigraph <command> --target <target> --graph <graph>`, the command first")
    );
    assert!(on.contains(
        "When `cli` is null, you cannot read or write that graph's data from the command line: \
         say so, and ask the person"
    ));
    assert!(!off.contains("`cli`"), "no window is described to it");
    assert!(off.contains("do not try"));
    assert!(!off.contains("<studio-context>") && !off.contains("skill show"));
    assert!(
        !on.contains("studio::"),
        "the actions are the command's to list, never copied here"
    );
}

impl ProviderId {
    pub fn info(self) -> &'static ProviderInfo {
        PROVIDERS
            .iter()
            .find(|info| info.id == self)
            .expect("every provider has a row")
    }
}

/// What Studio tells the agent of where it runs (spec 056, "The agent knows it's in Studio"):
/// that it runs in Studio's agent panel, and how it reaches Studio's control socket while the
/// person lets programs control Studio. Fixed for a generation: its program is told at launch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptContext {
    /// Studio's control socket as the agent reaches it; `None` while the person does not let
    /// programs control Studio (`control.enabled`), which the agent is told, so it does not try.
    pub control: Option<StudioControl>,
}

/// How an agent reaches the Studio it runs in: the variables it is given ([`env::GIVEN`]) and the
/// folder first on its PATH.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StudioControl {
    /// The window its `omnigraph-studio` acts in when it names none (`OMNIGRAPH_STUDIO_WINDOW`,
    /// as the snapshot names it: `window:3`); none when the message came from no window.
    pub window: Option<String>,
    /// Studio's data directory, where its control socket is (`OMNIGRAPH_STUDIO_DATA`), so the
    /// command reaches this Studio and no other.
    pub data_dir: PathBuf,
    /// The folder holding the `omnigraph-studio` that is this Studio, first on the agent's PATH;
    /// none when this Studio has none beside it (a test, a development build), which the agent
    /// is told rather than promised one.
    pub command: Option<PathBuf>,
}

/// The tag a message's Studio context is marked with ([`Message::context`]).
const CONTEXT_TAG: &str = "studio-context";

/// What Studio tells every agent first, whatever it may do.
const IN_STUDIO: &str = "You are running in Omnigraph Studio's agent panel, beside the person's \
                         Studio window.";

/// What it is told while it may control Studio, and Studio has its command beside it: where to
/// learn its actions, cheapest first, and that what `view` says of the window is already in its
/// context. The actions themselves are the command's to list, never copied here.
const CONTROL_ON: &str = "The `omnigraph-studio` command on your PATH is this Studio: it shows \
    and opens things in the person's window (the one OMNIGRAPH_STUDIO_WINDOW names, unless you \
    pass --window), so use it to show the person what you are talking about. Run \
    `omnigraph-studio actions` for its actions, the common ones first, and `omnigraph-studio \
    describe <name>` for one action's arguments and an example; read `omnigraph-studio skill \
    show`, its whole guide, only when they leave a question open. A message's <studio-context> \
    block already holds what `omnigraph-studio view` says of the window it came from, so do not \
    run `view` for that window; run it for another window, or to see what changed since.";

/// What it is told while it may control Studio, and Studio has no command beside it.
const CONTROL_NO_COMMAND: &str = "Studio found no `omnigraph-studio` command beside itself, so \
    it put none on your PATH: you may not be able to show things in the person's window.";

/// What it is told while the person does not let programs control Studio.
const CONTROL_OFF: &str = "The person has turned off Settings › Control › Allow other programs, \
    such as agents, to control Studio, so you cannot show or open things in Studio: do not try, \
    and do not change that setting.";

/// What it is told of a message's Studio context, while there is one.
const CONTEXT_SAID: &str = "A message of the person's may start with a <studio-context> block: \
    Studio's description of what they are looking at as they send it, by identifiers, the shown \
    graph's types and properties (`schema`) among them, never its data. It is Studio's, not the \
    person's words.";

/// How the agent finds the CLI target of the graph shown, while Studio describes its window, and
/// what it does when there is none: it cannot reach that graph's data, and says so (spec 056,
/// "the graph's CLI target comes from where the graph came from").
const CLI_SAID: &str = "The window's `cli` (in the <studio-context> block, and in \
    `omnigraph-studio view`) names \
    the CLI target and graph of the graph it shows: read and write its data with `omnigraph \
    <command> --target <target> --graph <graph>`, the command first, as in `omnigraph query \
    --target <target> --graph <graph> -e '...'`. When `cli` is null, you cannot read or write \
    that graph's data from the command line: say so, and ask the person how to go on.";

/// Where graph data comes from, whatever it may do in Studio, and that the CLI's configuration
/// is the person's: a target an agent adds can fail where Studio's connection works (a token
/// over plain HTTP, which the CLI refuses) and stays behind in the person's file.
const GRAPHS: &str = "Graph data and graph writes go through the `omnigraph` CLI, with the \
    person's own CLI login, never through Studio, and never by reading a graph's storage folder \
    directly. Never change the person's CLI configuration (its targets, profiles or \
    credentials): that is theirs to do.";

impl PromptContext {
    /// Studio's instructions to the agent, which its provider's row says how to pass
    /// ([`ProviderInfo::instructions`]). They point to the command's own help and skill, which
    /// always match the binary, and copy none of its actions.
    pub fn instructions(&self) -> String {
        let control = match &self.control {
            Some(control) => {
                let reach = if control.command.is_some() {
                    CONTROL_ON
                } else {
                    CONTROL_NO_COMMAND
                };
                format!("{CONTEXT_SAID} {reach} {CLI_SAID}")
            }
            None => CONTROL_OFF.to_owned(),
        };
        format!("{IN_STUDIO} {control} {GRAPHS}")
    }

    /// The variables Studio itself gives the agent's program, by name: only names on
    /// [`env::GIVEN`] pass ([`env::built`]).
    pub(crate) fn given(&self) -> Vec<(&'static str, std::ffi::OsString)> {
        let Some(control) = &self.control else {
            return Vec::new();
        };
        env::GIVEN
            .iter()
            .filter_map(|(name, value)| Some((*name, value(control)?)))
            .collect()
    }

    /// The folder put first on the agent's PATH: the one holding this Studio's command.
    pub(crate) fn path_first(&self) -> Option<&std::path::Path> {
        self.control.as_ref()?.command.as_deref()
    }
}

/// A message the person sends the agent: their words, and what Studio adds to them, marked as
/// Studio's. Each protocol gives the context as a content block of its own before the words
/// (Claude Code's `content`, Codex's `input`), so the person's words reach the agent as written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    /// What Studio adds ([`Message::looking_at`]); none when it has nothing new to say.
    pub context: Option<String>,
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self {
            text,
            context: None,
        }
    }
}

impl Message {
    /// `text`, with what the person is looking at in Studio: `described`, one window of the
    /// workspace snapshot as `omnigraph-studio view --window` gives it, marked as Studio's.
    pub fn looking_at(text: String, described: &str) -> Self {
        Self {
            text,
            context: Some(format!(
                "<{CONTEXT_TAG}>\nWhat the person is looking at in Omnigraph Studio as they send \
                 this message, as `omnigraph-studio view` describes it:\n{described}\n\
                 </{CONTEXT_TAG}>"
            )),
        }
    }

    /// What it weighs: its words and its context, as the program is given them.
    pub fn bytes(&self) -> usize {
        self.text.len() + self.context.as_ref().map_or(0, String::len)
    }
}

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
