//! An agent's program as something that speaks JSON, a line at a time: lines written to it, and
//! lines read from it. Each provider is a [`Protocol`]: what it writes first, what each line it
//! reads means as deltas, and what each message or command becomes. [`serve`] runs a protocol
//! over any such pair of lines (a child process's pipes, or a replay); [`run`] starts a child.
//! The child's tree is ended when its session is dropped or shut down ([`supervise`]).

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use serde_json::Value;

use crate::lines::{Line, MAX_LINE, lines};
use crate::record::{self, Direction};
use crate::session::{Input, Pipeline};
use crate::supervise::{self, Exit, Invocation, Supervised, Tree, supervise};
use crate::{
    Assembler, Clock, Command, Delta, Message, PromptContext, ProviderInfo, RequestId, Session,
    StartError, SystemClock, path,
};

/// Writes one line to the program; false once it has closed its input.
pub(crate) type WriteLine = Box<dyn FnMut(&str) -> bool + Send>;

/// The program's output, once it is up: waits, on the output worker, until the program has
/// started, and is `None` when it never did. Nothing is written to a program, and it is not
/// said to accept messages, before it is up ([`Protocol::start`]).
pub(crate) type Output = Box<dyn FnOnce() -> Option<Box<dyn Iterator<Item = Line> + Send>> + Send>;

/// The output of a program that is up already (a replay's).
pub(crate) fn up(read: impl Iterator<Item = Line> + Send + 'static) -> Output {
    Box::new(move || Some(Box::new(read) as Box<dyn Iterator<Item = Line> + Send>))
}

/// Where a protocol's output goes: deltas to the assembler, lines to the program.
pub(crate) struct Out {
    pipeline: Arc<Pipeline>,
    write: Mutex<WriteLine>,
}

impl Out {
    pub fn emit(&self, delta: Delta) {
        self.pipeline.delta(delta);
    }

    /// Writes a line to the program. One it can no longer take ends the session, said so:
    /// nothing is sent again.
    pub fn write(&self, line: &Value) {
        let Ok(mut write) = self.write.lock() else {
            return;
        };
        if !write(&line.to_string()) {
            drop(write);
            self.emit(Delta::SessionFailed {
                error: CLOSED_INPUT.to_owned(),
            });
        }
    }
}

pub(crate) trait Protocol: Send + 'static {
    /// Called once the program is up, before any line of its is read and before any message:
    /// what it is written first, and, when it reads a message as soon as it runs, that it
    /// accepts one ([`Delta::Accepting`]). A message asked for while it starts waits for this
    /// (third review of PR #232, finding 5), so a Stop before then means it is never sent.
    fn start(&mut self, out: &Out);
    fn line(&mut self, line: Value, out: &Out);
    /// A message of the person's, accepted as `request`; the protocol says when the program
    /// says it has read it ([`Delta::InputDispatched`]), never on writing it.
    fn say(&mut self, request: RequestId, message: Message, out: &Out);
    fn command(&mut self, command: Command, out: &Out);
}

/// Runs `protocol` over a program's lines: `read` gives what it writes once it is up, `write`
/// takes what it is given, and `ended` says, once `read` runs out or the program never came
/// up, why (`None`: it ended well).
///
/// Every line the program writes is a JSON value; a blank one is skipped. Any other is a
/// transport fault: the protocol can no longer follow the program, so the session ends, said so
/// (third review of PR #232, finding 6), as for a line too long to read.
///
/// Its workers' lifetimes are the session's (review of PR #232, round 2, finding 4): the input
/// worker ends when the session closes its input channel, which the session does when it is
/// dropped or shut down, never waiting for the worker to let go of a sender it holds itself.
/// The output worker ends when the program's output does (its tree is ended with the session).
/// A worker that cannot start fails the start.
pub(crate) fn serve(
    protocol: impl Protocol,
    write: WriteLine,
    read: Output,
    ended: Box<dyn FnOnce() -> Option<String> + Send>,
    keep: Option<Box<dyn Send>>,
    tree: Option<Tree>,
    clock: Arc<dyn Clock>,
) -> Result<Session, StartError> {
    let (input, input_rx) = smol::channel::unbounded::<Input>();
    let workers = Workers::default();
    // A program that would not stop is ended at once ([`crate::assembler::Action::End`]).
    let end: Option<crate::session::EndProgram> = tree.as_ref().map(|tree| {
        let stop = tree.stop.clone();
        Box::new(move || stop.now(std::time::Duration::ZERO)) as crate::session::EndProgram
    });
    let (pipeline, events) =
        Pipeline::new(Assembler::default(), input.clone(), clock, end, &workers)?;
    let out = Arc::new(Out {
        pipeline: pipeline.clone(),
        write: Mutex::new(write),
    });
    let protocol = Arc::new(Mutex::new(protocol));
    {
        let (out, protocol) = (out.clone(), protocol.clone());
        workers.spawn("agent-output", move || {
            // Until the program is up it is given nothing and accepts nothing.
            let Some(read) = read() else {
                out.emit(Delta::Exited { error: ended() });
                return;
            };
            if let Ok(mut protocol) = protocol.lock() {
                protocol.start(&out);
            }
            // A line too long to read, or one that is not JSON, may have been the end of a
            // turn or an approval: the protocol can no longer follow the program, so the
            // session ends, said so, rather than go on out of step (round 2 of the PR #232
            // review, finding 8; third review, finding 6).
            let mut lost = None;
            for line in read {
                // The events not yet taken wait to be: the program waits with them.
                out.pipeline.wait_for_room();
                let line = match line {
                    Line::Text(line) => line,
                    Line::TooLong(bytes) => {
                        lost = Some(too_long(bytes));
                        break;
                    }
                };
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    lost = Some(NOT_JSON.to_owned());
                    break;
                };
                if let Ok(mut protocol) = protocol.lock() {
                    protocol.line(value, &out);
                }
            }
            let error = ended();
            out.emit(Delta::Exited {
                error: lost.or(error),
            });
        })?;
    }
    let started = workers.spawn("agent-input", move || {
        while let Ok(input) = input_rx.recv_blocking() {
            if let Ok(mut protocol) = protocol.lock() {
                match input {
                    Input::Say { request, message } => protocol.say(request, message, &out),
                    Input::Command(command) => protocol.command(command, &out),
                }
            }
        }
    });
    if let Err(error) = started {
        input.close();
        return Err(error);
    }
    Ok(Session::new(pipeline, events, input, keep, tree, workers))
}

