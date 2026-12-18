//! The client (spec 055, The client): the `omnigraph-studio` subcommands that talk to a running
//! Studio's control socket, or describe what it offers, without starting the app. What they offer
//! and how they read arguments come from the registry's own description (`registry::offered`), the
//! same one the running Studio has, so the client cannot disagree with the binary.
//!
//! ```text
//! omnigraph-studio actions [--json]
//! omnigraph-studio describe <name> [--json]
//! omnigraph-studio view [--window W] [--json]
//! omnigraph-studio do <name> [key=value …] [--args JSON] [--window W] [--json]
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

/// The variable that names the window `view` and `do` act in when no `--window` is given: Studio
/// sets it for the agent its agent panel runs, to the panel's window (spec 056, "The agent knows
/// it's in Studio"). An explicit `--window` wins; a window it names that Studio does not have is
/// `window_not_found`, never the window in front.
pub const WINDOW_VAR: &str = "OMNIGRAPH_STUDIO_WINDOW";

/// The variable that says who is calling, so Studio can name who acted: Studio sets it for the
/// agent its agent panel runs ("Agent panel"; spec 056). Named here, beside the command's other
/// variable; the client that reads it is PR #239's (`caller::ENV`, which takes this name).
pub const CALLER_VAR: &str = "OMNIGRAPH_STUDIO_CALLER";

const SUBCOMMANDS: [&str; 8] = [
    "actions", "describe", "view", "do", "events", "skill", "help", "--help",
];

pub const USAGE: &str = "\
Usage: omnigraph-studio <command>

Commands that talk to the running Studio through its control socket, while
Settings › Control › Allow other programs, such as agents, to control Studio
is on (as it is unless turned off):
  view [--window W] [--json]       What Studio's windows show, by identifiers
  do <name> [key=value …] [--args JSON] [--window W] [--json]
                                   Run an action offered to agents
  events                           A line {\"revision\": n} each time what `view`
                                   describes changes

Commands that need no running Studio:
  actions [--json]                 The actions offered to agents
  describe <name> [--json]         One action: what it does, its arguments
  skill show                       The guide for agents

--window takes a window's id or the graph key it shows. Without it, `view` and
`do` act in the window $OMNIGRAPH_STUDIO_WINDOW names when it is set (Studio's
agent panel sets it for its agent), else in the window in front.

Studio's palette command \"Studio: install command\" puts omnigraph-studio on PATH.

Exit codes: 0 done, 1 refused or failed, 2 bad command line or arguments,
3 window not found or ambiguous (nothing done), 4 Studio not running or its
control socket unreachable.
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
            let window = std::env::var(WINDOW_VAR)
                .ok()
                .filter(|window| !window.is_empty());
            let mut out = std::io::stdout().lock();
            Some(command(args, &place, window.as_deref(), &mut out, &mut err))
        }
    }
}

/// How long the client waits for Studio to answer a call: the call's own deadline in Studio,
/// after which Studio answers `timeout`, and a margin for the answer to travel. A Studio that
/// was stopped after it took the connection answers nothing, and the client does not wait on
/// it for ever.
pub const ANSWER_WAIT: Duration = Duration::from_secs(CALL_TIMEOUT.as_secs() + 5);

/// One subcommand, writing to `out` and `err`; its exit code. `window` is the window `view` and
/// `do` act in when the command line names none ([`WINDOW_VAR`]).
pub fn command(
    args: &[String],
    place: &Place,
    window: Option<&str>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    command_within(args, place, window, ANSWER_WAIT, out, err)
}

