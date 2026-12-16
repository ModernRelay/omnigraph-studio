//! Recordings of what an agent's program and Studio say to each other: every line that crosses
//! the program's standard input and output, in order, as NDJSON. Off unless
//! [`RECORD_DIR`] names a folder in Studio's environment; then each session started there
//! writes one file. A recording is what a [`crate::ReplayProvider`] plays back, so a protocol's
//! behaviour against a real program can be kept as a fixture and tested without the program.
//!
//! A recording holds the conversation's text and whatever the agent read or ran, in full: turn
//! it on only to capture a session you mean to keep, and keep it as you would the conversation.
//! So it is private by construction:
//!
//! - **Owner-only.** On Unix a new folder is made `0700`, and each file is created `0600` by the
//!   call that creates it, so there is no moment when another account can open it. A folder that
//!   already exists is used only when it is a real folder (not a link), owned by the person
//!   running Studio, and open to no one else; any other is refused, and nothing is recorded.
//!   Windows is refused outright (round 2 of PR #232's review, finding 11): a file there takes
//!   the access list of its folder, which Studio does not check or set, so it records nothing
//!   rather than write a conversation others might open.
//! - **Disclosed, as it stands.** Studio's log says, once, that recording is on and where it
//!   writes. The agent panel shows each session's own recorder ([`RecordingState`] through
//!   `Session::recording`): recording, with its file, or why it is not. A recording that
//!   cannot start or stops writing stops for good: nothing more is taken or written, and its
//!   session is told at once, in its own events, once (third review of PR #232, finding 14).
//!   The lines waiting for the file are bounded (`recording_waiting_bytes`); a recording that
//!   falls further behind stops, said, rather than hold more or skip lines. A demo is never
//!   recorded, and never says it is. What is recorded is never written to the log.
//! - **A person reads a capture before it is a fixture.** The sanitizer flags the token shapes
//!   and home paths it knows; it cannot know what else in a real conversation is private. A
//!   capture is checked in only after someone has read it whole.
//! - **Never a fixture as captured.** A capture's header says `"origin":"captured"`. Tests and the
//!   demo read fixtures through [`Recording::fixture`], which takes only an authored or a
//!   sanitized recording in which [`scan`] flags nothing. [`Recording::sanitized`] is the one
//!   way from a capture to a fixture (`examples/fixture.rs`).
//!
//! The format, one JSON object a line:
//!
//! ```text
//! {"recording":1,"program":"claude","origin":"captured"}
//! {"seq":1,"ms":0,"dir":"in","line":"{\"type\":\"user\",...}"}
//! {"seq":2,"ms":812,"dir":"out","line":"{\"type\":\"system\",...}"}
//! ```
//!
//! `in` is a line Studio wrote to the program, `out` one the program wrote; `ms` counts from the
//! session's start. `seq` and `ms` are taken under the lock that writes the line, so they never
//! disagree with the file's order. An `in` line may carry `"any":true` instead of the line: a
//! fixture's way of saying that whatever Studio writes there, the program answers with what
//! follows.
//!
//! Design from get-bb/bb `docs/provider-bridge-protocol.md`, "Record mode" @ 1df26c3 (MIT).

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// The environment variable that names the folder recordings are written to.
pub const RECORD_DIR: &str = "STUDIO_AGENT_RECORD_DIR";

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

/// The folder recordings go to when recording is on: what the panel shows, so the person knows
/// every line is being kept.
pub fn recording_dir() -> Option<PathBuf> {
    std::env::var_os(RECORD_DIR)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// Whether a session's program is being recorded, as it stands now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordingState {
    /// The recorder is making its file, off the main thread; lines wait for it, in order.
    Starting,
    /// Every line goes to this file.
    Writing(PathBuf),
    /// Recording was asked for, and is not happening: why.
    Failed(String),
}

/// Where a recording's failure is told: its session's events.
pub(crate) type Tell = Arc<dyn Fn(String) + Send + Sync>;

