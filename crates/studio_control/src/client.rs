//! The client (spec 055, The client): the `omnigraph-studio` subcommands that talk to a running
//! Studio's control socket, or describe what it offers, without starting the app. What they offer
//! and how they read arguments come from the registry's own description (`registry::offered`), the
//! same one the running Studio has, so the client cannot disagree with the binary.
//!
//! ```text
//! omnigraph-studio actions [--json]
//! omnigraph-studio describe <name> [--json]
//! omnigraph-studio view [--window W] [--json]
//! omnigraph-studio do <name> [key=value …] [--args JSON] [--window W] [--tab T] [--caller NAME] [--json]
//! omnigraph-studio events
//! omnigraph-studio skill show
//! ```

use std::io::{BufRead as _, BufReader, Read, Write};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};
use studio_actions::registry::{self, Description};

use crate::check::check;
use crate::endpoint::{self, Place};
use crate::protocol::{AnswerLine, CALL_TIMEOUT, CallError, Code, MAX_ANSWER_BYTES};

/// Done.
pub const EXIT_DONE: i32 = 0;
/// Refused or failed: `--json` gives the code.
pub const EXIT_FAILED: i32 = 1;
/// A bad command line or arguments.
pub const EXIT_USAGE: i32 = 2;
/// The window was not found or is ambiguous; nothing was done.
pub const EXIT_WINDOW: i32 = 3;
/// Studio is not running, or its control socket cannot be reached.
pub const EXIT_UNREACHABLE: i32 = 4;
/// Studio is running and answered, but holds as many connections from other programs as it
/// takes ([`crate::protocol::MAX_CONNECTIONS`]): nothing was done; try again when one closes.
pub const EXIT_BUSY: i32 = 5;

const SUBCOMMANDS: [&str; 8] = [
    "actions", "describe", "view", "do", "events", "skill", "help", "--help",
];

pub const USAGE: &str = "\
Usage: omnigraph-studio <command>

Commands that talk to the running Studio through its control socket, while
Settings › Control › Allow other programs, such as agents, to control Studio
is on (as it is unless turned off):
  view [--window W] [--json]       What Studio's windows show, by identifiers
  do <name> [key=value …] [--args JSON] [--window W] [--tab T] [--caller NAME] [--json]
                                   Run an action offered to agents
  events                           A line {\"revision\": n} each time what `view`
                                   describes changes

Commands that need no running Studio:
  actions [--json]                 The actions offered to agents
  describe <name> [--json]         One action: what it does, its arguments
  skill show                       The guide for agents

Studio's palette command \"Studio: install command\" puts omnigraph-studio on PATH.

`do` names its caller to Studio, which shows the name beside the action in its status bar:
--caller NAME, else $OMNIGRAPH_STUDIO_CALLER, else the program that ran omnigraph-studio.

Exit codes: 0 done, 1 refused or failed, 2 bad command line or arguments,
3 window not found or ambiguous (nothing done), 4 Studio not running or its
control socket unreachable, 5 Studio busy: it holds as many connections from
other programs as it takes (nothing done; try again when one closes).
";

/// Whether `first`, the first argument after the program, is one of the client's subcommands.
pub fn is_subcommand(first: &str) -> bool {
    SUBCOMMANDS.contains(&first)
}

/// What the arguments after the program ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Start Studio: no arguments, or only those its platforms start it with, which
    /// `launches_app` recognises (a link, macOS's process serial number).
    App,
    /// One of the client's subcommands, which never starts Studio.
    Client,
    /// Neither: a mistyped command. It is refused, and Studio does not start.
    Unknown,
}

/// What `args` ask for, given which single arguments start the app.
pub fn launch(args: &[String], launches_app: impl Fn(&str) -> bool) -> Launch {
    match args.first() {
        None => Launch::App,
        Some(first) if is_subcommand(first) => Launch::Client,
        Some(_) if args.iter().all(|arg| launches_app(arg)) => Launch::App,
        Some(_) => Launch::Unknown,
    }
}

/// Runs the subcommand `args` names (the arguments after the program), and gives its exit
/// code; none when `args` start Studio as usual. Anything else is refused with exit 2.
pub fn run(args: &[String], launches_app: impl Fn(&str) -> bool) -> Option<i32> {
    let mut err = std::io::stderr().lock();
    match launch(args, launches_app) {
        Launch::App => None,
        Launch::Unknown => Some(usage(
            &mut err,
            &format!(
                "Unknown command `{}`.",
                args.first().map_or("", String::as_str)
            ),
        )),
        Launch::Client => {
            let place = Place::of(&studio_settings::data_dir());
            let mut out = std::io::stdout().lock();
            Some(command(args, &place, &mut out, &mut err))
        }
    }
}

/// How long the client waits for Studio to answer a call: the call's own deadline in Studio,
/// after which Studio answers `timeout`, and a margin for the answer to travel. A Studio that
/// was stopped after it took the connection answers nothing, and the client does not wait on
/// it for ever.
pub const ANSWER_WAIT: Duration = Duration::from_secs(CALL_TIMEOUT.as_secs() + 5);

/// One subcommand, writing to `out` and `err`; its exit code.
pub fn command(args: &[String], place: &Place, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    command_within(args, place, ANSWER_WAIT, out, err)
}

/// [`command`], waiting at most `wait` for each answer, but for the events after a stream's
/// first.
pub fn command_within(
    args: &[String],
    place: &Place,
    wait: Duration,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let parsed = match Parsed::from(args) {
        Ok(parsed) => parsed,
        Err(message) => return usage(err, &message),
    };
    let result = match parsed.command.as_str() {
        "help" | "--help" => write!(out, "{}", help()).map(|()| EXIT_DONE),
        "actions" => actions(&parsed, out, err),
        "describe" => describe(&parsed, out, err),
        "skill" => match parsed.positional.first().map(String::as_str) {
            Some("show") if parsed.positional.len() == 1 => {
                write!(out, "{}", crate::skill::skill()).map(|()| EXIT_DONE)
            }
            _ => return usage(err, "`skill` takes `show`."),
        },
        "view" => view(&parsed, place, wait, out, err),
        "do" => run_action(&parsed, place, wait, out, err),
        "events" => events(&parsed, place, wait, out, err),
        _ => return usage(err, "Unknown command."),
    };
    result.unwrap_or(EXIT_FAILED)
}

