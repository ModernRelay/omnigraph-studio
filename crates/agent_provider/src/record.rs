//! Recordings of what an agent's program and Studio say to each other: every line that crosses
//! the program's standard input and output, in order, as NDJSON. A recording is what a
//! [`crate::ReplayProvider`] plays back, so a protocol's behaviour against a real program can be
//! kept as a fixture and tested without the program, and the demo can play a conversation with
//! nothing installed. Making recordings of a running program comes with live execution (spec
//! 056); this module reads them, and keeps what is checked in safe to read:
//!
//! - **Never a fixture as captured.** A capture's header says `"origin":"captured"`. Tests and the
//!   demo read fixtures through [`Recording::fixture`], which takes only an authored or a
//!   sanitized recording in which [`scan`] flags nothing. [`Recording::sanitized`] is the one
//!   way from a capture to a fixture.
//! - **A person reads a capture before it is a fixture.** The sanitizer flags the token shapes
//!   and home paths it knows; it cannot know what else in a real conversation is private. A
//!   capture is checked in only after someone has read it whole.
//!
//! The format, one JSON object a line:
//!
//! ```text
//! {"recording":1,"program":"claude","origin":"sanitized"}
//! {"seq":1,"ms":0,"dir":"in","line":"{\"type\":\"user\",...}"}
//! {"seq":2,"ms":812,"dir":"out","line":"{\"type\":\"system\",...}"}
//! ```
//!
//! `in` is a line Studio wrote to the program, `out` one the program wrote; `ms` counts from the
//! session's start, and `seq` numbers the lines in order from one. An `in` line may carry
//! `"any":true` instead of the line: a fixture's way of saying that whatever Studio writes there,
//! the program answers with what follows.
//!
//! Design from get-bb/bb `docs/provider-bridge-protocol.md`, "Record mode" @ 1df26c3 (MIT).

use std::path::Path;

use serde_json::{Value, json};

/// The format's version, in each recording's first line.
pub const VERSION: u64 = 1;

/// Which way a line went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Studio wrote it to the program.
    In,
    /// The program wrote it.
    Out,
}

impl Direction {
    fn name(self) -> &'static str {
        match self {
            Direction::In => "in",
            Direction::Out => "out",
        }
    }
}

/// Where a recording came from, which decides whether it may be a fixture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Written by Studio's recorder from a real session: private, and never a fixture as it is.
    Captured,
    /// Made up, by hand or by a program (`examples/demo_recording.rs`).
    Authored,
    /// A capture passed through [`Recording::sanitized`].
    Sanitized,
}

impl Origin {
    pub fn name(self) -> &'static str {
        match self {
            Origin::Captured => "captured",
            Origin::Authored => "authored",
            Origin::Sanitized => "sanitized",
        }
    }

    /// A header with no origin, or one this release does not know, is taken as captured.
    fn of(name: Option<&str>) -> Self {
        match name {
            Some("authored") => Origin::Authored,
            Some("sanitized") => Origin::Sanitized,
            _ => Origin::Captured,
        }
    }
}

/// One line of a recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub ms: u64,
    pub direction: Direction,
    /// The line as it crossed; for an `in` line that matches anything, empty.
    pub line: String,
    /// An `in` line that matches whatever Studio writes.
    pub any: bool,
}

/// A recording, read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    /// The program it was made with: its dialect (`claude`).
    pub program: String,
    pub origin: Origin,
    /// What its header says of it, as it says it.
    pub note: Option<String>,
    pub entries: Vec<Entry>,
}

