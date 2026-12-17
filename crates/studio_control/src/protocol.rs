//! The control socket's protocol (spec 055, The control socket): JSON lines. A call is `{"id",
//! "method", "params"}`; its answer is `{"id", "result"}` or `{"id", "error": {"code",
//! "message"}}`, on one line each. `events` answers its call again, with the same id, at every new
//! revision.
//!
//! `do` takes `name`, `args`, `window`, `tab` and `caller`: who asks, by its own name, which Studio's
//! status bar shows beside the action and uses for nothing else (at most
//! `activity::CALLER_MAX_CHARS` characters are shown). The client sends the program that ran it,
//! or `--caller`, or `OMNIGRAPH_STUDIO_CALLER` ([`crate::caller`]); a program that calls the socket
//! itself sets it as it likes, as Studio's agent panel names itself "Agent panel".

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The methods, in the order `help` lists them.
pub const METHODS: [&str; 4] = ["help", "view", "do", "events"];

/// The parameters `do` takes, each with whether it only labels the call: `help` lists their names
/// as `do` ([`do_params`]), so a client sends a parameter only to a Studio that takes it, since
/// an older one refuses a call with a parameter it does not know. A label is left out for such a
/// Studio; any other refuses the call, which without it would run something else.
pub const DO_PARAMS: [(&str, bool); 5] = [
    ("name", false),
    ("args", false),
    ("window", false),
    ("tab", false),
    ("caller", true),
];

/// The names of [`DO_PARAMS`], as `help` lists them.
pub fn do_params() -> Vec<&'static str> {
    DO_PARAMS.iter().map(|(name, _)| *name).collect()
}

/// How many connections the control socket holds at once; one more is refused with [`Code::Busy`].
pub const MAX_CONNECTIONS: usize = 8;
/// How long a call waits for Studio's answer before it answers [`Code::Timeout`]. A call Studio
/// had not taken up by then is never run.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// The most bytes a call's id takes as JSON; a longer one is refused.
pub const MAX_ID_BYTES: usize = 128;
/// The most bytes an answer's line takes, its newline left out: the workspace snapshot at its
/// cap, and room for the envelope around it with an id at its longest. A longer answer is
/// replaced by [`Code::TooLarge`].
pub const MAX_ANSWER_BYTES: usize =
    studio_workspace::workspace_snapshot::MAX_BYTES + MAX_ID_BYTES + 64;
/// The most bytes a call's line takes. Past it the call is refused and the connection closed,
/// since the rest of the line cannot be told from the next call.
pub const MAX_CALL_BYTES: usize = 256 * 1024;

/// The message of [`Code::Refused`] while the person has not let other programs control Studio.
pub const GATE_CLOSED: &str = "Other programs can't control Studio. Turn on Settings › Control › Allow other programs, such as agents, to control Studio.";

/// A call, as read from its line.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Call {
    /// Given back with the answer: any JSON value, at most [`MAX_ID_BYTES`].
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// Why a call did nothing, or what it could not do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// The person has not let other programs control Studio ([`GATE_CLOSED`]).
    Refused,
    /// The action is not one agents may run, or no action has the name.
    NotOffered,
    /// The arguments do not fit the action's schema; `field` names where.
    BadArgs,
    /// No window has the id or the graph named.
    WindowNotFound,
    /// More than one window fits, and none was named: `candidates` lists them.
    Ambiguous,
    /// The action is not available in that window, or the tab named, now; the message says why.
    NotAvailable,
    /// The action ran and declined in its window, which says why to the person too, or changed
    /// nothing the workspace snapshot describes; nothing was done.
    Declined,
    /// Studio did not answer in [`CALL_TIMEOUT`].
    Timeout,
    /// The call or its answer is longer than the control socket takes.
    TooLarge,
    /// The control socket holds [`MAX_CONNECTIONS`] connections already.
    Busy,
    /// The line is not a call.
    BadRequest,
    /// No method has the name.
    UnknownMethod,
    /// Studio is closing, or could not answer.
    Failed,
}

impl Code {
    /// The client's exit code for an answer with this code (spec 055, The client).
    pub fn exit_code(self) -> i32 {
        use crate::client::{EXIT_BUSY, EXIT_FAILED, EXIT_USAGE, EXIT_WINDOW};
        match self {
            Code::BadArgs | Code::NotOffered => EXIT_USAGE,
            Code::WindowNotFound | Code::Ambiguous => EXIT_WINDOW,
            Code::Busy => EXIT_BUSY,
            Code::Refused
            | Code::NotAvailable
            | Code::Declined
            | Code::Timeout
            | Code::TooLarge
            | Code::BadRequest
            | Code::UnknownMethod
            | Code::Failed => EXIT_FAILED,
        }
    }
}

/// An error answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallError {
    pub code: Code,
    pub message: String,
    /// For [`Code::BadArgs`]: the argument at fault, as `view.filters[0].op`; empty for the
    /// arguments as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// For [`Code::Ambiguous`]: the windows that fit, each as the snapshot names it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<Value>,
}

impl CallError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            field: None,
            candidates: Vec::new(),
        }
    }

    pub fn refused() -> Self {
        Self::new(Code::Refused, GATE_CLOSED)
    }
}

/// What a call is answered with.
pub type Answer = Result<Value, CallError>;

/// An answer's line, without its newline: at most [`MAX_ANSWER_BYTES`], or the line saying it
/// was too large.
pub fn answer_line(id: &Value, answer: &Answer) -> String {
    let line = |answer: &Answer| {
        let envelope = match answer {
            Ok(result) => serde_json::json!({"id": id, "result": result}),
            Err(error) => serde_json::json!({"id": id, "error": error}),
        };
        serde_json::to_string(&envelope).unwrap_or_default()
    };
    let written = line(answer);
    if written.len() <= MAX_ANSWER_BYTES {
        return written;
    }
    line(&Err(CallError::new(
        Code::TooLarge,
        format!(
            "The answer took {} bytes, more than the control socket's {MAX_ANSWER_BYTES}.",
            written.len()
        ),
    )))
}

/// An answer read back from its line, as the client reads it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AnswerLine {
    #[serde(default)]
    pub id: Value,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<CallError>,
}

impl AnswerLine {
    /// The answer the line gives: exactly one of a result and an error, or a failure.
    pub fn into_answer(self) -> Answer {
        match (self.result, self.error) {
            (None, Some(error)) => Err(error),
            (Some(result), None) => Ok(result),
            (Some(_), Some(_)) => Err(CallError::new(
                Code::Failed,
                "Studio answered with both a result and an error.",
            )),
            (None, None) => Err(CallError::new(
                Code::Failed,
                "Studio answered with neither a result nor an error.",
            )),
        }
    }
}
