//! Claude Code over its streaming JSON mode: `claude -p --input-format stream-json
//! --output-format stream-json`, with partial messages for text as it is written, permission
//! prompts asked on the same stream (`--permission-prompt-tool stdio`), and each message it
//! reads echoed back (`--replay-user-messages`), which is when it has the message.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::models;
use crate::process::{self, Out, Protocol, text};
use crate::questions::{Questions, Step};
use crate::{
    AnswerShape, Approval, CellType, Command, ContextUsage, Decision, Delta, FileChange,
    FileChangeKind, InteractionId, ItemKind, ItemShape, Label, NotebookMode, Operation, Outcome,
    Presentation, Provider, ProviderId, Question, QuestionOption, RequestId, Session,
    SessionConfig, StartError, ToolKind, TurnEnd,
};

pub(crate) struct ClaudeCode;

impl Provider for ClaudeCode {
    fn id(&self) -> ProviderId {
        ProviderId::ClaudeCode
    }

    fn start(&self, config: SessionConfig) -> Result<Session, StartError> {
        process::run(
            ProviderId::ClaudeCode.info(),
            &args(&config),
            &config.cwd,
            config.make_cwd,
            &config.context,
            Claude::new(&config),
        )
    }
}

/// The arguments Claude Code starts with: its streaming mode, the model and effort, what it
/// may do without asking ([`crate::Policy`]), and Studio's instructions, where its row says.
fn args(config: &SessionConfig) -> Vec<String> {
    let info = ProviderId::ClaudeCode.info();
    let mut args = launch(config.access);
    // What runs without asking, only while the person lets programs control Studio (spec 056).
    if config.context.control.is_some() {
        args.extend(info.policy(config.access).unasked.args());
    }
    args.extend(
        info.models
            .args(config.model.as_deref(), config.effort.as_deref()),
    );
    args.extend(info.instructions.args(Some(&config.context.instructions())));
    // Its own session, continued, so it remembers the conversation so far.
    if let Some(session) = &config.resume {
        args.extend(["--resume".to_owned(), session.clone()]);
    }
    args
}

/// The arguments every Claude Code start has, whatever it is asked: its streaming mode, and what
/// it may do without asking with `access`, told at launch (finding 2).
fn launch(access: crate::Access) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
        // It echoes each message it reads, marked `isReplay`: the moment it has it.
        "--replay-user-messages",
    ]
    .map(str::to_owned)
    .to_vec();
    if let crate::Launch::Args(launch) = ProviderId::ClaudeCode.info().policy(access).launch {
        args.extend(launch.iter().map(|arg| (*arg).to_owned()));
    }
    args
}

/// How Claude Code is asked which models it has: started as a launch with `access` starts it
/// (which settings it loads can change what it offers), asked `initialize` on its control
/// stream, whose answer lists its models with their effort levels (2.1.328). No message is
/// sent, so no turn runs.
pub(crate) fn models_query(access: crate::Access) -> models::Query {
    models::Query {
        args: launch(access),
        dialect: Box::new(Initialize),
    }
}

/// The id of Studio's `initialize` when it asks for the models.
const MODELS_REQUEST: &str = "studio-models";

/// The model Claude Code runs when none is chosen, as its answer names it.
const DEFAULT_MODEL: &str = "default";

/// Claude Code's side of `initialize`.
struct Initialize;

impl models::Dialect for Initialize {
    fn start(&mut self) -> Vec<Value> {
        vec![json!({
            "type": "control_request",
            "request_id": MODELS_REQUEST,
            "request": {"subtype": "initialize"},
        })]
    }

    fn line(&mut self, line: &Value) -> models::Step {
        let response = line.get("response").unwrap_or(&Value::Null);
        if text(line, "type") != "control_response"
            || text(response, "request_id") != MODELS_REQUEST
        {
            return models::Step::Wait;
        }
        if text(response, "subtype") == "error" {
            return models::Step::Done(Err(models::bounded(Some(text(response, "error")))
                .unwrap_or_else(|| "It refused without saying why.".to_owned())));
        }
        let Some(listed) = response
            .get("response")
            .and_then(|answer| answer.get("models"))
            .and_then(Value::as_array)
        else {
            return models::Step::Done(Err("It gave no models.".to_owned()));
        };
        let mut offered = models::Offered::default();
        let listed = listed.iter().filter_map(|model| {
            let field = |name: &str| model.get(name).and_then(Value::as_str);
            let efforts = model
                .get("supportedEffortLevels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|effort| {
                    Some(models::Effort {
                        id: models::bounded(effort.as_str())?,
                        about: None,
                    })
                });
            models::model(
                field("value"),
                field("displayName"),
                field("description"),
                efforts,
                None,
            )
        });
        let (default, named): (Vec<_>, Vec<_>) =
            listed.partition(|model| model.id == DEFAULT_MODEL);
        offered.default = default.into_iter().next();
        models::keep(&mut offered.models, named);
        models::Step::Done(Ok(offered))
    }
}

/// A permission prompt the program waits on: its request and the tool's input, which an
/// answer sends back.
struct Pending {
    request_id: String,
    /// The tool call it is about.
    tool_id: Option<String>,
    input: Value,
    /// The questions it asks, for `AskUserQuestion`, answered one at a time.
    questions: Option<Questions>,
    /// What its model reads if the person declines it ([`declined`]).
    declined: &'static str,
}

/// The message Claude Code was given and has not finished: written to it, then read, which it
/// says by echoing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Given {
    Written(RequestId),
    Read(RequestId),
}

/// Claude Code's dialect as deltas. It takes a message at any time and has no turn of its
/// own: the session gives it one message at a time ([`crate::assembler::Action`]). It has the
/// message once it echoes it (`isReplay`), or answers it as a command it runs itself
/// ([`READ`]); a turn opens with the first thing it writes after that, and its `result` ends
/// it. Since it is given one message at a time, an echo names the one written: its text is not
/// compared. Text streams are keyed by message and block (`msg_1:0`), tool calls by their id.
#[derive(Default)]
pub(crate) struct Claude {
    /// The session it was started to resume.
    resume: Option<String>,
    /// Whether it has named its session yet.
    named: bool,
    /// The message it was given and has not finished.
    given: Option<Given>,
    /// Turns opened, which scope the keys of what each streams.
    turns: u64,
    in_turn: bool,
    /// The turn's latest message: the one its `result` repeats.
    latest: String,
    /// Whether that message, since the turn's last tool result, gave reply text; if not, the
    /// `result` gives it (third review of PR #232, finding 12).
    replied: bool,
    /// The message being streamed, and the kind of each of its blocks by index.
    message: String,
    messages: u64,
    blocks: HashMap<u64, ItemKind>,
    /// Text blocks streamed and not yet closed by the whole message, in order: the block's
    /// message, index and kind. The whole message closes each with its text (finding 11).
    streamed: Vec<(String, u64, ItemKind)>,
    tools: HashSet<String>,
    /// Each open tool's shape, which its close carries again.
    shapes: HashMap<String, ItemShape>,
    /// What the turn asked the person, which goes with the turn.
    asks: Asks,
    requests: u64,
    /// The folder its shell started in, which a command's approval shows.
    cwd: String,
    /// The model it said it runs, whose entry of a `result`'s `modelUsage` is the session's.
    model: Option<String>,
    /// The context it said it used last, and the window its last `result` reported: the
    /// gauge's window is the program's own report, [`ProviderInfo::context_window`] only until it
    /// makes one.
    ///
    /// [`ProviderInfo::context_window`]: crate::ProviderInfo::context_window
    used: Option<u64>,
    window: Option<u64>,
    /// Studio asked it to stop the turn it has.
    stopping: bool,
}

