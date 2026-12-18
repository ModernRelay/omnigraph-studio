//! Which models an agent's program offers, as the program itself says, and how a chosen model
//! and effort reach it.
//!
//! A provider's row says how its program is asked ([`Models::ask`]: the arguments that start it
//! as a launch does, and its dialect), how a chosen model and effort are passed
//! ([`Models::model`], [`Models::effort`]: an argument, or a field of the conversation's or the
//! turn's start), and the list Studio offers when the program cannot say ([`Models::fallback`]).
//! Nothing here names a provider.
//!
//! Asking is a brief conversation with the program, run as [`crate::detect`]'s probes are: on
//! the PATH and with the environment a launch builds, under a supervisor of its own, contained as
//! an agent is, ended once it has answered or after [`PROBE_WITHIN`]. It sends no message, so no
//! turn runs and nothing is spent. Run it off the main thread.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::detect::{PROBE_WITHIN, Unwaited, let_go, wait_for};
use crate::lines::{Line, lines};
use crate::{Access, ProviderId, ProviderInfo, path, supervise};

/// The most models kept of one answer, and of one model's efforts: far above what either agent
/// offers (Codex 0.170.0 lists 11, Claude Code 2.1.328 5).
const MOST_MODELS: usize = 200;
const MOST_EFFORTS: usize = 16;
/// The most pages of a paged answer read.
pub(crate) const MOST_PAGES: usize = 8;
/// The most characters kept of a name or a description.
const MOST_CHARS: usize = 200;
/// The longest line of the program's answer read: Claude Code's carries its commands too.
const ANSWER_LINE: usize = 4 * 1024 * 1024;

/// One reasoning effort a model offers: its id, as it is passed back, and what the program says
/// of it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Effort {
    pub id: String,
    pub about: Option<String>,
}

/// One model a program offers: its id, as it is passed back; its name and what the program says
/// of it; and the efforts it offers, with its default where the program names one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub about: Option<String>,
    pub efforts: Vec<Effort>,
    pub default_effort: Option<String>,
}

/// What a program offers: the model it runs when none is chosen, where it says, and every model
/// it may be told to run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Offered {
    pub default: Option<Model>,
    pub models: Vec<Model>,
}

impl Offered {
    /// The list Studio offers for `provider` when its program does not say: its row's.
    pub fn fallback(provider: &ProviderInfo) -> Self {
        Self {
            default: None,
            models: provider
                .models
                .fallback
                .iter()
                .map(|model| Model {
                    id: model.id.to_owned(),
                    label: model.label.to_owned(),
                    about: None,
                    efforts: Vec::new(),
                    default_effort: None,
                })
                .collect(),
        }
    }

    /// The model `chosen` names (`None`: the program's default), if the program said what it is.
    pub fn model(&self, chosen: Option<&str>) -> Option<&Model> {
        match chosen {
            None => self.default.as_ref(),
            Some(id) => self.models.iter().find(|model| model.id == id),
        }
    }
}

/// A model of a provider's fallback list: its id, as it is passed, and its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FallbackModel {
    pub id: &'static str,
    pub label: &'static str,
}

/// Where a chosen value goes in a conversation's start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The request that makes or resumes the conversation (Codex's `thread/start`).
    Thread,
    /// Each turn's start (Codex's `turn/start`).
    Turn,
}