impl Recording {
    /// Reads a recording of any origin: for tools that look at a capture. A test or the demo
    /// reads its fixtures with [`Recording::fixture`].
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines().filter(|line| !line.trim().is_empty());
        let head: Value = lines
            .next()
            .ok_or("an empty recording")
            .and_then(|line| serde_json::from_str(line).map_err(|_| "a header that is not JSON"))?;
        if head.get("recording").and_then(Value::as_u64) != Some(VERSION) {
            return Err(format!("not a version {VERSION} recording"));
        }
        let program = head
            .get("program")
            .and_then(Value::as_str)
            .ok_or("a header with no program")?
            .to_owned();
        let origin = Origin::of(head.get("origin").and_then(Value::as_str));
        let note = head.get("note").and_then(Value::as_str).map(str::to_owned);
        let entries = lines
            .enumerate()
            .map(|(at, line)| {
                let entry: Value = serde_json::from_str(line)
                    .map_err(|_| format!("line {} is not JSON", at + 2))?;
                let direction = match entry.get("dir").and_then(Value::as_str) {
                    Some("in") => Direction::In,
                    Some("out") => Direction::Out,
                    _ => return Err(format!("line {} has no direction", at + 2)),
                };
                // Lines are numbered from 1 with no gap, in the file's order: a line lost,
                // repeated or moved is not read as some other exchange (finding 15 of PR #232's
                // second review).
                let seq = entry.get("seq").and_then(Value::as_u64);
                if seq != Some(at as u64 + 1) {
                    return Err(format!(
                        "line {} is numbered {}, not {}",
                        at + 2,
                        seq.map_or_else(|| "nothing".to_owned(), |seq| seq.to_string()),
                        at + 1
                    ));
                }
                let any = entry.get("any").and_then(Value::as_bool) == Some(true);
                let line = entry.get("line").and_then(Value::as_str).map(str::to_owned);
                if line.is_none() && !any {
                    return Err(format!("line {} has no line", at + 2));
                }
                Ok(Entry {
                    ms: entry.get("ms").and_then(Value::as_u64).unwrap_or(0),
                    direction,
                    line: line.unwrap_or_default(),
                    any,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self {
            program,
            origin,
            note,
            entries,
        })
    }

    /// Reads a fixture: a recording that is authored or sanitized and in which [`scan`] flags
    /// nothing. A capture, as Studio's recorder wrote it, is refused: it holds a real session in
    /// full.
    pub fn fixture(text: &str) -> Result<Self, String> {
        let recording = Self::parse(text)?;
        if recording.origin == Origin::Captured {
            return Err(
                "a captured recording is not a fixture: pass it through `examples/fixture.rs`"
                    .to_owned(),
            );
        }
        let flagged = scan(&recording);
        if !flagged.is_empty() {
            return Err(format!(
                "a fixture holds what may be private: {}",
                describe(&flagged)
            ));
        }
        Ok(recording)
    }

    /// The recording as a fixture: `home`, the folder the capture was made in, written as
    /// `/home/user` wherever it appears, and the origin set to sanitized. `Err` lists what
    /// [`scan`] still flags (entry and kind, never the text): those lines are for a person to
    /// edit, and nothing is written until none is left.
    pub fn sanitized(&self, home: Option<&Path>) -> Result<Self, Vec<(usize, Flag)>> {
        let mut clean = self.clone();
        clean.origin = Origin::Sanitized;
        if let Some(home) = home.and_then(Path::to_str).filter(|home| home.len() > 1) {
            // A path in a line is JSON text, so a Windows home's backslashes are doubled there.
            let escaped = home.replace('\\', "\\\\");
            for entry in &mut clean.entries {
                entry.line = entry
                    .line
                    .replace(&escaped, "/home/user")
                    .replace(home, "/home/user");
            }
        }
        let flagged = scan(&clean);
        if flagged.is_empty() {
            Ok(clean)
        } else {
            Err(flagged)
        }
    }

    /// The recording in its file format.
    pub fn to_text(&self) -> String {
        let mut head =
            json!({"recording": VERSION, "program": self.program, "origin": self.origin.name()});
        if let Some(note) = &self.note {
            head["note"] = json!(note);
        }
        let mut text = format!("{head}\n");
        for (at, entry) in self.entries.iter().enumerate() {
            let mut line = json!({"seq": at + 1, "ms": entry.ms, "dir": entry.direction.name()});
            if entry.any {
                line["any"] = json!(true);
            } else {
                line["line"] = json!(entry.line);
            }
            text.push_str(&format!("{line}\n"));
        }
        text
    }
}

/// What [`scan`] flags in a line: a kind, never the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    /// Something shaped like a key or a token (`sk-…`, `ghp_…`, `Bearer …`, a JWT, a long run of
    /// key-like characters).
    Token,
    /// A person's address.
    Email,
    /// A path in a person's home folder (`/Users/<name>`, `/home/<name>`, `C:\Users\<name>`).
    HomePath,
}

impl Flag {
    fn name(self) -> &'static str {
        match self {
            Flag::Token => "a token",
            Flag::Email => "an email address",
            Flag::HomePath => "a home folder's path",
        }
    }
}