/// A session's recorder, as the panel reads it: shared with the recorder, which says when a
/// write fails. A failure is final: the status never says writing again, and it is told once
/// to the session ([`RecordingStatus::tell_to`]), the moment it happens or the moment the
/// session is there to hear it.
pub struct RecordingStatus(Mutex<Said>);

struct Said {
    state: RecordingState,
    tell: Option<Tell>,
    told: bool,
}

impl std::fmt::Debug for RecordingStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RecordingStatus").field(&self.get()).finish()
    }
}

impl RecordingStatus {
    pub(crate) fn new(state: RecordingState) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Said {
            state,
            tell: None,
            told: false,
        })))
    }

    pub fn get(&self) -> RecordingState {
        self.0.lock().map_or_else(
            |_| RecordingState::Failed("The recorder stopped.".to_owned()),
            |said| said.state.clone(),
        )
    }

    /// Whether it has stopped for good.
    fn is_failed(&self) -> bool {
        matches!(self.get(), RecordingState::Failed(_))
    }

    /// Stops the recording for good, saying why; the first failure is the one kept and told.
    pub(crate) fn fail(&self, why: String) {
        let tell = {
            let Ok(mut said) = self.0.lock() else {
                return;
            };
            if matches!(said.state, RecordingState::Failed(_)) {
                return;
            }
            said.state = RecordingState::Failed(why.clone());
            said.tell
                .clone()
                .filter(|_| !std::mem::replace(&mut said.told, true))
        };
        if let Some(tell) = tell {
            tell(why);
        }
    }

    /// Tells `tell` of the failure, once: now, if it has already failed, or when it does.
    pub(crate) fn tell_to(&self, tell: Tell) {
        let why = {
            let Ok(mut said) = self.0.lock() else {
                return;
            };
            said.tell = Some(tell.clone());
            let RecordingState::Failed(why) = said.state.clone() else {
                return;
            };
            if std::mem::replace(&mut said.told, true) {
                return;
            }
            why
        };
        tell(why);
    }

    /// From starting to writing; a recording that already failed stays failed.
    fn writing(&self, file: PathBuf) {
        if let Ok(mut said) = self.0.lock()
            && said.state == RecordingState::Starting
        {
            said.state = RecordingState::Writing(file);
        }
    }
}

/// A session's recording as its pipes write it: each line is handed to the recorder's own
/// thread, which made the file and writes every line in the order handed, so neither making the
/// folder and file nor writing a line ever runs on the caller's thread (second review of PR
/// #232, finding 16). Lines handed before the file exists wait for it, and their bytes are
/// counted: past [`crate::Budget::recording_waiting_bytes`] the recording stops, said (third
/// review, finding 8). A stopped recording takes nothing more.
pub(crate) struct RecordingTap {
    lines: std::sync::mpsc::Sender<(Direction, String)>,
    /// The bytes of the lines handed and not yet written.
    waiting: Arc<AtomicUsize>,
    status: Arc<RecordingStatus>,
}

impl RecordingTap {
    pub fn line(&self, direction: Direction, line: &str) {
        if self.status.is_failed() {
            return;
        }
        let waiting = self.waiting.fetch_add(line.len(), Ordering::SeqCst) + line.len();
        if waiting > crate::BUDGET.recording_waiting_bytes {
            self.status.fail(format!(
                "Recording stopped: the agent's program wrote more than {} MB faster than Studio \
                 could record it. Nothing after that is recorded.",
                crate::BUDGET.recording_waiting_bytes >> 20
            ));
            return;
        }
        if self.lines.send((direction, line.to_owned())).is_err() {
            self.status
                .fail("Recording stopped: its recorder ended.".to_owned());
        }
    }
}

/// A recording's file and the number of its last line, under one lock.
struct Tape {
    file: File,
    seq: u64,
    /// A write failed: nothing more is written.
    stopped: bool,
}

/// Writes one session's recording as its lines cross; nothing is buffered.
pub(crate) struct Recorder {
    tape: Mutex<Tape>,
    start: Instant,
    path: PathBuf,
    status: Arc<RecordingStatus>,
}