/// How a chosen value (a model, an effort) reaches the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    /// As an argument it starts with, followed by the value: `--model opus`.
    Arg(&'static str),
    /// As a field of a request's parameters.
    Field(Stage, &'static str),
}

impl Pass {
    /// `value` as the arguments that pass it at launch; none for a field, or for no value.
    pub(crate) fn args(self, value: Option<&str>) -> Vec<String> {
        match (self, value) {
            (Pass::Arg(flag), Some(value)) => vec![flag.to_owned(), value.to_owned()],
            _ => Vec::new(),
        }
    }

    /// Puts `value` into the parameters of a request at `stage`, when it is passed there.
    pub(crate) fn field(self, stage: Stage, value: Option<&str>, params: &mut Value) {
        if let (Pass::Field(at, field), Some(value)) = (self, value)
            && at == stage
        {
            params[field] = Value::from(value);
        }
    }
}

/// How a provider's program is asked which models it has: the arguments that start it for the
/// access a launch would have, and its dialect.
pub(crate) struct Query {
    pub args: Vec<String>,
    pub dialect: Box<dyn Dialect>,
}

/// A program's side of being asked which models it has.
pub(crate) trait Dialect: Send {
    /// What is written to it first.
    fn start(&mut self) -> Vec<Value>;
    /// One line it wrote: wait for more, write more, or its answer.
    fn line(&mut self, line: &Value) -> Step;
}

pub(crate) enum Step {
    Wait,
    Write(Vec<Value>),
    Done(Result<Offered, String>),
}

/// What a provider's row says of its models.
#[derive(Clone, Copy)]
pub struct Models {
    /// What Studio offers when the program does not say which models it has.
    pub fallback: &'static [FallbackModel],
    /// How a chosen model is passed.
    pub model: Pass,
    /// How a chosen effort is passed.
    pub effort: Pass,
    /// How the program is asked which models it has, for the access a launch would have; `None`
    /// for a program that cannot say.
    pub(crate) ask: Option<fn(Access) -> Query>,
}

impl Models {
    /// The arguments that pass `model` and `effort` at launch, as the row says.
    pub(crate) fn args(&self, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
        [(self.model, model), (self.effort, effort)]
            .into_iter()
            .flat_map(|(pass, value)| pass.args(value))
            .collect()
    }

    /// Puts `model` and `effort` into the parameters of a request at `stage`, as the row says.
    pub(crate) fn fields(
        &self,
        stage: Stage,
        model: Option<&str>,
        effort: Option<&str>,
        params: &mut Value,
    ) {
        for (pass, value) in [(self.model, model), (self.effort, effort)] {
            pass.field(stage, value, params);
        }
    }
}

/// What Studio says when it could not ask a program which models it has.
const UNREAD_PATH: &str = "Studio could not read the PATH a launch runs with.";
const NOT_FOUND: &str = "Studio did not find its program.";
const NO_QUESTION: &str = "Studio has no way to ask it.";
const NO_ANSWER: &str = "It did not answer in time.";
const ENDED: &str = "It ended without answering.";

/// What Studio says of a question it stopped asking: local agents were turned off.
pub(crate) const STOPPED: &str = "Studio stopped asking: local agents were turned off.";

/// Asks `id`'s program, now and blocking, which models it offers, as it would run in `folder`
/// (its working folder when that is made already; else a temporary one) with `access`. Run it
/// off the main thread. Once `stopped` says so, the program is ended and nothing more is
/// started (fourth review of PR #232, finding 4).
pub fn ask(
    id: ProviderId,
    folder: Option<&Path>,
    access: Access,
    stopped: &dyn Fn() -> bool,
) -> Result<Offered, String> {
    let provider = id.info();
    let query = provider.models.ask.ok_or(NO_QUESTION)?(access);
    if stopped() {
        return Err(STOPPED.to_owned());
    }
    let search = path::agent_path(stopped).ok_or(if stopped() { STOPPED } else { UNREAD_PATH })?;
    let program = path::locate(provider.program, &search).ok_or(NOT_FOUND)?;
    let mut env = crate::env::built(provider.env, std::env::vars_os(), &[]);
    env.insert(OsString::from("PATH"), search);
    let cwd = folder
        .filter(|folder| folder.is_dir())
        .map_or_else(std::env::temp_dir, Path::to_owned);
    converse(&program, query, &env, &cwd, PROBE_WITHIN, stopped)
}

/// Runs `program` as `query` says, with `env` in `cwd`, and has its dialect's conversation with
/// it, for at most `within`; the program is ended once it has answered, or in any case.
pub(crate) fn converse(
    program: &Path,
    query: Query,
    env: &BTreeMap<OsString, OsString>,
    cwd: &Path,
    within: Duration,
    stopped: &dyn Fn() -> bool,
) -> Result<Offered, String> {
    let deadline = Instant::now() + within;
    let unwaited = |why: Unwaited| match why {
        Unwaited::Late => NO_ANSWER.to_owned(),
        Unwaited::Stopped => STOPPED.to_owned(),
        Unwaited::Gone => ENDED.to_owned(),
    };
    let Query { args, mut dialect } = query;
    let (program, env, cwd): (PathBuf, _, PathBuf) =
        (program.to_owned(), env.clone(), cwd.to_owned());
    let (to_program, written) = mpsc::channel::<String>();
    let supervised = supervise::supervise(
        move |_| {
            Ok(supervise::Invocation {
                program: program.into(),
                args: args.into_iter().map(OsString::from).collect(),
                cwd: Some(cwd),
                env,
            })
        },
        written,
    )
    .map_err(|error| error.0)?;
    let stop = supervised.tree.stop.clone();
    let answer = (|| {
        let started = wait_for(&supervised.started, deadline, stopped).map_err(|why| {
            match supervised.exit.try_recv() {
                Ok(supervise::Exit::NotStarted(not)) if why != Unwaited::Stopped => not,
                _ => unwaited(why),
            }
        })?;
        // What it says on its error stream is read and let go, so it never waits to write it.
        let_go(started.stderr).map_err(|error| error.to_string())?;
        let (line_tx, read) = mpsc::channel();
        let stdout = started.stdout;
        std::thread::Builder::new()
            .name("agent-models-output".into())
            .spawn(move || {
                for line in lines(stdout, ANSWER_LINE) {
                    if line_tx.send(line).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        let write = |values: Vec<Value>| {
            for value in values {
                to_program.send(value.to_string()).ok();
            }
        };
        write(dialect.start());
        loop {
            let line = match wait_for(&read, deadline, stopped) {
                Ok(Line::Text(line)) => line,
                Ok(Line::TooLong(bytes)) => {
                    return Err(format!(
                        "It wrote a line of {bytes} bytes, too long to read."
                    ));
                }
                Err(why) => return Err(unwaited(why)),
            };
            // A line that is not JSON (a banner, a warning) says nothing of the answer.
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match dialect.line(&value) {
                Step::Wait => {}
                Step::Write(values) => write(values),
                Step::Done(answer) => return answer,
            }
        }
    })();
    stop.now(Duration::ZERO);
    answer
}

/// `text`, trimmed, at most [`MOST_CHARS`] characters; `None` when empty.
pub(crate) fn bounded(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    (!text.is_empty()).then(|| text.chars().take(MOST_CHARS).collect())
}

/// A model as a program's answer gives it, bounded: `None` when it names no id.
pub(crate) fn model(
    id: Option<&str>,
    label: Option<&str>,
    about: Option<&str>,
    efforts: impl Iterator<Item = Effort>,
    default_effort: Option<&str>,
) -> Option<Model> {
    let id = bounded(id)?;
    Some(Model {
        label: bounded(label).unwrap_or_else(|| id.clone()),
        id,
        about: bounded(about),
        efforts: efforts.take(MOST_EFFORTS).collect(),
        default_effort: bounded(default_effort),
    })
}

/// Keeps a program's models within [`MOST_MODELS`], each id once, the first kept.
pub(crate) fn keep(models: &mut Vec<Model>, more: impl IntoIterator<Item = Model>) {
    for model in more {
        if models.len() >= MOST_MODELS {
            return;
        }
        if !models.iter().any(|kept| kept.id == model.id) {
            models.push(model);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::PROVIDERS;

    /// A stand-in for a program that answers each line it is given from `replies`: the first
    /// whose pattern the line contains, written whole. Lines that match nothing are not answered.
    fn stand_in(replies: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let mut cases = String::new();
        for (index, (pattern, reply)) in replies.iter().enumerate() {
            let file = dir.path().join(format!("reply-{index}.json"));
            std::fs::write(&file, format!("{reply}\n")).unwrap();
            cases.push_str(&format!("    *'{pattern}'*) cat '{}' ;;\n", file.display()));
        }
        let script = dir.path().join("program");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho 'a banner, not JSON'\nwhile read -r line; do\n  case \"$line\" in\n{cases}    *) ;;\n  esac\ndone\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, script)
    }

    fn ask_stand_in(id: ProviderId, replies: &[(&str, &str)]) -> Result<Offered, String> {
        ask_within(id, replies, Duration::from_secs(5))
    }

    fn ask_within(
        id: ProviderId,
        replies: &[(&str, &str)],
        within: Duration,
    ) -> Result<Offered, String> {
        let (_dir, program) = stand_in(replies);
        let query = (id.info().models.ask.unwrap())(Access::Ask);
        let env = BTreeMap::from([(OsString::from("PATH"), OsString::from("/bin:/usr/bin"))]);
        converse(
            &program,
            query,
            &env,
            &std::env::temp_dir(),
            within,
            &|| false,
        )
    }

    /// Codex's answer to `model/list`, as codex-cli 0.170.0's app server gave it (two of its
    /// models, whole), and Claude Code's to `initialize`, as 2.1.328 gave it (its models).
    const CODEX_MODELS: &str = include_str!("../fixtures/codex-model-list.json");
    const CLAUDE_INITIALIZE: &str = include_str!("../fixtures/claude-initialize.json");

    /// Codex's models are read from its `model/list` answer, with each model's efforts and their
    /// descriptions, its default effort, and the model it runs by default; hidden ones are not
    /// offered.
    #[test]
    fn codex_says_its_models_and_their_efforts() {
        let offered = ask_stand_in(
            ProviderId::Codex,
            &[
                ("\"initialize\"", r#"{"id":1,"result":{"userAgent":"x"}}"#),
                ("\"model/list\"", CODEX_MODELS),
            ],
        )
        .unwrap();
        let ids: Vec<&str> = offered.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            ["gpt-6.2-sol", "gpt-5.5"],
            "the hidden one is left out"
        );
        let sol = &offered.models[0];
        assert_eq!(sol.label, "GPT-6.2-Sol");
        assert_eq!(
            sol.about.as_deref(),
            Some("Fast, go-to model for coding and everyday work.")
        );
        let efforts: Vec<&str> = sol.efforts.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(efforts, ["low", "medium", "high", "xhigh", "max", "ultra"]);
        assert_eq!(
            sol.efforts[0].about.as_deref(),
            Some("Fast responses with lighter reasoning")
        );
        assert_eq!(sol.default_effort.as_deref(), Some("low"));
        assert_eq!(offered.default.as_ref(), Some(sol), "isDefault");
        assert_eq!(offered.model(None), Some(sol));
        assert_eq!(
            offered.model(Some("gpt-5.5")).unwrap().default_effort,
            Some("medium".into())
        );
    }

    /// A paged answer is read page by page, with the cursor it gave, up to [`MOST_PAGES`].
    #[test]
    fn codex_is_asked_for_every_page() {
        let first = r#"{"id":2,"result":{"data":[{"model":"a","displayName":"A","hidden":false,"supportedReasoningEfforts":[],"defaultReasoningEffort":"low","isDefault":true}],"nextCursor":"page-2"}}"#;
        let second = r#"{"id":3,"result":{"data":[{"model":"b","displayName":"B","hidden":false,"supportedReasoningEfforts":[],"defaultReasoningEffort":"low","isDefault":false}],"nextCursor":null}}"#;
        let offered = ask_stand_in(
            ProviderId::Codex,
            &[
                ("\"initialize\"", r#"{"id":1,"result":{}}"#),
                ("\"page-2\"", second),
                ("\"model/list\"", first),
            ],
        )
        .unwrap();
        let ids: Vec<&str> = offered.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
    }

    /// Claude Code's models are read from its answer to `initialize`: its `default` entry is the
    /// model it runs when none is chosen, and each model's effort levels are its efforts.
    #[test]
    fn claude_code_says_its_models_and_their_efforts() {
        let offered = ask_stand_in(
            ProviderId::ClaudeCode,
            &[("\"initialize\"", CLAUDE_INITIALIZE)],
        )
        .unwrap();
        let ids: Vec<&str> = offered.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["sonnet", "fable", "opus", "haiku"]);
        let default = offered.default.as_ref().unwrap();
        assert_eq!(default.id, "default");
        assert_eq!(
            default.about.as_deref(),
            Some("Sonnet 5.5 · Efficient for routine tasks")
        );
        let opus = offered.model(Some("opus")).unwrap();
        assert_eq!(opus.label, "Opus");
        let efforts: Vec<&str> = opus.efforts.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(efforts, ["low", "medium", "high", "xhigh", "max"]);
        assert_eq!(opus.default_effort, None, "Claude Code names none");
    }

    /// A program that refuses, answers without models, says nothing or is not there gives no
    /// list, and why: the panel then offers its row's.
    #[test]
    fn a_program_that_does_not_say_gives_no_list() {
        let refused = ask_stand_in(
            ProviderId::Codex,
            &[
                ("\"initialize\"", r#"{"id":1,"result":{}}"#),
                (
                    "\"model/list\"",
                    r#"{"id":2,"error":{"code":-32601,"message":"unknown method"}}"#,
                ),
            ],
        );
        assert_eq!(refused, Err("unknown method".to_owned()));
        let empty = ask_stand_in(
            ProviderId::ClaudeCode,
            &[(
                "\"initialize\"",
                r#"{"type":"control_response","response":{"subtype":"success","request_id":"studio-models","response":{}}}"#,
            )],
        );
        assert!(empty.is_err(), "{empty:?}");
        for provider in PROVIDERS {
            let silent = ask_within(provider.id, &[], Duration::from_millis(500));
            assert_eq!(silent, Err(NO_ANSWER.to_owned()), "{}", provider.label);
        }
        let missing = converse(
            Path::new("/no/such/program"),
            (ProviderId::Codex.info().models.ask.unwrap())(Access::Ask),
            &BTreeMap::new(),
            &std::env::temp_dir(),
            Duration::from_secs(5),
            &|| false,
        );
        assert!(missing.is_err(), "{missing:?}");
    }

    /// Fourth review of PR #232, finding 4: a program asked which models it has is ended as
    /// soon as local agents are turned off, not when its time is up.
    #[test]
    fn a_stopped_question_ends_its_program() {
        let (_dir, program) = stand_in(&[]);
        let began = Instant::now();
        let asked = converse(
            &program,
            (ProviderId::Codex.info().models.ask.unwrap())(Access::Ask),
            &BTreeMap::from([(OsString::from("PATH"), OsString::from("/bin:/usr/bin"))]),
            &std::env::temp_dir(),
            Duration::from_secs(30),
            &move || began.elapsed() > Duration::from_millis(300),
        );
        assert_eq!(asked, Err(STOPPED.to_owned()));
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(
            ask(ProviderId::Codex, None, Access::Ask, &|| true),
            Err(STOPPED.to_owned()),
            "nothing starts"
        );
    }

    /// A chosen model and effort reach each program as its row says: Claude Code's as arguments,
    /// Codex's model with its thread and its effort with each turn.
    #[test]
    fn a_choice_is_passed_as_the_row_says() {
        let claude = &ProviderId::ClaudeCode.info().models;
        assert_eq!(
            claude.args(Some("opus"), Some("high")),
            ["--model", "opus", "--effort", "high"]
        );
        assert!(claude.args(None, None).is_empty());
        let codex = &ProviderId::Codex.info().models;
        assert!(codex.args(Some("gpt-5.5"), Some("high")).is_empty());
        let mut thread = serde_json::json!({});
        codex.fields(Stage::Thread, Some("gpt-5.5"), Some("high"), &mut thread);
        assert_eq!(thread, serde_json::json!({"model": "gpt-5.5"}));
        let mut turn = serde_json::json!({});
        codex.fields(Stage::Turn, Some("gpt-5.5"), Some("high"), &mut turn);
        assert_eq!(turn, serde_json::json!({"effort": "high"}));
    }
}