/// What one turn asked of the person: its waiting requests, and the tool calls they refused.
/// Kept by the turn and dropped when it ends, so an answer that comes after its turn reaches
/// nothing (round 2, finding 14).
#[derive(Default)]
struct Asks {
    pending: HashMap<String, Pending>,
    /// Tool calls the person declined: their error result is a refusal, not a failure.
    declined: HashSet<String>,
}

impl Claude {
    pub(crate) fn new(config: &SessionConfig) -> Self {
        Self {
            cwd: config.cwd.to_string_lossy().into_owned(),
            // The session it was started to resume, which its init then names, or not.
            resume: config.resume.clone(),
            ..Self::default()
        }
    }
}

/// The context window of `model` as a `result` reports it (`modelUsage.<model>.contextWindow`).
/// A result that names other models only (a subagent's) gives the largest window among them:
/// the session's own model is the one with the most room. `None` when it reports none.
fn reported_window(result: &Value, model: Option<&str>) -> Option<u64> {
    let usage = result.get("modelUsage")?.as_object()?;
    let window = |entry: &Value| entry.get("contextWindow").and_then(Value::as_u64);
    model
        .and_then(|model| usage.get(model))
        .and_then(window)
        .or_else(|| usage.values().filter_map(window).max())
        .filter(|window| *window > 0)
}

impl Claude {
    /// The window the gauge measures against: the program's report, else the provider's row.
    fn window(&self) -> u64 {
        self.window
            .unwrap_or(crate::ProviderId::ClaudeCode.info().context_window)
    }
}

impl Protocol for Claude {
    fn start(&mut self, out: &Out) {
        // It reads a message as soon as it runs.
        out.emit(Delta::Accepting);
    }

    fn line(&mut self, line: Value, out: &Out) {
        let kind = text(&line, "type");
        // The echo of the message it read: only now does it have it.
        if says_read(&line) == Some(Read::Echo) {
            match self.given {
                Some(Given::Written(request)) => {
                    self.given = Some(Given::Read(request));
                    out.emit(Delta::InputDispatched { request });
                }
                // Read twice: the assembler names the fault.
                Some(Given::Read(request)) => out.emit(Delta::InputDispatched { request }),
                None => log::warn!("agent events: Claude Code echoed a message it was not given"),
            }
            return;
        }
        // A command it answers itself (`/cost`) is never echoed: its answer says it read it.
        if says_read(&line) == Some(Read::Answered)
            && let Some(Given::Written(request)) = self.given
        {
            self.given = Some(Given::Read(request));
            out.emit(Delta::InputDispatched { request });
        }
        if matches!(
            kind,
            "system" | "stream_event" | "assistant" | "user" | "control_request"
        ) {
            self.open_turn(out);
        }
        match kind {
            "system" if text(&line, "subtype") == "init" => {
                let model = line.get("model").and_then(Value::as_str).map(str::to_owned);
                self.model.clone_from(&model);
                out.emit(Delta::Ready { model });
                let session = text(&line, "session_id");
                if !self.named && !session.is_empty() {
                    self.named = true;
                    out.emit(Delta::Conversation {
                        id: session.to_owned(),
                        resumed: self.resume.as_deref() == Some(session),
                    });
                }
            }
            "stream_event" => self.stream_event(line.get("event").unwrap_or(&Value::Null), out),
            "assistant" => self.assistant(&line, out),
            "user" => self.tool_results(&line, out),
            "result" => {
                // The window the program reports now measures what it used, from this result on.
                if let Some(window) = reported_window(&line, self.model.as_deref())
                    && self.window != Some(window)
                {
                    self.window = Some(window);
                    if let Some(used) = self.used {
                        out.emit(Delta::Usage(ContextUsage { used, window }));
                    }
                }
                // A turn it stopped when asked ends `error_during_execution`, which 2.1.328
                // marks `is_error` (a signed-in run, 2026-12-16): interrupted, not failed.
                let failed = line.get("is_error").and_then(Value::as_bool) == Some(true);
                let stopped = text(&line, "subtype") == "error_during_execution";
                let end = if stopped && (self.stopping || !failed) {
                    TurnEnd::Interrupted
                } else if failed {
                    TurnEnd::Failed(text(&line, "result").to_owned())
                } else {
                    TurnEnd::Done
                };
                self.stopping = false;
                // The result holds the turn's last reply whole (findings 11 and 13 of the
                // reviews). A reply still streaming, whose whole message never came, is mended by
                // it; a reply it never streamed is drawn from it.
                let reply = text(&line, "result");
                if end == TurnEnd::Done && self.in_turn && !reply.is_empty() {
                    let unclosed = self.streamed.iter().rposition(|(of, _, kind)| {
                        *of == self.message && *kind == ItemKind::Message
                    });
                    if let Some(at) = unclosed {
                        let (_, index, _) = self.streamed.remove(at);
                        out.emit(Delta::TextClose {
                            key: self.key(index),
                            kind: ItemKind::Message,
                            full: Some(reply.to_owned()),
                        });
                    } else if !self.replied {
                        out.emit(Delta::TextClose {
                            key: format!("{}/result", self.turns),
                            kind: ItemKind::Message,
                            full: Some(reply.to_owned()),
                        });
                    }
                }
                self.in_turn = false;
                self.streamed.clear();
                // What the turn asked goes with it: a late answer reaches nothing.
                self.asks = Asks::default();
                // It ends the message it read, begun or not (a result before any turn opened
                // is a message it failed before it began). A result before it read the one
                // written is for no message of Studio's: that one waits for its echo.
                match self.given {
                    Some(Given::Read(request)) => {
                        self.given = None;
                        out.emit(Delta::TurnBoundary { request, end });
                    }
                    Some(Given::Written(_)) => log::warn!(
                        "agent events: Claude Code ended a turn before it read the message"
                    ),
                    None => {}
                }
            }
            "control_request" => self.control_request(&line, out),
            // It no longer waits on the person for this request.
            "control_cancel_request" => {
                let request_id = text(&line, "request_id").to_owned();
                if let Some(pending) = self.asks.pending.remove(&request_id) {
                    let id = match &pending.questions {
                        Some(questions) => questions.current().map(|q| q.id.clone()),
                        None => Some(InteractionId::of_program(request_id, 0)),
                    };
                    if let Some(id) = id {
                        out.emit(Delta::Resolved { id });
                    }
                }
            }
            _ => {}
        }
    }

    fn say(&mut self, request: RequestId, message: crate::Message, out: &Out) {
        // Studio's context is a content block of its own, before the person's words.
        let content: Vec<Value> = message
            .context
            .iter()
            .chain([&message.text])
            .map(|text| json!({"type": "text", "text": text}))
            .collect();
        out.write(&json!({
            "type": "user",
            "message": {"role": "user", "content": content},
        }));
        // Written, not yet read: it is dispatched when it echoes it.
        self.given = Some(Given::Written(request));
    }

