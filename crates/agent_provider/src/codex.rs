//! Codex over its app server: `codex app-server`, JSON-RPC a line at a time. Studio starts one
//! thread per conversation and a turn per message; the server asks before a command or a
//! change to files, and the person's answer goes back as the request's result.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::models::{self, Stage};
use crate::process::{self, Out, Protocol, text};
use crate::questions::{Questions, Step};
use crate::{
    AnswerShape, Approval, Command, ContextUsage, Decision, Delta, FileChange, FileChangeKind,
    InteractionId, ItemKind, ItemShape, Label, Operation, Outcome, Presentation, Provider,
    ProviderId, Question, QuestionOption, RequestId, Session, SessionConfig, StartError, ToolKind,
    TurnEnd,
};

pub(crate) struct Codex;

impl Provider for Codex {
    fn id(&self) -> ProviderId {
        ProviderId::Codex
    }

    fn start(&self, config: SessionConfig) -> Result<Session, StartError> {
        let protocol = AppServer::new(&config);
        let info = ProviderId::Codex.info();
        // Studio's instructions, where its row says they go: at launch or on the thread.
        let mut args = vec!["app-server".to_owned()];
        args.extend(info.instructions.args(Some(&config.context.instructions())));
        process::run(
            info,
            &args,
            &config.cwd,
            config.make_cwd,
            &config.context,
            protocol,
        )
    }
}

/// A request from the server that waits on the person: its JSON-RPC id and what it asks.
struct Pending {
    rpc_id: Value,
    questions: Option<Questions>,
    /// For an approval of a file change, the item whose changes it shows, and why it was asked:
    /// a revision of those changes asks again (fourth review of PR #232, finding 1).
    files: Option<FilesAsked>,
}

/// What an approval of a file change rests on: the item that holds its changes.
struct FilesAsked {
    item: String,
    reason: Option<String>,
}

/// How an approval is titled, in a few words: what it runs, reaches or changes. Every line of
/// it is in the card's details.
fn title(operation: &Operation) -> String {
    let name = |path: &str| path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned();
    match operation {
        Operation::Network { host, .. } => format!("Reach {host}"),
        Operation::Files { changes } => {
            let mut paths: Vec<&str> = changes.iter().map(|change| change.path.as_str()).collect();
            paths.dedup();
            match (paths.as_slice(), changes.first().map(|change| &change.kind)) {
                ([path], Some(crate::FileChangeKind::Add)) => format!("Create {}", name(path)),
                ([path], Some(crate::FileChangeKind::Delete)) => format!("Delete {}", name(path)),
                ([path], _) => format!("Edit {}", name(path)),
                (paths, _) => format!("Change {} files", paths.len()),
            }
        }
        // What the command does, as Studio's table of commands tells it; "Run a command" for
        // one it cannot tell.
        Operation::Command { command, .. } => crate::does(command).title().to_owned(),
        _ => "Run a command".to_owned(),
    }
}

/// The message the server was given, from Studio's `turn/start` to the turn's end: Studio's
/// request, the JSON-RPC id that asked, the server's turn once the answer to that request names
/// it, and whether Stop was asked before it did (finding 7).
struct Given {
    request: RequestId,
    rpc: u64,
    /// Whether the answer to its `turn/start` has come: it is read once, and names the turn.
    answered: bool,
    turn: Option<String>,
    stop: Stop,
    /// What the server asked the person in this turn, by its request id; dropped with the
    /// turn, so an answer after it ends reaches nothing (round 2, finding 14).
    asks: HashMap<String, Pending>,
    /// Each file change under way in this turn, by its item, decoded whole, or why it cannot be
    /// shown: what its approval shows. The turn's own, so a later turn that reuses an item id
    /// never sees it (third review, finding 4).
    changes: HashMap<String, Result<Vec<FileChange>, String>>,
    /// What came about this turn before the answer that names it, in order, read once it comes.
    early: Vec<Value>,
    /// The bytes of what `early` has taken, at most [`crate::budget::Budget::waiting_event_bytes`]:
    /// it is events waiting to be shown. A line set aside by its resolution still counts until
    /// the turn is named, so the bound holds, if anything, early.
    early_bytes: usize,
}

/// Where a message says which thread and turn it is about, by its shape in the pinned protocol
/// (codex-cli 0.170.0's app server, `codex app-server generate-ts`; third review of PR #232,
/// finding 4). One table, read for every message, so a shape is never guessed from a prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// `params.threadId` and `params.turn.id`: `turn/started`, `turn/completed`.
    Turn,
    /// `params.threadId` and `params.turnId`: every other `turn/*` and `item/*` message (diff and
    /// plan updates, deltas, items, the approval and question requests), `error` and
    /// `thread/tokenUsage/updated`.
    TurnId,
    /// `params.threadId` alone: `serverRequest/resolved`.
    Thread,
    /// The older protocol's approvals, `execCommandApproval` and `applyPatchApproval`, which name
    /// a conversation but no turn: Studio cannot tell which turn they belong to.
    Legacy,
    /// About no turn (account, thread and server state).
    Unscoped,
}

fn shape(method: &str) -> Shape {
    match method {
        "turn/started" | "turn/completed" => Shape::Turn,
        "serverRequest/resolved" => Shape::Thread,
        "execCommandApproval" | "applyPatchApproval" => Shape::Legacy,
        "error" | "thread/tokenUsage/updated" => Shape::TurnId,
        method if method.starts_with("turn/") || method.starts_with("item/") => Shape::TurnId,
        _ => Shape::Unscoped,
    }
}

/// Whether Studio's account of a turn depends on the message: one of these that names no thread
/// or turn breaks the protocol; any other that does is set aside.
fn essential(method: &str, request: bool) -> bool {
    request
        || matches!(
            method,
            "turn/started"
                | "turn/completed"
                | "item/started"
                | "item/completed"
                | "item/agentMessage/delta"
                | "item/reasoning/summaryTextDelta"
                | "item/reasoning/textDelta"
                | "item/commandExecution/outputDelta"
        )
}