/// [`command`], waiting at most `wait` for each answer, but for the events after a stream's
/// first.
pub fn command_within(
    args: &[String],
    place: &Place,
    window: Option<&str>,
    wait: Duration,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut parsed = match Parsed::from(args) {
        Ok(parsed) => parsed,
        Err(message) => return usage(err, &message),
    };
    // The window named on the command line wins; else the one the caller was given. Only the
    // commands that take a window use it, so it never makes another command a usage error.
    if parsed.window.is_none() && matches!(parsed.command.as_str(), "view" | "do") {
        parsed.window = window.map(str::to_owned);
    }
    let result = match parsed.command.as_str() {
        "help" | "--help" => write!(out, "{USAGE}").map(|()| EXIT_DONE),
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
                "--args" => parsed.args = Some(value("--args")?),
                option if option.starts_with("--") => {
                    if let Some(window) = option.strip_prefix("--window=") {
                        parsed.window = Some(window.to_owned());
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
    for description in &offered {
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
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.find(". ") {
        Some(end) => text[..=end].to_owned(),
        None => text,
    }
}

/// `tab=<string> [beside=<boolean>]`: each argument, required ones first, optional in
/// brackets. Those whose values are lists or objects go together in one `--args` word
/// (`[--args '{"filters": <array>, "sort": <SavedSort>}']`), never as `key='{…}'`: a quote that
/// begins inside a word and holds `{…,…}` reads as a brace expansion to some agents' permission
/// checks, which then ask the person (spec 056, "One word for an action's lists and objects").
pub(crate) fn arguments_line(schema: &Value) -> String {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return String::new();
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts: Vec<(bool, String)> = Vec::new();
    let mut structured: Vec<(bool, String)> = Vec::new();
    for (name, property) in properties {
        let kind = kind(property, schema);
        let needed = required.contains(&name.as_str());
        if kind.structured {
            structured.push((needed, format!("\"{name}\": <{}>", kind.label)));
        } else {
            let part = format!("{name}=<{}>", kind.label);
            parts.push((!needed, if needed { part } else { format!("[{part}]") }));
        }
    }
    if !structured.is_empty() {
        let any_needed = structured.iter().any(|(needed, _)| *needed);
        let keys: Vec<String> = structured
            .into_iter()
            .map(|(needed, key)| {
                if needed || !any_needed {
                    key
                } else {
                    format!("[{key}]")
                }
            })
            .collect();
        let part = format!("--args '{{{}}}'", keys.join(", "));
        parts.push((
            !any_needed,
            if any_needed {
                part
            } else {
                format!("[{part}]")
            },
        ));
    }
    parts.sort_by_key(|(optional, _)| *optional);
    parts
        .into_iter()
        .map(|(_, part)| part)
        .collect::<Vec<_>>()
        .join(" ")
}

/// What an argument holds, as the client says it.
struct Kind {
    /// `string`, `boolean`, `a|b` for an enumeration, `array`, or a definition's name.
    label: String,
    /// Whether its values are lists or objects, so it goes in the `--args` word.
    structured: bool,
}

fn kind(property: &Value, root: &Value) -> Kind {
    if let Some(reference) = property.get("$ref").and_then(Value::as_str) {
        let name = reference.rsplit('/').next().unwrap_or("object");
        let defined = root.get("$defs").and_then(|defs| defs.get(name));
        if let Some(values) = defined
            .and_then(|d| d.get("enum"))
            .and_then(Value::as_array)
        {
            return Kind {
                label: values
                    .iter()
                    .map(|value| value.as_str().map_or(value.to_string(), str::to_owned))
                    .collect::<Vec<_>>()
                    .join("|"),
                structured: false,
            };
        }
        return Kind {
            label: name.to_owned(),
            structured: defined.is_none_or(|defined| kind(defined, root).structured),
        };
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(choices) = property.get(key).and_then(Value::as_array)
            && let Some(choice) = choices
                .iter()
                .find(|choice| choice.get("type") != Some(&json!("null")))
        {
            return kind(choice, root);
        }
    }
    let label = match property.get("type") {
        Some(Value::String(kind)) => kind.clone(),
        Some(Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .find(|kind| *kind != "null")
            .unwrap_or("value")
            .to_owned(),
        _ if property.get("properties").is_some() => "object".to_owned(),
        _ => "value".to_owned(),
    };
    Kind {
        structured: matches!(label.as_str(), "array" | "object"),
        label,
    }
}

/// An example command line, a call that makes sense as it is: the registry's example arguments
/// (the required ones), text, numbers and booleans as `key=value`, and those whose values are
/// lists or objects in one `--args` word. When none of those is required, the first optional
/// one, in the schema's order, shows the form, and no other: two optional ones may be
/// alternatives (`ShowSetInCards`' `filters` and `ids`). A list gets one item.
pub(crate) fn example_line(description: &Description) -> String {
    let mut line = format!("omnigraph-studio do {}", description.name);
    if let Some(example) = description.example.as_object() {
        for (key, value) in example {
            match value {
                Value::Array(_) | Value::Object(_) => {}
                Value::String(text) => line.push_str(&format!(" {key}={}", shell_quoted(text))),
                other => line.push_str(&format!(" {key}={other}")),
            }
        }
    }
    let root = &description.args;
    let mut structured = serde_json::Map::new();
    if let Some(properties) = root.get("properties").and_then(Value::as_object) {
        let lists_and_objects: Vec<(&String, &Value)> = properties
            .iter()
            .filter(|(_, property)| kind(property, root).structured)
            .collect();
        let required = |key: &String| description.example.get(key).is_some();
        let shown: Vec<&(&String, &Value)> =
            if lists_and_objects.iter().any(|(key, _)| required(key)) {
                lists_and_objects
                    .iter()
                    .filter(|(key, _)| required(key))
                    .collect()
            } else {
                lists_and_objects.iter().take(1).collect()
            };
        for (key, property) in shown {
            let value = match items(property) {
                Some(items) => json!([registry::example(items, root)]),
                None => registry::example(property, root),
            };
            structured.insert((*key).clone(), value);
        }
    }
    if !structured.is_empty() {
        let json = Value::Object(structured).to_string();
        line.push_str(&format!(" --args {}", shell_quoted(&json)));
    }
    line
}

/// The schema of an array argument's items, through an optional one's `anyOf`.
fn items(property: &Value) -> Option<&Value> {
    property.get("items").or_else(|| {
        ["anyOf", "oneOf"].iter().find_map(|key| {
            property
                .get(key)?
                .as_array()?
                .iter()
                .find_map(|choice| choice.get("items"))
        })
    })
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
                    "`{key}` takes {}, so its value is JSON: {text}",
                    kind(property, &description.args).label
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
    let params = json!({"name": name, "args": args, "window": parsed.window});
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
    if said.is_empty() {
        format!(
            "Ran {name} in {window}; nothing `view` describes changed (revision {revision}). If Studio refused it, it says why in that window."
        )
    } else {
        format!(
            "Ran {name} in {window}, now at revision {revision}: {}.",
            said.join("; ")
        )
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
        let code = command(&line(args), &place, None, &mut out, &mut err);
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
            let code = command(&line(args), &place, None, &mut out, &mut err);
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

    /// The window the caller was given ([`WINDOW_VAR`], which Studio's agent panel sets for its
    /// agent) is the one `view` and `do` name when the command line names none; `--window` wins
    /// over it; one Studio does not have is `window_not_found` (exit 3), never the window in
    /// front, which only a call naming no window at all gets. Commands that take no window are
    /// not refused for it.
    #[cfg(unix)]
    #[test]
    fn the_window_the_caller_was_given_is_the_default() {
        use std::sync::{Arc, Mutex};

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
        // What each call named, as Studio received it: `null` for none.
        let named = Arc::new(Mutex::new(Vec::<Value>::new()));
        let naming = named.clone();
        std::thread::spawn(move || {
            while let Ok(pending) = calls.recv_blocking() {
                let window = pending.call.params["window"].clone();
                naming.lock().unwrap().push(window.clone());
                let answer = match window.as_str() {
                    // Studio's own rule (`resolve`): an id it does not have is not found.
                    Some("window:9") => Err(CallError::new(
                        Code::WindowNotFound,
                        "Studio has no window window:9.",
                    )),
                    Some(id) => Ok(json!({"window": id, "revision": 7, "changed": {}})),
                    None => Ok(json!({"window": "window:1", "revision": 7, "changed": {}})),
                };
                pending.answer(answer);
            }
        });
        let run = |args: &[&str], given: Option<&str>| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = command(&line(args), &place, given, &mut out, &mut err);
            (code, String::from_utf8(out).unwrap())
        };
        let last = || named.lock().unwrap().last().cloned().unwrap();
        let close = ["do", "studio::CloseTab", "tab=tab:3"];

        let (code, out) = run(&close, Some("window:4"));
        assert_eq!(code, EXIT_DONE);
        assert_eq!(
            last(),
            json!("window:4"),
            "the given window, with no --window"
        );
        assert!(out.contains("in window:4"), "{out}");
        assert_eq!(run(&["view", "--json"], Some("window:4")).0, EXIT_DONE);
        assert_eq!(last(), json!("window:4"));

        let mut explicit = close.to_vec();
        explicit.extend(["--window", "window:2"]);
        assert_eq!(run(&explicit, Some("window:4")).0, EXIT_DONE);
        assert_eq!(last(), json!("window:2"), "--window wins");

        assert_eq!(run(&close, Some("window:9")).0, EXIT_WINDOW);
        assert_eq!(last(), json!("window:9"), "never the window in front");

        assert_eq!(run(&close, None).0, EXIT_DONE);
        assert_eq!(last(), Value::Null, "Studio picks only when none is named");

        let calls = named.lock().unwrap().len();
        assert_eq!(run(&["actions"], Some("window:4")).0, EXIT_DONE);
        assert_eq!(
            named.lock().unwrap().len(),
            calls,
            "`actions` asks Studio nothing"
        );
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
                let code = command_within(&called, &place, None, wait, &mut out, &mut err);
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
            let code = command(&line(args), place, None, &mut out, &mut err);
            (code, String::from_utf8(err).unwrap())
        };
        let view = ["view"];
        let close = ["do", "studio::CloseTab", "tab=tab:3"];

        let (_dir, place, _) = scripted(|_| json!({"id": 99, "result": {}}).to_string());
        let (code, err) = run(&place, &view);
        assert_eq!(code, EXIT_FAILED);
        assert!(err.contains("answered call 99"), "{err}");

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

    /// Spec 056, "One word for an action's lists and objects": an action's lists and objects
    /// are shown, and given in its example, in one whole `--args` word, never as `key='{…}'`,
    /// a quote begun inside a word that some agents' permission checks take for a brace
    /// expansion; text, numbers and booleans stay `key=value`. Every example line, split as a
    /// shell splits it, is arguments the client reads and the schema takes.
    #[test]
    fn lists_and_objects_are_given_in_one_args_word() {
        let (_, out, _) = alone(&["describe", "studio_graph::ShowSetInCards"]);
        assert!(
            out.contains(
                "Arguments: title=<string> type_name=<string> [at_commit=<string>] \
                 [snapshot=<string>] [select=<string>] [preview=<boolean>] \
                 [--args '{\"filters\": <array>, \"sort\": <SavedSort>, \"ids\": <array>}']\n"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "Example: omnigraph-studio do studio_graph::ShowSetInCards title='<title>' \
                 type_name='<type_name>' --args '{\"filters\":[{\"property\":\"<property>\",\
                 \"op\":\"eq\",\"value\":\"<value>\"}]}'\n"
            ),
            "{out}"
        );
        let (_, out, _) = alone(&["describe", "studio_graph::CreateView"]);
        assert!(
            out.contains(
                "Arguments: graph=<string> --args '{\"view\": <SavedView>}' \
                 [idempotency_key=<string>]\n"
            ),
            "{out}"
        );
        // Text, numbers and booleans alone: as they were.
        let (_, out, _) = alone(&["describe", "studio::OpenViewAt"]);
        assert!(
            out.contains("Arguments: index=<integer> [beside=<boolean>]\n"),
            "{out}"
        );
        assert!(
            out.contains("Example: omnigraph-studio do studio::OpenViewAt index=0\n"),
            "{out}"
        );

        for description in registry::offered() {
            let example = example_line(&description);
            let arguments_said = arguments_line(&description.args);
            for said in [&example, &arguments_said] {
                assert!(
                    !said.contains("='{") && !said.contains("='["),
                    "{}: {said}",
                    description.name
                );
            }
            // At most one optional list or object: two may be alternatives.
            let args_word = example.split_once(" --args ").map(|(_, json)| json);
            if let Some(json) = args_word {
                let given: Value = serde_json::from_str(json.trim_matches('\'')).unwrap();
                let optional = given
                    .as_object()
                    .unwrap()
                    .keys()
                    .filter(|key| description.example.get(key.as_str()).is_none())
                    .count();
                assert!(optional <= 1, "{example}");
            }
            let words = shell_words(&example);
            assert_eq!(&words[..3], ["omnigraph-studio", "do", description.name]);
            let parsed = Parsed::from(&words[1..]).unwrap();
            let args = arguments(&parsed, &description).unwrap();
            assert_eq!(check(&args, &description.args), Ok(()), "{example}");
        }
    }

    /// A line's words as a POSIX shell splits them, for lines of single-quoted words.
    fn shell_words(line: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut word: Option<String> = None;
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                ' ' => words.extend(word.take()),
                '\'' => {
                    let text = word.get_or_insert_with(String::new);
                    for c in chars.by_ref() {
                        if c == '\'' {
                            break;
                        }
                        text.push(c);
                    }
                }
                '\\' => word.get_or_insert_with(String::new).extend(chars.next()),
                c => word.get_or_insert_with(String::new).push(c),
            }
        }
        words.extend(word);
        words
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
    }
}
