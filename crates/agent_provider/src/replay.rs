//! A recorded program played back as if it ran: the same protocol reads its lines, so its
//! deltas, the assembler and the panel take the path a live agent's take. Lines the program
//! wrote are played at the pace they were recorded (no pause longer than
//! [`ReplayProvider::max_pause`]); where Studio wrote a line, the replay waits until Studio
//! writes one, so a recording waits on the person where the program did.
//!
//! How a replay meets what Studio writes is the caller's choice, [`Matching`]:
//!
//! - **Strict**, for a protocol's tests: one recording, and Studio must write exactly the lines
//!   it holds, in its order. A line it does not expect there (another line, one out of order, an
//!   interrupt the recording did not make, one written before a program's line that comes ahead
//!   of it in the recording and could have prompted it, anything after its end) is a fault: the replay stops and the
//!   program ends with an error. [`Verdict::finished`] waits for the replay to play to its end
//!   and for Studio's writes to settle, and fails while a line the recording expects has not
//!   been written. A test that passes has driven the program exactly as recorded. A strict recording holds every line Studio writes in full: one with a line
//!   that matches anything (`"any": true`) does not start. What differs by run and not by what
//!   Studio does is named, per dialect, in [`NORMALIZED`], and compared as [`VARIES`] on both
//!   sides; everything else, a launch policy included, is compared exactly.
//! - **Branching**, for the demo alone: several recordings of one conversation that part where
//!   the person chose differently (allowed an edit or declined it, picked one answer or another)
//!   play as one, and what Studio writes at each parting picks the recordings that go on. A
//!   choice no recording made plays on as the first did. An interrupt no recording made is
//!   answered as the program answers one, in its dialect, and the recording stops there. What
//!   is said after the recordings run out plays [`ReplayProvider::afterwards`], from its start,
//!   each time.
//!
//! Recordings played back through the bridge that read them live are bb's design (get-bb/bb
//! `docs/provider-bridge-protocol.md`, "Record mode" @ 1df26c3, MIT); the partings, strictness
//! and the dialect's interrupt answers are Studio's.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::lines::Line;
use crate::process::{self, WriteLine};
use crate::record::{Direction, Entry, Recording};
use crate::{Clock, Provider, ProviderId, Session, SessionConfig, StartError, claude, codex};

/// How often a waiting replay looks whether its session has gone.
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// The longest slice a pause sleeps before it looks for an interrupt.
const SLICE: Duration = Duration::from_millis(50);

/// The dialects a recording can be in: the programs Studio has a protocol for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialect {
    Claude,
    Codex,
}

impl Dialect {
    fn of(program: &str) -> Option<Self> {
        [ProviderId::ClaudeCode, ProviderId::Codex]
            .into_iter()
            .find(|id| id.info().program == program)
            .map(|id| match id {
                ProviderId::ClaudeCode => Dialect::Claude,
                ProviderId::Codex => Dialect::Codex,
            })
    }

    fn provider(self) -> ProviderId {
        match self {
            Dialect::Claude => ProviderId::ClaudeCode,
            Dialect::Codex => ProviderId::Codex,
        }
    }

    /// `line` with its [`NORMALIZED`] fields set to [`VARIES`].
    fn normalized(self, mut line: Value) -> Value {
        let program = self.provider().info().program;
        let method = line
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        for (dialect, of, pointer) in NORMALIZED {
            if *dialect == program
                && *of == method
                && let Some(field) = line.pointer_mut(pointer)
            {
                *field = Value::String(VARIES.to_owned());
            }
        }
        line
    }

    /// Whether the program's `line` only closes what an earlier line of its said, asking
    /// nothing ([`CLOSING`]).
    fn closing(self, line: &str) -> bool {
        let program = self.provider().info().program;
        let Ok(line) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        CLOSING.iter().any(|(dialect, pointer, value)| {
            *dialect == program && line.pointer(pointer).and_then(Value::as_str) == Some(*value)
        })
    }

    /// Whether the program's `line` says it read the message it was given, which it says
    /// before it ends that message's turn, interrupted or not: Claude Code's echo. Codex says
    /// it in its answer to `turn/start`, which Studio awaits before it interrupts.
    fn reads(self, line: &str) -> bool {
        match self {
            Dialect::Claude => serde_json::from_str(line).is_ok_and(|line| claude::reads(&line)),
            Dialect::Codex => false,
        }
    }

    /// What the program writes when `written` interrupts it, if it is an interrupt.
    fn interrupted(self, written: &Value) -> Option<Vec<Value>> {
        match self {
            Dialect::Claude => claude::interrupted(written),
            Dialect::Codex => codex::interrupted(written),
        }
    }
}

/// What a strict replay compares as [`VARIES`] in the lines Studio writes, on both sides: the
/// fields that differ by run and not by what Studio does, by dialect, method and JSON pointer.
/// Codex's `initialize` carries Studio's version, and its `thread/start` the folder the test
/// ran in and Studio's instructions, which say what that run's Studio let the agent do (spec
/// 056; the adapters' tests hold their words); the rest of `thread/start` (the approval policy
/// and sandbox) is compared exactly.
pub const NORMALIZED: &[(&str, &str, &str)] = &[
    ("codex", "initialize", "/params/clientInfo/version"),
    ("codex", "thread/start", "/params/cwd"),
    ("codex", "thread/start", "/params/developerInstructions"),
];

/// What a program's answer says back of a [`NORMALIZED`] field Studio wrote, by dialect, the
/// request's method, the field Studio wrote and where the answer says it. Where a recording's
/// answer reads [`VARIES`] there, the replay plays what Studio wrote, as the program would have
/// answered in this run: Codex's `thread/start` answer names the folder its thread runs in,
/// which Studio checks against the one it asked for.
pub const ECHOED: &[(&str, &str, &str, &str)] =
    &[("codex", "thread/start", "/params/cwd", "/result/cwd")];