/// Where a notice or a request about a turn belongs.
#[derive(Debug, PartialEq, Eq)]
enum Gate {
    /// Studio's turn.
    Ours,
    /// A turn whose `turn/start` Studio has not had the answer to yet.
    Early,
    /// Another thread's or turn's, or a turn that has ended.
    Stale,
    /// An essential message that names no thread or no turn.
    Broken,
    /// A message Studio cannot place and does not need: set aside.
    Ignored,
}

/// How many notices may come before the answer that names their turn; their bytes are bounded
/// too ([`Given::early_bytes`]).
const EARLY_MOST: usize = 4096;

/// Who reviews what Codex asks, whatever the access: the person, through Studio, never a
/// reviewer Codex runs itself (third review of PR #232, finding 3).
const REVIEWER: &str = "user";

/// Each sandbox as `thread/start` asks for it and as the thread's answer says it runs.
const SANDBOXES: &[(&str, &str)] = &[
    ("read-only", "readOnly"),
    ("workspace-write", "workspaceWrite"),
    ("danger-full-access", "dangerFullAccess"),
];

/// How the thread Codex made differs from the one Studio asked for, in the person's words, or
/// `None` when it does not. Each setting is read from Codex's answer (`ThreadStartResponse`,
/// `ThreadResumeResponse`) and compared with what was asked; one the answer leaves out is a
/// difference, never assumed (third review of PR #232, finding 3).
fn differs(result: &Value, cwd: &str, approval: &str, sandbox: &str) -> Option<String> {
    let said = |field: &str| {
        result
            .get(field)
            .map_or_else(|| "none".to_owned(), Value::to_string)
    };
    let folder = result.get("cwd").and_then(Value::as_str);
    if !folder.is_some_and(|folder| same_folder(folder, cwd)) {
        return Some(format!("in the folder {}, not {cwd:?}", said("cwd")));
    }
    if result.get("approvalPolicy").and_then(Value::as_str) != Some(approval) {
        return Some(format!(
            "with the approval policy {}, not {approval:?}",
            said("approvalPolicy")
        ));
    }
    if result.get("approvalsReviewer").and_then(Value::as_str) != Some(REVIEWER) {
        return Some(format!(
            "with approvals reviewed by {}, not by you",
            said("approvalsReviewer")
        ));
    }
    let runs = result.get("sandbox").unwrap_or(&Value::Null);
    let kind = SANDBOXES
        .iter()
        .find(|(asked, _)| *asked == sandbox)
        .map(|(_, kind)| *kind);
    let networked = runs.get("networkAccess").and_then(Value::as_bool);
    // A read-only sandbox that reaches the network would do without asking what Ask says it
    // asks about.
    let same =
        kind == Some(text(runs, "type")) && (kind != Some("readOnly") || networked == Some(false));
    (!same).then(|| format!("in the sandbox {}, not {sandbox:?}", said("sandbox")))
}

/// Whether two folders are one: as written, or once links are followed.
fn same_folder(a: &str, b: &str) -> bool {
    a == b
        || std::fs::canonicalize(a)
            .ok()
            .zip(std::fs::canonicalize(b).ok())
            .is_some_and(|(a, b)| a == b)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    NotAsked,
    /// Asked before the server named the turn: asked of it once it does.
    Waiting,
    Sent,
}

/// Codex's dialect as deltas. The session gives it one message at a time, once its thread is
/// made ([`Delta::Accepting`]); a turn's notices count only for the thread and the turn it was
/// given, and anything else is dropped (finding 6).
///
/// Which turn is Studio's is said by the answer to its `turn/start`, and nothing else (round 2
/// of the PR #232 review, finding 7): a notice that comes before that answer is held until it
/// comes, then read; one for another thread or turn is dropped (a request among them declined);
/// one that names no thread or turn is a broken protocol, and ends the session, said so.

#[derive(Default)]
pub(crate) struct AppServer {
    /// Studio's instructions ([`crate::PromptContext::instructions`]).
    instructions: String,
    model: Option<String>,
    effort: Option<String>,
    cwd: String,
    access: crate::Access,
    next_id: u64,
    /// The id of the `thread/start` request, whose answer names the thread.
    thread_request: Option<u64>,
    /// The thread it was started to resume, while that is being asked.
    resuming: Option<String>,
    thread: Option<String>,
    given: Option<Given>,
}

impl AppServer {
    pub(crate) fn new(config: &SessionConfig) -> Self {
        Self {
            instructions: config.context.instructions(),
            model: config.model.clone(),
            effort: config.effort.clone(),
            cwd: config.cwd.to_string_lossy().into_owned(),
            resuming: config.resume.clone(),
            access: config.access,
            ..Self::default()
        }
    }

    /// Asks for its conversation: the thread it was told to resume, so it remembers what was
    /// said before, else a new one. What it may do without asking is told either way.
    fn open_thread(&mut self, out: &Out) {
        let mut params = json!({"cwd": self.cwd});
        // What it may do without asking, told when the thread is made (finding 2).
        if let crate::Launch::Thread { approval, sandbox } =
            ProviderId::Codex.info().policy(self.access).launch
        {
            params["approvalPolicy"] = json!(approval);
            params["sandbox"] = json!(sandbox);
        }
        params["approvalsReviewer"] = json!(REVIEWER);
        // The model and effort chosen, and Studio's instructions, where the row says they go.
        self.pass(Stage::Thread, &mut params);
        ProviderId::Codex.info().instructions.field(
            Stage::Thread,
            Some(&self.instructions),
            &mut params,
        );
        let method = match &self.resuming {
            Some(thread) => {
                params["threadId"] = json!(thread);
                params["excludeTurns"] = json!(true);
                "thread/resume"
            }
            None => "thread/start",
        };
        self.thread_request = Some(self.request(out, method, params));
    }

    /// Puts the chosen model and effort into the parameters of a request at `stage`.
    fn pass(&self, stage: Stage, params: &mut Value) {
        ProviderId::Codex.info().models.fields(
            stage,
            self.model.as_deref(),
            self.effort.as_deref(),
            params,
        );
    }

    fn request(&mut self, out: &Out, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        out.write(&json!({"id": self.next_id, "method": method, "params": params}));
        self.next_id
    }