    fn command(&mut self, command: Command, out: &Out) {
        match command {
            // A decision answers the approval it names, waiting in this turn, or nothing.
            Command::Decide { approval, decision } => {
                let is_approval = self
                    .asks
                    .pending
                    .get(&approval.request)
                    .is_some_and(|pending| pending.questions.is_none() && approval.index == 0);
                if !is_approval {
                    return;
                }
                let Some(pending) = self.asks.pending.remove(&approval.request) else {
                    return;
                };
                let allow = decision == Decision::Allow;
                if !allow && let Some(tool_id) = pending.tool_id {
                    self.asks.declined.insert(tool_id);
                }
                let response = if allow {
                    Allowed(pending.input)
                } else {
                    Declined(pending.declined)
                };
                self.respond(out, &pending.request_id, response);
            }
            Command::Answer { question, answer } => {
                let Some(pending) = self.asks.pending.get_mut(&question.request) else {
                    return;
                };
                let Some(questions) = &mut pending.questions else {
                    return;
                };
                match questions.answer(&question, &answer) {
                    Step::Refused => return,
                    Step::Next(next) => {
                        out.emit(Delta::Question(next.clone()));
                        return;
                    }
                    Step::Done => {}
                }
                let Some(pending) = self.asks.pending.remove(&question.request) else {
                    return;
                };
                let questions = pending.questions.as_ref().map(Questions::answers);
                // Each answered question by its prompt; several options picked are written as
                // Claude Code's own dialog writes them, comma-separated ("a, b"), which its tool
                // reads back to the model (2.1.328's schema and a signed-in run).
                let answers: serde_json::Map<String, Value> = questions
                    .into_iter()
                    .flatten()
                    .filter(|(_, _, chosen)| !chosen.is_empty())
                    .map(|(_, prompt, chosen)| (prompt.to_owned(), json!(chosen.join(", "))))
                    .collect();
                let mut input = pending.input;
                if answers.is_empty() {
                    self.respond(out, &pending.request_id, Declined(pending.declined));
                } else {
                    input["answers"] = Value::Object(answers);
                    self.respond(out, &pending.request_id, Allowed(input));
                }
            }
            Command::Interrupt => {
                self.stopping = true;
                self.requests += 1;
                out.write(&json!({
                    "type": "control_request",
                    "request_id": format!("studio-{}", self.requests),
                    "request": {"subtype": "interrupt"},
                }));
            }
        }
    }
}

impl Claude {
    /// The program has begun work on the message it read.
    fn open_turn(&mut self, out: &Out) {
        if !self.in_turn
            && let Some(Given::Read(request)) = self.given
        {
            self.turns += 1;
            self.in_turn = true;
            self.latest.clear();
            self.replied = false;
            out.emit(Delta::TurnOpen { request });
        }
    }

    /// A text block's key: its message and index, in the turn it came in.
    fn key(&self, index: u64) -> String {
        format!("{}/{}:{index}", self.turns, self.message)
    }

    /// A tool call's key: its id, in the turn it came in. Claude Code's ids are its session's;
    /// a replayed recording may use them again in a later turn.
    fn tool_key(&self, id: &str) -> String {
        format!("{}/{id}", self.turns)
    }

    fn stream_event(&mut self, event: &Value, out: &Out) {
        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
        match text(event, "type") {
            "message_start" => {
                self.messages += 1;
                let id = event
                    .get("message")
                    .map(|message| text(message, "id"))
                    .unwrap_or_default();
                // A message that never came whole leaves its streams as they were written.
                for (_, index, kind) in std::mem::take(&mut self.streamed) {
                    out.emit(Delta::TextClose {
                        key: self.key(index),
                        kind,
                        full: None,
                    });
                }
                self.message = if id.is_empty() {
                    format!("message-{}", self.messages)
                } else {
                    id.to_owned()
                };
                self.blocks.clear();
                self.message_seen(&self.message.clone());
            }
            "content_block_start" => {
                let block = event.get("content_block").unwrap_or(&Value::Null);
                let kind = match text(block, "type") {
                    "text" => ItemKind::Message,
                    "thinking" => ItemKind::Reasoning,
                    _ => return,
                };
                self.blocks.insert(index, kind);
                self.streamed.push((self.message.clone(), index, kind));
            }
            "content_block_delta" => {
                let delta = event.get("delta").unwrap_or(&Value::Null);
                let (kind, piece) = match text(delta, "type") {
                    "text_delta" => (ItemKind::Message, text(delta, "text")),
                    "thinking_delta" => (ItemKind::Reasoning, text(delta, "thinking")),
                    _ => return,
                };
                if kind == ItemKind::Message && !piece.is_empty() {
                    self.replied = true;
                }
                out.emit(Delta::TextDelta {
                    key: self.key(index),
                    kind,
                    text: piece.to_owned(),
                });
            }
            // A block's stream is complete; the whole message closes it with its text.
            "content_block_stop" => {
                self.blocks.remove(&index);
            }
            _ => {}
        }
    }

    fn assistant(&mut self, line: &Value, out: &Out) {
        let message = line.get("message").unwrap_or(&Value::Null);
        if let Some(usage) = message.get("usage") {
            let used = [
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
                "output_tokens",
            ]
            .iter()
            .filter_map(|key| usage.get(*key).and_then(Value::as_u64))
            .sum::<u64>();
            if used > 0 {
                self.used = Some(used);
                out.emit(Delta::Usage(ContextUsage {
                    used,
                    window: self.window(),
                }));
            }
        }
        let id = text(message, "id").to_owned();
        if !id.is_empty() {
            self.message_seen(&id);
        }
        let blocks = message.get("content").and_then(Value::as_array);
        for block in blocks.into_iter().flatten() {
            let kind = match text(block, "type") {
                "text" => Some((ItemKind::Message, "text")),
                "thinking" => Some((ItemKind::Reasoning, "thinking")),
                _ => None,
            };
            if let Some((kind, field)) = kind {
                self.whole_text(&id, kind, text(block, field), out);
                continue;
            }
            if text(block, "type") != "tool_use" {
                continue;
            }
            let id = text(block, "id").to_owned();
            if !self.tools.insert(self.tool_key(&id)) {
                continue;
            }
            let name = text(block, "name");
            let input = block.get("input").unwrap_or(&Value::Null);
            let shape = describe(name, input);
            self.shapes.insert(id.clone(), shape.clone());
            out.emit(Delta::ItemOpen {
                key: self.tool_key(&id),
                shape,
            });
        }
    }

    /// Message `id` came, streamed or whole. A new one owes its own reply: whether an earlier
    /// message replied says nothing of the last one, which the `result` repeats.
    fn message_seen(&mut self, id: &str) {
        if self.latest != id {
            self.latest = id.to_owned();
            self.replied = false;
        }
    }

    /// A text block as the whole message gives it: it closes the oldest stream of that message
    /// and kind with its text, which wins over what streamed; with none streamed, it is drawn
    /// whole (finding 11).
    fn whole_text(&mut self, message: &str, kind: ItemKind, whole: &str, out: &Out) {
        if kind == ItemKind::Message && !whole.is_empty() {
            self.replied = true;
        }
        let streamed = self
            .streamed
            .iter()
            .position(|(of, _, streamed)| of == message && *streamed == kind);
        let key = match streamed {
            Some(at) => {
                let (_, index, _) = self.streamed.remove(at);
                self.key(index)
            }
            None => {
                self.messages += 1;
                format!("{}/{message}:whole-{}", self.turns, self.messages)
            }
        };
        out.emit(Delta::TextClose {
            key,
            kind,
            full: Some(whole.to_owned()),
        });
    }