/// A recording for a session of `program` when [`RECORD_DIR`] is set, and its status, which
/// says when it is writing or why it is not. Neither when recording is off. Returns at once:
/// only the setting is read here; the folder and file are made on the recorder's thread.
pub(crate) fn start(program: &str) -> (Option<Arc<RecordingTap>>, Option<Arc<RecordingStatus>>) {
    start_in(recording_dir(), program)
}

/// [`start`] into `dir`.
fn start_in(
    dir: Option<PathBuf>,
    program: &str,
) -> (Option<Arc<RecordingTap>>, Option<Arc<RecordingStatus>>) {
    let Some(dir) = dir else {
        return (None, None);
    };
    let status = RecordingStatus::new(RecordingState::Starting);
    let (lines, rx) = std::sync::mpsc::channel::<(Direction, String)>();
    let waiting = Arc::new(AtomicUsize::new(0));
    let program = program.to_owned();
    let (shared, written) = (status.clone(), waiting.clone());
    let spawned = std::thread::Builder::new()
        .name("agent-recorder".into())
        .spawn(move || match Recorder::create(&dir, &program) {
            Ok(mut recorder) => {
                recorder.status = shared.clone();
                shared.writing(recorder.path.clone());
                // Once it fails it ends, and with it the queue: nothing more waits.
                for (direction, line) in rx {
                    written.fetch_sub(line.len(), Ordering::SeqCst);
                    if shared.is_failed() || !recorder.line(direction, &line) {
                        break;
                    }
                }
            }
            Err(error) => {
                log::warn!("agent recording: not recording: {error}");
                shared.fail(format!("This session is not recorded: {error}"));
            }
        });
    if let Err(error) = spawned {
        status.fail(format!("This session is not recorded: {error}"));
        return (None, Some(status));
    }
    let tap = RecordingTap {
        lines,
        waiting,
        status: status.clone(),
    };
    (Some(Arc::new(tap)), Some(status))
}

impl Recorder {
    /// A new recording in `dir`, named for the program and the moment it starts. `dir` is made
    /// owner-only, or refused when it exists and others may open it.
    pub fn create(dir: &Path, program: &str) -> std::io::Result<Self> {
        static SESSIONS: AtomicU64 = AtomicU64::new(0);
        static DISCLOSED: std::sync::Once = std::sync::Once::new();
        #[cfg(test)]
        tests::made_on(dir);
        private_dir(dir)?;
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let n = SESSIONS.fetch_add(1, Ordering::Relaxed);
        let name = format!("{program}-{ms}-{}-{n}.ndjson", std::process::id());
        let path = dir.join(name);
        let mut file = private_file(&path)?;
        writeln!(
            file,
            "{}",
            json!({"recording": VERSION, "program": program, "origin": Origin::Captured.name()})
        )?;
        DISCLOSED.call_once(|| {
            log::warn!(
                "agent recording is on: every line between Studio and an agent's program, the \
                 conversation in full, is written to {}",
                dir.display()
            );
        });
        Ok(Self {
            tape: Mutex::new(Tape {
                file,
                seq: 0,
                stopped: false,
            }),
            start: Instant::now(),
            status: RecordingStatus::new(RecordingState::Writing(path.clone())),
            path,
        })
    }

    /// Writes a line; false once the recording has stopped, which it does at its first failed
    /// write: a recording with a hole is not a recording (third review, finding 14).
    pub fn line(&self, direction: Direction, line: &str) -> bool {
        // The number and the time are taken under the lock that writes the line, so Studio's
        // writes and the program's output, on two threads, cannot be written in one order and
        // numbered in the other.
        let Ok(mut tape) = self.tape.lock() else {
            return false;
        };
        if tape.stopped {
            return false;
        }
        tape.seq += 1;
        let ms = self.start.elapsed().as_millis() as u64;
        let entry = json!({"seq": tape.seq, "ms": ms, "dir": direction.name(), "line": line});
        // A line that cannot be written is said, once, never dropped unsaid (finding 11).
        if let Err(error) = writeln!(tape.file, "{entry}") {
            tape.stopped = true;
            self.status.fail(format!(
                "Recording stopped: Studio could not write to {} ({error}). Nothing after that \
                 is recorded.",
                self.path.display()
            ));
            return false;
        }
        true
    }
}