/// A session's worker threads: started together, each counted until it ends, so a test (and a
/// curious caller) can see a session leave nothing running.
#[derive(Clone, Default)]
pub(crate) struct Workers(Arc<std::sync::atomic::AtomicUsize>);

impl Workers {
    /// Starts `work` on a thread named `name`; a thread that cannot start fails the start.
    pub fn spawn(
        &self,
        name: &str,
        work: impl FnOnce() + Send + 'static,
    ) -> Result<(), StartError> {
        struct Running(Arc<std::sync::atomic::AtomicUsize>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let running = Running(self.0.clone());
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let _running = running;
                work();
            })
            .map(|_| ())
            .map_err(|error| StartError(format!("Studio could not start the agent: {error}")))
    }

    /// How many are running.
    #[cfg(test)]
    pub fn running(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// A line written to the program that it has not read yet, counted while it waits: the
/// program's input is bounded by bytes ([`crate::budget::Budget::program_waiting_bytes`]). A
/// program that asks and asks while it reads nothing (each request answered by Studio at once)
/// would otherwise grow what waits for it without end (third review of PR #232, finding 8).
pub(crate) struct Unread {
    line: String,
    unread: Arc<AtomicUsize>,
}

impl Unread {
    /// `line`, counted, when what waits with it stays within `max` bytes; else `None`.
    pub(crate) fn admit(line: &str, unread: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let bytes = line.len() + 1;
        let admitted = unread
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |waiting| {
                (waiting + bytes <= max).then_some(waiting + bytes)
            })
            .is_ok();
        admitted.then(|| Self {
            line: line.to_owned(),
            unread: unread.clone(),
        })
    }
}

impl AsRef<str> for Unread {
    fn as_ref(&self) -> &str {
        &self.line
    }
}

impl Drop for Unread {
    /// Written to the program, or let go with it: it no longer waits.
    fn drop(&mut self) {
        self.unread.fetch_sub(self.line.len() + 1, Ordering::SeqCst);
    }
}

/// What the conversation says of a line of the agent's output that is not JSON.
pub(crate) const NOT_JSON: &str = "The agent wrote something Studio could not read as a \
     message, so Studio could no longer follow it and ended it.";

/// What the conversation says when the program no longer takes what Studio writes.
pub(crate) const CLOSED_INPUT: &str =
    "The agent's program stopped reading what Studio sends, so Studio ended it.";

/// How many of the program's last error lines an unexpected exit shows.
const STDERR_LINES: usize = 6;
/// The longest error line kept whole; a longer one is kept as its length.
const STDERR_LINE: usize = 2048;

/// What the conversation says of a line of the agent's output too long to read.
fn too_long(bytes: usize) -> String {
    format!(
        "The agent sent a message of {} MB, more than the {} MB Studio reads at once, so \
         Studio could no longer follow it and ended it.",
        bytes.div_ceil(1024 * 1024),
        MAX_LINE / (1024 * 1024)
    )
}

/// What starts `program` for `provider` in `cwd`: with the environment built for it from
/// `parent` ([`crate::env::built`]) and what Studio tells it (`context`: the variables it gives,
/// and the folder of its own command first on the PATH), and the PATH `search`, nothing else of
/// Studio's. The program started is the one [`path::locate`] finds on `search`, as a look for
/// agents finds it, by its whole path on every platform: Windows starts that file, a batch file
/// under `cmd.exe`, never a name it would look for again with other rules. `Err` says the
/// program is not on `search`.
pub(crate) fn command(
    provider: &ProviderInfo,
    program: &str,
    args: &[String],
    cwd: &Path,
    parent: impl IntoIterator<Item = (OsString, OsString)>,
    search: &OsStr,
    context: &PromptContext,
) -> Result<Invocation, StartError> {
    // RECORD_DIR is on no list: the program never records itself.
    let mut env = crate::env::built(provider.env, parent, &context.given());
    env.insert(OsString::from("PATH"), agent_path(search, context));
    let program =
        path::locate(program, search).ok_or_else(|| StartError(path::missing_message(program)))?;
    Ok(Invocation {
        program: program.into_os_string(),
        args: args.iter().map(OsString::from).collect(),
        cwd: Some(cwd.to_owned()),
        env,
    })
}