    fn start_turn(&mut self, out: &Out, request: RequestId, message: crate::Message) {
        let Some(thread) = self.thread.clone() else {
            // The session gives a message only once the thread is made.
            out.emit(Delta::DispatchFailed {
                request,
                error: "Codex has no conversation to take it.".to_owned(),
            });
            return;
        };
        // Studio's context is an input of its own, before the person's words.
        let input: Vec<Value> = message
            .context
            .iter()
            .chain([&message.text])
            .map(|text| json!({"type": "text", "text": text, "text_elements": []}))
            .collect();
        let mut params = json!({"threadId": thread, "input": input});
        self.pass(Stage::Turn, &mut params);
        let rpc = self.request(out, "turn/start", params);
        self.given = Some(Given {
            request,
            rpc,
            answered: false,
            turn: None,
            stop: Stop::NotAsked,
            asks: HashMap::new(),
            changes: HashMap::new(),
            early: Vec::new(),
            early_bytes: 0,
        });
        // Written, not yet taken: its answer to `turn/start` says it has the message.
    }

    /// The answer to Studio's `turn/start` names its turn: a Stop asked before is asked now,
    /// and what came before the answer is read.
    fn name_turn(&mut self, turn: String, out: &Out) {
        let Some(given) = &mut self.given else {
            return;
        };
        // It took the message: dispatched now, before anything it said of the turn is read.
        out.emit(Delta::InputDispatched {
            request: given.request,
        });
        given.answered = true;
        given.turn = Some(turn);
        let early = std::mem::take(&mut given.early);
        given.early_bytes = 0;
        if given.stop == Stop::Waiting {
            self.interrupt(out);
        }
        for line in early {
            self.line(line, out);
        }
    }

    /// Where a message about a turn belongs, by its shape; `None` for one about no turn.
    fn gate(&self, method: &str, params: &Value, request: bool) -> Option<Gate> {
        let turn = match shape(method) {
            Shape::Unscoped | Shape::Thread | Shape::Legacy => return None,
            Shape::Turn => params
                .get("turn")
                .map(|turn| text(turn, "id"))
                .unwrap_or_default(),
            Shape::TurnId => text(params, "turnId"),
        };
        let thread = text(params, "threadId");
        // An error about the conversation rather than a turn is still said.
        if method == "error" && turn.is_empty() {
            return None;
        }
        if thread.is_empty() || turn.is_empty() {
            return Some(if essential(method, request) {
                Gate::Broken
            } else {
                Gate::Ignored
            });
        }
        if self.thread.as_deref() != Some(thread) {
            return Some(Gate::Stale);
        }
        Some(match self.given.as_ref().map(|given| &given.turn) {
            None => Gate::Stale,
            Some(None) => Gate::Early,
            Some(Some(named)) if named == turn => Gate::Ours,
            Some(Some(_)) => Gate::Stale,
        })
    }

    /// The server settled request `key` itself: one waiting on the person goes, and one still
    /// held before its turn was named is never shown (third review, finding 4).
    fn settle(&mut self, key: String, out: &Out) {
        let Some(given) = &mut self.given else {
            return;
        };
        let held = given.early.len();
        given.early.retain(|line| {
            line.get("method").is_none()
                || line.get("id").map(Value::to_string).as_deref() != Some(key.as_str())
        });
        if given.early.len() != held {
            return;
        }
        if let Some(pending) = given.asks.remove(&key) {
            let id = match &pending.questions {
                Some(questions) => questions.current().map(|q| q.id.clone()),
                None => Some(InteractionId::of_program(key, 0)),
            };
            if let Some(id) = id {
                out.emit(Delta::Resolved { id });
            }
        }
    }

    /// Asks the server to stop the turn it was given, once it has named it.
    fn interrupt(&mut self, out: &Out) {
        let (Some(thread), Some(given)) = (self.thread.clone(), &mut self.given) else {
            return;
        };
        match (&given.turn, given.stop) {
            (_, Stop::Sent) => {}
            (None, _) => given.stop = Stop::Waiting,
            (Some(turn), _) => {
                let turn = turn.clone();
                given.stop = Stop::Sent;
                self.request(
                    out,
                    "turn/interrupt",
                    json!({"threadId": thread, "turnId": turn}),
                );
            }
        }
    }

    /// Declines a request Studio cannot show the person whole, and says why: never asked, so
    /// never allowed (round 2, findings 3 and 14). A question is declined by answering nothing.
    fn refuse(&mut self, rpc_id: Value, method: &str, why: &str, out: &Out) {
        let result = match method {
            "item/tool/requestUserInput" => json!({"answers": {}}),
            _ => json!({"decision": "decline"}),
        };
        out.write(&json!({"id": rpc_id, "result": result}));
        out.emit(Delta::Notice(format!(
            "Studio declined what Codex asked without asking you: {why}."
        )));
    }

    /// Whether a notice is about this session's thread.
    fn ours(&self, params: &Value) -> bool {
        self.thread.as_deref() == Some(text(params, "threadId"))
    }