    fn tool_results(&mut self, line: &Value, out: &Out) {
        let blocks = line
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(Value::as_array);
        for block in blocks.into_iter().flatten() {
            if text(block, "type") != "tool_result" {
                continue;
            }
            // The reply after a tool is owed by a message after it.
            self.replied = false;
            let id = text(block, "tool_use_id").to_owned();
            let output = match block.get("content") {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            };
            if !output.is_empty() {
                out.emit(Delta::OutputDelta {
                    key: self.tool_key(&id),
                    text: output,
                });
            }
            let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
            let declined = self.asks.declined.remove(&id);
            let shape = self.shapes.remove(&id).unwrap_or_else(|| {
                ItemShape::tool(ToolKind::Other, Presentation::of(ToolKind::Other))
            });
            out.emit(Delta::ItemClose {
                key: self.tool_key(&id),
                shape,
                outcome: match (failed, declined) {
                    (true, true) => Outcome::Declined,
                    (true, false) => Outcome::Failed,
                    (false, _) => Outcome::Done,
                },
                summary: None,
                content: None,
            });
        }
    }

    fn control_request(&mut self, line: &Value, out: &Out) {
        let request_id = text(line, "request_id").to_owned();
        let request = line.get("request").unwrap_or(&Value::Null);
        if text(request, "subtype") != "can_use_tool" {
            return;
        }
        let tool = text(request, "tool_name").to_owned();
        let input = request.get("input").cloned().unwrap_or(Value::Null);
        let tool_id = request
            .get("tool_use_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // A request is answered by its id alone, so one with no id, or with the id of a request
        // still waiting, could only be answered with another's input: it is never shown (third
        // review of PR #232, finding 2). The one waiting keeps its own input.
        if request_id.is_empty() {
            out.emit(Delta::Notice(format!(
                "Claude Code asked to use {tool} without naming the request; Studio cannot \
                 answer it, so it showed nothing and allowed nothing."
            )));
            return;
        }
        if self.asks.pending.contains_key(&request_id) {
            out.emit(Delta::Notice(format!(
                "Claude Code asked again with the id of a request that still waits; Studio kept \
                 the first and did not show the second ({tool})."
            )));
            return;
        }
        if tool == "AskUserQuestion" {
            match questions(&request_id, &input) {
                Ok(questions) => {
                    if let Some(first) = questions.current() {
                        out.emit(Delta::Question(first.clone()));
                    }
                    self.asks.pending.insert(
                        request_id.clone(),
                        Pending {
                            request_id,
                            tool_id,
                            input,
                            questions: Some(questions),
                            declined: declined(&tool),
                        },
                    );
                }
                Err(why) => self.refuse(out, &request_id, tool_id.as_deref(), &tool, &why),
            }
            return;
        }
        let (title, operation) = match operation(&tool, &input, &self.cwd) {
            Ok(decoded) => decoded,
            Err(why) => return self.refuse(out, &request_id, tool_id.as_deref(), &tool, &why),
        };
        // What the agent said the request is for (a command's description), then why Claude
        // Code asks, each a line of the card's details; the title stays a few words.
        let said: Vec<&str> = [
            purpose(&tool, &input),
            request.get("decision_reason").and_then(Value::as_str),
        ]
        .into_iter()
        .flatten()
        .filter(|said| !said.trim().is_empty())
        .collect();
        let reason = (!said.is_empty()).then(|| said.join("\n"));
        out.emit(Delta::Approval {
            approval: Approval {
                id: InteractionId::of_program(request_id.clone(), 0),
                item: None,
                title,
                reason,
                operation,
            },
            item_key: tool_id.as_deref().map(|id| self.tool_key(id)),
        });
        self.asks.pending.insert(
            request_id.clone(),
            Pending {
                request_id,
                tool_id,
                input,
                questions: None,
                declined: declined(&tool),
            },
        );
    }

    /// Refuses a request Studio cannot show the person whole, and says why: never asked, so
    /// never allowed (round 2, findings 3 and 14).
    fn refuse(
        &mut self,
        out: &Out,
        request_id: &str,
        tool_id: Option<&str>,
        tool: &str,
        why: &str,
    ) {
        if let Some(tool_id) = tool_id {
            self.asks.declined.insert(tool_id.to_owned());
        }
        self.respond(out, request_id, Declined(DECLINED));
        out.emit(Delta::Notice(format!(
            "Studio declined {tool} without asking you: {why}."
        )));
    }

    fn respond(&self, out: &Out, request_id: &str, response: Response) {
        let response = match response {
            Allowed(input) => json!({"behavior": "allow", "updatedInput": input}),
            Declined(message) => json!({"behavior": "deny", "message": message}),
        };
        out.write(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request_id, "response": response},
        }));
    }
}

/// How Studio answers a permission prompt: allowed with the input the person saw (and the
/// answers they gave), or declined with what the model reads.
enum Response {
    Allowed(Value),
    Declined(&'static str),
}

use Response::{Allowed, Declined};

/// What the model reads when the person declines a tool.
const DECLINED: &str = "The person declined this in Studio.";

/// What the model reads when the person declines a tool, by tool, where it is not [`DECLINED`]:
/// a plan rejected is one to keep working on, which Claude Code's own dialog says too.
const DECLINED_BY_TOOL: &[(&str, &str)] = &[(
    "ExitPlanMode",
    "The person rejected this plan in Studio. Stay in plan mode: ask them what to change, then \
     revise the plan.",
)];

fn declined(tool: &str) -> &'static str {
    DECLINED_BY_TOOL
        .iter()
        .find(|(of, _)| *of == tool)
        .map_or(DECLINED, |(_, message)| message)
}

/// How a line of Claude Code's says it read the message it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// Its echo (`--replay-user-messages`).
    Echo,
    /// Its answer to a command it runs itself, which it never echoes.
    Answered,
}

/// The lines that say Claude Code read the message it was given, by type and the field that
/// marks them (checked against Claude Code 2.1.328): the echo of a message for the model, and
/// the reply and result of a command it answers itself (`/cost`, `/compact`).
const READ: &[(&str, &str, Read)] = &[
    ("user", "/isReplay", Read::Echo),
    ("assistant", "/local_command_run", Read::Answered),
    ("result", "/local_command", Read::Answered),
];

/// Whether `line` says Claude Code read the message it was given, and how.
fn says_read(line: &Value) -> Option<Read> {
    let kind = text(line, "type");
    READ.iter().find_map(|(of, marked, read)| {
        let field = line.pointer(marked)?;
        (*of == kind && !field.is_null() && *field != Value::Bool(false)).then_some(*read)
    })
}

/// Whether `line` is Claude Code's echo of the message it read.
pub(crate) fn reads(line: &Value) -> bool {
    says_read(line) == Some(Read::Echo)
}

/// What Claude Code writes when `written` interrupts it, for a replay that recorded none: the
/// request's answer, and a result that ends the turn as interrupted.
pub(crate) fn interrupted(written: &Value) -> Option<Vec<Value>> {
    let request = written.get("request")?;
    if text(written, "type") != "control_request" || text(request, "subtype") != "interrupt" {
        return None;
    }
    let request_id = text(written, "request_id");
    Some(vec![
        json!({"type": "control_response", "response": {"subtype": "success", "request_id": request_id}}),
        json!({"type": "result", "subtype": "error_during_execution", "is_error": false, "result": ""}),
    ])
}