/// `--help`: the commands, then the actions an agent needs most, each with an example, from the
/// registry's common entries ([`registry::Entry::common`]), so the first screen is enough to
/// act (agent stress test, 2026-12-17: an agent that read the first 40 lines of `actions` never
/// met `studio_graph::OpenType`, and built a link by hand).
pub fn help() -> String {
    let mut text = format!(
        "{USAGE}\nThe actions agents need most (`actions` lists every one, by what it is for):\n"
    );
    for description in registry::offered().iter().filter(|d| d.common.is_some()) {
        text.push_str(&format!(
            "  {}  {}\n      {}\n",
            description.name,
            first_sentence(description.description),
            example_line(description)
        ));
    }
    text
}

fn usage(err: &mut dyn Write, message: &str) -> i32 {
    writeln!(err, "{message}\n\n{USAGE}").ok();
    EXIT_USAGE
}

/// A command line: the command, its positional arguments, and its options.
#[derive(Default)]
struct Parsed {
    command: String,
    positional: Vec<String>,
    json: bool,
    window: Option<String>,
    /// The tab a `do` runs its action in, as its keyboard would.
    tab: Option<String>,
    /// The name a `do` gives Studio for its caller (`caller`).
    caller: Option<String>,
    args: Option<String>,
}

impl Parsed {
    fn from(args: &[String]) -> Result<Self, String> {
        let mut parsed = Parsed {
            command: args.first().cloned().unwrap_or_default(),
            ..Parsed::default()
        };
        let mut rest = args.iter().skip(1);
        while let Some(arg) = rest.next() {
            let mut value = |name: &str| {
                rest.next()
                    .cloned()
                    .ok_or_else(|| format!("{name} needs a value."))
            };
            match arg.as_str() {
                "--json" => parsed.json = true,
                "--window" => parsed.window = Some(value("--window")?),
                "--tab" => parsed.tab = Some(value("--tab")?),
                "--caller" => parsed.caller = Some(value("--caller")?),
                "--args" => parsed.args = Some(value("--args")?),
                option if option.starts_with("--") => {
                    if let Some(window) = option.strip_prefix("--window=") {
                        parsed.window = Some(window.to_owned());
                    } else if let Some(tab) = option.strip_prefix("--tab=") {
                        parsed.tab = Some(tab.to_owned());
                    } else if let Some(caller) = option.strip_prefix("--caller=") {
                        parsed.caller = Some(caller.to_owned());
                    } else if let Some(args) = option.strip_prefix("--args=") {
                        parsed.args = Some(args.to_owned());
                    } else {
                        return Err(format!("Unknown option {option}."));
                    }
                }
                _ => parsed.positional.push(arg.clone()),
            }
        }
        let takes =
            |json: bool, window: bool, args: bool, positional: std::ops::RangeInclusive<usize>| {
                if parsed.json && !json {
                    return Err(format!("`{}` takes no --json.", parsed.command));
                }
                if parsed.window.is_some() && !window {
                    return Err(format!("`{}` takes no --window.", parsed.command));
                }
                if parsed.args.is_some() && !args {
                    return Err(format!("`{}` takes no --args.", parsed.command));
                }
                if !positional.contains(&parsed.positional.len()) {
                    return Err(format!(
                        "`{}` takes {} arguments.",
                        parsed.command,
                        match (*positional.start(), *positional.end()) {
                            (0, 0) => "no".to_owned(),
                            (start, end) if start == end => start.to_string(),
                            (start, usize::MAX) => format!("{start} or more"),
                            (start, end) => format!("{start} to {end}"),
                        }
                    ));
                }
                Ok(())
            };
        if parsed.tab.is_some() && parsed.command != "do" {
            return Err(format!("`{}` takes no --tab.", parsed.command));
        }
        if parsed.caller.is_some() && parsed.command != "do" {
            return Err(format!("`{}` takes no --caller.", parsed.command));
        }
        match parsed.command.as_str() {
            "help" | "--help" => takes(false, false, false, 0..=0)?,
            "actions" => takes(true, false, false, 0..=0)?,
            "describe" => takes(true, false, false, 1..=1)?,
            "view" => takes(true, true, false, 0..=0)?,
            "do" => takes(true, true, true, 1..=usize::MAX)?,
            "events" => takes(false, false, false, 0..=0)?,
            "skill" => takes(false, false, false, 1..=1)?,
            _ => {}
        }
        Ok(parsed)
    }
}

fn print_json(out: &mut dyn Write, value: &Value) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    writeln!(out, "{text}")
}

/// The registry's description of an action offered to agents, or why there is none.
fn offered(name: &str) -> Result<Description, String> {
    match registry::describe(name) {
        Some(description) if registry::offered().iter().any(|d| d.name == name) => Ok(description),
        Some(_) => Err(format!(
            "{name} is the person's alone; agents cannot run it. `omnigraph-studio actions` lists those they can."
        )),
        None => Err(format!(
            "No action is named {name}. `omnigraph-studio actions` lists those offered to agents."
        )),
    }
}

fn actions(parsed: &Parsed, out: &mut dyn Write, _: &mut dyn Write) -> std::io::Result<i32> {
    let offered = registry::offered();
    if parsed.json {
        print_json(
            out,
            &json!({"registry": crate::registry_revision(), "actions": offered}),
        )?;
        return Ok(EXIT_DONE);
    }
    // The common ones first, then the rest under what they are for, in the registry's order.
    let mut heading = None;
    for description in &offered {
        let group = if description.common.is_some() {
            "Needed most"
        } else {
            description
                .purpose
                .map_or("Other", |purpose| purpose.heading())
        };
        if heading != Some(group) {
            if heading.is_some() {
                writeln!(out)?;
            }
            writeln!(out, "{group}:")?;
            heading = Some(group);
        }
        writeln!(
            out,
            "{}  ({})  {}",
            description.name,
            effect_label(description),
            first_sentence(description.description)
        )?;
        let arguments = arguments_line(&description.args);
        if !arguments.is_empty() {
            writeln!(out, "    {arguments}")?;
        }
    }
    writeln!(
        out,
        "\n{} actions · registry {} · `omnigraph-studio describe <name>` for one",
        offered.len(),
        crate::registry_revision()
    )?;
    Ok(EXIT_DONE)
}