/// The program's lines that close what it said before and ask nothing, by dialect, JSON pointer
/// and value: Studio has nothing in them to answer, so a line Studio writes may come before
/// them. A recording is one order of two sides writing at once. Claude Code asks for approval
/// and then closes the message that asked; a person answers seconds later, so a recording puts
/// the answer after the close, while Studio answering at once writes it before. Both orders are
/// the program's protocol, and a strict replay takes either; a line Studio writes before any
/// other program's line ahead of it is still a fault (third review of PR #232, finding 13).
pub const CLOSING: &[(&str, &str, &str)] = &[
    ("claude", "/event/type", "content_block_stop"),
    ("claude", "/event/type", "message_delta"),
    ("claude", "/event/type", "message_stop"),
];

/// What a [`NORMALIZED`] field reads as, in a recording and in what Studio writes.
pub const VARIES: &str = "<varies>";

/// How a replay meets what Studio writes (see the module's docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matching {
    /// Exactly the recording's lines, in its order: a protocol's tests.
    Strict,
    /// Recordings that part where the person chose, forgiving what none wrote: the demo.
    Branching,
}

pub struct ReplayProvider {
    /// Recordings of one conversation in one dialect, parting where the person chose
    /// differently; exactly one when strict.
    pub recordings: Vec<Recording>,
    /// Played for anything said once the recordings have run out; none when strict.
    pub afterwards: Option<Recording>,
    pub clock: Arc<dyn Clock>,
    /// The longest pause played, however long the program took.
    pub max_pause: Duration,
    pub matching: Matching,
}

/// How long a replay whose session has gone waits for Studio's side to close: the reader that
/// holds it ends once the replay stops writing to it.
const CLOSE_WITHIN: Duration = Duration::from_secs(5);

/// What a strict replay found: a line Studio wrote that the recording did not expect, or a
/// line it expects that Studio has not written. Shared with the replay as it plays, and
/// awaited ([`Verdict::finished`]): it is final only once the replay has played every line
/// and Studio's side has closed, so no later line can go unjudged. A quiet moment proves
/// nothing (finding 13 of PR #232's third review).
#[derive(Clone, Default)]
pub struct Verdict(Arc<(Mutex<Found>, std::sync::Condvar)>);

#[derive(Default)]
struct Found {
    strict: bool,
    /// The first line Studio wrote that the recording did not expect, as words.
    fault: Option<String>,
    /// How many of the recording's `in` lines Studio has written, and how many it holds.
    written: usize,
    expected: usize,
    /// The replay has played its last line.
    ended: bool,
    /// Studio's side has closed: nothing more can be written.
    sealed: bool,
    /// The replay has stopped: sealed, its session gone, or a fault found.
    stopped: bool,
}

impl Verdict {
    fn strict(expected: usize) -> Self {
        let verdict = Self::default();
        if let Ok(mut found) = verdict.0.0.lock() {
            found.strict = true;
            found.expected = expected;
        }
        verdict
    }

    /// Changes what the replay found, and wakes whoever waits on it.
    fn update(&self, change: impl FnOnce(&mut Found)) {
        if let Ok(mut found) = self.0.0.lock() {
            change(&mut found);
        }
        self.0.1.notify_all();
    }

    /// Waits, at most `within`, for the replay to play to its end and Studio's side to close;
    /// then `Err` when Studio wrote a line the recording did not expect there, not every line
    /// it does, or had not closed its side (a later line could still come). A branching replay
    /// (the demo) has no verdict: `Ok` at once.
    pub fn finished(&self, within: Duration) -> Result<(), String> {
        let deadline = Instant::now() + within;
        let (lock, changed) = &*self.0;
        let mut found = lock.lock().map_err(|_| "the replay panicked".to_owned())?;
        loop {
            if !found.strict {
                return Ok(());
            }
            if let Some(fault) = &found.fault {
                return Err(fault.clone());
            }
            let now = Instant::now();
            if found.stopped || now >= deadline {
                return if found.ended && found.sealed {
                    Ok(())
                } else if found.written < found.expected {
                    Err(format!(
                        "Studio wrote {} of the {} lines the recording expects",
                        found.written, found.expected
                    ))
                } else if !found.ended {
                    Err("the replay had not played to its end".to_owned())
                } else {
                    Err(
                        "Studio had not closed its side, so a later line could still come"
                            .to_owned(),
                    )
                };
            }
            found = changed
                .wait_timeout(found, deadline.saturating_duration_since(now))
                .map_err(|_| "the replay panicked".to_owned())?
                .0;
        }
    }

    fn fault(&self) -> Option<String> {
        self.0.0.lock().ok().and_then(|found| found.fault.clone())
    }
}