/// What may not be in a fixture, entry by entry: the entry's place (1 for the first) and the
/// kind of what it holds.
pub fn scan(recording: &Recording) -> Vec<(usize, Flag)> {
    let mut found = Vec::new();
    for (at, entry) in recording.entries.iter().enumerate() {
        for flag in flags(&entry.line) {
            found.push((at + 1, flag));
        }
    }
    found
}

/// Flags as words: "entry 3 holds a token".
pub fn describe(flagged: &[(usize, Flag)]) -> String {
    flagged
        .iter()
        .map(|(at, flag)| format!("entry {at} holds {}", flag.name()))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The kinds of private text in `text`, each once.
fn flags(text: &str) -> Vec<Flag> {
    let mut found = Vec::new();
    let mut add = |flag| {
        if !found.contains(&flag) {
            found.push(flag);
        }
    };
    let separator = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | ',' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '=' | ';' | '\\'
            )
    };
    for word in text.split(separator) {
        let word = word.trim_matches(|c: char| matches!(c, '.' | ':' | '`'));
        if word.is_empty() {
            continue;
        }
        if is_token(word) {
            add(Flag::Token);
        }
        if is_email(word) {
            add(Flag::Email);
        }
    }
    if text.contains("Bearer ") || text.contains("bearer ") {
        add(Flag::Token);
    }
    if has_home_path(text) {
        add(Flag::HomePath);
    }
    found
}

fn is_token(word: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
        "pk_live_",
        "rk_live_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxs-",
        "AKIA",
        "ASIA",
        "AIza",
        "ya29.",
        "ops_",
        "npm_",
    ];
    if PREFIXES
        .iter()
        .any(|prefix| word.starts_with(prefix) && word.len() >= prefix.len() + 12)
    {
        return true;
    }
    // A JWT: three base64url parts, the first a JSON header.
    if word.starts_with("eyJ") && word.matches('.').count() == 2 && word.len() > 30 {
        return true;
    }
    // A long run of key-like characters, upper and lower case and digits mixed: a secret's
    // shape. Paths break on `/`, and hex digests (commits, hashes) are left alone.
    let keyish = word
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '=' | '_' | '-'));
    let hex = word.chars().all(|c| c.is_ascii_hexdigit());
    let count = |of: fn(&char) -> bool| word.chars().filter(of).count();
    keyish
        && !hex
        && word.len() >= 32
        && count(char::is_ascii_digit) >= 4
        && count(char::is_ascii_uppercase) >= 4
        && count(char::is_ascii_lowercase) >= 4
}