fn describe(parsed: &Parsed, out: &mut dyn Write, err: &mut dyn Write) -> std::io::Result<i32> {
    let name = &parsed.positional[0];
    let description = match offered(name) {
        Ok(description) => description,
        Err(message) => {
            writeln!(err, "{message}")?;
            return Ok(EXIT_USAGE);
        }
    };
    if parsed.json {
        print_json(out, &serde_json::to_value(&description).unwrap_or_default())?;
        return Ok(EXIT_DONE);
    }
    writeln!(out, "{}\n\n{}\n", description.name, description.description)?;
    writeln!(out, "Changes: {}", effect_label(&description))?;
    writeln!(out, "Available: {}", available_label(&description))?;
    let arguments = arguments_line(&description.args);
    writeln!(
        out,
        "Arguments: {}",
        if arguments.is_empty() {
            "none"
        } else {
            &arguments
        }
    )?;
    writeln!(out, "Example: {}", example_line(&description))?;
    writeln!(out, "\nSchema:")?;
    print_json(out, &description.args)?;
    Ok(EXIT_DONE)
}

pub(crate) fn effect_label(description: &Description) -> &'static str {
    match description.effect {
        registry::Effect::Window => "what a window shows",
        registry::Effect::Views => "saved views",
        registry::Effect::Outside => "outside the window",
        registry::Effect::Graph => "a graph",
    }
}

fn available_label(description: &Description) -> String {
    match description.available {
        registry::Available::Focus => {
            "where the window's keyboard reaches it, as for the person's key".to_owned()
        }
        registry::Available::When(reason) => format!("as for the person's key; not when: {reason}"),
    }
}

pub(crate) fn first_sentence(text: &str) -> String {
    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // A spec's number is Studio's own reference, nothing an agent acts on.
    while let Some(start) = text.find(" (spec ") {
        let Some(len) = text[start..].find(')') else {
            break;
        };
        text.replace_range(start..=start + len, "");
    }
    match text.find(". ") {
        Some(end) => text[..=end].to_owned(),
        None => text,
    }
}

/// `tab=<string> [beside=<boolean>]`: each argument, required ones first, optional in
/// brackets.
pub(crate) fn arguments_line(schema: &Value) -> String {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return String::new();
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts: Vec<(bool, String)> = properties
        .iter()
        .map(|(name, property)| {
            let kind = kind_label(property, schema);
            let needed = required.contains(&name.as_str());
            let part = format!("{name}=<{kind}>");
            (!needed, if needed { part } else { format!("[{part}]") })
        })
        .collect();
    parts.sort_by_key(|(optional, _)| *optional);
    parts
        .into_iter()
        .map(|(_, part)| part)
        .collect::<Vec<_>>()
        .join(" ")
}

fn kind_label(property: &Value, root: &Value) -> String {
    if let Some(reference) = property.get("$ref").and_then(Value::as_str) {
        let name = reference.rsplit('/').next().unwrap_or("object");
        let defined = root.get("$defs").and_then(|defs| defs.get(name));
        return match defined
            .and_then(|d| d.get("enum"))
            .and_then(Value::as_array)
        {
            Some(values) => values
                .iter()
                .map(|value| value.as_str().map_or(value.to_string(), str::to_owned))
                .collect::<Vec<_>>()
                .join("|"),
            None => format!("{name} as JSON"),
        };
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(choices) = property.get(key).and_then(Value::as_array)
            && let Some(choice) = choices
                .iter()
                .find(|choice| choice.get("type") != Some(&json!("null")))
        {
            return kind_label(choice, root);
        }
    }
    let kind = match property.get("type") {
        Some(Value::String(kind)) => kind.clone(),
        Some(Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .find(|kind| *kind != "null")
            .unwrap_or("value")
            .to_owned(),
        _ => "value".to_owned(),
    };
    match kind.as_str() {
        "array" | "object" => format!("{kind} as JSON"),
        _ => kind,
    }
}

/// An example command line, from the registry's example arguments.
pub(crate) fn example_line(description: &Description) -> String {
    let mut line = format!("omnigraph-studio do {}", description.name);
    if let Some(example) = description.example.as_object() {
        for (key, value) in example {
            let value = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            line.push_str(&format!(" {key}={}", shell_quoted(&value)));
        }
    }
    line
}

fn shell_quoted(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:/@%+=,".contains(c));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The arguments a `do` command line gives: `--args` first, then each `key=value`, read by the
/// type its schema gives the key (text as it is; numbers, true or false, lists and objects as
/// JSON).
fn arguments(parsed: &Parsed, description: &Description) -> Result<Value, String> {
    let mut args = match &parsed.args {
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(object)) => object,
            Ok(_) => return Err("--args is a JSON object.".into()),
            Err(error) => return Err(format!("--args is not JSON: {error}.")),
        },
        None => serde_json::Map::new(),
    };
    let properties = description
        .args
        .get("properties")
        .and_then(Value::as_object);
    for pair in &parsed.positional[1..] {
        let Some((key, text)) = pair.split_once('=') else {
            return Err(format!("`{pair}` is not key=value."));
        };
        let Some(property) = properties.and_then(|properties| properties.get(key)) else {
            let taken = arguments_line(&description.args);
            return Err(if taken.is_empty() {
                format!("{} takes no arguments.", description.name)
            } else {
                format!(
                    "{} has no argument `{key}`; it takes {taken}.",
                    description.name
                )
            });
        };
        let value = if takes_text(property, &description.args) {
            Value::String(text.to_owned())
        } else {
            serde_json::from_str(text).map_err(|_| {
                format!(
                    "`{key}` is {}, so its value is JSON: {text}",
                    kind_label(property, &description.args)
                )
            })?
        };
        args.insert(key.to_owned(), value);
    }
    Ok(Value::Object(args))
}

