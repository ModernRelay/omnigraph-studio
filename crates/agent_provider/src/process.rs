//! An agent's program as something that speaks JSON, a line at a time: lines written to it, and
//! lines read from it. Each provider is a [`Protocol`]: what it writes first, what each line it
//! reads means as deltas, and what each message or command becomes. [`serve`] runs a protocol
//! over any such pair of lines: today a replay's, a child process's pipes next (spec 056).

use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::session::{Input, Pipeline};
use crate::{Assembler, Clock, Command, Delta, RequestId, Session, StartError};

/// Writes one line to the program; false once it has closed its input.
pub(crate) type WriteLine = Box<dyn FnMut(&str) -> bool + Send>;

/// The program's output, once it is up: waits, on the output worker, until the program has
/// started, and is `None` when it never did. Nothing is written to a program, and it is not
/// said to accept messages, before it is up ([`Protocol::start`]).
pub(crate) type Output =
    Box<dyn FnOnce() -> Option<Box<dyn Iterator<Item = String> + Send>> + Send>;

/// The output of a program that is up already (a replay's).
pub(crate) fn up(read: impl Iterator<Item = String> + Send + 'static) -> Output {
    Box::new(move || Some(Box::new(read) as Box<dyn Iterator<Item = String> + Send>))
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
    /// has it ([`Delta::InputDispatched`]).
    fn say(&mut self, request: RequestId, text: String, out: &Out);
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
/// The output worker ends when the program's output does.
/// A worker that cannot start fails the start.
pub(crate) fn serve(
    protocol: impl Protocol,
    write: WriteLine,
    read: Output,
    ended: Box<dyn FnOnce() -> Option<String> + Send>,
    keep: Option<Box<dyn Send>>,
    clock: Arc<dyn Clock>,
) -> Result<Session, StartError> {
    let (input, input_rx) = smol::channel::unbounded::<Input>();
    let workers = Workers::default();
    let (pipeline, events) = Pipeline::new(Assembler::default(), input.clone(), clock, &workers)?;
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
            // A line that is not JSON may have been the end of a turn or an approval: the
            // protocol can no longer follow the program, so the session ends, said so, rather
            // than go on out of step (third review of PR #232, finding 6).
            let mut lost = None;
            for line in read {
                // The events not yet taken wait to be: the program waits with them.
                out.pipeline.wait_for_room();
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
                    Input::Say { request, text } => protocol.say(request, text, &out),
                    Input::Command(command) => protocol.command(command, &out),
                }
            }
        }
    });
    if let Err(error) = started {
        input.close();
        return Err(error);
    }
    Ok(Session::new(pipeline, events, input, keep, workers))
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

/// What the conversation says of a line of the agent's output that is not JSON.
pub(crate) const NOT_JSON: &str = "The agent wrote something Studio could not read as a \
     message, so Studio could no longer follow it and ended it.";

/// What the conversation says when the program no longer takes what Studio writes.
pub(crate) const CLOSED_INPUT: &str =
    "The agent's program stopped reading what Studio sends, so Studio ended it.";

/// A string field of a JSON object, or "".
pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[cfg(test)]
mod bounds {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use super::*;
    use crate::SystemClock;
    use crate::session::EVENTS_WAITING;

    #[test]
    fn output_waits_while_the_panel_has_events_to_take() {
        const LINES: usize = 20 * EVENTS_WAITING;
        let read_so_far = Arc::new(AtomicUsize::new(0));
        let read = {
            let read_so_far = read_so_far.clone();
            Box::new((0..LINES).map(move |_| {
                read_so_far.fetch_add(1, Ordering::SeqCst);
                // Each line is one event (the program says its model).
                r#"{"type":"system","subtype":"init","model":"m"}"#.to_owned()
            }))
        };
        let session = serve(
            crate::claude::Claude::default(),
            Box::new(|_: &str| true),
            up(read),
            Box::new(|| None),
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
                format!(r#"{{"type":"system","subtype":"init","model":"{model}"}}"#)
            }))
        };
        let session = serve(
            crate::claude::Claude::default(),
            Box::new(|_: &str| true),
            up(read),
            Box::new(|| None),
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

    /// Third review, finding 6: a line that was not JSON was skipped and the session went on.
    /// It ends the session, said so; a blank line is only skipped.
    #[test]
    fn a_line_that_is_not_json_ends_the_session() {
        let read = [
            String::new(),
            r#"{"type":"system","subtype":"init","model":"m"}"#.to_owned(),
            "{\"type\":\"system\",".to_owned(),
            r#"{"type":"system","subtype":"init","model":"after"}"#.to_owned(),
        ]
        .into_iter();
        let session = serve(
            crate::claude::Claude::default(),
            Box::new(|_: &str| true),
            up(read),
            Box::new(|| None),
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
    ) -> (Session, mpsc::Sender<()>, mpsc::Sender<String>) {
        let (up_tx, up_rx) = mpsc::channel::<()>();
        let (to_studio, from_program) = mpsc::channel::<String>();
        let read: Output = Box::new(move || {
            up_rx.recv().ok()?;
            Some(Box::new(from_program.into_iter()) as Box<dyn Iterator<Item = String> + Send>)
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
    use crate::SystemClock;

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
    /// demo), made and dropped again and again.
    #[test]
    fn a_dropped_session_leaves_no_worker_running() {
        let mut counted = Vec::new();
        for _ in 0..20 {
            let session = crate::DemoProvider {
                clock: Arc::new(SystemClock),
            }
            .replay(Duration::ZERO)
            .play(crate::SessionConfig {
                cwd: std::env::temp_dir(),
                context: Default::default(),
            })
            .unwrap()
            .0;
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