/// Claude Code's tools as Studio draws them. The names are its dialect, which only this
/// protocol knows: what each is, its verb and icon, its headline and what it acts on.
fn describe(name: &str, input: &Value) -> ItemShape {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    let path = || {
        field("file_path")
            .or_else(|| field("notebook_path"))
            .or_else(|| field("path"))
    };
    let (kind, presentation) = match name {
        "Bash" | "BashOutput" | "KillShell" => (
            ToolKind::Command,
            Presentation::of(ToolKind::Command)
                .title(field("description").unwrap_or_default())
                .detail(field("command")),
        ),
        "Read" | "NotebookRead" | "LS" => (
            ToolKind::Read,
            Presentation::of(ToolKind::Read).detail(path()),
        ),
        "Edit" | "MultiEdit" | "NotebookEdit" => (
            ToolKind::Edit,
            Presentation::of(ToolKind::Edit).detail(path()),
        ),
        "Write" => (
            ToolKind::Write,
            Presentation::of(ToolKind::Write).detail(path()),
        ),
        "Grep" | "Glob" => (
            ToolKind::Search,
            Presentation::of(ToolKind::Search).detail(field("pattern")),
        ),
        "WebFetch" => (
            ToolKind::Web,
            Presentation::of(ToolKind::Web).detail(field("url")),
        ),
        "WebSearch" => (
            ToolKind::Web,
            Presentation::of(ToolKind::Web)
                .label(Label::verbs("Searching the web", "Searched the web"))
                .detail(field("query")),
        ),
        "TodoWrite" | "ExitPlanMode" => (ToolKind::Plan, Presentation::of(ToolKind::Plan)),
        "Task" | "Agent" => (
            ToolKind::Task,
            Presentation::of(ToolKind::Task).detail(field("description")),
        ),
        // How Claude Code finds its deferred tools: bookkeeping, not work. A question to the
        // person is drawn as its card, not as a row.
        "ToolSearch" | "AskUserQuestion" => (
            ToolKind::Other,
            Presentation::of(ToolKind::Other).suppressed(),
        ),
        // An MCP tool, `mcp__<server>__<tool>`: called by its own name, on its server.
        other => {
            let mut parts = other.strip_prefix("mcp__").map(|rest| rest.split("__"));
            let (server, tool) = match parts.as_mut().map(|parts| (parts.next(), parts.last())) {
                Some((Some(server), Some(tool))) => (Some(server), tool),
                _ => (None, other),
            };
            (
                ToolKind::Other,
                Presentation::of(ToolKind::Other)
                    .label(Label::verbs(
                        format!("Calling {tool}"),
                        format!("Called {tool}"),
                    ))
                    .title(tool)
                    .detail(server),
            )
        }
    };
    ItemShape::tool(kind, presentation)
}

/// A required text field of a tool's input, or why the request cannot be shown.
fn required<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("it gave no `{key}`"))
}

/// Text as the lines of a change, each marked `sign`.
fn marked(sign: char, text: &str) -> impl Iterator<Item = String> + '_ {
    text.lines().map(move |line| format!("{sign} {line}"))
}