impl ReplayProvider {
    /// Starts the replay, with what it finds as it plays: strict, a [`Verdict`] to check;
    /// branching, one that never fails.
    pub fn play(&self, config: SessionConfig) -> Result<(Session, Verdict), StartError> {
        let dialect = self.dialect()?;
        let mut verdict = Verdict::default();
        if self.matching == Matching::Strict {
            let [recording] = self.recordings.as_slice() else {
                return Err(StartError(
                    "A strict replay plays exactly one recording.".to_owned(),
                ));
            };
            if self.afterwards.is_some() {
                return Err(StartError(
                    "A strict replay plays nothing after its recording.".to_owned(),
                ));
            }
            // Every line Studio writes is held in full (finding 15 of PR #232's second review).
            if let Some(at) = recording.entries.iter().position(|entry| entry.any) {
                return Err(StartError(format!(
                    "A strict replay has no line that matches anything; its entry {} does.",
                    at + 1
                )));
            }
            verdict = Verdict::strict(
                recording
                    .entries
                    .iter()
                    .filter(|entry| entry.direction == Direction::In)
                    .count(),
            );
        }
        let (to_studio, from_program) = mpsc::channel::<String>();
        let (to_program, written) = mpsc::channel::<String>();
        let gone = Arc::new(AtomicBool::new(false));
        let progress = Progress::default();
        let player = Player {
            dialect,
            matching: self.matching,
            verdict: verdict.clone(),
            progress: progress.clone(),
            sent: 0,
            playing: self.recordings.clone(),
            afterwards: self.afterwards.clone(),
            live: (0..self.recordings.len()).collect(),
            at: 0,
            last_ms: 0,
            pending: VecDeque::new(),
            echoes: Vec::new(),
            written,
            out: Some(to_studio),
            gone: gone.clone(),
            clock: self.clock.clone(),
            max_pause: self.max_pause,
        };
        std::thread::Builder::new()
            .name("agent-replay".into())
            .spawn(move || player.run())
            .map_err(|error| StartError(error.to_string()))?;
        let to_program = Mutex::new(to_program);
        let write: WriteLine = Box::new(move |line: &str| {
            to_program
                .lock()
                .is_ok_and(|to_program| to_program.send(line.to_owned()).is_ok())
        });
        let read = process::up(Acked {
            lines: from_program,
            handed: 0,
            progress,
        });
        // A strict replay that stopped at a fault ends its program with the fault's words.
        let ended = {
            let verdict = verdict.clone();
            Box::new(move || verdict.fault())
        };
        let keep: Option<Box<dyn Send>> = Some(Box::new(Gone(gone)));
        let clock = self.clock.clone();
        let session = match dialect {
            Dialect::Claude => process::serve(
                claude::Claude::new(&config),
                write,
                read,
                ended,
                keep,
                None,
                clock,
            ),
            Dialect::Codex => process::serve(
                codex::AppServer::new(&config),
                write,
                read,
                ended,
                keep,
                None,
                clock,
            ),
        }?;
        Ok((session, verdict))
    }

    fn dialect(&self) -> Result<Dialect, StartError> {
        let program = self
            .recordings
            .first()
            .map(|recording| recording.program.as_str())
            .ok_or_else(|| StartError("There is no recording to play.".to_owned()))?;
        let dialect = Dialect::of(program)
            .ok_or_else(|| StartError(format!("Studio cannot play a recording of `{program}`.")))?;
        let mixed = self
            .recordings
            .iter()
            .chain(self.afterwards.iter())
            .any(|recording| Dialect::of(&recording.program) != Some(dialect));
        if mixed {
            return Err(StartError(
                "The recordings are of different programs.".to_owned(),
            ));
        }
        Ok(dialect)
    }
}

/// How far Studio's reader has got through the program's lines: how many it has finished
/// with. A strict replay sends the program's next line only once Studio has finished with the
/// last, so whatever Studio writes in answer is already written when the replay looks: there is
/// no moment between its look and its next line in which a write goes unseen (finding 13 of
/// PR #232's third review).
#[derive(Clone, Default)]
struct Progress(Arc<(Mutex<u64>, std::sync::Condvar)>);

impl Progress {
    fn finished(&self, lines: u64) {
        if let Ok(mut done) = self.0.0.lock() {
            *done = (*done).max(lines);
        }
        self.0.1.notify_all();
    }

    /// Waits until Studio has finished with `lines` of the program's lines; false once `gone`.
    fn wait_for(&self, lines: u64, gone: &AtomicBool) -> bool {
        let Ok(mut done) = self.0.0.lock() else {
            return false;
        };
        while *done < lines {
            if gone.load(Ordering::Relaxed) {
                return false;
            }
            done = match self.0.1.wait_timeout(done, LOOK_EVERY) {
                Ok((done, _)) => done,
                Err(_) => return false,
            };
        }
        true
    }
}

/// The program's lines as Studio's reader takes them: asking for the next says it has finished
/// with the last.
struct Acked {
    lines: mpsc::Receiver<String>,
    handed: u64,
    progress: Progress,
}

impl Iterator for Acked {
    type Item = Line;

    fn next(&mut self) -> Option<Line> {
        self.progress.finished(self.handed);
        let line = self.lines.recv().ok()?;
        self.handed += 1;
        Some(Line::Text(line))
    }
}