    fn server_request(&mut self, rpc_id: Value, method: &str, params: &Value, out: &Out) {
        // The program's id for the request, kept whole: never parsed back out of a string.
        let request = rpc_id.to_string();
        // A request is answered by its id alone: one with no usable id, or the id of one still
        // waiting, could only be answered as another, so it is never shown (third review of
        // PR #232, finding 2). The one waiting keeps its own answer.
        if rpc_id.is_null() || rpc_id.as_str().is_some_and(str::is_empty) {
            out.emit(Delta::Notice(format!(
                "Codex asked ({method}) without an id Studio could answer; it showed nothing."
            )));
            return;
        }
        if self
            .given
            .as_ref()
            .is_some_and(|given| given.asks.contains_key(&request))
        {
            out.emit(Delta::Notice(format!(
                "Codex asked again ({method}) with the id of a request that still waits; Studio \
                 kept the first and did not show the second."
            )));
            return;
        }
        let tool_id = params
            .get("itemId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let reason = params
            .get("reason")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if shape(method) == Shape::Legacy {
            // The older protocol's approval names no turn: Studio cannot say what it belongs to,
            // so it is never asked (third review, finding 4).
            return self.refuse(
                rpc_id,
                method,
                "it asked in Codex's older protocol, which does not say which turn it is for",
                out,
            );
        }
        let asked = match method {
            "item/commandExecution/requestApproval" => {
                command_operation(params).map(|operation| Asked::Approval {
                    title: title(&operation),
                    operation,
                })
            }
            "item/fileChange/requestApproval" => self
                .file_operation(tool_id.as_deref(), params)
                .map(|operation| Asked::Approval {
                    title: title(&operation),
                    operation,
                }),
            "item/tool/requestUserInput" => questions(&request, params).map(Asked::Questions),
            _ => {
                out.write(&json!({
                    "id": rpc_id,
                    "error": {"code": -32601, "message": "Studio does not answer this request"},
                }));
                return;
            }
        };
        // What the person is asked belongs to the turn the server was given; one asked outside
        // it reaches no one, and goes with it when it ends (round 2, finding 14).
        let Some(given) = &mut self.given else {
            return self.refuse(rpc_id, method, "it asked outside a turn", out);
        };
        let asked = match asked {
            Ok(asked) => asked,
            Err(why) => return self.refuse(rpc_id, method, &why, out),
        };
        match asked {
            Asked::Approval { title, operation } => {
                let files = matches!(operation, Operation::Files { .. }).then(|| FilesAsked {
                    item: tool_id.clone().unwrap_or_default(),
                    reason: reason.clone(),
                });
                given.asks.insert(
                    request.clone(),
                    Pending {
                        rpc_id,
                        questions: None,
                        files,
                    },
                );
                out.emit(Delta::Approval {
                    approval: Approval {
                        id: InteractionId::of_program(request, 0),
                        item: None,
                        title: title.to_owned(),
                        reason,
                        operation,
                    },
                    item_key: tool_id,
                });
            }
            Asked::Questions(questions) => {
                if let Some(first) = questions.current() {
                    out.emit(Delta::Question(first.clone()));
                }
                given.asks.insert(
                    request,
                    Pending {
                        rpc_id,
                        questions: Some(questions),
                        files: None,
                    },
                );
            }
        }
    }

    /// A file change's approval, from the item that announced the change: `Err` when Studio was
    /// not shown it whole, or when the approval would also let Codex write anywhere under a
    /// folder for the rest of the session, a lasting grant Studio does not give.
    fn file_operation(&self, item: Option<&str>, params: &Value) -> Result<Operation, String> {
        if let Some(root) = params.get("grantRoot").and_then(Value::as_str) {
            return Err(format!(
                "it would also let it write anywhere under {root} for the rest of the session"
            ));
        }
        self.files_of(item.ok_or("it named no change")?)
    }

    /// The operation the changes of item `item` are now, as this turn was last shown them.
    fn files_of(&self, item: &str) -> Result<Operation, String> {
        let changes = self.given.as_ref().map(|given| &given.changes);
        match changes.and_then(|changes| changes.get(item)) {
            Some(Ok(changes)) if !changes.is_empty() => Ok(Operation::Files {
                changes: changes.clone(),
            }),
            Some(Ok(_)) => Err("it showed no file of the change".to_owned()),
            Some(Err(why)) => Err(why.clone()),
            None => Err("it did not show the change first".to_owned()),
        }
    }

    /// Codex says what the changes of item `item` are, when it starts the item and each time
    /// it revises the patch (`item/fileChange/patchUpdated`). An approval that waits on those
    /// changes showed what they were, so it no longer describes what it would allow: it is
    /// withdrawn, and asked again about the changes as they are now, under a new instance, so a
    /// decision on the card that showed the old ones reaches nothing; changes Studio cannot show
    /// whole are declined (fourth review of PR #232, finding 1).
    fn revise_changes(&mut self, item: &str, changes: Option<&Value>, out: &Out) {
        let changes: Result<Vec<FileChange>, String> = changes
            .and_then(Value::as_array)
            .ok_or_else(|| "it gave no changes".to_owned())
            .and_then(|changes| changes.iter().map(file_change).collect());
        let Some(given) = &mut self.given else {
            return;
        };
        if given.changes.get(item) == Some(&changes) {
            return;
        }
        given.changes.insert(item.to_owned(), changes);
        let waiting: Vec<String> = given
            .asks
            .iter()
            .filter(|(_, pending)| pending.files.as_ref().is_some_and(|f| f.item == item))
            .map(|(request, _)| request.clone())
            .collect();
        for request in waiting {
            let operation = self.files_of(item);
            let Some(given) = &mut self.given else {
                return;
            };
            out.emit(Delta::Resolved {
                id: InteractionId::of_program(request.clone(), 0),
            });
            match operation {
                Ok(operation) => {
                    let reason = given
                        .asks
                        .get(&request)
                        .and_then(|pending| pending.files.as_ref())
                        .and_then(|files| files.reason.clone());
                    out.emit(Delta::Notice(
                        "Codex changed its proposed changes, so Studio asks again.".to_owned(),
                    ));
                    out.emit(Delta::Approval {
                        approval: Approval {
                            id: InteractionId::of_program(request, 0),
                            item: None,
                            title: title(&operation),
                            reason,
                            operation,
                        },
                        item_key: Some(item.to_owned()),
                    });
                }
                Err(why) => {
                    if let Some(pending) = given.asks.remove(&request) {
                        self.refuse(
                            pending.rpc_id,
                            "item/fileChange/requestApproval",
                            &format!("it changed what it proposes, and {why}"),
                            out,
                        );
                    }
                }
            }
        }
    }
}

/// What a server request asks of the person, decoded.
enum Asked {
    Approval { title: String, operation: Operation },
    Questions(Questions),
}

/// A required text field, or why the request cannot be shown.
fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("it gave no `{key}`"))
}