/// Whether a property holds text, so that `key=value` takes the value as it is.
fn takes_text(property: &Value, root: &Value) -> bool {
    if let Some(reference) = property.get("$ref").and_then(Value::as_str) {
        let name = reference.rsplit('/').next().unwrap_or_default();
        return root
            .get("$defs")
            .and_then(|defs| defs.get(name))
            .is_some_and(|defined| takes_text(defined, root));
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(choices) = property.get(key).and_then(Value::as_array) {
            return choices.iter().any(|choice| takes_text(choice, root));
        }
    }
    if let Some(values) = property.get("enum").and_then(Value::as_array) {
        return values.iter().all(Value::is_string);
    }
    match property.get("type") {
        Some(Value::String(kind)) => kind == "string",
        Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind == "string"),
        _ => false,
    }
}

/// A connection to the control socket, for one call.
struct Socket {
    /// The lines Studio writes, each read whole by a thread of their own, so that waiting for
    /// one can end ([`Socket::read`]) whatever the platform's connection allows; `None` once
    /// Studio closed it.
    lines: mpsc::Receiver<Option<Vec<u8>>>,
    writer: Box<dyn Write + Send>,
    next: u64,
    /// How long an answer may take ([`ANSWER_WAIT`]).
    wait: Duration,
}

impl Socket {
    fn open(place: &Place, wait: Duration) -> Result<Self, String> {
        let connection = endpoint::connect(place).map_err(|_| {
            format!(
                "Studio is not running for this data directory, or its control socket is closed: nothing answers at {}. Start Studio, or set OMNIGRAPH_STUDIO_DATA to the data directory of the Studio you mean.",
                place.describe()
            )
        })?;
        let (sender, lines) = mpsc::channel();
        let mut reader = BufReader::new(connection.reader);
        // Left behind when the client is done: the process ends with it.
        std::thread::spawn(move || {
            let limit = MAX_ANSWER_BYTES as u64 + 2;
            loop {
                let mut line = Vec::new();
                let read = match (&mut reader).take(limit).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => None,
                    Ok(_) => Some(line),
                };
                let closed = read.is_none();
                if sender.send(read).is_err() || closed {
                    return;
                }
            }
        });
        Ok(Self {
            lines,
            writer: connection.writer,
            next: 1,
            wait,
        })
    }

    fn send(&mut self, method: &str, params: Value) -> Result<(), String> {
        let line = json!({"id": self.next, "method": method, "params": params});
        self.next += 1;
        let mut text = line.to_string();
        text.push('\n');
        self.writer
            .write_all(text.as_bytes())
            .and_then(|()| self.writer.flush())
            .map_err(|error| format!("Studio closed the control socket: {error}"))
    }

    /// The next answer to the call `id`, or none when Studio closed the connection. A line longer
    /// than the control socket's answers, one that answers another call, or one that is not exactly
    /// one result or error, is a failure. A control socket that holds all its connections says
    /// `busy` under no id, and that answers any call.
    ///
    /// It waits [`Socket::wait`], or as long as it takes when `waits` is false (the events of a
    /// stream after its first answer); an answer that does not come in time is `timeout`.
    fn read(&mut self, id: u64, waits: bool) -> Option<Result<Value, CallError>> {
        let failed = |message: String| Some(Err(CallError::new(Code::Failed, message)));
        let limit = MAX_ANSWER_BYTES as u64 + 2;
        let line = if waits {
            match self.lines.recv_timeout(self.wait) {
                Ok(line) => line,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Some(Err(CallError::new(
                        Code::Timeout,
                        format!(
                            "Studio did not answer within {} s: it may be stopped or busy. Read `view` before calling again: the call may have run.",
                            self.wait.as_secs_f32()
                        ),
                    )));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => None,
            }
        } else {
            self.lines.recv().ok().flatten()
        };
        let line = line?;
        if !line.ends_with(b"\n") && line.len() as u64 >= limit {
            return failed(format!(
                "Studio answered with more than the control socket's {MAX_ANSWER_BYTES} bytes."
            ));
        }
        let answer: AnswerLine = match serde_json::from_slice(&line) {
            Ok(answer) => answer,
            Err(error) => {
                return failed(format!(
                    "Studio answered with something else than an answer: {error}"
                ));
            }
        };
        let busy = answer.id.is_null()
            && answer
                .error
                .as_ref()
                .is_some_and(|error| error.code == Code::Busy);
        if answer.id != json!(id) && !busy {
            return failed(format!(
                "Studio answered call {} where this one is {id}.",
                answer.id
            ));
        }
        Some(answer.into_answer())
    }

    /// Sends a call and reads its answer. A control socket that holds all its connections says
    /// `busy` and closes at once, perhaps before the call is written, so the answer is read even
    /// then.
    fn call(&mut self, method: &str, params: Value) -> Result<Result<Value, CallError>, String> {
        let id = self.next;
        let sent = self.send(method, params);
        match self.read(id, true) {
            Some(answer) => Ok(answer),
            None => Err(sent.err().unwrap_or_else(|| {
                "Studio closed the control socket before it answered.".to_owned()
            })),
        }
    }
}