/// Tells the replay its session has gone.
struct Gone(Arc<AtomicBool>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Provider for ReplayProvider {
    fn id(&self) -> ProviderId {
        self.dialect()
            .map_or(ProviderId::ClaudeCode, Dialect::provider)
    }

    fn start(&self, config: SessionConfig) -> Result<Session, StartError> {
        self.play(config).map(|(session, _)| session)
    }
}

/// Why playing stopped.
enum Stop {
    /// The session has gone.
    Gone,
    /// Studio's side has closed: it can write nothing more.
    Sealed,
    /// Studio interrupted the program where no recording did.
    Interrupted(Value),
    /// Strict: Studio wrote a line the recording does not expect there.
    Fault(String),
}

struct Player {
    dialect: Dialect,
    matching: Matching,
    verdict: Verdict,
    /// How far Studio's reader has got through what the replay sent it, and how much that is.
    progress: Progress,
    sent: u64,
    /// The recordings that may still play; `live` indexes those that agree with what Studio
    /// has written so far, the first of which plays.
    playing: Vec<Recording>,
    afterwards: Option<Recording>,
    live: Vec<usize>,
    at: usize,
    last_ms: u64,
    /// Lines Studio wrote before the replay reached the place that waits for them.
    pending: VecDeque<String>,
    /// What Studio wrote that the program's answer says back ([`ECHOED`]): the request's id,
    /// where the answer says it, and what Studio wrote.
    echoes: Vec<(Value, &'static str, Value)>,
    written: mpsc::Receiver<String>,
    /// The program's output; dropped when the session goes, which ends Studio's reader and so
    /// closes Studio's side.
    out: Option<mpsc::Sender<String>>,
    gone: Arc<AtomicBool>,
    clock: Arc<dyn Clock>,
    max_pause: Duration,
}

impl Player {
    fn run(mut self) {
        loop {
            let step = match self.entry().cloned() {
                Some(entry) => self.play(entry),
                None => {
                    if self.matching == Matching::Strict {
                        self.verdict.update(|found| found.ended = true);
                    }
                    self.ran_out()
                }
            };
            match step {
                Ok(()) => {}
                Err(Stop::Sealed) => {
                    self.verdict.update(|found| {
                        found.sealed = true;
                        found.stopped = true;
                    });
                    return;
                }
                Err(Stop::Gone) => {
                    self.close();
                    return;
                }
                Err(Stop::Fault(fault)) => {
                    log::debug!("agent replay: {fault}");
                    self.verdict.update(|found| {
                        found.fault.get_or_insert(fault);
                        found.stopped = true;
                    });
                    // Dropping `out` ends the program's output: the session reads the fault as
                    // its program's last words.
                    return;
                }
                Err(Stop::Interrupted(written)) => {
                    // A message it was given and has not yet said it read, it reads first, as
                    // Claude Code does when stopped at once (a signed-in run of 2.1.328).
                    if let Some(read) = self.unread() {
                        self.send(read).ok();
                    }
                    for line in self.dialect.interrupted(&written).unwrap_or_default() {
                        self.send(line.to_string()).ok();
                    }
                    // The recording stops here: what is said next plays `afterwards`.
                    self.playing.clear();
                    self.live.clear();
                }
            }
        }
    }

    /// The session has gone: the program's output ends, which ends Studio's reader and so its
    /// side; whatever Studio wrote before it closed is judged, then the verdict is final.
    fn close(&mut self) {
        self.out = None;
        let deadline = Instant::now() + CLOSE_WITHIN;
        let mut late = false;
        let sealed = loop {
            match self
                .written
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(_) => late = true,
                Err(RecvTimeoutError::Disconnected) => break true,
                Err(RecvTimeoutError::Timeout) => break false,
            }
        };
        let ended = self.entry().is_none();
        let strict = self.matching == Matching::Strict;
        self.verdict.update(|found| {
            if strict && late && ended {
                found.fault.get_or_insert_with(|| {
                    "Studio wrote a line after the recording ended".to_owned()
                });
            }
            found.sealed = sealed;
            found.stopped = true;
        });
    }

    /// Whether a line Studio writes now may be ahead of the recording: it is judged in its own
    /// place, the line of Studio's after those already waiting (`pending`), and every
    /// program's line still to come before that place only closes ([`CLOSING`]). With no such
    /// line of Studio's ahead, nothing it writes can be in its place.
    fn only_closing_ahead(&self) -> bool {
        let Some(first) = self.live.first() else {
            return false;
        };
        let Some(entries) = self.playing.get(*first).map(|recording| &recording.entries) else {
            return false;
        };
        let ahead = entries.get(self.at..).unwrap_or_default();
        // Each line already waiting takes the next of Studio's places in turn, so this one's is
        // the one after theirs (fourth review of #235, finding 6).
        let Some(place) = ahead
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.direction == Direction::In)
            .map(|(at, _)| at)
            .nth(self.pending.len())
        else {
            return false;
        };
        ahead[..place]
            .iter()
            .all(|entry| entry.direction == Direction::In || self.dialect.closing(&entry.line))
    }

    /// The line still to play, before the recording's next line of Studio's, that says the
    /// program read the message it was given ([`Dialect::reads`]).
    fn unread(&self) -> Option<String> {
        let first = *self.live.first()?;
        let entries = &self.playing.get(first)?.entries;
        entries
            .get(self.at..)?
            .iter()
            .take_while(|entry| entry.direction == Direction::Out)
            .find(|entry| self.dialect.reads(&entry.line))
            .map(|entry| entry.line.clone())
    }

    /// Sends the program's next line to Studio's reader.
    fn send(&mut self, line: String) -> Result<(), Stop> {
        let out = self.out.as_ref().ok_or(Stop::Gone)?;
        out.send(line).map_err(|_| Stop::Gone)?;
        self.sent += 1;
        Ok(())
    }

    fn entry(&self) -> Option<&Entry> {
        let first = *self.live.first()?;
        self.playing.get(first)?.entries.get(self.at)
    }

    fn play(&mut self, entry: Entry) -> Result<(), Stop> {
        match entry.direction {
            Direction::Out => {
                let gap = Duration::from_millis(entry.ms.saturating_sub(self.last_ms));
                self.pause(gap.min(self.max_pause))?;
                if self.matching == Matching::Strict {
                    // Studio has finished with every line before this one, so all it writes in
                    // answer to them is already here to be judged before the next goes out.
                    if !self.progress.wait_for(self.sent, &self.gone) {
                        return Err(Stop::Gone);
                    }
                    self.pause(Duration::ZERO)?;
                }
                self.last_ms = entry.ms;
                self.at += 1;
                let line = self.echoed(entry.line);
                self.send(line)
            }
            Direction::In if self.matching == Matching::Strict => {
                let line = self.next_written()?;
                if !matches(self.dialect, &entry, &line) {
                    return Err(Stop::Fault(format!(
                        "Studio wrote a line the recording does not expect at its entry {}",
                        self.at + 1
                    )));
                }
                self.remember(&line);
                self.verdict.update(|found| found.written += 1);
                self.at += 1;
                self.last_ms = entry.ms;
                Ok(())
            }
            Direction::In => {
                let line = self.next_written()?;
                let at = self.at;
                let agree: Vec<usize> = self
                    .live
                    .iter()
                    .copied()
                    .filter(|&index| {
                        self.playing[index]
                            .entries
                            .get(at)
                            .is_some_and(|expected| matches(self.dialect, expected, &line))
                    })
                    .collect();
                self.remember(&line);
                if agree.is_empty() {
                    if let Ok(value) = serde_json::from_str::<Value>(&line)
                        && self.dialect.interrupted(&value).is_some()
                    {
                        return Err(Stop::Interrupted(value));
                    }
                    log::debug!("agent replay: a line no recording wrote; it plays on as recorded");
                } else {
                    self.live = agree;
                }
                self.at += 1;
                self.last_ms = entry.ms;
                Ok(())
            }
        }
    }

    /// Keeps what `written` holds that the program's answer to it says back ([`ECHOED`]).
    fn remember(&mut self, written: &str) {
        let Ok(written) = serde_json::from_str::<Value>(written) else {
            return;
        };
        let program = self.dialect.provider().info().program;
        let method = written.get("method").and_then(Value::as_str);
        for (dialect, of, field, answer) in ECHOED {
            if *dialect == program
                && method == Some(*of)
                && let (Some(id), Some(value)) = (written.get("id"), written.pointer(field))
            {
                self.echoes.push((id.clone(), answer, value.clone()));
            }
        }
    }

    /// `line`, an answer the program recorded, with what it says back of Studio's request in
    /// this run where the recording reads [`VARIES`].
    fn echoed(&mut self, line: String) -> String {
        if self.echoes.is_empty() {
            return line;
        }
        let Ok(mut answer) = serde_json::from_str::<Value>(&line) else {
            return line;
        };
        let Some(id) = answer
            .get("id")
            .filter(|_| answer.get("method").is_none())
            .cloned()
        else {
            return line;
        };
        let mut said = false;
        self.echoes.retain(|(asked, at, value)| {
            if *asked != id {
                return true;
            }
            if let Some(field) = answer.pointer_mut(at)
                && *field == VARIES
            {
                *field = value.clone();
                said = true;
            }
            false
        });
        if said { answer.to_string() } else { line }
    }

    /// Every recording has run out: the next thing Studio writes starts `afterwards`, or, with
    /// none, is left unanswered.
    fn ran_out(&mut self) -> Result<(), Stop> {
        let line = self.next_written()?;
        if self.matching == Matching::Strict {
            return Err(Stop::Fault(
                "Studio wrote a line after the recording ended".to_owned(),
            ));
        }
        if let Ok(value) = serde_json::from_str::<Value>(&line)
            && self.dialect.interrupted(&value).is_some()
        {
            return Err(Stop::Interrupted(value));
        }
        if let Some(afterwards) = self.afterwards.clone() {
            self.playing = vec![afterwards];
            self.live = vec![0];
            self.at = 0;
            self.last_ms = 0;
            // The line just written is the one the recording waits on first.
            self.pending.push_front(line);
        }
        Ok(())
    }

    /// The next line Studio writes, waiting for it.
    fn next_written(&mut self) -> Result<String, Stop> {
        if let Some(line) = self.pending.pop_front() {
            return Ok(line);
        }
        loop {
            if self.gone.load(Ordering::Relaxed) {
                return Err(Stop::Gone);
            }
            match self.written.recv_timeout(LOOK_EVERY) {
                Ok(line) => return Ok(line),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Stop::Sealed),
            }
        }
    }

    /// Lets `duration` pass on the session's clock, stopping for an interrupt Studio writes
    /// meanwhile; anything else it writes waits its place.
    fn pause(&mut self, duration: Duration) -> Result<(), Stop> {
        let mut left = duration;
        loop {
            if self.gone.load(Ordering::Relaxed) {
                return Err(Stop::Gone);
            }
            while let Ok(line) = self.written.try_recv() {
                // Strict, Studio writes only where the recording does, and only once the program's
                // lines ahead of it are out: a line written while they are still to come answers
                // something the program has not said (finding 15 of PR #232's second review).
                if self.matching == Matching::Strict {
                    if self.only_closing_ahead() {
                        // Ahead only of lines with nothing to answer: it is judged in its place.
                        self.pending.push_back(line);
                        continue;
                    }
                    return Err(Stop::Fault(format!(
                        "Studio wrote a line before the program's line it would answer, at the \
                         recording's entry {}",
                        self.at + 1
                    )));
                }
                match serde_json::from_str::<Value>(&line) {
                    Ok(value) if self.dialect.interrupted(&value).is_some() => {
                        return Err(Stop::Interrupted(value));
                    }
                    _ => self.pending.push_back(line),
                }
            }
            if left.is_zero() {
                return Ok(());
            }
            let slice = left.min(SLICE);
            self.clock.sleep(slice);
            left -= slice;
        }
    }
}