/// The PATH the agent runs with: `search`, after the folder of Studio's own command when it is
/// given one ([`PromptContext::path_first`]), so `omnigraph-studio` is this Studio's whatever
/// else the PATH holds. The agent's program itself is found on `search` alone.
fn agent_path(search: &OsStr, context: &PromptContext) -> OsString {
    let Some(first) = context.path_first() else {
        return search.to_owned();
    };
    let folders = std::iter::once(first.to_owned()).chain(std::env::split_paths(search));
    // A folder whose name holds the separator cannot be on a PATH: the agent gets none.
    std::env::join_paths(folders).unwrap_or_else(|_| search.to_owned())
}

/// Checks, on the supervisor, just before the program is found and started, that `cwd` is still
/// the folder the panel checked: made first when `make` (Studio's own folder), then a folder
/// whose canonical path is `cwd` itself, which the panel resolved canonical when it was chosen.
/// A check made once is no grant for later: a folder replaced since by a link to the home
/// folder, the root or another project, or by anything but a folder, is refused, so an agent
/// never runs, or resumes a conversation, anywhere but where it was allowed to (fourth review
/// of PR #232, finding 2).
pub(crate) fn enter(cwd: &Path, make: bool) -> Result<(), String> {
    if make {
        std::fs::create_dir_all(cwd).map_err(|error| {
            format!(
                "Studio could not make the folder {}: {error}",
                cwd.display()
            )
        })?;
    }
    let now = std::fs::canonicalize(cwd).map_err(|error| {
        format!(
            "Studio could not find the working folder {}: {error}",
            cwd.display()
        )
    })?;
    if now != cwd {
        return Err(format!(
            "The working folder {} now leads to {}, so Studio started nothing. Pick the folder \
             again under the composer.",
            cwd.display(),
            now.display()
        ));
    }
    if !now.is_dir() {
        return Err(format!(
            "The working folder {} is no longer a folder, so Studio started nothing.",
            cwd.display()
        ));
    }
    Ok(())
}

/// Starts `provider`'s program and runs `protocol` over its standard input and output, recorded
/// when [`crate::RECORD_DIR`] is set. Returns at once: the program is found and started by its
/// supervisor, off the caller's thread ([`supervise`]); one that cannot start ends the session
/// with why ([`Delta::Exited`]).
pub(crate) fn run(
    provider: &'static ProviderInfo,
    args: &[String],
    cwd: &Path,
    make_cwd: bool,
    context: &PromptContext,
    protocol: impl Protocol,
) -> Result<Session, StartError> {
    let (args, cwd, context) = (args.to_vec(), cwd.to_owned(), context.clone());
    let parent: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    let (to_program, lines_rx) = mpsc::channel::<Unread>();
    let Supervised {
        tree,
        started,
        exit,
        ..
    } = supervise(
        move |stopped| {
            enter(&cwd, make_cwd)?;
            let search = path::agent_path(stopped)
                .ok_or_else(|| supervise::STOPPED_BEFORE_START.to_owned())?;
            command(
                provider,
                provider.program,
                &args,
                &cwd,
                parent,
                &search,
                &context,
            )
            .map_err(|error| error.0)
        },
        lines_rx,
    )?;
    let (recorder, recording) = record::start(provider.program);
    let write: WriteLine = {
        let recorder = recorder.clone();
        let unread = Arc::new(AtomicUsize::new(0));
        Box::new(move |line: &str| {
            let Some(line) = Unread::admit(line, &unread, crate::BUDGET.program_waiting_bytes)
            else {
                return false;
            };
            if let Some(recorder) = &recorder {
                recorder.line(Direction::In, line.as_ref());
            }
            to_program.send(line).is_ok()
        })
    };
    let tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
    let read: Output = {
        let tail = tail.clone();
        // Waits, on the output thread, for the program to start; `None` if it does not.
        Box::new(move || {
            let started = started.recv().ok()?;
            read_stderr(started.stderr, tail);
            let stdout = lines(started.stdout, MAX_LINE).inspect(move |line| {
                if let (Some(recorder), Line::Text(line)) = (&recorder, line) {
                    recorder.line(Direction::Out, line);
                }
            });
            Some(Box::new(stdout) as Box<dyn Iterator<Item = Line> + Send>)
        })
    };
    let ended = {
        let stop = tree.stop.clone();
        Box::new(move || {
            // Its output has ended: so has the program, or it is ended now.
            stop.now(supervise::GRACE);
            match exit.recv() {
                Ok(Exit::Ended { success: true }) => None,
                Ok(Exit::NotStarted(why)) => Some(why),
                Ok(Exit::Ended { success: false }) | Err(_) => {
                    let said = tail
                        .lock()
                        .map(|tail| tail.iter().cloned().collect::<Vec<_>>().join("\n"))
                        .unwrap_or_default();
                    Some(if said.is_empty() {
                        "The agent's program stopped.".to_owned()
                    } else {
                        said
                    })
                }
            }
        })
    };
    serve(
        protocol,
        write,
        read,
        ended,
        None,
        Some(tree),
        Arc::new(SystemClock),
    )
    .map(|session| session.recorded(recording))
}