/// Says a refusal: as JSON on `out` with `--json`, else its message on `err`; its exit code.
fn refused(
    error: &CallError,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> std::io::Result<i32> {
    if json {
        print_json(out, &json!({"error": error}))?;
    } else {
        writeln!(
            err,
            "{} ({})",
            error.message,
            serde_json::to_value(error.code)
                .unwrap_or_default()
                .as_str()
                .unwrap_or_default()
        )?;
        if let Some(field) = error.field.as_deref().filter(|field| !field.is_empty()) {
            writeln!(err, "Argument: {field}")?;
        }
        for candidate in &error.candidates {
            writeln!(err, "  {candidate}")?;
        }
    }
    Ok(error.code.exit_code())
}

fn unreachable(message: &str, err: &mut dyn Write) -> std::io::Result<i32> {
    writeln!(err, "{message}")?;
    Ok(EXIT_UNREACHABLE)
}

fn view(
    parsed: &Parsed,
    place: &Place,
    wait: Duration,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> std::io::Result<i32> {
    let mut socket = match Socket::open(place, wait) {
        Ok(socket) => socket,
        Err(message) => return unreachable(&message, err),
    };
    let params = json!({"window": parsed.window});
    match socket.call("view", params) {
        Ok(Ok(snapshot)) => {
            print_json(out, &snapshot)?;
            Ok(EXIT_DONE)
        }
        Ok(Err(error)) => refused(&error, parsed.json, out, err),
        Err(message) => unreachable(&message, err),
    }
}

fn run_action(
    parsed: &Parsed,
    place: &Place,
    wait: Duration,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> std::io::Result<i32> {
    let name = &parsed.positional[0];
    let description = match offered(name) {
        Ok(description) => description,
        Err(message) => {
            writeln!(err, "{message}")?;
            return Ok(EXIT_USAGE);
        }
    };
    let args = match arguments(parsed, &description) {
        Ok(args) => args,
        Err(message) => {
            writeln!(err, "{message}")?;
            return Ok(EXIT_USAGE);
        }
    };
    let takes_none = description.args == json!({});
    if takes_none && args != json!({}) {
        writeln!(err, "{name} takes no arguments.")?;
        return Ok(EXIT_USAGE);
    }
    if let Err(mismatch) = check(&args, &description.args) {
        writeln!(
            err,
            "{name}: {mismatch}. `omnigraph-studio describe {name}` shows its arguments."
        )?;
        return Ok(EXIT_USAGE);
    }
    let mut socket = match Socket::open(place, wait) {
        Ok(socket) => socket,
        Err(message) => return unreachable(&message, err),
    };
    // The running Studio's registry is checked against this binary's, which read the
    // arguments: a control socket that does not answer `help` is not asked to run anything.
    let help = match socket.call("help", Value::Null) {
        Ok(Ok(help)) => help,
        Ok(Err(error)) => return refused(&error, parsed.json, out, err),
        Err(message) => return unreachable(&message, err),
    };
    let Some(theirs) = help.get("registry").and_then(Value::as_str) else {
        let error = CallError::new(
            Code::Failed,
            "The control socket's help names no registry: it is not a Studio this client knows.",
        );
        return refused(&error, parsed.json, out, err);
    };
    if theirs != crate::registry_revision() {
        writeln!(
            err,
            "Note: the running Studio is another build (registry {theirs}) than this omnigraph-studio (registry {}); its answer is what counts.",
            crate::registry_revision()
        )?;
    }
    // Who asks, as Studio's status bar names it: the name given, else the program that ran this,
    // looked up only for a Studio that takes it, since the lookup reads other processes (on macOS,
    // by running `ps`).
    let caller = listed_params(&help).contains(&"caller").then(|| {
        crate::caller::name(
            parsed.caller.as_deref(),
            std::env::var(crate::caller::ENV).ok(),
        )
    });
    let params = json!({
        "name": name,
        "args": args,
        "window": parsed.window,
        "tab": parsed.tab,
        "caller": caller,
    });
    let params = match taken_by(params, &help) {
        Ok(params) => params,
        Err(message) => {
            let error = CallError::new(Code::BadRequest, message);
            return refused(&error, parsed.json, out, err);
        }
    };
    match socket.call("do", params) {
        Ok(Ok(result)) => {
            if parsed.json {
                print_json(out, &result)?;
            } else {
                writeln!(out, "{}", summary(name, &result))?;
            }
            Ok(EXIT_DONE)
        }
        Ok(Err(error)) => refused(&error, parsed.json, out, err),
        Err(message) => unreachable(&message, err),
    }
}

/// The parameters the running Studio's `help` lists for `do`; a Studio whose `help` lists none
/// takes the first protocol's `name`, `args` and `window`.
fn listed_params(help: &Value) -> Vec<&str> {
    help["do"]
        .as_array()
        .map(|takes| takes.iter().filter_map(Value::as_str).collect())
        .unwrap_or_else(|| vec!["name", "args", "window"])
}

/// `params` as the running Studio takes them, by the parameters its `help` lists for `do`
/// (`protocol::DO_PARAMS`): one it does not take is left out when it only labels the call, and
/// refuses the call when it would change what runs, since leaving it out would run something
/// else. A Studio whose `help` lists none takes the first protocol's `name`, `args` and `window`.
fn taken_by(mut params: Value, help: &Value) -> Result<Value, String> {
    let listed = listed_params(help);
    let Some(object) = params.as_object_mut() else {
        return Ok(params);
    };
    object.retain(|_, value| !value.is_null());
    for (param, label) in crate::protocol::DO_PARAMS {
        if listed.contains(&param) || !object.contains_key(param) {
            continue;
        }
        if !label {
            return Err(format!(
                "The running Studio is older and takes no `{param}`: update it, or call without it."
            ));
        }
        object.remove(param);
    }
    Ok(params)
}

/// A `do` answer in a line: where it ran, the revision, and what changed.
fn summary(name: &str, result: &Value) -> String {
    let window = result["window"].as_str().unwrap_or("its window");
    let revision = &result["revision"];
    let changed = &result["changed"];
    let list = |key: &str| -> Vec<String> {
        changed[key]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| match item {
                        Value::String(text) => text.clone(),
                        other => format!(
                            "{}/{}",
                            other["graph"].as_str().unwrap_or(""),
                            other["id"].as_str().unwrap_or("")
                        ),
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut said = Vec::new();
    for (key, verb) in [
        ("tabs_opened", "opened"),
        ("tabs_closed", "closed"),
        ("tabs_changed", "changed"),
        ("views_created", "created view"),
        ("views_changed", "changed view"),
    ] {
        let items = list(key);
        if !items.is_empty() {
            said.push(format!("{verb} {}", items.join(", ")));
        }
    }
    if let Some(tab) = changed["focus"]["tab"].as_str() {
        said.push(format!("{tab} in front"));
    }
    let ran = if said.is_empty() {
        format!(
            "Ran {name} in {window}; nothing `view` describes changed (revision {revision}). If Studio refused it, it says why in that window."
        )
    } else {
        format!(
            "Ran {name} in {window}, now at revision {revision}: {}.",
            said.join("; ")
        )
    };
    // A window whose graph's server Studio cannot reach: what the call showed cannot read.
    match result["server"]["state"].as_str() {
        Some(state) => {
            let why = result["server"]["why"]
                .as_str()
                .map(|why| format!(": {why}"))
                .unwrap_or_default();
            format!(
                "{ran}\nStudio cannot read this window's graph now (its server is {state}{why}): \
                 what the call showed reads once the server answers."
            )
        }
        None => ran,
    }
}

fn events(
    _: &Parsed,
    place: &Place,
    wait: Duration,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> std::io::Result<i32> {
    let mut socket = match Socket::open(place, wait) {
        Ok(socket) => socket,
        Err(message) => return unreachable(&message, err),
    };
    let id = socket.next;
    if let Err(message) = socket.send("events", Value::Null) {
        return unreachable(&message, err);
    }
    let mut first = true;
    loop {
        match socket.read(id, std::mem::take(&mut first)) {
            Some(Ok(event)) => {
                writeln!(out, "{event}")?;
                out.flush()?;
            }
            Some(Err(error)) => return refused(&error, false, out, err),
            None => return unreachable("Studio closed the control socket.", err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    /// Runs a command against a data directory where no Studio listens.
    fn alone(args: &[&str]) -> (i32, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = command(&line(args), &place, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    /// A subcommand is the client's; what the platforms start Studio with starts it; anything
    /// else is a mistyped command, refused with 2, and Studio does not start.
    #[test]
    fn a_mistyped_command_does_not_start_studio() {
        let starts = |arg: &str| arg.starts_with("omnigraph-studio://") || arg.starts_with("-psn_");
        assert_eq!(launch(&[], starts), Launch::App);
        assert_eq!(
            launch(&line(&["omnigraph-studio://node?id=1"]), starts),
            Launch::App
        );
        assert_eq!(launch(&line(&["-psn_0_12345"]), starts), Launch::App);
        assert_eq!(launch(&line(&["view", "--json"]), starts), Launch::Client);
        assert_eq!(launch(&line(&["veiw"]), starts), Launch::Unknown);
        assert_eq!(
            launch(
                &line(&["omnigraph-studio://node?id=1", "--frobnicate"]),
                starts
            ),
            Launch::Unknown
        );
        assert_eq!(run(&line(&["veiw"]), starts), Some(EXIT_USAGE));
        assert_eq!(run(&[], starts), None);
    }

    /// What needs no Studio answers without one; what needs one says it is not there with 4;
    /// a bad command line is 2.
    #[test]
    fn the_client_exits_with_the_specs_codes() {
        let (code, out, _) = alone(&["actions"]);
        assert_eq!(code, EXIT_DONE);
        assert!(
            out.contains("studio::CloseTab  (what a window shows)"),
            "{out}"
        );
        assert!(out.contains("    tab=<string>"), "{out}");
        let (code, out, _) = alone(&["actions", "--json"]);
        assert_eq!(code, EXIT_DONE);
        let json: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(json["registry"], crate::registry_revision());
        assert!(json["actions"].as_array().unwrap().len() > 20);
        let (code, out, _) = alone(&["describe", "studio::CloseTab"]);
        assert_eq!(code, EXIT_DONE);
        assert!(
            out.contains("Example: omnigraph-studio do studio::CloseTab tab='<tab>'"),
            "{out}"
        );
        let (code, out, _) = alone(&["skill", "show"]);
        assert_eq!(code, EXIT_DONE);
        assert!(out.contains("studio::CloseTab"));

        assert_eq!(alone(&["view"]).0, EXIT_UNREACHABLE);
        assert_eq!(alone(&["events"]).0, EXIT_UNREACHABLE);
        let (code, _, err) = alone(&["do", "studio::CloseTab", "tab=tab:1"]);
        assert_eq!(code, EXIT_UNREACHABLE);
        assert!(err.contains("Studio is not running"), "{err}");

        for bad in [
            &["describe"][..],
            &["describe", "studio::Quit"],
            &["describe", "studio::NoSuch"],
            &["actions", "--window", "window:1"],
            &["view", "--frobnicate"],
            &["do"],
            &["do", "studio::Quit"],
            &["do", "studio::CloseTab"],
            &["do", "studio::CloseTab", "tab"],
            &["do", "studio::CloseTab", "pane=1"],
            &["do", "studio::OpenViewAt", "index=first"],
            &["do", "studio::GoBack", "far=true"],
            &["do", "studio::CloseTab", "--args", "[1]"],
            &["skill"],
            &["skill", "export"],
        ] {
            assert_eq!(alone(bad).0, EXIT_USAGE, "{bad:?}");
        }
        let (_, _, err) = alone(&["do", "studio::CloseTab", "pane=1"]);
        assert!(
            err.contains("has no argument `pane`; it takes tab=<string>"),
            "{err}"
        );
    }

    /// Against a control socket that answers, each answer's code is the client's exit code: 0 done,
    /// 1 refused, 2 bad arguments, 3 no such window or an ambiguous one, 4 busy; `--json` prints
    /// the error with its code.
    #[cfg(unix)]
    #[test]
    fn the_client_exits_with_the_control_sockets_answer() {
        use std::sync::Arc;

        use crate::transport::{Limits, Watch, serve};

        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        let listener = endpoint::listen(&place).unwrap();
        let (sender, calls) = smol::channel::bounded(8);
        serve(
            Arc::new(listener),
            Limits::default(),
            sender,
            Arc::new(Watch::new(true)),
            |_| json!({"registry": crate::registry_revision()}),
        );
        std::thread::spawn(move || {
            while let Ok(pending) = calls.recv_blocking() {
                let window = pending.call.params["window"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned();
                let answer = match window.as_str() {
                    "refuse" => Err(CallError::refused()),
                    "window:9" => Err(CallError::new(
                        Code::WindowNotFound,
                        "Studio has no window window:9.",
                    )),
                    "both" => Err(CallError {
                        candidates: vec![json!({"id": "window:1"}), json!({"id": "window:2"})],
                        ..CallError::new(Code::Ambiguous, "Two windows.")
                    }),
                    "args" => Err(CallError {
                        field: Some("tab".into()),
                        ..CallError::new(Code::BadArgs, "`tab` is required")
                    }),
                    _ => Ok(
                        json!({"window": "window:1", "revision": 7, "changed": {"tabs_closed": ["tab:3"]}}),
                    ),
                };
                pending.answer(answer);
            }
        });
        let run = |args: &[&str]| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = command(&line(args), &place, &mut out, &mut err);
            (
                code,
                String::from_utf8(out).unwrap(),
                String::from_utf8(err).unwrap(),
            )
        };
        let close = ["do", "studio::CloseTab", "tab=tab:3"];
        let (code, out, _) = run(&close);
        assert_eq!(code, EXIT_DONE);
        assert_eq!(
            out.trim(),
            "Ran studio::CloseTab in window:1, now at revision 7: closed tab:3."
        );
        let with = |window: &str, json: bool| {
            let mut args: Vec<&str> = close.to_vec();
            args.extend(["--window", window]);
            if json {
                args.push("--json");
            }
            run(&args.iter().map(|arg| &**arg).collect::<Vec<_>>())
        };
        let (code, _, err) = with("refuse", false);
        assert_eq!(code, EXIT_FAILED);
        assert!(err.starts_with(crate::protocol::GATE_CLOSED), "{err}");
        let (code, out, _) = with("refuse", true);
        assert_eq!(code, EXIT_FAILED);
        let printed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(printed["error"]["code"], "refused");
        assert_eq!(with("window:9", false).0, EXIT_WINDOW);
        let (code, _, err) = with("both", false);
        assert_eq!(code, EXIT_WINDOW);
        assert!(err.contains(r#"{"id":"window:2"}"#), "{err}");
        assert_eq!(with("args", false).0, EXIT_USAGE);
        let (code, out, _) = run(&["view", "--window", "refuse", "--json"]);
        assert_eq!(code, EXIT_FAILED);
        assert!(out.contains("\"refused\""));
    }

    /// The client waits a bounded time for each answer: a Studio that took the connection and
    /// then answers nothing (stopped, or no longer serving it) gives `timeout` at the deadline,
    /// for a call, the `help` before a `do`, and an `events` stream's first answer, rather than a
    /// client that never returns.
    #[cfg(unix)]
    #[test]
    fn the_client_waits_for_an_answer_only_so_long() {
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        let listener = endpoint::listen(&place).unwrap();
        let held = Arc::new(Mutex::new(Vec::new()));
        let holding = held.clone();
        std::thread::spawn(move || {
            while let Ok(connection) = listener.accept() {
                holding.lock().unwrap().push(connection);
            }
        });
        for args in [&["view"][..], &["do", "studio::GoBack"], &["events"]] {
            let (sender, done) = mpsc::channel();
            let (place, called) = (place.clone(), line(args));
            std::thread::spawn(move || {
                let (mut out, mut err) = (Vec::new(), Vec::new());
                let wait = Duration::from_millis(300);
                let code = command_within(&called, &place, wait, &mut out, &mut err);
                sender.send((code, String::from_utf8(err).unwrap())).ok();
            });
            let (code, err) = done
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("the client did not return: {args:?}"));
            assert_eq!(code, EXIT_FAILED, "{args:?}");
            assert!(err.contains("did not answer within 0.3 s"), "{err}");
            assert!(err.contains("(timeout)"), "{err}");
        }
        drop(held);
    }

    /// The client trusts only an answer it can tie to its call: one line within the control
    /// socket's cap, under its id, with exactly one of a result and an error. A control socket
    /// whose `help` fails is not asked to run anything.
    #[cfg(unix)]
    #[test]
    fn the_client_refuses_answers_it_cannot_trust() {
        use std::io::{BufRead as _, BufReader};
        use std::sync::{Arc, Mutex};

        /// A control socket that answers each call's line with what `answer` makes of it, and keeps
        /// every method it was asked.
        fn scripted(
            answer: fn(&Value) -> String,
        ) -> (tempfile::TempDir, Place, Arc<Mutex<Vec<String>>>) {
            let dir = tempfile::tempdir().unwrap();
            let place = Place::of(dir.path());
            let listener = endpoint::listen(&place).unwrap();
            let asked = Arc::new(Mutex::new(Vec::new()));
            let seen = asked.clone();
            std::thread::spawn(move || {
                while let Ok(connection) = listener.accept() {
                    let mut lines = BufReader::new(connection.reader);
                    let mut writer = connection.writer;
                    let mut line = String::new();
                    while lines.read_line(&mut line).unwrap_or(0) > 0 {
                        let call: Value = serde_json::from_str(&line).unwrap();
                        seen.lock()
                            .unwrap()
                            .push(call["method"].as_str().unwrap().to_owned());
                        let mut reply = answer(&call);
                        reply.push('\n');
                        if writer.write_all(reply.as_bytes()).is_err() {
                            break;
                        }
                        line.clear();
                    }
                }
            });
            (dir, place, asked)
        }
        fn help(call: &Value) -> String {
            json!({"id": call["id"], "result": {"registry": crate::registry_revision()}})
                .to_string()
        }
        let run = |place: &Place, args: &[&str]| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = command(&line(args), place, &mut out, &mut err);
            (code, String::from_utf8(err).unwrap())
        };
        let view = ["view"];
        let close = ["do", "studio::CloseTab", "tab=tab:3"];

        let (_dir, place, _) = scripted(|_| json!({"id": 99, "result": {}}).to_string());
        let (code, err) = run(&place, &view);
        assert_eq!(code, EXIT_FAILED);
        assert!(err.contains("answered call 99"), "{err}");

        // A Studio that holds all its connections answers `busy`, under no id, and closes: it is
        // running, so the caller is told so by an exit code of its own, never "not running" (4).
        let (_dir, place, _) = scripted(|_| {
            json!({"id": null, "error": {"code": "busy", "message": "Studio holds 8 connections from other programs already; try again when one closes."}}).to_string()
        });
        let (code, err) = run(&place, &view);
        assert_eq!(code, EXIT_BUSY);
        assert_ne!(EXIT_BUSY, EXIT_UNREACHABLE);
        assert!(err.contains("try again when one closes. (busy)"), "{err}");
        assert!(
            USAGE.contains("5 Studio busy"),
            "--help names the busy exit code"
        );

        let (_dir, place, _) = scripted(|call| json!({"id": call["id"]}).to_string());
        let (code, err) = run(&place, &view);
        assert_eq!(code, EXIT_FAILED);
        assert!(err.contains("neither a result nor an error"), "{err}");

        let (_dir, place, _) = scripted(|call| {
            json!({"id": call["id"], "result": "x".repeat(MAX_ANSWER_BYTES + 10)}).to_string()
        });
        let (code, err) = run(&place, &view);
        assert_eq!(code, EXIT_FAILED);
        assert!(err.contains("more than the control socket's"), "{err}");

        let (_dir, place, asked) = scripted(|call| {
            json!({"id": call["id"], "error": {"code": "failed", "message": "no help"}}).to_string()
        });
        let (code, _) = run(&place, &close);
        assert_eq!(code, EXIT_FAILED);
        assert_eq!(
            *asked.lock().unwrap(),
            ["help"],
            "nothing is run after a failed help"
        );

        let (_dir, place, asked) = scripted(|call| {
            match call["method"].as_str() {
            Some("help") => help(call),
            _ => json!({"id": call["id"], "result": {"window": "window:1", "revision": 2, "changed": {}}})
                .to_string(),
        }
        });
        assert_eq!(run(&place, &close).0, EXIT_DONE);
        assert_eq!(*asked.lock().unwrap(), ["help", "do"]);

        // `caller` goes only to a Studio whose `help` lists it among `do`'s parameters: an older
        // one refuses a parameter it does not know (spec 055).
        fn echo(call: &Value, takes: bool) -> String {
            match call["method"].as_str() {
                Some("help") if takes => json!({"id": call["id"], "result": {
                "registry": crate::registry_revision(), "do": crate::protocol::do_params()}})
                .to_string(),
                Some("help") => help(call),
                _ => json!({"id": call["id"], "result": {"window": "window:1", "revision": 2,
                "changed": {}, "sent": call["params"]}})
                .to_string(),
            }
        }
        fn echo_takes(call: &Value) -> String {
            echo(call, true)
        }
        fn echo_old(call: &Value) -> String {
            echo(call, false)
        }
        let sent = |place: &Place| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let args = [
                "do",
                "studio::CloseTab",
                "tab=tab:3",
                "--caller",
                "my script",
                "--json",
            ];
            assert_eq!(command(&line(&args), place, &mut out, &mut err), EXIT_DONE);
            serde_json::from_slice::<Value>(&out).unwrap()["sent"].clone()
        };
        let (_dir, place, _) = scripted(echo_takes);
        assert_eq!(sent(&place)["caller"], "my script");
        let (_dir, place, _) = scripted(echo_old);
        assert_eq!(
            sent(&place).get("caller"),
            None,
            "an older Studio is sent none"
        );
        // A parameter that changes what runs is never left out: the call is refused instead.
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let named = ["do", "studio::CloseTab", "tab=tab:3", "--tab", "tab:3"];
        assert_eq!(
            command(&line(&named), &place, &mut out, &mut err),
            Code::BadRequest.exit_code()
        );
        let said = String::from_utf8(err).unwrap();
        assert!(said.contains("takes no `tab`"), "{said}");
    }

    /// The actions an agent needs most come first, where an agent that reads one screen meets
    /// them: at the head of `actions`, in `--help` with an example, and on the skill's first
    /// screen (agent stress test, 2026-12-17: in name order `actions | head -40` stopped before
    /// `studio_graph::OpenType`, and the agent built a link by hand instead).
    #[test]
    fn the_actions_needed_most_come_first() {
        let (code, out, _) = alone(&["actions"]);
        assert_eq!(code, EXIT_DONE);
        let first: Vec<&str> = out.lines().take(8).collect();
        assert!(
            first
                .iter()
                .any(|line| line.starts_with("studio_graph::OpenType ")),
            "the head of `actions`: {first:#?}"
        );
        let (code, help, _) = alone(&["--help"]);
        assert_eq!(code, EXIT_DONE);
        assert!(
            help.contains("omnigraph-studio do studio_graph::OpenType type_name='<type_name>'"),
            "{help}"
        );
        let skill = crate::skill::skill();
        let screen: String = skill.lines().take(50).collect::<Vec<_>>().join("\n");
        for example in [
            "omnigraph-studio do studio_graph::OpenType",
            "omnigraph-studio do studio_graph::ShowNodeOnCanvas",
            "omnigraph-studio view",
        ] {
            assert!(
                screen.contains(example),
                "{example} on the skill's first screen"
            );
        }
    }

    /// `key=value` reads each value by its argument's type, over `--args`.
    #[test]
    fn arguments_are_read_by_their_schema() {
        let parsed = Parsed::from(&line(&[
            "do",
            "studio_graph::CreateView",
            "graph=server:http://127.0.0.1:8787/dev",
            r#"view={"name": "No owner", "type": "Project"}"#,
            "--args",
            r#"{"idempotency_key": "k1", "graph": "replaced"}"#,
        ]))
        .unwrap();
        let description = offered("studio_graph::CreateView").unwrap();
        let args = arguments(&parsed, &description).unwrap();
        assert_eq!(
            args,
            json!({
                "graph": "server:http://127.0.0.1:8787/dev",
                "view": {"name": "No owner", "type": "Project"},
                "idempotency_key": "k1"
            })
        );
        assert_eq!(check(&args, &description.args), Ok(()));

        let parsed = Parsed::from(&line(&[
            "do",
            "studio::OpenViewAt",
            "index=2",
            "beside=true",
        ]))
        .unwrap();
        let description = offered("studio::OpenViewAt").unwrap();
        assert_eq!(
            arguments(&parsed, &description).unwrap(),
            json!({"index": 2, "beside": true})
        );
    }

    /// A `do` answer reads as a line.
    #[test]
    fn a_do_answer_reads_as_a_line() {
        let result = json!({
            "window": "window:3",
            "revision": 42,
            "changed": {"tabs_opened": ["tab:15"], "focus": {"window": "window:3", "tab": "tab:15"}}
        });
        assert_eq!(
            summary("studio_graph::OpenType", &result),
            "Ran studio_graph::OpenType in window:3, now at revision 42: opened tab:15; tab:15 in front."
        );
        let nothing = json!({"window": "window:3", "revision": 42, "changed": {}});
        assert!(summary("studio::GoBack", &nothing).contains("nothing `view` describes changed"));
        // On a server Studio cannot reach, the call says it could not read.
        let unread = json!({"window": "window:3", "revision": 43,
            "changed": {"tabs_opened": ["tab:16"]},
            "server": {"state": "unreachable", "why": "the connection was refused"}});
        assert!(
            summary("studio_graph::OpenType", &unread)
                .ends_with("its server is unreachable: the connection was refused): what the call showed reads once the server answers."),
            "{}",
            summary("studio_graph::OpenType", &unread)
        );
    }
}