/// A command's approval: the command whole and the folder it runs in, or, when it asks to reach
/// the network, the destination, with the decisions Codex offered beyond allowing it once and
/// denying it, which Studio does not offer (round 2, finding 3).
fn command_operation(params: &Value) -> Result<Operation, String> {
    // What is under review: a command, or (in later servers) a command the person typed or
    // input for a terminal already running, which this card cannot show for what it is. Only a
    // command is asked; an older server names no kind and means one (third review of PR #232,
    // finding 11).
    match params.get("kind").and_then(Value::as_str) {
        None | Some("command") => {}
        Some("writeStdin") => {
            return Err("it asks to type into a terminal already running".to_owned());
        }
        Some(other) => return Err(format!("it asks for `{other}`, which Studio cannot show")),
    }
    let command = params.get("command").and_then(Value::as_str);
    let cwd = params.get("cwd").and_then(Value::as_str);
    let environment = params
        .get("environmentId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(network) = params
        .get("networkApprovalContext")
        .filter(|n| !n.is_null())
    {
        let mut offered = Vec::new();
        for amendment in params
            .get("proposedNetworkPolicyAmendments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            offered.push(format!(
                "a lasting rule to {} {}",
                text(amendment, "action"),
                text(amendment, "host")
            ));
        }
        if params
            .get("proposedExecpolicyAmendment")
            .is_some_and(|amendment| !amendment.is_null())
        {
            offered.push("a lasting rule for commands like this one".to_owned());
        }
        return Ok(Operation::Network {
            host: required(network, "host")?.to_owned(),
            protocol: required(network, "protocol")?.to_owned(),
            command: command.map(str::to_owned),
            cwd: cwd.map(str::to_owned),
            environment,
            offered,
        });
    }
    let command = command
        .filter(|command| !command.trim().is_empty())
        .ok_or("it named no command")?;
    let cwd = cwd
        .filter(|cwd| !cwd.is_empty())
        .ok_or("it named no folder for the command")?;
    Ok(Operation::Command {
        command: command.to_owned(),
        cwd: cwd.to_owned(),
        may_move: false,
        environment,
    })
}

/// A file change as Codex's `fileChange` item gives it, with what moves it where, or why it
/// cannot be shown.
fn file_change(change: &Value) -> Result<FileChange, String> {
    let path = required(change, "path")?.to_owned();
    let kind = change.get("kind").ok_or("a change gave no kind")?;
    let kind = match text(kind, "type") {
        "add" => FileChangeKind::Add,
        "delete" => FileChangeKind::Delete,
        "update" => FileChangeKind::Update {
            move_to: kind
                .get("move_path")
                .and_then(Value::as_str)
                .filter(|to| !to.is_empty())
                .map(str::to_owned),
        },
        other => {
            return Err(format!(
                "a change of a kind Studio does not know (`{other}`)"
            ));
        }
    };
    let diff = change
        .get("diff")
        .and_then(Value::as_str)
        .ok_or("a change gave no diff")?
        .to_owned();
    Ok(FileChange {
        path,
        kind,
        diff,
        every_match: false,
    })
}

/// Every question a `requestUserInput` asks, keyed by Codex's id for each, or why the panel
/// cannot ask them faithfully: a secret, or one with no options (words only, which the panel
/// does not take yet) (round 2, finding 14).
fn questions(request: &str, params: &Value) -> Result<Questions, String> {
    let asked = params
        .get("questions")
        .and_then(Value::as_array)
        .ok_or("it gave no `questions`")?
        .iter()
        .map(|asked| {
            let key = required(asked, "id")?.to_owned();
            let prompt = required(asked, "question")?.to_owned();
            if asked.get("isSecret").and_then(Value::as_bool) == Some(true) {
                return Err(format!(
                    "\"{prompt}\" asks for a secret, which the panel does not take"
                ));
            }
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
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned),
                })
                .collect();
            if options.is_empty() || options.iter().any(|option| option.label.is_empty()) {
                return Err(format!(
                    "\"{prompt}\" asks for an answer in words, which the panel cannot take yet"
                ));
            }
            let question = Question {
                id: InteractionId::of_program(request, 0),
                header: asked
                    .get("header")
                    .and_then(Value::as_str)
                    .filter(|header| !header.is_empty())
                    .map(str::to_owned),
                prompt,
                options,
                shape: AnswerShape {
                    words: asked.get("isOther").and_then(Value::as_bool) == Some(true),
                    // Codex's questions take one option each.
                    several: false,
                },
                place: None,
            };
            Ok((key, question))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Questions::new(request, asked).ok_or_else(|| "it asked no question".to_owned())
}