/// Keeps the program's last error lines, which an unexpected exit shows.
fn read_stderr(stderr: std::process::ChildStderr, tail: Arc<Mutex<VecDeque<String>>>) {
    std::thread::Builder::new()
        .name("agent-stderr".into())
        .spawn(move || {
            for line in lines(stderr, STDERR_LINE) {
                let line = match line {
                    Line::Text(line) => line,
                    Line::TooLong(bytes) => format!("[a line of {bytes} bytes]"),
                };
                if let Ok(mut tail) = tail.lock() {
                    if tail.len() == STDERR_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(line);
                }
            }
        })
        .ok();
}

/// A string field of a JSON object, or "".
pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[cfg(test)]
mod bounds {
    use super::*;
    use crate::session::EVENTS_WAITING;

    /// Third review of PR #232, finding 8: what waits for the program to read it is bounded by
    /// bytes. Past the bound a line is refused, which ends the session (the program has stopped
    /// reading); a line written or let go no longer counts.
    #[test]
    fn what_waits_for_the_program_is_bounded_by_bytes() {
        let unread = Arc::new(AtomicUsize::new(0));
        let first = Unread::admit("12345", &unread, 12).expect("fits");
        assert_eq!(unread.load(Ordering::SeqCst), 6, "the line and its end");
        assert!(
            Unread::admit("1234567", &unread, 12).is_none(),
            "6 + 8 > 12"
        );
        let second = Unread::admit("12345", &unread, 12).expect("6 + 6 fits");
        drop(first);
        assert_eq!(unread.load(Ordering::SeqCst), 6);
        drop(second);
        assert_eq!(unread.load(Ordering::SeqCst), 0);
        assert!(Unread::admit("1234567", &unread, 12).is_some());
    }