/// Makes `dir` a folder only its owner can open, or refuses it. A new folder is created `0700`,
/// as are its missing parents. One that exists must be a real folder, not a link, owned by the
/// person running Studio, and closed to group and others.
#[cfg(unix)]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};

    if std::fs::symlink_metadata(dir).is_err() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let meta = std::fs::symlink_metadata(dir)?;
    let refuse = |why: String| {
        Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("{} {why}", dir.display()),
        ))
    };
    if !meta.is_dir() {
        return refuse("is not a folder (a link is not followed)".to_owned());
    }
    // SAFETY: geteuid takes nothing and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.uid() != me {
        return refuse("belongs to another account".to_owned());
    }
    let mode = meta.mode() & 0o777;
    if mode & 0o077 != 0 {
        return refuse(format!(
            "may be opened by others (mode {mode:o}); recordings go only to a folder only you \
             can open (chmod 700)"
        ));
    }
    Ok(())
}

/// Refused off Unix: a new file there takes its folder's access list, which Studio does not
/// check or set, so it records nothing rather than write a conversation others might open.
#[cfg(not(unix))]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!(
            "recording is not available on this system: Studio cannot make {} private to you",
            dir.display()
        ),
    ))
}

/// Creates `path`, which must not exist, readable and writable by its owner alone from the call
/// that creates it (on Unix; on Windows, as its folder's access list allows).
fn private_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create_new(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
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
    /// The program it was made with: its dialect (`claude`, `codex`).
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
    /// The thread each recording folder was made on, by folder, for the test that holds the
    /// making off the caller's thread.
    static MADE_ON: std::sync::Mutex<Vec<(std::path::PathBuf, Option<String>)>> =
        std::sync::Mutex::new(Vec::new());

    pub(super) fn made_on(dir: &std::path::Path) {
        if let Ok(mut made) = MADE_ON.lock() {
            let thread = std::thread::current().name().map(str::to_owned);
            made.push((dir.to_owned(), thread));
        }
    }

    /// Second review of PR #232, finding 16: a session's start made the recording's folder and
    /// file and wrote its header on the caller's thread, the main thread in Studio. They are
    /// made on the recorder's own thread; lines handed before the file exists wait for it and
    /// land in the order handed.
    // Recording exists on Unix alone; elsewhere it is refused (below).
    #[cfg(unix)]
    #[test]
    fn a_recording_is_made_off_the_callers_thread_and_keeps_order() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("recordings");
        let (tap, status) = super::start_in(Some(dir.clone()), "claude");
        let (tap, status) = (tap.unwrap(), status.unwrap());
        for n in 0..50 {
            tap.line(super::Direction::Out, &format!("{{\"n\":{n}}}"));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let file = loop {
            if let super::RecordingState::Writing(file) = status.get()
                && std::fs::read_to_string(&file).is_ok_and(|text| text.lines().count() == 51)
            {
                break file;
            }
            assert!(std::time::Instant::now() < deadline, "{:?}", status.get());
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let made = MADE_ON.lock().unwrap();
        let thread = made
            .iter()
            .find(|(made, _)| *made == dir)
            .map(|(_, on)| on.clone());
        assert_eq!(thread, Some(Some("agent-recorder".to_owned())));
        let recording = super::Recording::parse(&std::fs::read_to_string(file).unwrap()).unwrap();
        let ns: Vec<String> = recording
            .entries
            .iter()
            .map(|entry| entry.line.clone())
            .collect();
        let want: Vec<String> = (0..50).map(|n| format!("{{\"n\":{n}}}")).collect();
        assert_eq!(ns, want);
    }

    use super::*;

    /// Round 2 of PR #232's review, finding 11: a line the recorder could not write was dropped
    /// unsaid, and the panel said "Recording" all the same. The session's status now says it
    /// stopped, and why.
    /// Off Unix a recording is refused, saying why, and nothing is written: Studio does not check
    /// or set a Windows folder's access list, so it records nothing rather than write a
    /// conversation others might open (second review of PR #232, finding 11).
    #[cfg(not(unix))]
    #[test]
    fn recording_is_refused_where_it_cannot_be_private() {
        let dir = tempfile::tempdir().unwrap();
        let error = Recorder::create(&dir.path().join("recordings"), "claude")
            .err()
            .expect("refused");
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        assert!(error.to_string().contains("private to you"));
        assert!(
            !dir.path().join("recordings").exists()
                || std::fs::read_dir(dir.path().join("recordings"))
                    .unwrap()
                    .next()
                    .is_none()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_recording_that_cannot_write_says_so() {
        let path = PathBuf::from("/dev/full");
        let recorder = Recorder {
            tape: Mutex::new(Tape {
                file: OpenOptions::new().write(true).open(&path).unwrap(),
                seq: 0,
                stopped: false,
            }),
            start: Instant::now(),
            status: RecordingStatus::new(RecordingState::Writing(path.clone())),
            path,
        };
        assert_eq!(
            recorder.status.get(),
            RecordingState::Writing(PathBuf::from("/dev/full"))
        );
        let told = Arc::new(Mutex::new(Vec::new()));
        recorder.status.tell_to({
            let told = told.clone();
            Arc::new(move |why| told.lock().unwrap().push(why))
        });
        assert!(!recorder.line(Direction::Out, "{}"));
        let RecordingState::Failed(why) = recorder.status.get() else {
            panic!("still said to be writing")
        };
        assert!(why.starts_with("Recording stopped"), "{why}");
        // Third review of PR #232, finding 14: it stops for good, and is told once, at once.
        assert!(
            !recorder.line(Direction::Out, "{}"),
            "nothing more is written"
        );
        assert_eq!(recorder.tape.lock().unwrap().seq, 1, "nor tried");
        assert_eq!(*told.lock().unwrap(), vec![why]);
    }

    /// Third review of PR #232, findings 8 and 14: the lines waiting for a recording's file are
    /// counted; past the budget it stops, said once, and takes nothing more. A failure before
    /// the session was there to hear it is told when it is.
    #[test]
    fn a_recording_that_falls_behind_stops_said_once() {
        let (lines, waiting_lines) = std::sync::mpsc::channel();
        let status = RecordingStatus::new(RecordingState::Starting);
        let tap = RecordingTap {
            lines,
            waiting: Arc::new(AtomicUsize::new(0)),
            status: status.clone(),
        };
        let line = "x".repeat(1 << 20);
        for _ in 0..crate::BUDGET.recording_waiting_bytes / line.len() {
            tap.line(Direction::Out, &line);
        }
        assert_eq!(status.get(), RecordingState::Starting, "within the budget");
        tap.line(Direction::Out, &line);
        tap.line(Direction::In, "{}");
        let RecordingState::Failed(why) = status.get() else {
            panic!("past the budget it stops")
        };
        assert!(why.contains("faster than Studio could record"), "{why}");
        assert_eq!(
            waiting_lines.try_iter().count(),
            crate::BUDGET.recording_waiting_bytes / line.len(),
            "nothing more is taken"
        );
        status.writing(PathBuf::from("late"));
        assert!(status.is_failed(), "a failure is final");
        let told = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..2 {
            status.tell_to({
                let told = told.clone();
                Arc::new(move |why| told.lock().unwrap().push(why))
            });
        }
        status.fail("again".to_owned());
        assert_eq!(*told.lock().unwrap(), vec![why], "told once");
    }

    /// A demo, a replay, is never recorded, and its session never says it is.
    #[test]
    fn a_demo_session_is_never_said_to_record() {
        use crate::Provider as _;
        let session = crate::DemoProvider {
            clock: Arc::new(crate::SystemClock),
        }
        .start(crate::SessionConfig {
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            access: crate::Access::Ask,
            context: crate::PromptContext::default(),
            resume: None,
        })
        .unwrap();
        assert_eq!(session.recording(), None);
    }

    #[cfg(unix)]
    fn only_file(dir: &Path) -> PathBuf {
        std::fs::read_dir(dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
    }

    // Recording exists on Unix alone; elsewhere it is refused (below).
    #[cfg(unix)]
    #[test]
    fn a_recording_reads_back_as_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("recordings");
        let recorder = Recorder::create(&folder, "claude").unwrap();
        recorder.line(Direction::In, r#"{"type":"user"}"#);
        recorder.line(Direction::Out, r#"{"type":"result"}"#);
        drop(recorder);
        let file = only_file(&folder);
        assert!(
            file.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("claude-")
        );
        let recording = Recording::parse(&std::fs::read_to_string(file).unwrap()).unwrap();
        assert_eq!(recording.program, "claude");
        assert_eq!(recording.origin, Origin::Captured);
        let lines: Vec<(Direction, &str)> = recording
            .entries
            .iter()
            .map(|entry| (entry.direction, entry.line.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (Direction::In, r#"{"type":"user"}"#),
                (Direction::Out, r#"{"type":"result"}"#)
            ]
        );
    }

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

    /// Finding 10 of PR #232's review: a recording, which holds a session in full, was written
    /// with the process's umask (commonly `0644` in a `0755` folder), readable by every account.
    /// The folder is made `0700` and each file is created `0600` by the call that creates it.
    #[cfg(unix)]
    #[test]
    fn a_recording_is_open_to_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("new").join("recordings");
        let recorder = Recorder::create(&folder, "codex").unwrap();
        recorder.line(Direction::Out, "{}");
        drop(recorder);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700, "the folder");
        assert_eq!(mode(&dir.path().join("new")), 0o700, "a parent it made");
        assert_eq!(mode(&only_file(&folder)), 0o600, "the file");
    }

    /// A folder others may open, or a link, is refused, and nothing is written in it.
    #[cfg(unix)]
    #[test]
    fn a_folder_others_may_open_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let open = dir.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        let refused = Recorder::create(&open, "claude").err().expect("refused");
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(refused.to_string().contains("mode 755"), "{refused}");
        assert_eq!(std::fs::read_dir(&open).unwrap().count(), 0);

        let private = dir.path().join("private");
        std::fs::create_dir(&private).unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&private, &link).unwrap();
        assert!(Recorder::create(&link, "claude").is_err(), "a link");
        assert!(Recorder::create(&private, "claude").is_ok());
    }

    /// Finding 17 of PR #232's review: a line's number was taken before the lock that writes
    /// it, so Studio's writes and the program's output, on two threads, could be numbered in one
    /// order and written in the other. The numbers follow the file's order.
    // Recording exists on Unix alone; elsewhere it is refused (below).
    #[cfg(unix)]
    #[test]
    fn line_numbers_follow_the_files_order_under_two_writers() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("recordings");
        let recorder = std::sync::Arc::new(Recorder::create(&folder, "claude").unwrap());
        let writers: Vec<_> = [Direction::In, Direction::Out]
            .into_iter()
            .map(|direction| {
                let recorder = recorder.clone();
                std::thread::spawn(move || {
                    for n in 0..4_000 {
                        recorder.line(direction, &format!("{{\"n\":{n}}}"));
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        drop(recorder);
        let text = std::fs::read_to_string(only_file(&folder)).unwrap();
        let numbers: Vec<u64> = text
            .lines()
            .skip(1)
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["seq"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(numbers, (1..=8_000).collect::<Vec<u64>>());
    }

    /// Every recording checked in under `fixtures/` is one a test or the demo may read: none is
    /// a capture, and none holds what the sanitizer flags. A fixture added later is checked too.
    #[test]
    fn every_checked_in_fixture_is_clean() {
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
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