impl AppServer {
    fn item(&mut self, item: &Value, started: bool, out: &Out) {
        let key = text(item, "id").to_owned();
        let kind = text(item, "type");
        if matches!(kind, "agentMessage" | "reasoning") {
            // A text item opens with its first delta, and its completion closes it with its
            // whole text, which wins over what streamed (finding 11).
            if !started {
                let (kind, full) = if kind == "agentMessage" {
                    (
                        ItemKind::Message,
                        item.get("text").and_then(Value::as_str).map(str::to_owned),
                    )
                } else {
                    let parts: Vec<&str> = ["summary", "content"]
                        .iter()
                        .flat_map(|field| item.get(*field).and_then(Value::as_array))
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    (
                        ItemKind::Reasoning,
                        (!parts.is_empty()).then(|| parts.join("\n\n")),
                    )
                };
                out.emit(Delta::TextClose { key, kind, full });
            }
            return;
        }
        // Codex's item types are its dialect: what each is, and how it draws.
        let (tool, presentation) = match kind {
            "commandExecution" => (
                ToolKind::Command,
                Presentation::of(ToolKind::Command)
                    .detail(item.get("command").and_then(Value::as_str)),
            ),
            "fileChange" => {
                if started {
                    self.revise_changes(&key, item.get("changes"), out);
                } else if let Some(given) = &mut self.given {
                    given.changes.remove(&key);
                }
                let paths: Vec<&str> = item
                    .get("changes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|change| text(change, "path"))
                    .collect();
                (
                    ToolKind::Edit,
                    Presentation::of(ToolKind::Edit).detail(Some(paths.join(", "))),
                )
            }
            "webSearch" => (
                ToolKind::Web,
                Presentation::of(ToolKind::Web)
                    .label(Label::verbs("Searching the web", "Searched the web"))
                    .detail(item.get("query").and_then(Value::as_str)),
            ),
            "mcpToolCall" | "dynamicToolCall" => {
                let tool = text(item, "tool");
                (
                    ToolKind::Other,
                    Presentation::of(ToolKind::Other)
                        .label(Label::verbs(
                            format!("Calling {tool}"),
                            format!("Called {tool}"),
                        ))
                        .title(tool)
                        .detail(item.get("server").and_then(Value::as_str)),
                )
            }
            "collabAgentToolCall" | "subAgentActivity" => {
                (ToolKind::Task, Presentation::of(ToolKind::Task))
            }
            _ => return,
        };
        let shape = ItemShape::tool(tool, presentation);
        if started {
            out.emit(Delta::ItemOpen { key, shape });
        } else {
            let outcome = match text(item, "status") {
                "failed" => Outcome::Failed,
                "declined" => Outcome::Declined,
                _ => Outcome::Done,
            };
            let summary = item
                .get("exitCode")
                .and_then(Value::as_i64)
                .filter(|code| *code != 0)
                .map(|code| format!("exit {code}"));
            // A command's whole output, which wins over what streamed (finding 11).
            let content = item
                .get("aggregatedOutput")
                .and_then(Value::as_str)
                .map(str::to_owned);
            out.emit(Delta::ItemClose {
                key,
                shape,
                outcome,
                summary,
                content,
            });
        }
    }
}

/// The parameters of Studio's `initialize`.
fn initialize() -> Value {
    json!({
        "clientInfo": {"name": "omnigraph-studio", "title": "Omnigraph Studio", "version": env!("CARGO_PKG_VERSION")},
        "capabilities": null,
    })
}

/// How Codex is asked which models it has: its app server, `initialize`, then `model/list`, page
/// by page (`ModelListParams`, `ModelListResponse` in codex-cli 0.170.0's
/// `codex app-server generate-ts`). Which models it lists does not depend on the access.
pub(crate) fn models_query(_: crate::Access) -> models::Query {
    models::Query {
        args: vec!["app-server".to_owned()],
        dialect: Box::new(ModelList::default()),
    }
}

/// Codex's side of `model/list`: the id of the page asked for, and the models so far.
#[derive(Default)]
struct ModelList {
    asked: u64,
    pages: usize,
    offered: models::Offered,
}

impl ModelList {
    fn page(&mut self, cursor: Option<&str>) -> Value {
        self.asked += 1;
        let mut params = json!({});
        if let Some(cursor) = cursor {
            params["cursor"] = json!(cursor);
        }
        json!({"id": self.asked, "method": "model/list", "params": params})
    }
}

impl models::Dialect for ModelList {
    fn start(&mut self) -> Vec<Value> {
        self.asked = 1;
        vec![
            json!({"id": 1, "method": "initialize", "params": initialize()}),
            json!({"method": "initialized"}),
            self.page(None),
        ]
    }

    fn line(&mut self, line: &Value) -> models::Step {
        // A notice, or a request of the server's: neither answers Studio.
        if line.get("method").is_some() {
            return models::Step::Wait;
        }
        let Some(id) = line.get("id").and_then(Value::as_u64) else {
            return models::Step::Wait;
        };
        if let Some(error) = line.get("error") {
            let message = models::bounded(error.get("message").and_then(Value::as_str));
            return models::Step::Done(Err(
                message.unwrap_or_else(|| "It refused without saying why.".to_owned())
            ));
        }
        if id != self.asked {
            return models::Step::Wait;
        }
        let result = line.get("result").unwrap_or(&Value::Null);
        let Some(data) = result.get("data").and_then(Value::as_array) else {
            return models::Step::Done(Err("It gave no models.".to_owned()));
        };
        let listed: Vec<(bool, models::Model)> = data
            .iter()
            .filter(|model| model.get("hidden").and_then(Value::as_bool) != Some(true))
            .filter_map(|model| {
                let field = |name: &str| model.get(name).and_then(Value::as_str);
                let efforts = model
                    .get("supportedReasoningEfforts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|effort| {
                        Some(models::Effort {
                            id: models::bounded(
                                effort.get("reasoningEffort").and_then(Value::as_str),
                            )?,
                            about: models::bounded(
                                effort.get("description").and_then(Value::as_str),
                            ),
                        })
                    });
                let listed = models::model(
                    // What `thread/start` takes is the model, which the preset's id names too.
                    field("model").or(field("id")),
                    field("displayName"),
                    field("description"),
                    efforts,
                    field("defaultReasoningEffort"),
                )?;
                Some((
                    model.get("isDefault").and_then(Value::as_bool) == Some(true),
                    listed,
                ))
            })
            .collect();
        for (default, model) in &listed {
            if *default && self.offered.default.is_none() {
                self.offered.default = Some(model.clone());
            }
        }
        models::keep(
            &mut self.offered.models,
            listed.into_iter().map(|(_, model)| model),
        );
        self.pages += 1;
        match result.get("nextCursor").and_then(Value::as_str) {
            Some(cursor) if self.pages < models::MOST_PAGES => {
                models::Step::Write(vec![self.page(Some(cursor))])
            }
            _ => models::Step::Done(Ok(std::mem::take(&mut self.offered))),
        }
    }
}

impl Protocol for AppServer {
    fn start(&mut self, out: &Out) {
        self.request(out, "initialize", initialize());
        out.write(&json!({"method": "initialized"}));
        self.open_thread(out);
    }