/// What a permission prompt asks, decoded into the operation it would carry out, with every
/// field needed to explain its effect, and a headline (round 2, finding 3): a command whole with
/// the folder its shell starts in (`cwd`, the session's), each edit of a file with its own
/// reach (`replace_all`), a notebook's cell and mode, any other tool's whole input. `Err` says
/// why the request cannot be shown whole; it is then refused, never shown to be allowed.
fn operation(name: &str, input: &Value, cwd: &str) -> Result<(String, Operation), String> {
    if !input.is_object() {
        return Err("its input is not an object".to_owned());
    }
    let flag = |edit: &Value, key: &str| edit.get(key).and_then(Value::as_bool) == Some(true);
    let file = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
    match name {
        "Bash" => {
            let command = required(input, "command")?;
            if command.trim().is_empty() {
                return Err("its command is empty".to_owned());
            }
            if cwd.is_empty() {
                return Err("Studio does not know the folder its shell started in".to_owned());
            }
            // A few words, never the agent's description, which can run to a sentence: that is
            // the card's first detail ([`purpose`]). What the command does, as Studio's table of
            // commands tells it ("Run a command" for one it cannot tell).
            Ok((
                crate::does(command).title().to_owned(),
                Operation::Command {
                    command: command.to_owned(),
                    cwd: cwd.to_owned(),
                    // Claude Code's shell keeps its folder from one command to the next.
                    may_move: true,
                    environment: None,
                },
            ))
        }
        "Edit" | "MultiEdit" => {
            let path = required(input, "file_path")?;
            let edits: Vec<&Value> = match name {
                "MultiEdit" => input
                    .get("edits")
                    .and_then(Value::as_array)
                    .filter(|edits| !edits.is_empty())
                    .ok_or("it gave no `edits`")?
                    .iter()
                    .collect(),
                _ => vec![input],
            };
            // One change per edit, each with its own reach; the panel names each beside it.
            let changes = edits
                .into_iter()
                .map(|edit| {
                    let removed = required(edit, "old_string")?;
                    let added = required(edit, "new_string")?;
                    Ok(FileChange {
                        path: path.to_owned(),
                        kind: FileChangeKind::Update { move_to: None },
                        diff: marked('-', removed)
                            .chain(marked('+', added))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        every_match: flag(edit, "replace_all"),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok((format!("Edit {}", file(path)), Operation::Files { changes }))
        }
        "Write" => {
            let path = required(input, "file_path")?;
            let content = required(input, "content")?;
            Ok((
                format!("Write {}", file(path)),
                Operation::Files {
                    changes: vec![FileChange {
                        path: path.to_owned(),
                        kind: FileChangeKind::Write,
                        diff: marked('+', content).collect::<Vec<_>>().join("\n"),
                        every_match: false,
                    }],
                },
            ))
        }
        "NotebookEdit" => {
            let path = required(input, "notebook_path")?;
            let mode = match input.get("edit_mode").and_then(Value::as_str) {
                None | Some("replace") => NotebookMode::Replace,
                Some("insert") => NotebookMode::Insert,
                Some("delete") => NotebookMode::Delete,
                Some(other) => {
                    return Err(format!("its edit mode `{other}` is not one Studio knows"));
                }
            };
            let cell = input
                .get("cell_id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            // Inserting with no cell puts the new one first; replacing or deleting needs one.
            if cell.is_none() && mode != NotebookMode::Insert {
                return Err("it named no cell to change".to_owned());
            }
            let source = match mode {
                NotebookMode::Delete => String::new(),
                _ => required(input, "new_source")?.to_owned(),
            };
            // What the cell will hold: an inserted cell must say; a replaced one may change it
            // (third review of PR #232, finding 11).
            let cell_type = match input.get("cell_type").and_then(Value::as_str) {
                None => None,
                Some("code") => Some(CellType::Code),
                Some("markdown") => Some(CellType::Markdown),
                Some(other) => {
                    return Err(format!("its cell type `{other}` is not one Studio knows"));
                }
            };
            if cell_type.is_none() && mode == NotebookMode::Insert {
                return Err("it inserts a cell without saying what kind".to_owned());
            }
            Ok((
                format!("Edit a cell of {}", file(path)),
                Operation::Notebook {
                    path: path.to_owned(),
                    cell,
                    mode,
                    cell_type: match mode {
                        NotebookMode::Delete => None,
                        _ => cell_type,
                    },
                    source,
                },
            ))
        }
        // The plan it would carry out once allowed, in markdown.
        "ExitPlanMode" => {
            let plan = required(input, "plan")?;
            if plan.trim().is_empty() {
                return Err("its plan is empty".to_owned());
            }
            Ok((
                "Approve this plan?".to_owned(),
                Operation::Plan {
                    plan: plan.to_owned(),
                },
            ))
        }
        "" => Err("it named no tool".to_owned()),
        other => {
            let presentation = describe(other, input).presentation;
            let title = match other {
                "WebFetch" => input
                    .get("url")
                    .and_then(Value::as_str)
                    .and_then(host)
                    .map_or_else(|| "Fetch a page".to_owned(), |host| format!("Fetch {host}")),
                "WebSearch" => "Search the web".to_owned(),
                _ => presentation.title.unwrap_or_else(|| other.to_owned()),
            };
            let input = serde_json::to_string_pretty(input).map_err(|error| error.to_string())?;
            Ok((
                title,
                Operation::Tool {
                    name: other.to_owned(),
                    input,
                },
            ))
        }
    }
}

/// What the agent says a request of tool `name` is for, when it says: a command's description.
fn purpose<'a>(name: &str, input: &'a Value) -> Option<&'a str> {
    match name {
        "Bash" => input.get("description").and_then(Value::as_str),
        _ => None,
    }
}

/// The host a URL names, for a title ("Fetch docs.omnigraph.dev"); `None` when it names none.
fn host(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    (!host.is_empty()).then_some(host)
}

/// Every question `AskUserQuestion` asks, each keyed by its prompt, which its answer names.
/// `Err` says why the panel cannot ask them faithfully: a question with no options (only the
/// person's own words, which the panel does not take yet; round 2, finding 14).
fn questions(id: &str, input: &Value) -> Result<Questions, String> {
    let asked = input
        .get("questions")
        .and_then(Value::as_array)
        .ok_or("it gave no `questions`")?
        .iter()
        .map(|asked| {
            let prompt = required(asked, "question")?.to_owned();
            let options: Vec<QuestionOption> = asked
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|option| QuestionOption {
                    label: text(option, "label").to_owned(),
                    detail: option
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
                .collect();
            if options.is_empty() || options.iter().any(|option| option.label.is_empty()) {
                return Err(format!(
                    "\"{prompt}\" asks for an answer in words, which the panel cannot take yet"
                ));
            }
            let question = Question {
                id: InteractionId::of_program(id, 0),
                header: asked
                    .get("header")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                prompt: prompt.clone(),
                options,
                // Claude Code takes the person's own words besides its options ("Other"), and
                // any number of them where it asks for several (`multiSelect`).
                shape: AnswerShape {
                    words: true,
                    several: asked.get("multiSelect").and_then(Value::as_bool) == Some(true),
                },
                place: None,
            };
            Ok((prompt, question))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Questions::new(id, asked).ok_or_else(|| "it asked no question".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Finding 2 of PR #232's review: what Claude Code may do without asking is told at launch,
    /// from the provider's row for the access chosen.
    #[test]
    fn claude_code_is_told_its_access_at_launch() {
        let config = |access| SessionConfig {
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            access,
            resume: None,
            context: crate::PromptContext::default(),
        };
        let ask = args(&config(crate::Access::Ask));
        assert!(
            ask.contains(&"--replay-user-messages".to_owned()),
            "it says when it has read each message"
        );
        let at = ask
            .iter()
            .position(|arg| arg == "--permission-mode")
            .unwrap();
        assert_eq!(ask[at + 1], "manual");
        let at = ask
            .iter()
            .position(|arg| arg == "--setting-sources")
            .unwrap();
        assert_eq!(
            ask[at + 1],
            "",
            "no settings file allows anything past the person"
        );
        assert!(!ask.iter().any(|arg| arg.contains("skip-permissions")));
        let full = args(&config(crate::Access::Full));
        assert!(full.contains(&"--dangerously-skip-permissions".to_owned()));
        let resumed = args(&SessionConfig {
            resume: Some("s_kept".to_owned()),
            ..config(crate::Access::Ask)
        });
        let at = resumed.iter().position(|arg| arg == "--resume").unwrap();
        assert_eq!(resumed[at + 1], "s_kept", "its own session, continued");
        assert!(!full.contains(&"manual".to_owned()));
    }

    /// Spec 056, "Fewer cards under Ask first": while the person lets programs control Studio,
    /// Ask first starts Claude Code allowing `omnigraph-studio` and the `omnigraph` CLI's read
    /// commands, its help among them (`--help` exactly), with an ask rule for each option that makes one write; with control off, or with
    /// Full access, none of it.
    #[test]
    fn ask_first_allows_studio_and_cli_reads_only_while_control_is_on() {
        let config = |access, control: bool| SessionConfig {
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            access,
            resume: None,
            context: crate::PromptContext {
                control: control.then(|| crate::StudioControl {
                    window: Some("window:3".to_owned()),
                    data_dir: std::path::PathBuf::from("/data"),
                    command: Some(std::path::PathBuf::from("/studio/bin")),
                }),
            },
        };
        let value = |args: &[String], flag: &str| {
            let at = args.iter().position(|arg| arg == flag)?;
            Some(args[at + 1].clone())
        };
        let on = args(&config(crate::Access::Ask, true));
        let allowed = value(&on, "--allowedTools").expect("allowed while control is on");
        let rules: Vec<&str> = allowed.split(',').collect();
        for rule in [
            "Bash(omnigraph-studio *)",
            "Bash(omnigraph query *)",
            "Bash(omnigraph schema show *)",
            "Bash(omnigraph branch list *)",
            "Bash(omnigraph help *)",
            // Exact: `omnigraph --help` and nothing after it.
            "Bash(omnigraph --help)",
        ] {
            assert!(rules.contains(&rule), "{rule} in {allowed}");
        }
        assert!(!allowed.contains("--help *"), "{allowed}");
        let settings: serde_json::Value =
            serde_json::from_str(&value(&on, "--settings").expect("its ask rules")).unwrap();
        assert_eq!(
            settings,
            serde_json::json!({"permissions": {"ask": [
                "Bash(omnigraph * --stats*)",
                "Bash(omnigraph * --claim*)",
            ]}})
        );
        assert_eq!(value(&on, "--permission-mode").as_deref(), Some("manual"));
        assert_eq!(value(&on, "--setting-sources").as_deref(), Some(""));
        for off in [
            args(&config(crate::Access::Ask, false)),
            args(&config(crate::Access::Full, true)),
        ] {
            assert!(
                !off.iter()
                    .any(|arg| arg == "--allowedTools" || arg == "--settings")
            );
        }
    }

    /// No command that writes is on the list: each of the `omnigraph` CLI's writes (0.18.1), and
    /// a rule for one of them, matches none of the commands allowed.
    #[test]
    fn no_write_is_allowed_without_asking() {
        let allowed: Vec<crate::UnaskedLine> = crate::COMMANDS
            .iter()
            .flat_map(crate::KnownCommands::unasked)
            .collect();
        for write in [
            "omnigraph mutate",
            "omnigraph load",
            "omnigraph export",
            "omnigraph blob put",
            "omnigraph blob get",
            "omnigraph branch create",
            "omnigraph branch delete",
            "omnigraph branch merge",
            "omnigraph commit publish",
            "omnigraph commit drop",
            "omnigraph schema apply",
            "omnigraph schema plan",
            "omnigraph target add",
            "omnigraph target remove",
            "omnigraph skill export",
            "omnigraph login",
            "omnigraph cleanup",
            "omnigraph init",
            "omnigraph graphs",
            "omnigraph cluster",
            "omnigraph changes",
            "omnigraph credentials",
            "omnigraph mutate --help",
            "omnigraph --help mutate",
        ] {
            assert!(
                !allowed.iter().any(|command| write == command.line
                    || !command.alone && write.starts_with(&format!("{} ", command.line))),
                "{write} would run without asking"
            );
        }
        let omnigraph = crate::COMMANDS
            .iter()
            .find(|row| row.program == "omnigraph")
            .unwrap();
        assert_eq!(omnigraph.writes_with, ["--stats", "--claim"]);
    }

    /// Studio's instructions reach Claude Code as its row says, added to its system prompt
    /// (`--append-system-prompt`), whether or not it may control Studio, each time in the words
    /// for that.
    #[test]
    fn claude_code_is_told_it_runs_in_studio() {
        let off = crate::PromptContext::default();
        let on = crate::PromptContext {
            control: Some(crate::StudioControl {
                window: Some("window:3".to_owned()),
                data_dir: std::path::PathBuf::from("/data"),
                command: Some(std::path::PathBuf::from("/studio/bin")),
            }),
        };
        for context in [off, on] {
            let started = args(&SessionConfig {
                model: None,
                effort: None,
                cwd: std::env::temp_dir(),
                make_cwd: false,
                access: crate::Access::Ask,
                resume: None,
                context: context.clone(),
            });
            let at = started
                .iter()
                .position(|arg| arg == "--append-system-prompt")
                .unwrap();
            assert_eq!(started[at + 1], context.instructions());
        }
    }

    /// A chosen model and effort reach Claude Code as its row says: as arguments it starts
    /// with; none chosen, neither is passed and it runs its own defaults.
    #[test]
    fn claude_code_starts_with_the_chosen_model_and_effort() {
        let config = SessionConfig {
            model: Some("opus".to_owned()),
            effort: Some("xhigh".to_owned()),
            cwd: std::env::temp_dir(),
            make_cwd: false,
            access: crate::Access::Ask,
            resume: None,
            context: crate::PromptContext::default(),
        };
        let chosen = args(&config);
        let after = |flag: &str| {
            let at = chosen.iter().position(|arg| arg == flag).unwrap();
            chosen[at + 1].clone()
        };
        assert_eq!(after("--model"), "opus");
        assert_eq!(after("--effort"), "xhigh");
        let default = args(&SessionConfig {
            model: None,
            effort: None,
            ..config
        });
        assert!(
            !default
                .iter()
                .any(|arg| arg == "--model" || arg == "--effort")
        );
    }

    #[test]
    fn a_tools_row_names_its_command_or_file() {
        let shape = describe(
            "Bash",
            &json!({"command": "cargo test -p agent_chat\nmore", "description": "Run the tests"}),
        );
        assert_eq!(shape.kind, ItemKind::Tool(ToolKind::Command));
        let presentation = shape.presentation;
        assert_eq!(presentation.title.as_deref(), Some("Run the tests"));
        assert_eq!(
            presentation.detail.as_deref(),
            Some("cargo test -p agent_chat")
        );
        assert_eq!(presentation.icon, crate::glyph::COMMAND);
        let shape = describe("Read", &json!({"file_path": "/src/a.rs"}));
        assert_eq!(shape.kind, ItemKind::Tool(ToolKind::Read));
        assert_eq!(shape.presentation.detail.as_deref(), Some("/src/a.rs"));
        assert_eq!(shape.presentation.label.completed, "Read");
    }

    #[test]
    fn an_mcp_tool_is_called_by_its_own_name_and_bookkeeping_is_not_drawn() {
        let shape = describe("mcp__omnigraph__query", &json!({}));
        assert_eq!(shape.presentation.label.completed, "Called query");
        assert_eq!(shape.presentation.detail.as_deref(), Some("omnigraph"));
        assert!(describe("ToolSearch", &json!({})).presentation.suppress);
        assert!(!describe("Bash", &json!({})).presentation.suppress);
    }

    /// The `result` lines of a signed-in capture, as the program wrote them.
    fn captured_results() -> Vec<Value> {
        include_str!("../fixtures/claude-real-approvals.ndjson")
            .lines()
            .filter_map(|record| serde_json::from_str::<Value>(record).ok())
            .filter_map(|record| serde_json::from_str::<Value>(text(&record, "line")).ok())
            .filter(|line| text(line, "type") == "result")
            .collect()
    }

    /// The context gauge's window is the program's own report (`modelUsage.<model>.
    /// contextWindow` of its `result`), not a number Studio assumed: the capture's model has a
    /// window of a million tokens. Before a report, and from a result that makes none, the
    /// provider's row stands.
    #[test]
    fn the_context_window_is_the_one_the_program_reports() {
        let results = captured_results();
        assert!(!results.is_empty(), "the capture has results");
        for result in &results {
            assert_eq!(
                reported_window(result, Some("claude-sonnet-5-5")),
                Some(1_000_000)
            );
            // A model the result does not name (it ran none of its own): the largest reported.
            assert_eq!(reported_window(result, Some("another")), Some(1_000_000));
        }
        let subagent = json!({"modelUsage": {
            "claude-opus-5-5": {"contextWindow": 500_000},
            "claude-haiku-5": {"contextWindow": 200_000},
        }});
        assert_eq!(
            reported_window(&subagent, Some("claude-haiku-5")),
            Some(200_000)
        );
        assert_eq!(reported_window(&subagent, None), Some(500_000));
        let silent = json!({"type": "result", "subtype": "success"});
        assert_eq!(reported_window(&silent, Some("claude-opus-5-5")), None);
        let claude = Claude::default();
        assert_eq!(
            claude.window(),
            crate::ProviderId::ClaudeCode.info().context_window,
            "the provider's row until the program reports one"
        );
    }

    #[test]
    fn an_interrupt_is_answered_as_claude_code_answers_one() {
        let answer = interrupted(&json!({
            "type": "control_request", "request_id": "studio-1", "request": {"subtype": "interrupt"}
        }))
        .unwrap();
        assert_eq!(text(&answer[1], "subtype"), "error_during_execution");
        assert!(interrupted(&json!({"type": "user"})).is_none());
    }

    fn decoded(name: &str, input: Value) -> Operation {
        operation(name, &input, "/work").unwrap().1
    }

    #[test]
    fn an_edit_asks_with_its_change() {
        let (title, operation) = operation(
            "Edit",
            &json!({"file_path": "/src/cards.rs", "old_string": "a();", "new_string": "b();"}),
            "/work",
        )
        .unwrap();
        assert_eq!(title, "Edit cards.rs");
        assert_eq!(
            operation,
            Operation::Files {
                changes: vec![FileChange {
                    path: "/src/cards.rs".to_owned(),
                    kind: FileChangeKind::Update { move_to: None },
                    diff: "- a();\n+ b();".to_owned(),
                    every_match: false,
                }]
            }
        );
    }

    /// An approval's title says what will happen in a few words (spec 056, text pass of
    /// 2026-12-18): a command by what it does, from Studio's table of commands ("Read with the
    /// omnigraph CLI"; "Run a command" for one Studio cannot tell), whatever the agent wrote of
    /// it, which is the card's first detail instead; an edit names its file; a fetch its host.
    #[test]
    fn an_approvals_title_is_a_few_words_and_the_agents_description_a_detail() {
        let title = |name: &str, input: Value| operation(name, &input, "/work").unwrap().0;
        let bash = json!({"command": "omnigraph query", "description": "Filter projects by status with the Omnigraph CLI"});
        assert_eq!(title("Bash", bash.clone()), "Read with the omnigraph CLI");
        for (command, titled) in [
            (
                "omnigraph-studio do studio_graph::OpenType type_name=Person",
                "Show something in Studio",
            ),
            ("omnigraph-studio view", "Read from Studio"),
            (
                "omnigraph branch create --target dev --graph notes fix",
                "Write with the omnigraph CLI",
            ),
            (
                "omnigraph query -e 'x' --stats out.json",
                "Write with the omnigraph CLI",
            ),
            ("omnigraph query -e 'x' && rm -rf build", "Run a command"),
        ] {
            assert_eq!(
                title("Bash", json!({"command": command})),
                titled,
                "{command}"
            );
        }
        assert_eq!(
            purpose("Bash", &bash),
            Some("Filter projects by status with the Omnigraph CLI")
        );
        assert_eq!(
            title(
                "MultiEdit",
                json!({"file_path": "/src/cards.rs", "edits": [{"old_string": "a", "new_string": "b"}]})
            ),
            "Edit cards.rs"
        );
        assert_eq!(
            title(
                "WebFetch",
                json!({"url": "https://docs.omnigraph.dev/cli?x=1", "prompt": "?"})
            ),
            "Fetch docs.omnigraph.dev"
        );
        assert_eq!(
            title("WebFetch", json!({"url": "", "prompt": "?"})),
            "Fetch a page"
        );
        assert_eq!(
            title("WebSearch", json!({"query": "omnigraph"})),
            "Search the web"
        );
        assert_eq!(
            host("http://user@example.com:8080/a"),
            Some("example.com:8080")
        );
    }

    /// Finding 3 of PR #232's review, rounds 1 and 2: an approval carries all it authorizes,
    /// decoded into the operation it would carry out. A command, with the folder its shell
    /// started in; each edit of a MultiEdit with its own reach; a notebook's cell and mode; a
    /// tool Studio does not know, with its whole input.
    #[test]
    fn an_approval_carries_all_it_authorizes() {
        let old: String = (0..40).map(|n| format!("old {n}\n")).collect();
        let new: String = (0..40).map(|n| format!("new {n}\n")).collect();
        let Operation::Files { changes } = decoded(
            "Edit",
            json!({"file_path": "/src/a.rs", "old_string": old, "new_string": new, "replace_all": true}),
        ) else {
            panic!()
        };
        assert_eq!(changes[0].diff.lines().count(), 80);
        assert!(changes[0].diff.ends_with("+ new 39"));
        assert!(changes[0].every_match);

        assert_eq!(
            decoded(
                "Bash",
                json!({"command": "ls\nrm -rf build", "description": "List the folder"})
            ),
            Operation::Command {
                command: "ls\nrm -rf build".to_owned(),
                cwd: "/work".to_owned(),
                may_move: true,
                environment: None,
            }
        );

        let Operation::Files { changes } = decoded(
            "MultiEdit",
            json!({"file_path": "/src/a.rs", "edits": [
                {"old_string": "a", "new_string": "b"},
                {"old_string": "c", "new_string": "d", "replace_all": true}
            ]}),
        ) else {
            panic!()
        };
        assert_eq!(
            changes
                .iter()
                .map(|change| (change.diff.as_str(), change.every_match))
                .collect::<Vec<_>>(),
            [("- a\n+ b", false), ("- c\n+ d", true)],
            "each edit keeps its own reach"
        );

        assert_eq!(
            decoded(
                "NotebookEdit",
                json!({"notebook_path": "/n.ipynb", "cell_id": "c3", "edit_mode": "delete"})
            ),
            Operation::Notebook {
                path: "/n.ipynb".to_owned(),
                cell: Some("c3".to_owned()),
                mode: NotebookMode::Delete,
                cell_type: None,
                source: String::new(),
            }
        );
        assert_eq!(
            decoded(
                "NotebookEdit",
                json!({"notebook_path": "/n.ipynb", "edit_mode": "insert",
                    "cell_type": "markdown", "new_source": "# Notes"})
            ),
            Operation::Notebook {
                path: "/n.ipynb".to_owned(),
                cell: None,
                mode: NotebookMode::Insert,
                cell_type: Some(CellType::Markdown),
                source: "# Notes".to_owned(),
            },
            "what an inserted cell holds is shown"
        );

        let Operation::Tool { name, input } = decoded("mcp__db__drop", json!({"table": "users"}))
        else {
            panic!()
        };
        assert_eq!(name, "mcp__db__drop");
        assert!(input.contains("\"table\": \"users\""));
    }

    /// Round 2, finding 3: a request that lacks a field needed to explain its effect is
    /// refused with why, never shown to be allowed.
    #[test]
    fn a_request_that_cannot_be_shown_whole_is_refused() {
        for (name, input) in [
            ("Bash", json!({"description": "no command"})),
            ("Edit", json!({"file_path": "/a.rs", "new_string": "b"})),
            ("MultiEdit", json!({"file_path": "/a.rs", "edits": []})),
            ("Write", json!({"file_path": "/a.rs"})),
            (
                "NotebookEdit",
                json!({"notebook_path": "/n.ipynb", "new_source": "x"}),
            ),
            (
                "NotebookEdit",
                json!({"notebook_path": "/n.ipynb", "cell_id": "c", "edit_mode": "merge"}),
            ),
            (
                "NotebookEdit",
                json!({"notebook_path": "/n.ipynb", "edit_mode": "insert", "new_source": "x"}),
            ),
            (
                "NotebookEdit",
                json!({"notebook_path": "/n.ipynb", "cell_id": "c", "cell_type": "raw",
                    "new_source": "x"}),
            ),
            ("WebFetch", json!("not an object")),
        ] {
            assert!(
                operation(name, &input, "/work").is_err(),
                "{name} {input} was decoded"
            );
        }
        assert!(
            operation("Bash", &json!({"command": "ls"}), "").is_err(),
            "a command whose folder is not known"
        );
    }

    #[test]
    fn a_question_is_read_from_its_tools_input() {
        let input = json!({"questions": [{
            "question": "Which branch?", "header": "Branch",
            "options": [{"label": "main", "description": "the default"}, {"label": "dev"}],
            "multiSelect": false
        }]});
        let questions = questions("r1", &input).unwrap();
        let question = questions.current().unwrap();
        assert_eq!(question.prompt, "Which branch?");
        assert_eq!(question.place, None, "one question has no place");
        assert_eq!(question.options.len(), 2);
        assert_eq!(question.options[0].detail.as_deref(), Some("the default"));
    }

    /// Round 2, finding 14: a question the panel cannot ask faithfully (one asking only for
    /// words) is refused, with why, rather than coerced into one it can. One that takes several
    /// options is asked as one that takes several.
    #[test]
    fn a_question_the_panel_cannot_ask_faithfully_is_refused() {
        let words = json!({"questions": [{"question": "Why?", "options": []}]});
        assert!(questions("r1", &words).err().unwrap().contains("in words"));
        let several = json!({"questions": [{
            "question": "Which?", "options": [{"label": "a"}, {"label": "b"}], "multiSelect": true
        }]});
        let questions = questions("r1", &several).unwrap();
        let shape = questions.current().unwrap().shape;
        assert!(shape.several && shape.words, "{shape:?}");
    }

    /// `ExitPlanMode` asks to carry out its plan: an approval of the plan, whole, as
    /// 2.1.328 sends it (with the file it saved it in, which is not shown); one with no plan
    /// cannot be shown and is refused.
    #[test]
    fn a_plan_asks_to_be_approved_whole() {
        let plan = "## Context\nAdd `hello.txt`.\n\n## Steps\n1. Write it.\n";
        let (title, asked) = operation(
            "ExitPlanMode",
            &json!({"plan": plan, "planFilePath": "/home/user/.claude/plans/p.md"}),
            "/work",
        )
        .unwrap();
        assert_eq!(title, "Approve this plan?");
        assert_eq!(
            asked,
            Operation::Plan {
                plan: plan.to_owned()
            }
        );
        for input in [json!({}), json!({"plan": " "})] {
            assert!(
                operation("ExitPlanMode", &input, "/work").is_err(),
                "{input}"
            );
        }
        assert_ne!(declined("ExitPlanMode"), DECLINED);
        assert_eq!(declined("Bash"), DECLINED);
    }
}
