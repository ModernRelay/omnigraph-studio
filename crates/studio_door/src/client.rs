//! The client (spec 055, The client): the `omnigraph-studio` subcommands that talk to a running
//! Studio's door, or describe what it offers, without starting the app. What they offer and
//! how they read arguments come from the registry's own description (`registry::offered`), the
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

use serde_json::{Value, json};
use studio_actions::registry::{self, Description};

use crate::check::check;
use crate::endpoint::{self, Place};
use crate::protocol::{AnswerLine, Code, DoorError};

/// Done.
pub const EXIT_DONE: i32 = 0;
/// Refused or failed: `--json` gives the code.
pub const EXIT_FAILED: i32 = 1;
/// A bad command line or arguments.
pub const EXIT_USAGE: i32 = 2;
/// The window was not found or is ambiguous; nothing was done.
pub const EXIT_WINDOW: i32 = 3;
/// Studio is not running, or its door cannot be reached.
pub const EXIT_UNREACHABLE: i32 = 4;

const SUBCOMMANDS: [&str; 8] = [
    "actions", "describe", "view", "do", "events", "skill", "help", "--help",
];

pub const USAGE: &str = "\
Usage: omnigraph-studio <command>

Commands that talk to the running Studio, once the person has turned on
Settings › Agents › Allow agents to control Studio:
  view [--window W] [--json]       What Studio's windows show, by identifiers
  do <name> [key=value …] [--args JSON] [--window W] [--json]
                                   Run an action offered to agents
  events                           A line {\"revision\": n} each time what `view`
                                   describes changes

Commands that need no running Studio:
  actions [--json]                 The actions offered to agents
  describe <name> [--json]         One action: what it does, its arguments
  skill show                       The guide for agents

Exit codes: 0 done, 1 refused or failed, 2 bad command line or arguments,
3 window not found or ambiguous (nothing done), 4 Studio not running or its
door unreachable.
";

/// Whether `first`, the first argument after the program, is one of the client's subcommands.
pub fn is_subcommand(first: &str) -> bool {
    SUBCOMMANDS.contains(&first)
}

/// Runs the subcommand `args` names (the arguments after the program), and gives its exit
/// code; none when `args` names no subcommand, and Studio starts as usual.
pub fn run(args: &[String]) -> Option<i32> {
    let first = args.first()?;
    if !is_subcommand(first) {
        return None;
    }
    let place = Place::of(&studio_settings::data_dir());
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    Some(command(args, &place, &mut out, &mut err))
}

/// One subcommand, writing to `out` and `err`; its exit code.
pub fn command(args: &[String], place: &Place, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let parsed = match Parsed::from(args) {
        Ok(parsed) => parsed,
        Err(message) => return usage(err, &message),
    };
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
        "view" => view(&parsed, place, out, err),
        "do" => run_action(&parsed, place, out, err),
        "events" => events(&parsed, place, out, err),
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

/// A connection to the door, for one call.
struct Door {
    lines: BufReader<Box<dyn Read + Send>>,
    writer: Box<dyn Write + Send>,
    next: u64,
}

impl Door {
    fn open(place: &Place) -> Result<Self, String> {
        let connection = endpoint::connect(place).map_err(|_| {
            format!(
                "Studio is not running for this data directory, or its door is closed: nothing answers at {}. Start Studio, or set OMNIGRAPH_STUDIO_DATA to the data directory of the Studio you mean.",
                place.describe()
            )
        })?;
        Ok(Self {
            lines: BufReader::new(connection.reader),
            writer: connection.writer,
            next: 1,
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
            .map_err(|error| format!("Studio closed the door: {error}"))
    }

    /// The next answer, or none when Studio closed the connection.
    fn read(&mut self) -> Option<Result<Value, DoorError>> {
        let mut line = String::new();
        match self.lines.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(match serde_json::from_str::<AnswerLine>(&line) {
                Ok(answer) => answer.into_answer(),
                Err(error) => Err(DoorError::new(
                    Code::Failed,
                    format!("Studio answered with something else than an answer: {error}"),
                )),
            }),
        }
    }

    /// Sends a call and reads its answer. A door that holds all its connections says `busy`
    /// and closes at once, perhaps before the call is written, so the answer is read even then.
    fn call(&mut self, method: &str, params: Value) -> Result<Result<Value, DoorError>, String> {
        let sent = self.send(method, params);
        match self.read() {
            Some(answer) => Ok(answer),
            None => Err(sent
                .err()
                .unwrap_or_else(|| "Studio closed the door before it answered.".to_owned())),
        }
    }
}

/// Says a refusal: as JSON on `out` with `--json`, else its message on `err`; its exit code.
fn refused(
    error: &DoorError,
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
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> std::io::Result<i32> {
    let mut door = match Door::open(place) {
        Ok(door) => door,
        Err(message) => return unreachable(&message, err),
    };
    let params = json!({"window": parsed.window});
    match door.call("view", params) {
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
    let mut door = match Door::open(place) {
        Ok(door) => door,
        Err(message) => return unreachable(&message, err),
    };
    // The running Studio's registry is checked against this binary's, which read the arguments.
    if let Ok(Ok(help)) = door.call("help", Value::Null)
        && let Some(theirs) = help.get("registry").and_then(Value::as_str)
        && theirs != crate::registry_revision()
    {
        writeln!(
            err,
            "Note: the running Studio is another build (registry {theirs}) than this omnigraph-studio (registry {}); its answer is what counts.",
            crate::registry_revision()
        )?;
    }
    let params = json!({"name": name, "args": args, "window": parsed.window});
    match door.call("do", params) {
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
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> std::io::Result<i32> {
    let mut door = match Door::open(place) {
        Ok(door) => door,
        Err(message) => return unreachable(&message, err),
    };
    if let Err(message) = door.send("events", Value::Null) {
        return unreachable(&message, err);
    }
    loop {
        match door.read() {
            Some(Ok(event)) => {
                writeln!(out, "{event}")?;
                out.flush()?;
            }
            Some(Err(error)) => return refused(&error, false, out, err),
            None => return unreachable("Studio closed the door.", err),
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

    /// Only a subcommand is the client's: anything else starts Studio.
    #[test]
    fn only_a_subcommand_is_the_clients() {
        assert_eq!(run(&[]), None);
        assert_eq!(run(&line(&["omnigraph-studio://node?id=1"])), None);
        assert_eq!(run(&line(&["-psn_0_12345"])), None);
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

    /// Against a door that answers, each answer's code is the client's exit code: 0 done, 1
    /// refused, 2 bad arguments, 3 no such window or an ambiguous one, 4 busy; `--json` prints
    /// the error with its code.
    #[cfg(unix)]
    #[test]
    fn the_client_exits_with_the_doors_answer() {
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
                    "refuse" => Err(DoorError::refused()),
                    "window:9" => Err(DoorError::new(
                        Code::WindowNotFound,
                        "Studio has no window window:9.",
                    )),
                    "both" => Err(DoorError {
                        candidates: vec![json!({"id": "window:1"}), json!({"id": "window:2"})],
                        ..DoorError::new(Code::Ambiguous, "Two windows.")
                    }),
                    "args" => Err(DoorError {
                        field: Some("tab".into()),
                        ..DoorError::new(Code::BadArgs, "`tab` is required")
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
    }
}