/// Whether Studio wrote what a recording's `in` line expects: the same JSON once the
/// dialect's [`NORMALIZED`] fields are set aside, or anything (a branching replay's wildcard).
fn matches(dialect: Dialect, expected: &Entry, written: &str) -> bool {
    if expected.direction != Direction::In {
        return false;
    }
    if expected.any || expected.line == written {
        return true;
    }
    match (
        serde_json::from_str::<Value>(&expected.line),
        serde_json::from_str::<Value>(written),
    ) {
        (Ok(expected), Ok(written)) => dialect.normalized(expected) == dialect.normalized(written),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentEvent, Command, Outcome, SystemClock, TurnEnd};

    const CODEX: &str = include_str!("../fixtures/codex-interleaved-interrupt.ndjson");

    fn config() -> SessionConfig {
        SessionConfig {
            access: crate::Access::Ask,
            resume: None,
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            context: Default::default(),
        }
    }

    /// Studio's own writes are matched to the recording's (the interrupt here is recorded), so
    /// the program's answers play where it gave them.
    #[test]
    fn a_recorded_interrupt_plays_as_recorded() {
        let session = ReplayProvider {
            recordings: vec![Recording::fixture(CODEX).unwrap()],
            afterwards: None,
            clock: Arc::new(crate::SystemClock),
            max_pause: Duration::ZERO,
            matching: Matching::Strict,
        }
        .play(config())
        .unwrap();
        let (session, verdict) = session;
        assert!(session.say("Why is the build slow?".to_owned()));
        let mut seen = Vec::new();
        while let Ok(event) = session.events.recv_blocking() {
            let output =
                matches!(&event, AgentEvent::ItemDelta { text, .. } if text.contains("studio"));
            let ended = matches!(event, AgentEvent::TurnEnded { .. });
            seen.push(event);
            if output {
                session.send(Command::Interrupt);
            }
            if ended {
                break;
            }
        }
        assert!(seen.iter().any(|event| matches!(
            event,
            AgentEvent::ItemFinished {
                outcome: Outcome::Stopped,
                ..
            }
        )));
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnEnded {
                end: TurnEnd::Interrupted,
                ..
            })
        ));
        assert_eq!(session.violations(), []);
        drop(session);
        assert_eq!(verdict.finished(WITHIN), Ok(()));
    }

    /// A recording of Studio's first line, the program's answer, then Studio's second line.
    fn exchange() -> Recording {
        let entry = |direction, line: &str| crate::Entry {
            ms: 0,
            direction,
            line: line.to_owned(),
            any: false,
        };
        Recording {
            program: "claude".to_owned(),
            origin: crate::Origin::Authored,
            note: None,
            entries: vec![
                entry(Direction::In, r#"{"n":1}"#),
                entry(Direction::Out, r#"{"type":"system","subtype":"status"}"#),
                entry(Direction::In, r#"{"n":2}"#),
            ],
        }
    }

    /// Studio's reader as a test plays it: it reads the program's lines and says when it has
    /// finished with each, as the session's reader does.
    struct Reader {
        lines: mpsc::Receiver<String>,
        handed: u64,
        progress: Progress,
    }

    impl Reader {
        /// The program's next line, read and finished with, as Studio would before answering.
        fn heard(&mut self) {
            self.lines
                .recv_timeout(WITHIN)
                .expect("the program wrote its line");
            self.handed += 1;
            self.progress.finished(self.handed);
        }
    }

    /// A strict player of `recording`, with at most `max_pause` between the program's lines,
    /// how Studio writes to it, and Studio's reader.
    fn strict_paced(
        recording: Recording,
        max_pause: Duration,
    ) -> (mpsc::Sender<String>, Verdict, Reader) {
        let verdict = Verdict::strict(
            recording
                .entries
                .iter()
                .filter(|entry| entry.direction == Direction::In)
                .count(),
        );
        let (out, from_program) = mpsc::channel();
        let (to_program, written) = mpsc::channel::<String>();
        let progress = Progress::default();
        let player = Player {
            dialect: Dialect::Claude,
            matching: Matching::Strict,
            verdict: verdict.clone(),
            progress: progress.clone(),
            sent: 0,
            playing: vec![recording],
            afterwards: None,
            live: vec![0],
            at: 0,
            last_ms: 0,
            pending: VecDeque::new(),
            echoes: Vec::new(),
            written,
            out: Some(out),
            gone: Arc::new(AtomicBool::new(false)),
            clock: Arc::new(SystemClock),
            max_pause,
        };
        std::thread::spawn(move || player.run());
        let reader = Reader {
            lines: from_program,
            handed: 0,
            progress,
        };
        (to_program, verdict, reader)
    }

    fn strict(recording: Recording) -> (mpsc::Sender<String>, Verdict, Reader) {
        strict_paced(recording, Duration::ZERO)
    }

    const WITHIN: Duration = Duration::from_secs(5);

    fn write(studio: &mpsc::Sender<String>, line: &str) {
        studio.send(line.to_owned()).unwrap();
    }

    /// Finding 17 of PR #232's review: a replay forgave whatever Studio wrote ("a line no
    /// recording wrote; it plays on as recorded"), so a protocol test passed while Studio wrote
    /// the wrong lines, in the wrong order, or too few. Strict, each is a fault.
    #[test]
    fn a_strict_replay_fails_on_a_line_it_does_not_expect_or_never_gets() {
        // As recorded, and Studio's side closed: passes.
        let (studio, verdict, mut program) = strict(exchange());
        write(&studio, r#"{"n":1}"#);
        program.heard();
        write(&studio, r#"{"n":2}"#);
        drop(studio);
        assert_eq!(verdict.finished(WITHIN), Ok(()));

        // Reordered.
        let (studio, verdict, _program) = strict(exchange());
        write(&studio, r#"{"n":2}"#);
        assert!(verdict.finished(WITHIN).unwrap_err().contains("entry 1"));

        // Unexpected.
        let (studio, verdict, mut program) = strict(exchange());
        write(&studio, r#"{"n":1}"#);
        program.heard();
        write(&studio, r#"{"n":3}"#);
        assert!(verdict.finished(WITHIN).unwrap_err().contains("entry 3"));

        // Missing, Studio's side still open: fails at the deadline, never hangs.
        let (studio, verdict, mut program) = strict(exchange());
        write(&studio, r#"{"n":1}"#);
        program.heard();
        assert_eq!(
            verdict.finished(Duration::from_millis(300)),
            Err("Studio wrote 1 of the 2 lines the recording expects".to_owned())
        );
        // Missing, Studio's side closed: fails at once.
        drop(studio);
        assert_eq!(
            verdict.finished(WITHIN),
            Err("Studio wrote 1 of the 2 lines the recording expects".to_owned())
        );

        // A strict replay plays one recording, and nothing after it.
        let mut two = ReplayProvider {
            recordings: vec![exchange(), exchange()],
            afterwards: None,
            clock: Arc::new(SystemClock),
            max_pause: Duration::ZERO,
            matching: Matching::Strict,
        };
        assert!(two.play(config()).is_err());
        two.recordings.pop();
        two.afterwards = Some(exchange());
        assert!(two.play(config()).is_err());
    }

    /// A recording whose program's line comes `ms` after Studio's first.
    fn paced(ms: u64) -> Recording {
        let mut recording = exchange();
        recording.entries[1].ms = ms;
        recording.entries[2].ms = ms;
        recording
    }

    /// Finding 15 of PR #232's second review: a strict replay queued what Studio wrote while
    /// the program's lines were still to come, so an answer written before its question
    /// passed. It is now a fault.
    #[test]
    fn an_answer_written_before_its_question_is_a_fault() {
        let (studio, verdict, _program) = strict_paced(paced(500), Duration::from_secs(1));
        write(&studio, r#"{"n":1}"#);
        write(&studio, r#"{"n":2}"#);
        assert!(
            verdict
                .finished(WITHIN)
                .unwrap_err()
                .contains("before the program's line it would answer, at the recording's entry 2")
        );
    }

    /// Finding 15: a line Studio writes after the recording's end, even just after the last
    /// expected one, is a fault.
    #[test]
    fn a_line_written_after_the_end_is_a_fault() {
        let (studio, verdict, mut program) = strict(exchange());
        write(&studio, r#"{"n":1}"#);
        program.heard();
        write(&studio, r#"{"n":2}"#);
        write(&studio, r#"{"n":3}"#);
        drop(studio);
        assert_eq!(
            verdict.finished(WITHIN),
            Err("Studio wrote a line after the recording ended".to_owned())
        );
    }

    /// Finding 13 of PR #232's third review: the verdict passed once Studio had been quiet for
    /// 200 ms, though it could still write, so a line written later went unjudged. Success now
    /// needs Studio's side closed: while it is open the verdict is not given, and a late line
    /// written before it closes is a fault, however late. No sleep decides the outcome.
    #[test]
    fn the_verdict_waits_for_studio_to_close_its_side() {
        let (studio, verdict, mut program) = strict(exchange());
        write(&studio, r#"{"n":1}"#);
        program.heard();
        write(&studio, r#"{"n":2}"#);
        assert_eq!(
            verdict.finished(Duration::from_millis(300)),
            Err("Studio had not closed its side, so a later line could still come".to_owned())
        );
        write(&studio, r#"{"n":3}"#);
        drop(studio);
        assert_eq!(
            verdict.finished(WITHIN),
            Err("Studio wrote a line after the recording ended".to_owned())
        );
    }

    /// Finding 15: the verdict was read while the replay still played, so a test could pass
    /// before the exchange it checks had happened. It waits for the replay to play to its end
    /// and for Studio's side to close.
    #[test]
    fn the_verdict_waits_for_the_replay_to_play_out() {
        let (studio, verdict, mut program) = strict_paced(paced(300), Duration::from_secs(1));
        write(&studio, r#"{"n":1}"#);
        let answer = std::thread::spawn(move || {
            program.heard();
            write(&studio, r#"{"n":2}"#);
            drop(studio);
        });
        let asked = Instant::now();
        assert_eq!(verdict.finished(WITHIN), Ok(()));
        assert!(asked.elapsed() >= Duration::from_millis(300));
        answer.join().unwrap();
    }

    /// Finding 13 of the third review: a real Claude Code recording asks for approval, then
    /// closes the message that asked, and the person answers after both. Studio answering at
    /// once writes its answer before the close: that order is the program's protocol too, and
    /// passes. Ahead of a line that could have prompted it, the same answer is still a fault.
    #[test]
    fn an_answer_may_come_before_lines_that_only_close() {
        let entry = |direction, line: &str| crate::Entry {
            ms: 0,
            direction,
            line: line.to_owned(),
            any: false,
        };
        let recording = |closing: &str| Recording {
            program: "claude".to_owned(),
            origin: crate::Origin::Authored,
            note: None,
            entries: vec![
                entry(Direction::In, r#"{"n":1}"#),
                entry(Direction::Out, r#"{"type":"control_request"}"#),
                entry(Direction::Out, closing),
                entry(Direction::In, r#"{"n":2}"#),
            ],
        };
        let answered_at_once = |closing: &str| {
            let (studio, verdict, mut program) = strict(recording(closing));
            write(&studio, r#"{"n":1}"#);
            program.lines.recv_timeout(WITHIN).expect("the question");
            // Answered before Studio's reader has finished with the question, so before the
            // replay can send what follows it.
            write(&studio, r#"{"n":2}"#);
            program.handed += 1;
            program.progress.finished(program.handed);
            let _ = program.lines.recv_timeout(Duration::from_millis(500));
            program.handed += 1;
            program.progress.finished(program.handed);
            drop(studio);
            verdict.finished(WITHIN)
        };
        assert_eq!(
            answered_at_once(r#"{"type":"stream_event","event":{"type":"message_stop"}}"#),
            Ok(())
        );
        assert!(
            answered_at_once(r#"{"type":"system","subtype":"status"}"#)
                .unwrap_err()
                .contains("before the program's line it would answer, at the recording's entry 3")
        );
    }

    /// Fourth review of #235, finding 6: each line Studio writes early is judged against its own
    /// place. With a closing line, answer A, another question, then answer B, Studio writing A
    /// and B at once wrote B before the question it answers; both were waved through under A's
    /// exception, and B passed. B's place lies past a line that asks, so it is a fault.
    #[test]
    fn each_early_line_is_judged_in_its_own_place() {
        let entry = |direction, line: &str| crate::Entry {
            ms: 0,
            direction,
            line: line.to_owned(),
            any: false,
        };
        let recording = Recording {
            program: "claude".to_owned(),
            origin: crate::Origin::Authored,
            note: None,
            entries: vec![
                entry(Direction::In, r#"{"n":1}"#),
                entry(Direction::Out, r#"{"type":"control_request"}"#),
                entry(
                    Direction::Out,
                    r#"{"type":"stream_event","event":{"type":"message_stop"}}"#,
                ),
                entry(Direction::In, r#"{"answer":"a"}"#),
                entry(Direction::Out, r#"{"type":"control_request","n":2}"#),
                entry(Direction::In, r#"{"answer":"b"}"#),
            ],
        };
        let (studio, verdict, mut program) = strict(recording);
        write(&studio, r#"{"n":1}"#);
        program.lines.recv_timeout(WITHIN).expect("the question");
        // Both answers before Studio's reader has finished with the first question.
        write(&studio, r#"{"answer":"a"}"#);
        write(&studio, r#"{"answer":"b"}"#);
        program.handed += 1;
        program.progress.finished(program.handed);
        while program
            .lines
            .recv_timeout(Duration::from_millis(300))
            .is_ok()
        {
            program.handed += 1;
            program.progress.finished(program.handed);
        }
        drop(studio);
        assert!(
            verdict
                .finished(WITHIN)
                .unwrap_err()
                .contains("before the program's line it would answer, at the recording's entry 3"),
            "B was written before the question it answers"
        );
    }

    /// Finding 13 of the third review: the replay looked for Studio's writes and then sent the
    /// program's next line, and a write could land between the two, unseen. Now the next line
    /// goes out only once Studio's reader has finished with the last: until then the replay
    /// waits, and a write Studio makes in answer is judged before it moves on.
    #[test]
    fn the_next_line_waits_for_studio_to_finish_with_the_last() {
        let entry = |direction, line: &str| crate::Entry {
            ms: 0,
            direction,
            line: line.to_owned(),
            any: false,
        };
        let recording = Recording {
            program: "claude".to_owned(),
            origin: crate::Origin::Authored,
            note: None,
            entries: vec![
                entry(Direction::In, r#"{"n":1}"#),
                entry(Direction::Out, r#"{"type":"system","subtype":"status"}"#),
                entry(
                    Direction::Out,
                    r#"{"type":"system","subtype":"status","n":2}"#,
                ),
            ],
        };
        let (studio, verdict, mut program) = strict(recording);
        write(&studio, r#"{"n":1}"#);
        program.lines.recv_timeout(WITHIN).expect("the first line");
        // Studio has not finished with it: the second waits.
        assert!(
            program
                .lines
                .recv_timeout(Duration::from_millis(300))
                .is_err()
        );
        // In answer, before finishing with it, Studio writes a line the recording does not
        // hold; once it has finished, the replay judges that line and sends nothing more.
        write(&studio, r#"{"stray":true}"#);
        program.handed += 1;
        program.progress.finished(program.handed);
        assert!(
            verdict
                .finished(WITHIN)
                .unwrap_err()
                .contains("before the program's line it would answer")
        );
        assert!(
            program
                .lines
                .recv_timeout(Duration::from_millis(100))
                .is_err()
        );
    }

    /// Finding 15 of PR #232's second review: a strict recording's wildcard matched whatever
    /// Studio wrote, so Codex's launch policy, in `thread/start`, was never checked. A strict
    /// replay with one does not start; the fields that vary by run are named and compared as
    /// [`VARIES`], and the rest exactly.
    #[test]
    fn a_strict_replay_holds_every_line_and_sets_aside_only_named_fields() {
        let mut wildcard = exchange();
        wildcard.entries[2].any = true;
        let replay = ReplayProvider {
            recordings: vec![wildcard],
            afterwards: None,
            clock: Arc::new(SystemClock),
            max_pause: Duration::ZERO,
            matching: Matching::Strict,
        };
        assert_eq!(
            replay.play(config()).err(),
            Some(StartError(
                "A strict replay has no line that matches anything; its entry 3 does.".to_owned()
            ))
        );

        let expected = Entry {
            ms: 0,
            direction: Direction::In,
            line: r#"{"id":2,"method":"thread/start","params":{"cwd":"<varies>","approvalPolicy":"untrusted","sandbox":"read-only"}}"#.to_owned(),
            any: false,
        };
        let written = |cwd: &str, sandbox: &str| {
            format!(
                r#"{{"id":2,"method":"thread/start","params":{{"cwd":"{cwd}","approvalPolicy":"untrusted","sandbox":"{sandbox}"}}}}"#
            )
        };
        assert!(matches(
            Dialect::Codex,
            &expected,
            &written("/tmp/a", "read-only")
        ));
        assert!(matches(
            Dialect::Codex,
            &expected,
            &written("/home/b", "read-only")
        ));
        assert!(
            !matches(
                Dialect::Codex,
                &expected,
                &written("/tmp/a", "danger-full-access")
            ),
            "the launch policy is compared exactly"
        );
        assert!(
            !matches(Dialect::Claude, &expected, &written("/tmp/a", "read-only")),
            "only the named dialect's fields vary"
        );
    }

    #[test]
    fn a_recording_of_another_program_does_not_start() {
        let replay = ReplayProvider {
            recordings: vec![Recording {
                program: "aider".to_owned(),
                origin: crate::Origin::Authored,
                note: None,
                entries: Vec::new(),
            }],
            afterwards: None,
            clock: Arc::new(SystemClock),
            max_pause: Duration::ZERO,
            matching: Matching::Strict,
        };
        assert!(replay.start(config()).is_err());
    }
}