    fn line(&mut self, line: Value, out: &Out) {
        let method = text(&line, "method").to_owned();
        let params = line.get("params").cloned().unwrap_or(Value::Null);
        let request = !method.is_empty() && line.get("id").is_some();
        match self.gate(&method, &params, request) {
            None | Some(Gate::Ours) => {}
            Some(Gate::Ignored) => {
                log::debug!("agent events: Codex sent `{method}` naming no turn; set aside");
                return;
            }
            Some(Gate::Early) => {
                let Some(given) = &mut self.given else {
                    return;
                };
                let bytes = line.to_string().len();
                if given.early.len() >= EARLY_MOST
                    || given.early_bytes + bytes > crate::BUDGET.waiting_event_bytes
                {
                    out.emit(Delta::SessionFailed {
                        error: "Codex sent more about a turn than Studio holds before it is \
                                named, so Studio ended it."
                            .to_owned(),
                    });
                } else {
                    given.early_bytes += bytes;
                    given.early.push(line);
                }
                return;
            }
            // Asked with no turn given: the request's own handling refuses it in its shape.
            Some(Gate::Stale) if self.given.is_none() && line.get("id").is_some() => {}
            Some(Gate::Stale) => {
                log::warn!("agent events: Codex sent `{method}` for a turn Studio did not give it");
                if let Some(id) = line.get("id") {
                    out.write(&json!({
                        "id": id,
                        "error": {"code": -32600, "message": "not for the turn Studio gave"},
                    }));
                }
                return;
            }
            Some(Gate::Broken) => {
                out.emit(Delta::SessionFailed {
                    error: format!(
                        "Codex sent `{method}` naming no thread or turn, so Studio ended it."
                    ),
                });
                return;
            }
        }
        match (line.get("id").cloned(), method.as_str()) {
            // An answer to one of Studio's requests.
            (Some(id), "") => {
                // The answer to Studio's `turn/start` is read once; another with its id answers
                // nothing (third review, finding 4).
                if self
                    .given
                    .as_ref()
                    .is_some_and(|given| id.as_u64() == Some(given.rpc) && given.answered)
                {
                    log::warn!("agent events: Codex answered Studio's `turn/start` twice");
                    return;
                }
                let given = self
                    .given
                    .as_ref()
                    .filter(|given| id.as_u64() == Some(given.rpc))
                    .map(|given| given.request);
                if let Some(error) = line.get("error") {
                    let message = format!("Codex: {}", text(error, "message"));
                    if let Some(request) = given {
                        // The turn never started: it ends here, with why.
                        self.given = None;
                        out.emit(Delta::DispatchFailed {
                            request,
                            error: message,
                        });
                    } else if id.as_u64() == self.thread_request && self.resuming.is_some() {
                        // The thread could not be resumed. No error is known to be safe to
                        // start over from: a new thread remembers nothing, and what the person
                        // wrote next was written to the old one (third review, finding 10).
                        out.emit(Delta::SessionFailed {
                            error: format!(
                                "Codex could not continue the earlier conversation ({}), so \
                                 Studio sent it nothing.",
                                text(error, "message")
                            ),
                        });
                    } else if id.as_u64() == self.thread_request {
                        // No thread, no conversation: the session ends with why.
                        out.emit(Delta::SessionFailed { error: message });
                    } else {
                        out.emit(Delta::Notice(message));
                    }
                    return;
                }
                let result = line.get("result").unwrap_or(&Value::Null);
                if given.is_some() {
                    // The answer to `turn/start` names the turn, and nothing else does.
                    let turn = result.get("turn").map(|turn| text(turn, "id"));
                    match turn.filter(|turn| !turn.is_empty()) {
                        Some(turn) => self.name_turn(turn.to_owned(), out),
                        None => out.emit(Delta::SessionFailed {
                            error: "Codex started a turn without naming it, so Studio ended it."
                                .to_owned(),
                        }),
                    }
                } else if id.as_u64() == self.thread_request {
                    self.thread_request = None;
                    let thread = result
                        .get("thread")
                        .map(|thread| text(thread, "id").to_owned())
                        .filter(|thread| !thread.is_empty());
                    let Some(thread) = thread else {
                        out.emit(Delta::SessionFailed {
                            error: "Codex started no conversation.".to_owned(),
                        });
                        return;
                    };
                    let resumed = self.resuming.take();
                    if resumed.as_ref().is_some_and(|asked| *asked != thread) {
                        out.emit(Delta::SessionFailed {
                            error: "Codex answered with another conversation than the earlier \
                                    one Studio asked it to continue, so Studio sent it nothing."
                                .to_owned(),
                        });
                        return;
                    }
                    // What the thread runs with is checked before anything is sent to it: a
                    // prompt goes only to the thread Studio asked for (finding 3).
                    let asked = ProviderId::Codex.info().policy(self.access).launch;
                    let crate::Launch::Thread { approval, sandbox } = asked else {
                        return;
                    };
                    if let Some(how) = differs(result, &self.cwd, approval, sandbox) {
                        out.emit(Delta::SessionFailed {
                            error: format!(
                                "Codex made its conversation {how} as Studio asked, so Studio \
                                 sent it nothing."
                            ),
                        });
                        return;
                    }
                    self.thread = Some(thread.clone());
                    let model = result
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    out.emit(Delta::Ready { model });
                    out.emit(Delta::Conversation {
                        id: thread,
                        resumed: resumed.is_some(),
                    });
                    out.emit(Delta::Accepting);
                }
            }
            (Some(id), method) => self.server_request(id, method, &params, out),
            // The gate let only Studio's turn through.
            (None, "turn/started") => {
                if let Some(given) = &self.given {
                    out.emit(Delta::TurnOpen {
                        request: given.request,
                    });
                }
            }
            (None, "turn/completed") => {
                let turn = params.get("turn").unwrap_or(&Value::Null);
                let Some(request) = self.given.take().map(|given| given.request) else {
                    return;
                };
                let end = match text(turn, "status") {
                    "completed" => TurnEnd::Done,
                    "interrupted" => TurnEnd::Interrupted,
                    "failed" => TurnEnd::Failed(
                        turn.get("error")
                            .map(|error| text(error, "message").to_owned())
                            .unwrap_or_else(|| "The turn failed.".to_owned()),
                    ),
                    // A status this release does not know is not taken for success.
                    other => TurnEnd::Failed(format!("Codex ended the turn as `{other}`.")),
                };
                out.emit(Delta::TurnBoundary { request, end });
            }
            // The server no longer waits on the person for this request (finding 12).
            (None, "serverRequest/resolved") if self.ours(&params) => {
                let key = params.get("requestId").unwrap_or(&Value::Null).to_string();
                self.settle(key, out);
            }
            // What the turn's diff and plan are now: Studio draws the items themselves, and
            // takes these as read (third review, finding 4: they used to end the session).
            (None, "turn/diff/updated" | "turn/plan/updated") => {}
            (None, "item/agentMessage/delta") => out.emit(Delta::TextDelta {
                key: text(&params, "itemId").to_owned(),
                kind: ItemKind::Message,
                text: text(&params, "delta").to_owned(),
            }),
            (None, "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta") => {
                out.emit(Delta::TextDelta {
                    key: text(&params, "itemId").to_owned(),
                    kind: ItemKind::Reasoning,
                    text: text(&params, "delta").to_owned(),
                })
            }
            (None, "item/commandExecution/outputDelta") => out.emit(Delta::OutputDelta {
                key: text(&params, "itemId").to_owned(),
                text: text(&params, "delta").to_owned(),
            }),
            (None, "item/started") => {
                if let Some(item) = params.get("item") {
                    self.item(item, true, out);
                }
            }
            // A revised patch for a change under way: what its approval shows is replaced.
            (None, "item/fileChange/patchUpdated") => {
                let item = text(&params, "itemId").to_owned();
                self.revise_changes(&item, params.get("changes"), out);
            }
            (None, "item/completed") => {
                if let Some(item) = params.get("item") {
                    self.item(item, false, out);
                }
            }
            (None, "thread/tokenUsage/updated") => {
                let usage = params.get("tokenUsage").unwrap_or(&Value::Null);
                let used = usage
                    .get("last")
                    .and_then(|last| last.get("totalTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                let window = usage
                    .get("modelContextWindow")
                    .and_then(Value::as_u64)
                    .unwrap_or(ProviderId::Codex.info().context_window);
                out.emit(Delta::Usage(ContextUsage { used, window }));
            }
            // A failure the server retries by itself is not news yet.
            (None, "error") if params.get("willRetry").and_then(Value::as_bool) == Some(true) => {}
            (None, "error") => {
                let message = params
                    .get("error")
                    .map(|error| text(error, "message").to_owned())
                    .unwrap_or_default();
                out.emit(Delta::Notice(message));
            }
            _ => {}
        }
    }

    fn say(&mut self, request: RequestId, message: crate::Message, out: &Out) {
        self.start_turn(out, request, message);
    }

    fn command(&mut self, command: Command, out: &Out) {
        match command {
            // A decision answers the approval it names, waiting in this turn, or nothing.
            Command::Decide { approval, decision } => {
                let Some(asks) = self.given.as_mut().map(|given| &mut given.asks) else {
                    return;
                };
                let is_approval = asks
                    .get(&approval.request)
                    .is_some_and(|pending| pending.questions.is_none() && approval.index == 0);
                if !is_approval {
                    return;
                }
                let Some(pending) = asks.remove(&approval.request) else {
                    return;
                };
                let decision = match decision {
                    Decision::Allow => "accept",
                    Decision::Deny => "decline",
                };
                out.write(&json!({"id": pending.rpc_id, "result": {"decision": decision}}));
            }
            Command::Answer { question, answer } => {
                let Some(asks) = self.given.as_mut().map(|given| &mut given.asks) else {
                    return;
                };
                let Some(pending) = asks.get_mut(&question.request) else {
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
                let Some(pending) = asks.remove(&question.request) else {
                    return;
                };
                let answers: serde_json::Map<String, Value> = pending
                    .questions
                    .as_ref()
                    .map(Questions::answers)
                    .into_iter()
                    .flatten()
                    .map(|(id, _, chosen)| (id.to_owned(), json!({"answers": chosen})))
                    .collect();
                out.write(&json!({"id": pending.rpc_id, "result": {"answers": answers}}));
            }
            // The session asks only while it has given the server a turn.
            Command::Interrupt => self.interrupt(out),
        }
    }
}

/// What the app server writes when `written` interrupts its turn, for a replay that recorded
/// none: the request's answer, and the turn completed as interrupted.
pub(crate) fn interrupted(written: &Value) -> Option<Vec<Value>> {
    if text(written, "method") != "turn/interrupt" {
        return None;
    }
    let params = written.get("params").unwrap_or(&Value::Null);
    Some(vec![
        json!({"id": written.get("id").cloned().unwrap_or(Value::Null), "result": {}}),
        json!({"method": "turn/completed", "params": {
            "threadId": text(params, "threadId"),
            "turn": {"id": text(params, "turnId"), "status": "interrupted"},
        }}),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileChange, FileChangeKind};

    /// An approval's title says what will happen in a few words (spec 056, text pass of
    /// 2026-12-18): what it runs, the host it reaches, the file it changes or how many.
    #[test]
    fn an_approvals_title_is_a_few_words() {
        let change = |path: &str, kind| FileChange {
            path: path.to_owned(),
            kind,
            diff: String::new(),
            every_match: false,
        };
        let files = |changes| title(&Operation::Files { changes });
        let update = || FileChangeKind::Update { move_to: None };
        assert_eq!(
            files(vec![change("/w/cards.rs", update())]),
            "Edit cards.rs"
        );
        assert_eq!(
            files(vec![
                change("/w/cards.rs", update()),
                change("/w/cards.rs", update())
            ]),
            "Edit cards.rs"
        );
        assert_eq!(
            files(vec![change("/w/new.rs", FileChangeKind::Add)]),
            "Create new.rs"
        );
        assert_eq!(
            files(vec![change("/w/old.rs", FileChangeKind::Delete)]),
            "Delete old.rs"
        );
        assert_eq!(
            files(vec![
                change("/w/a.rs", update()),
                change("/w/b.rs", update())
            ]),
            "Change 2 files"
        );
        assert_eq!(
            title(&Operation::Command {
                command: "rm -rf build".to_owned(),
                cwd: "/w".to_owned(),
                may_move: false,
                environment: None,
            }),
            "Run a command"
        );
        // A command Studio's table knows is titled by what it does.
        assert_eq!(
            title(&Operation::Command {
                command: "omnigraph branch list --target dev --graph notes".to_owned(),
                cwd: "/w".to_owned(),
                may_move: false,
                environment: None,
            }),
            "Read with the omnigraph CLI"
        );
    }
}