    /// Finding 9 of PR #232's review: every event the program's output made was queued for the
    /// panel without limit. Once [`EVENTS_WAITING`] wait, the output is read no further until
    /// they are taken; then it is read to its end.
    #[test]
    fn output_waits_while_the_panel_has_events_to_take() {
        const LINES: usize = 20 * EVENTS_WAITING;
        let read_so_far = Arc::new(AtomicUsize::new(0));
        let read = {
            let read_so_far = read_so_far.clone();
            Box::new((0..LINES).map(move |_| {
                read_so_far.fetch_add(1, Ordering::SeqCst);
                // Each line is one event (the program says its model).
                Line::Text(r#"{"type":"system","subtype":"init","model":"m"}"#.to_owned())
            }))
        };
        let session = serve(
            crate::claude::Claude::default(),
            Box::new(|_: &str| true),
            up(read),
            Box::new(|| None),
            None,
            None,
            Arc::new(SystemClock),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(session.events.len() <= EVENTS_WAITING + 1);
        assert!(read_so_far.load(Ordering::SeqCst) <= EVENTS_WAITING + 2);
        let mut said = 0;
        while let Ok(event) = session.events.recv_blocking() {
            match event {
                crate::AgentEvent::Ready { .. } => said += 1,
                crate::AgentEvent::Exited { .. } => break,
                _ => {}
            }
        }
        assert_eq!(said, LINES);
    }

    /// Second review, finding 9: the queue was bounded by its number of events alone, so a
    /// thousand events of near the longest line could wait at once. Their bytes count too:
    /// past [`crate::Budget::waiting_event_bytes`] the output is read no further.
    #[test]
    fn output_waits_while_the_waiting_events_are_large() {
        const LINES: usize = 200;
        let model = "m".repeat(256 << 10);
        let read_so_far = Arc::new(AtomicUsize::new(0));
        let read = {
            let read_so_far = read_so_far.clone();
            Box::new((0..LINES).map(move |_| {
                read_so_far.fetch_add(1, Ordering::SeqCst);
                Line::Text(format!(
                    r#"{{"type":"system","subtype":"init","model":"{model}"}}"#
                ))
            }))
        };
        let session = serve(
            crate::claude::Claude::default(),
            Box::new(|_: &str| true),
            up(read),
            Box::new(|| None),
            None,
            None,
            Arc::new(SystemClock),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let read = read_so_far.load(Ordering::SeqCst);
        let at_most = crate::BUDGET.waiting_event_bytes / (256 << 10) + 2;
        assert!(
            read <= at_most,
            "read {read} lines of 256 KB while none was taken"
        );
        let mut said = 0;
        while let Ok(event) = session.events.recv_blocking() {
            match event {
                crate::AgentEvent::Ready { .. } => said += 1,
                crate::AgentEvent::Exited { .. } => break,
                _ => {}
            }
        }
        assert_eq!(said, LINES, "taken, it is read to its end");
    }

    /// Round 2, finding 8: a line too long to read was skipped and the session went on, though
    /// the line may have ended a turn or asked for an approval. It ends the session, said so.
    #[test]
    fn a_line_too_long_to_read_ends_the_session() {
        let read = Box::new(
            [
                Line::Text(r#"{"type":"system","subtype":"init","model":"m"}"#.to_owned()),
                Line::TooLong(MAX_LINE + 1),
                Line::Text(r#"{"type":"system","subtype":"init","model":"after"}"#.to_owned()),
            ]
            .into_iter(),
        );
        let session = serve(
            crate::claude::Claude::default(),
            Box::new(|_: &str| true),
            up(read),
            Box::new(|| None),
            None,
            None,
            Arc::new(SystemClock),
        )
        .unwrap();
        let mut seen = Vec::new();
        while let Ok(event) = session.events.recv_blocking() {
            let exited = matches!(event, crate::AgentEvent::Exited { .. });
            seen.push(event);
            if exited {
                break;
            }
        }
        assert_eq!(
            seen.last(),
            Some(&crate::AgentEvent::Exited {
                error: Some(too_long(MAX_LINE + 1))
            })
        );
        assert!(
            !seen.iter().any(|event| matches!(
                event,
                crate::AgentEvent::Ready { model: Some(model) } if model == "after"
            )),
            "nothing after the lost line is read"
        );
    }

    /// Third review, finding 6: a line that was not JSON was skipped and the session went on.
    /// It ends the session, said so; a blank line is only skipped.
    #[test]
    fn a_line_that_is_not_json_ends_the_session() {
        let read = [
            Line::Text(String::new()),
            Line::Text(r#"{"type":"system","subtype":"init","model":"m"}"#.to_owned()),
            Line::Text("{\"type\":\"system\",".to_owned()),
            Line::Text(r#"{"type":"system","subtype":"init","model":"after"}"#.to_owned()),
        ]
        .into_iter();
        let session = serve(
            crate::claude::Claude::default(),
            Box::new(|_: &str| true),
            up(read),
            Box::new(|| None),
            None,
            None,
            Arc::new(SystemClock),
        )
        .unwrap();
        let mut seen = Vec::new();
        while let Ok(event) = session.events.recv_blocking() {
            let exited = matches!(event, crate::AgentEvent::Exited { .. });
            seen.push(event);
            if exited {
                break;
            }
        }
        assert!(seen.contains(&crate::AgentEvent::Ready {
            model: Some("m".to_owned())
        }));
        assert_eq!(
            seen.last(),
            Some(&crate::AgentEvent::Exited {
                error: Some(NOT_JSON.to_owned())
            })
        );
        assert!(!seen.contains(&crate::AgentEvent::Ready {
            model: Some("after".to_owned())
        }));
    }

    /// A program that is starting (Studio still finding it, or starting it).
    fn starting(
        written: Arc<Mutex<Vec<String>>>,
    ) -> (Session, mpsc::Sender<()>, mpsc::Sender<Line>) {
        let (up_tx, up_rx) = mpsc::channel::<()>();
        let (to_studio, from_program) = mpsc::channel::<Line>();
        let read: Output = Box::new(move || {
            up_rx.recv().ok()?;
            Some(Box::new(from_program.into_iter()) as Box<dyn Iterator<Item = Line> + Send>)
        });
        let session = serve(
            crate::claude::Claude::default(),
            Box::new(move |line: &str| {
                written.lock().unwrap().push(line.to_owned());
                true
            }),
            read,
            Box::new(|| None),
            None,
            None,
            Arc::new(SystemClock),
        )
        .unwrap();
        (session, up_tx, to_studio)
    }

    /// Third review, finding 5: Claude was said to accept messages before its program was
    /// found or started, so a message asked for then was given to it at once and a Stop came too
    /// late. The message waits until the program is up; a Stop before then ends it as
    /// interrupted, and the program, once up, is given nothing.
    #[test]
    fn a_message_stopped_while_the_program_starts_is_never_sent() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let (session, up, _to_studio) = starting(written.clone());
        session.say("Hello".to_owned());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            written.lock().unwrap().is_empty(),
            "nothing before it is up"
        );
        session.send(crate::Command::Interrupt);
        let mut seen = Vec::new();
        while let Ok(event) = session.events.recv_blocking() {
            let ended = matches!(event, crate::AgentEvent::TurnEnded { .. });
            seen.push(event);
            if ended {
                break;
            }
        }
        assert!(
            matches!(
                seen.last(),
                Some(crate::AgentEvent::TurnEnded {
                    end: crate::TurnEnd::Interrupted,
                    ..
                })
            ),
            "{seen:#?}"
        );
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event, crate::AgentEvent::TurnDispatched { .. }))
        );
        up.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            written.lock().unwrap().is_empty(),
            "{:?}",
            written.lock().unwrap()
        );
    }

    /// The message asked for while the program starts is given to it once it is up.
    #[test]
    fn a_message_asked_while_the_program_starts_is_sent_once_it_is_up() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let (session, up, _to_studio) = starting(written.clone());
        session.say("Hello".to_owned());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(written.lock().unwrap().is_empty());
        up.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !written
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("Hello"))
        {
            assert!(std::time::Instant::now() < deadline, "never sent");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod lifetimes {
    use std::time::{Duration, Instant};

    use super::*;

    /// Waits until every counted worker has ended.
    fn all_end(workers: &[Workers], within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while workers.iter().any(|workers| workers.running() > 0) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// Round 2, finding 4: the input worker held, through the pipeline, the sender of the very
    /// channel it waited on, so it never ended and kept the protocol, its pending input and the
    /// recorder alive. A dropped session now leaves none of its workers running: replays (the
    /// demo) and, on Unix, live programs, made and dropped again and again.
    #[test]
    fn a_dropped_session_leaves_no_worker_running() {
        let mut counted = Vec::new();
        for _ in 0..20 {
            let session = crate::DemoProvider {
                clock: Arc::new(SystemClock),
            }
            .replay(Duration::ZERO)
            .play(crate::SessionConfig {
                model: None,
                effort: None,
                cwd: std::env::temp_dir(),
                make_cwd: false,
                access: crate::Access::Ask,
                resume: None,
                context: Default::default(),
            })
            .unwrap()
            .0;
            session.say("Hi".to_owned());
            assert!(session.workers().running() > 0);
            counted.push(session.workers());
        }
        #[cfg(unix)]
        for _ in 0..10 {
            let session = run(
                &tests::SH,
                &["-c".to_owned(), "cat".to_owned()],
                &std::fs::canonicalize(std::env::temp_dir()).unwrap(),
                false,
                &PromptContext::default(),
                crate::claude::Claude::default(),
            )
            .unwrap();
            session.say("Hi".to_owned());
            assert!(session.workers().running() > 0);
            counted.push(session.workers());
        }
        assert!(
            all_end(&counted, Duration::from_secs(10)),
            "workers still running: {:?}",
            counted.iter().map(Workers::running).collect::<Vec<_>>()
        );
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;

    /// Finding 1 of PR #232's review, end to end: a fake agent (`env`, which prints what it was
    /// given) started the way every agent is, from a Studio environment holding sentinels.
    /// None reaches it; what its provider lists does.
    #[test]
    fn a_child_is_given_none_of_studios_secrets() {
        let studio = [
            ("HOME", "/home/a"),
            ("OMNIGRAPH_STUDIO_TOKEN", "sentinel-studio"),
            ("OP_CONNECT_TOKEN", "sentinel-op"),
            ("GITHUB_TOKEN", "sentinel-gh"),
            ("AWS_SECRET_ACCESS_KEY", "sentinel-aws"),
            ("OPENAI_API_KEY", "sentinel-openai"),
            ("ANTHROPIC_API_KEY", "allowed-anthropic"),
            ("OMNIGRAPH_AGENT_RECORD", "/tmp/elsewhere"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let claude = crate::ProviderId::ClaudeCode.info();
        let cwd = std::env::temp_dir();
        let output = command(
            claude,
            "env",
            &[],
            &cwd,
            studio,
            OsStr::new("/usr/bin:/bin"),
            &PromptContext::default(),
        )
        .unwrap()
        .command()
        .output()
        .unwrap();
        let given = String::from_utf8(output.stdout).unwrap();
        assert!(!given.contains("sentinel"), "{given}");
        assert!(!given.contains("OMNIGRAPH"), "{given}");
        assert!(given.lines().any(|line| line == "HOME=/home/a"), "{given}");
        assert!(given.contains("ANTHROPIC_API_KEY=allowed-anthropic"));
        assert!(given.lines().any(|line| line.starts_with("PATH=")));
    }

    /// Spec 056, "The agent knows it's in Studio", end to end: while the agent may control
    /// Studio, its PATH starts with the folder of Studio's own command and it is given the
    /// window and Studio's data directory; while it may not, neither. Studio's token never
    /// reaches it, and its program is still the one found on the PATH searched.
    #[cfg(unix)]
    #[test]
    fn an_agent_that_may_control_studio_is_given_its_command_and_window() {
        let studio = [
            ("HOME", "/home/a"),
            ("OMNIGRAPH_STUDIO_TOKEN", "sentinel-studio"),
            ("OMNIGRAPH_STUDIO_WINDOW", "sentinel-window"),
            ("OMNIGRAPH_STUDIO_CALLER", "sentinel-caller"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let claude = crate::ProviderId::ClaudeCode.info();
        let cwd = std::env::temp_dir();
        let command_folder = tempfile::tempdir().unwrap();
        let on = PromptContext {
            control: Some(crate::StudioControl {
                window: Some("window:3".to_owned()),
                data_dir: std::path::PathBuf::from("/data/studio"),
                command: Some(command_folder.path().to_owned()),
            }),
        };
        let given = |context: &PromptContext| {
            let invocation = command(
                claude,
                "env",
                &[],
                &cwd,
                studio.clone(),
                OsStr::new("/usr/bin:/bin"),
                context,
            )
            .unwrap();
            assert_eq!(
                Path::new(&invocation.program).parent(),
                Some(Path::new("/usr/bin")),
                "the program is found on the PATH searched, not in Studio's folder"
            );
            let output = invocation.command().output().unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        let path_first = |said: &str| {
            let path = said
                .lines()
                .find_map(|line| line.strip_prefix("PATH="))
                .unwrap()
                .to_owned();
            std::env::split_paths(&path).next().unwrap()
        };

        let said = given(&on);
        assert_eq!(path_first(&said), command_folder.path());
        assert!(
            said.lines()
                .any(|line| line == "OMNIGRAPH_STUDIO_WINDOW=window:3"),
            "{said}"
        );
        assert!(
            said.lines()
                .any(|line| line == "OMNIGRAPH_STUDIO_DATA=/data/studio"),
            "{said}"
        );
        // Who acted, as Studio names the panel's agent (PR #239 reads it).
        assert!(
            said.lines()
                .any(|line| line == "OMNIGRAPH_STUDIO_CALLER=Agent panel"),
            "{said}"
        );
        assert!(!said.contains("sentinel"), "{said}");

        let said = given(&PromptContext::default());
        assert_eq!(path_first(&said), Path::new("/usr/bin"));
        assert!(!said.contains("OMNIGRAPH"), "{said}");
    }

    pub(crate) static SH: ProviderInfo = ProviderInfo {
        id: crate::ProviderId::ClaudeCode,
        label: "sh",
        program: "sh",
        models: crate::Models {
            fallback: &[],
            model: crate::Pass::Arg("--model"),
            effort: crate::Pass::Arg("--effort"),
            ask: None,
        },
        context_window: 0,
        env: &[],
        credentials: &[],
        policies: &[],
        detect: crate::Detect {
            version: &[],
            minimum: crate::Version(0, 0, 0),
            signed_in: None,
            sign_in: "",
            install: "",
        },
        instructions: crate::Pass::Arg("--append-system-prompt"),
    };

    /// A session's shutdown, which Studio's quit awaits, resolves once the program and what it
    /// started have ended (finding 5).
    #[test]
    fn a_shut_down_session_leaves_no_process_behind() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let script = format!("sleep 300 & echo $! > {}; sleep 300", pidfile.display());
        let session = run(
            &SH,
            &["-c".to_owned(), script],
            &std::fs::canonicalize(dir.path()).unwrap(),
            false,
            &PromptContext::default(),
            crate::claude::Claude::default(),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let grandchild = loop {
            if let Some(pid) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok())
            {
                break pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the program never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(crate::supervise::tests::alive(grandchild));
        smol::block_on(session.shutdown(std::time::Duration::from_millis(100)));
        assert!(crate::supervise::tests::ended_within(
            grandchild,
            std::time::Duration::from_secs(2)
        ));
    }

    /// The events up to the first that `stop` matches.
    fn until(
        session: &Session,
        stop: impl Fn(&crate::AgentEvent) -> bool,
    ) -> Vec<crate::AgentEvent> {
        let mut seen = Vec::new();
        loop {
            let event = smol::block_on(async {
                smol::future::or(async { session.events.recv().await.ok() }, async {
                    smol::Timer::after(std::time::Duration::from_secs(10)).await;
                    None
                })
                .await
            })
            .unwrap_or_else(|| panic!("no event; seen {seen:#?}"));
            let last = stop(&event);
            seen.push(event);
            if last {
                return seen;
            }
        }
    }

    /// Fourth review of PR #232, finding 2: the working folder was checked once, when it was
    /// chosen, and that check stood for every later launch. A folder replaced since by a link to
    /// another (here, standing for the home folder or another project) is refused on the
    /// supervisor before the program starts, as is Studio's own folder made under a parent that
    /// now leads elsewhere; the program never runs, and the session says why.
    #[test]
    fn a_folder_that_now_leads_elsewhere_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (checked, elsewhere) = (root.join("project"), root.join("elsewhere"));
        std::fs::create_dir(&checked).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        assert_eq!(enter(&checked, false), Ok(()), "the folder as checked");
        std::fs::remove_dir(&checked).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &checked).unwrap();

        let ran = root.join("ran");
        let script = format!("touch {}; cat", ran.display());
        let session = run(
            &SH,
            &["-c".to_owned(), script],
            &checked,
            false,
            &PromptContext::default(),
            crate::claude::Claude::default(),
        )
        .unwrap();
        session.say("Hello".to_owned());
        let seen = until(&session, |event| {
            matches!(event, crate::AgentEvent::Exited { .. })
        });
        // Said on the message waiting, or, when the refusal came before it was taken, on the
        // session's end.
        assert!(
            seen.iter().any(|event| match event {
                crate::AgentEvent::TurnEnded {
                    end: crate::TurnEnd::Failed(why),
                    ..
                }
                | crate::AgentEvent::Exited { error: Some(why) } => why.contains("now leads to"),
                _ => false,
            }),
            "the message is not sent, and says why: {seen:#?}"
        );
        assert!(!ran.exists(), "the program never ran");

        // Studio's own folder, made under a parent that now leads elsewhere.
        let own = checked.join("Omnigraph Studio");
        assert!(enter(&own, true).unwrap_err().contains("now leads to"));
        // A file where the folder was.
        std::fs::remove_file(&checked).unwrap();
        std::fs::write(&checked, "").unwrap();
        assert!(enter(&checked, false).is_err());
    }

    /// Round 2, finding 8: a program that closed its input while keeping its output open left
    /// the session waiting for good. The broken pipe ends the program and the session, said so,
    /// and nothing is sent again.
    #[test]
    fn a_program_that_stops_reading_ends_the_session() {
        let session = run(
            &SH,
            &["-c".to_owned(), "exec 0<&-; sleep 300".to_owned()],
            &std::fs::canonicalize(std::env::temp_dir()).unwrap(),
            false,
            &PromptContext::default(),
            crate::claude::Claude::default(),
        )
        .unwrap();
        session.say("Hello".to_owned());
        let seen = until(&session, |event| {
            matches!(event, crate::AgentEvent::Exited { .. })
        });
        assert!(
            seen.iter().any(|event| matches!(
                event,
                crate::AgentEvent::TurnEnded {
                    end: crate::TurnEnd::Failed(_),
                    ..
                }
            )),
            "{seen:#?}"
        );
        assert!(
            !session.say("Again".to_owned()) || {
                let again = until(&session, |event| {
                    matches!(event, crate::AgentEvent::TurnEnded { .. })
                });
                matches!(
                    again.last(),
                    Some(crate::AgentEvent::TurnEnded {
                        end: crate::TurnEnd::Failed(_),
                        ..
                    })
                )
            }
        );
    }

    /// Round 2, finding 8: a second Stop for a turn the program will not end ends the program
    /// at once, and the turn as interrupted.
    #[test]
    fn a_second_stop_ends_a_program_that_will_not_stop() {
        // It echoes what it is given, as Claude Code does (`isReplay`), and never answers an
        // interrupt.
        let session = run(
            &SH,
            &[
                "-c".to_owned(),
                r#"while read -r line; do printf '%s\n' "${line%\}},\"isReplay\":true}"; done"#
                    .to_owned(),
            ],
            &std::fs::canonicalize(std::env::temp_dir()).unwrap(),
            false,
            &PromptContext::default(),
            crate::claude::Claude::default(),
        )
        .unwrap();
        session.say("Hello".to_owned());
        until(&session, |event| {
            matches!(event, crate::AgentEvent::TurnDispatched { .. })
        });
        session.send(crate::Command::Interrupt);
        session.send(crate::Command::Interrupt);
        let seen = until(&session, |event| {
            matches!(event, crate::AgentEvent::Exited { .. })
        });
        assert!(seen.iter().any(|event| matches!(
            event,
            crate::AgentEvent::TurnEnded {
                end: crate::TurnEnd::Interrupted,
                ..
            }
        )));
        assert!(seen.iter().any(
            |event| matches!(event, crate::AgentEvent::Notice(why) if why.contains("did not stop"))
        ));
    }

    /// A program that is not there ends the session with why, as an event: the caller learns it
    /// without waiting for the search.
    #[test]
    fn a_missing_program_ends_the_session_with_why() {
        static MISSING: ProviderInfo = ProviderInfo {
            program: "studio-no-such-agent",
            ..SH
        };
        let session = run(
            &MISSING,
            &[],
            &std::fs::canonicalize(std::env::temp_dir()).unwrap(),
            false,
            &PromptContext::default(),
            crate::claude::Claude::default(),
        )
        .unwrap();
        let exited = smol::block_on(async {
            loop {
                if let crate::AgentEvent::Exited { error } = session.events.recv().await.unwrap() {
                    break error;
                }
            }
        });
        assert_eq!(
            exited.as_deref(),
            Some(path::missing_message("studio-no-such-agent").as_str())
        );
    }
}

/// Fourth review of PR #232, finding 5, on every platform (CI runs it on Windows): a look found
/// an agent by one search (on Windows, with `PATHEXT`'s endings, so an npm install's
/// `agent.cmd`) and a launch started it by another (on Windows, the bare name, looked for as
/// `agent.exe`), so an agent shown found could not start. Both use [`path::locate`] now: the
/// program a look finds is the one a launch starts, and it runs.
#[cfg(test)]
mod found_is_started {
    use std::io::Read as _;

    use super::*;

    static AGENT: ProviderInfo = ProviderInfo {
        id: crate::ProviderId::ClaudeCode,
        label: "agent",
        program: "agent",
        models: crate::Models {
            fallback: &[],
            model: crate::Pass::Arg("--model"),
            effort: crate::Pass::Arg("--effort"),
            ask: None,
        },
        context_window: 0,
        env: &[],
        credentials: &[],
        policies: &[],
        detect: crate::Detect {
            version: &["--version"],
            minimum: crate::Version(0, 0, 0),
            signed_in: None,
            sign_in: "",
            install: "",
        },
        instructions: crate::Pass::Arg("--append-system-prompt"),
    };

    /// A folder holding `agent` as its platform's installers leave one: a script on Unix, a
    /// batch file (and no `.exe`) on Windows. It prints `started` and its first argument.
    fn installed() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let script = dir.path().join("agent");
            std::fs::write(&script, "#!/bin/sh\necho started \"$1\"\n").unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        std::fs::write(
            dir.path().join("agent.cmd"),
            "@echo off\r\necho started %~1\r\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn the_program_a_look_finds_is_the_one_a_launch_starts() {
        let dir = installed();
        let mut folders = vec![dir.path().to_owned()];
        // What a batch file and a script need to run: the system's own folders.
        folders.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let search = std::env::join_paths(folders).unwrap();
        let env = std::collections::BTreeMap::from([(OsString::from("PATH"), search.clone())]);
        let found = match crate::detect::detect_on(&AGENT, &search, &env, &|| false) {
            Some(crate::Found::Ready { path, .. }) => path,
            other => panic!("found: {other:?}"),
        };
        let invocation = command(
            &AGENT,
            AGENT.program,
            &["hi".to_owned()],
            &std::env::temp_dir(),
            std::env::vars_os(),
            &search,
            &PromptContext::default(),
        )
        .unwrap();
        assert_eq!(
            Path::new(&invocation.program),
            found,
            "the launch starts what the look found"
        );

        let (to_program, written) = mpsc::channel::<String>();
        let supervised = supervise(move |_| Ok(invocation), written).unwrap();
        let started = supervised.started.recv().unwrap();
        let mut output = String::new();
        let mut stdout = started.stdout;
        stdout.read_to_string(&mut output).unwrap();
        drop(to_program);
        assert!(output.contains("started hi"), "{output}");
        assert_eq!(
            supervised.exit.recv().unwrap(),
            Exit::Ended { success: true }
        );
    }
}