fn is_email(word: &str) -> bool {
    let Some((user, domain)) = word.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-'))
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

/// Whether `text` names a folder in a person's home: `/Users/<name>`, `/home/<name>` or
/// `C:\Users\<name>` (its backslashes doubled in JSON or not). `/home/user`, the sanitizer's
/// stand-in, and macOS's `/Users/Shared` are no one's.
fn has_home_path(text: &str) -> bool {
    let roots = [
        "/Users/",
        "/home/",
        "C:\\Users\\",
        "C:\\\\Users\\\\",
        "C:/Users/",
    ];
    roots.iter().any(|root| {
        text.match_indices(root).any(|(at, _)| {
            let user: String = text[at + root.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                .collect();
            !user.is_empty() && user != "user" && user != "Shared"
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixture_may_match_any_line() {
        let recording = Recording::parse(
            "{\"recording\":1,\"program\":\"claude\"}\n{\"seq\":1,\"ms\":0,\"dir\":\"in\",\"any\":true}\n",
        )
        .unwrap();
        assert!(recording.entries[0].any);
        assert!(Recording::parse("{\"recording\":9,\"program\":\"x\"}").is_err());
    }

    /// Finding 15 of PR #232's second review: `seq` was read past, so a recording with a line
    /// lost, repeated or moved parsed as another exchange. Lines are numbered 1, 2, … with no
    /// gap, in the file's order.
    #[test]
    fn lines_are_numbered_in_order_from_one() {
        let head = "{\"recording\":1,\"program\":\"claude\"}\n";
        let parse = |seqs: &[&str]| {
            let lines: String = seqs
                .iter()
                .map(|seq| format!("{{{seq}\"ms\":0,\"dir\":\"in\",\"line\":\"{{}}\"}}\n"))
                .collect();
            Recording::parse(&(head.to_owned() + &lines))
        };
        assert!(parse(&["\"seq\":1,", "\"seq\":2,"]).is_ok());
        for wrong in [
            &["\"seq\":1,", "\"seq\":3,"][..],
            &["\"seq\":2,", "\"seq\":1,"],
            &["\"seq\":1,", "\"seq\":1,"],
            &["", ""],
        ] {
            assert!(parse(wrong).is_err(), "{wrong:?} parsed");
        }
        assert_eq!(
            parse(&["\"seq\":1,", "\"seq\":3,"]).unwrap_err(),
            "line 3 is numbered 3, not 2"
        );
    }

    /// Every recording checked in under `fixtures/` is one a test or the demo may read: none is
    /// a capture, and none holds what the sanitizer flags. A fixture added later is checked too.
    #[test]
    fn every_checked_in_fixture_is_clean() {
        fn walk(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "ndjson") {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        walk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
            &mut found,
        );
        assert!(found.len() >= 6, "{found:?}");
        for path in found {
            let text = std::fs::read_to_string(&path).unwrap();
            if let Err(error) = Recording::fixture(&text) {
                panic!("{}: {error}", path.display());
            }
        }
    }

    fn capture(lines: &[&str]) -> Recording {
        Recording {
            program: "claude".to_owned(),
            origin: Origin::Captured,
            note: None,
            entries: lines
                .iter()
                .map(|line| Entry {
                    ms: 0,
                    direction: Direction::Out,
                    line: (*line).to_owned(),
                    any: false,
                })
                .collect(),
        }
    }

    /// A capture is never a fixture as it is: it must be sanitized, and the sanitizer writes the
    /// home folder as `/home/user` and refuses what it cannot clean, naming the entry and the
    /// kind, never the text.
    #[test]
    fn a_capture_becomes_a_fixture_only_through_the_sanitizer() {
        let raw = capture(&[
            r#"{"cwd":"/Users/ana/src/app","text":"fine"}"#,
            r#"{"text":"plain words, a hash 0123456789abcdef0123456789abcdef01234567"}"#,
        ]);
        let text = raw.to_text();
        assert!(Recording::fixture(&text).unwrap_err().contains("captured"));

        let clean = raw.sanitized(Some(Path::new("/Users/ana"))).unwrap();
        assert_eq!(clean.origin, Origin::Sanitized);
        assert_eq!(
            clean.entries[0].line,
            r#"{"cwd":"/home/user/src/app","text":"fine"}"#
        );
        let fixture = Recording::fixture(&clean.to_text()).unwrap();
        assert_eq!(fixture.entries, clean.entries);

        let dirty = capture(&[
            r#"{"ok":true}"#,
            r#"{"env":"OPENAI_API_KEY=sk-proj-abcdefghijklmnop1234"}"#,
            r#"{"from":"someone@example.com"}"#,
            r#"{"path":"/home/bob/.ssh/config"}"#,
            r#"{"auth":"Bearer abc"}"#,
            r#"{"jwt":"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJlLXNpZ25hdHVyZQ"}"#,
            r#"{"key":"Zk9QaW5iR3J0YWNrMjM0NTY3ODlBQkNERUZHSElK"}"#,
        ]);
        let refused = dirty.sanitized(Some(Path::new("/Users/ana"))).unwrap_err();
        assert_eq!(
            refused,
            [
                (2, Flag::Token),
                (3, Flag::Email),
                (4, Flag::HomePath),
                (5, Flag::Token),
                (6, Flag::Token),
                (7, Flag::Token),
            ]
        );
        assert!(!describe(&refused).contains("sk-proj"), "never the text");

        let mut authored = dirty.clone();
        authored.origin = Origin::Authored;
        assert!(
            Recording::fixture(&authored.to_text()).is_err(),
            "authored, but private"
        );
    }
}
