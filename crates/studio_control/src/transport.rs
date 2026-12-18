//! The control socket's transport (spec 055, The control socket): a thread accepts connections, at
//! most [`Limits::connections`] at once, and each connection has a thread that reads its calls one
//! line at a time and writes their answers. A call is passed to Studio's main thread as a
//! [`Pending`] and waits for its answer at most [`Limits::call_timeout`]. Nothing here runs on
//! Studio's main thread, and Studio never waits on a connection: a caller that stops reading holds
//! up only its own thread.
//!
//! `help` is answered here, from what the [`Watch`] holds, so it answers even while Studio's main
//! thread is busy. An `events` connection writes the revision each time it changes, from the same
//! [`Watch`], until the caller leaves or the person stops letting other programs control Studio.

use std::io::{BufRead as _, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::endpoint::{Connection, Listener};
use crate::protocol::{
    Answer, CALL_TIMEOUT, Call, CallError, Code, MAX_CALL_BYTES, MAX_CONNECTIONS, MAX_ID_BYTES,
    answer_line,
};

/// What the control socket holds to.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub connections: usize,
    pub call_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: MAX_CONNECTIONS,
            call_timeout: CALL_TIMEOUT,
        }
    }
}

/// A call waiting for Studio's main thread, which answers it once.
pub struct Pending {
    pub call: Call,
    /// Past it, the caller has been told [`Code::Timeout`]: a call not yet taken up is dropped,
    /// never run.
    pub deadline: Instant,
    reply: SyncSender<Answer>,
}

impl Pending {
    pub fn answer(self, answer: Answer) {
        // The caller may have stopped waiting; then no one reads it.
        self.reply.send(answer).ok();
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// A call made in a test, with the receiver of its answer.
    #[cfg(test)]
    pub fn for_test(call: Call) -> (Self, std::sync::mpsc::Receiver<Answer>) {
        let (reply, answers) = sync_channel(1);
        let pending = Self {
            call,
            deadline: Instant::now() + CALL_TIMEOUT,
            reply,
        };
        (pending, answers)
    }
}

/// What the control socket knows without asking Studio's main thread: whether the person lets other
/// programs control Studio, and the workspace snapshot's revision while anyone listens to `events`.
#[derive(Default)]
pub struct Watch {
    state: Mutex<Watched>,
    changed: Condvar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Watched {
    enabled: bool,
    /// Rises each time the person stops letting other programs control Studio: a stream that began
    /// before ends, even when the gate opened again before it woke.
    closed: u64,
    revision: u64,
    /// Rises whenever a caller of `events` leaves, so its stream wakes and ends.
    left: u64,
}

impl Watch {
    pub fn new(enabled: bool) -> Self {
        Self {
            state: Mutex::new(Watched {
                enabled,
                ..Watched::default()
            }),
            changed: Condvar::new(),
        }
    }

    fn update(&self, change: impl FnOnce(&mut Watched)) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = *state;
        change(&mut state);
        if *state != before {
            self.changed.notify_all();
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.update(|state| {
            if state.enabled && !enabled {
                state.closed += 1;
            }
            state.enabled = enabled;
        });
    }

    pub fn set_revision(&self, revision: u64) {
        self.update(|state| state.revision = state.revision.max(revision));
    }

    pub fn enabled(&self) -> bool {
        self.read().enabled
    }

    #[cfg(test)]
    pub fn revision_for_test(&self) -> u64 {
        self.read().revision
    }

    fn read(&self) -> Watched {
        *self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Waits until the revision passes `last`, other programs may no longer control Studio, or
    /// `gone` is set; says which. Waits at most `within` until the revision passes `last`, the gate
    /// closes after `closed`, or `gone` is set; gives the state then.
    fn wait(&self, last: u64, closed: u64, gone: &AtomicBool, within: Duration) -> Watched {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (state, _) = self
            .changed
            .wait_timeout_while(state, within, |state| {
                state.enabled
                    && state.closed == closed
                    && state.revision <= last
                    && !gone.load(Ordering::SeqCst)
            })
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *state
    }
}

/// What the transport shares among its threads.
struct Shared {
    limits: Limits,
    calls: smol::channel::Sender<Pending>,
    watch: Arc<Watch>,
    /// `help`'s answer, given whether other programs may control Studio.
    help: fn(bool) -> Value,
    open: AtomicUsize,
}

/// Accepts connections on `listener` from now on, on a thread of its own, and passes their
/// calls to `calls`.
pub fn serve(
    listener: Arc<Listener>,
    limits: Limits,
    calls: smol::channel::Sender<Pending>,
    watch: Arc<Watch>,
    help: fn(bool) -> Value,
) {
    let shared = Arc::new(Shared {
        limits,
        calls,
        watch,
        help,
        open: AtomicUsize::new(0),
    });
    std::thread::Builder::new()
        .name("studio-control".into())
        .spawn(move || {
            loop {
                let connection = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) => {
                        log::warn!("the control socket could not accept a connection: {error}");
                        // A listener that keeps failing must not spin.
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                };
                if shared.calls.is_closed() {
                    return;
                }
                let Some(slot) = Slot::take(&shared) else {
                    let mut writer = connection.writer;
                    let busy = CallError::new(
                        Code::Busy,
                        format!(
                            "Studio holds {} connections from other programs already; try again when one closes.",
                            shared.limits.connections
                        ),
                    );
                    write_line(&mut writer, &Value::Null, &Err(busy)).ok();
                    continue;
                };
                let shared = shared.clone();
                let spawned = std::thread::Builder::new()
                    .name("studio-control-connection".into())
                    .spawn(move || {
                        let _slot = slot;
                        converse(connection, &shared);
                    });
                if let Err(error) = spawned {
                    log::warn!("the control socket could not start a connection's thread: {error}");
                }
            }
        })
        .map(drop)
        .unwrap_or_else(|error| log::warn!("the control socket could not start: {error}"));
}

/// One of the control socket's connections, given back when its thread ends.
struct Slot(Arc<Shared>);

impl Slot {
    fn take(shared: &Arc<Shared>) -> Option<Self> {
        let limit = shared.limits.connections;
        shared
            .open
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |open| {
                (open < limit).then_some(open + 1)
            })
            .ok()
            .map(|_| Self(shared.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Reads calls from one connection and answers each, until the caller leaves.
fn converse(connection: Connection, shared: &Shared) {
    let Connection {
        reader,
        mut writer,
        duplex,
        read_timeout,
        alive,
    } = connection;
    let mut reader = BufReader::new(reader);
    loop {
        let line = match read_call(&mut reader, &*read_timeout, shared.limits.call_timeout) {
            Frame::Line(line) => line,
            Frame::Closed => return,
            Frame::Refused(error) => {
                write_line(&mut writer, &Value::Null, &Err(error)).ok();
                return;
            }
        };
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let call: Call = match serde_json::from_str(text) {
            Ok(call) => call,
            Err(error) => {
                let error = CallError::new(
                    Code::BadRequest,
                    format!("A call is one line of JSON with a method: {error}."),
                );
                if write_line(&mut writer, &Value::Null, &Err(error)).is_err() {
                    return;
                }
                continue;
            }
        };
        if serde_json::to_string(&call.id).map_or(0, |id| id.len()) > MAX_ID_BYTES {
            let error = CallError::new(
                Code::BadRequest,
                format!("A call's id takes at most {MAX_ID_BYTES} bytes."),
            );
            if write_line(&mut writer, &Value::Null, &Err(error)).is_err() {
                return;
            }
            continue;
        }
        let id = call.id.clone();
        match call.method.as_str() {
            "help" => {
                let help = (shared.help)(shared.watch.enabled());
                if write_line(&mut writer, &id, &Ok(help)).is_err() {
                    return;
                }
            }
            "events" => {
                // The gate as it was before Studio checked it: closed since, the stream ends.
                let closed = shared.watch.read().closed;
                let answer = ask(call, shared);
                let first = answer
                    .as_ref()
                    .ok()
                    .and_then(|result| result.get("revision")?.as_u64());
                // The Studio the stream follows, which each of its lines names as the first did.
                let epoch = answer
                    .as_ref()
                    .ok()
                    .and_then(|result| result.get("epoch").cloned());
                if write_line(&mut writer, &id, &answer).is_err() {
                    return;
                }
                if let Some(first) = first {
                    shared.watch.set_revision(first);
                    // The caller sends nothing more; its reader waits for it to leave.
                    read_timeout(None).ok();
                    let reader = duplex.then(|| reader.into_inner());
                    let stream = Stream {
                        id: &id,
                        first,
                        epoch,
                        closed,
                        alive: &*alive,
                    };
                    stream_events(reader, writer, stream, &shared.watch);
                    return;
                }
            }
            _ => {
                let answer = ask(call, shared);
                if write_line(&mut writer, &id, &answer).is_err() {
                    return;
                }
            }
        }
    }
}

/// One call's line, read from the connection.
enum Frame {
    Line(Vec<u8>),
    /// The caller left, or the connection failed.
    Closed,
    /// The call is too long, or did not arrive whole in time: said, then the connection closes,
    /// since the rest of it cannot be told from the next call.
    Refused(CallError),
}

/// Reads one call: waits for it to start as long as the caller likes (an idle connection is
/// kept), then takes at most `within` for the rest of the line, and at most
/// [`MAX_CALL_BYTES`].
fn read_call(
    reader: &mut BufReader<Box<dyn Read + Send>>,
    read_timeout: &dyn Fn(Option<Duration>) -> std::io::Result<()>,
    within: Duration,
) -> Frame {
    if read_timeout(None).is_err() {
        return Frame::Closed;
    }
    match reader.fill_buf() {
        Ok([]) | Err(_) => return Frame::Closed,
        Ok(_) => {}
    }
    let deadline = Instant::now() + within;
    let late = || {
        Frame::Refused(CallError::new(
            Code::Timeout,
            format!(
                "A call arrives whole within {} s of its first byte.",
                within.as_secs_f32()
            ),
        ))
    };
    let mut line = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || read_timeout(Some(left)).is_err() {
            return late();
        }
        let available = match reader.fill_buf() {
            Ok([]) => return Frame::Closed,
            Ok(available) => available,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return late();
            }
            Err(_) => return Frame::Closed,
        };
        let (taken, ended) = match available.iter().position(|byte| *byte == b'\n') {
            Some(end) => (end + 1, true),
            None => (available.len(), false),
        };
        line.extend_from_slice(&available[..taken]);
        reader.consume(taken);
        if line.len() > MAX_CALL_BYTES + usize::from(ended) {
            return Frame::Refused(CallError::new(
                Code::TooLarge,
                format!("A call takes at most {MAX_CALL_BYTES} bytes."),
            ));
        }
        if ended {
            return Frame::Line(line);
        }
    }
}

/// Passes `call` to Studio's main thread and waits for its answer, all within one deadline:
/// a call that cannot even be queued by then (Studio's main thread has not taken up the ones
/// before it) is answered `timeout` too.
fn ask(call: Call, shared: &Shared) -> Answer {
    let (reply, answer) = sync_channel(1);
    let deadline = Instant::now() + shared.limits.call_timeout;
    let pending = Pending {
        call,
        deadline,
        reply,
    };
    let queued = smol::block_on(smol::future::or(
        async { Some(shared.calls.send(pending).await.is_ok()) },
        async {
            smol::Timer::at(deadline).await;
            None
        },
    ));
    let timeout = CallError::new(
        Code::Timeout,
        format!(
            "Studio did not answer in {} s. Read `view` and compare its revision before calling again: the call may have run.",
            shared.limits.call_timeout.as_secs_f32()
        ),
    );
    match queued {
        Some(true) => {}
        Some(false) => return Err(CallError::new(Code::Failed, "Studio is closing.")),
        None => return Err(timeout),
    }
    match answer.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(answer) => answer,
        Err(RecvTimeoutError::Timeout) => Err(timeout),
        // Dropped without an answer: it expired before Studio took it up.
        Err(RecvTimeoutError::Disconnected) if Instant::now() >= deadline => Err(timeout),
        Err(RecvTimeoutError::Disconnected) => {
            Err(CallError::new(Code::Failed, "Studio dropped the call."))
        }
    }
}

/// Writes the revision each time it rises, under the `events` call's id, until the caller
/// leaves or other programs may no longer control Studio, which is said once, as `refused`.
/// One `events` stream: its call's id, the revision it began at, the gate's closings then,
/// and how to ask whether its caller is still there.
struct Stream<'a> {
    id: &'a Value,
    first: u64,
    /// The epoch of the Studio that answered the call, given with each revision.
    epoch: Option<Value>,
    closed: u64,
    alive: &'a (dyn Fn() -> bool + Send),
}

/// How often a stream asks whether its caller is still there, where it cannot hear it leave.
const ALIVE_EVERY: Duration = Duration::from_secs(1);

fn stream_events(
    reader: Option<Box<dyn Read + Send>>,
    mut writer: Box<dyn std::io::Write + Send>,
    stream: Stream<'_>,
    watch: &Arc<Watch>,
) {
    let Stream {
        id,
        first,
        epoch,
        closed,
        alive,
    } = stream;
    // The caller sends nothing more on this connection; reading to its end hears it leave.
    let gone = Arc::new(AtomicBool::new(false));
    if let Some(mut reader) = reader {
        let gone = gone.clone();
        let watch = watch.clone();
        std::thread::Builder::new()
            .name("studio-control-events".into())
            .spawn(move || {
                let mut buffer = [0; 512];
                while matches!(reader.read(&mut buffer), Ok(read) if read > 0) {}
                gone.store(true, Ordering::SeqCst);
                watch.update(|state| state.left += 1);
            })
            .ok();
    }
    let mut last = first;
    loop {
        let state = watch.wait(last, closed, &gone, ALIVE_EVERY);
        if gone.load(Ordering::SeqCst) || !alive() {
            return;
        }
        if !state.enabled || state.closed != closed {
            write_line(&mut writer, id, &Err(CallError::refused())).ok();
            return;
        }
        if state.revision <= last {
            continue;
        }
        last = state.revision;
        let mut line = json!({"revision": last});
        if let Some(epoch) = &epoch {
            line["epoch"] = epoch.clone();
        }
        if write_line(&mut writer, id, &Ok(line)).is_err() {
            return;
        }
    }
}

fn write_line(writer: &mut dyn Write, id: &Value, answer: &Answer) -> std::io::Result<()> {
    let mut line = answer_line(id, answer);
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::*;
    use crate::endpoint::{self, Place};
    use crate::protocol::{AnswerLine, MAX_ANSWER_BYTES};

    struct Socket {
        place: Place,
        watch: Arc<Watch>,
        calls: smol::channel::Receiver<Pending>,
        _dir: tempfile::TempDir,
    }

    fn socket(limits: Limits) -> Socket {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        let listener = endpoint::listen(&place).unwrap();
        let (sender, calls) = smol::channel::bounded(limits.connections);
        let watch = Arc::new(Watch::new(true));
        serve(
            Arc::new(listener),
            limits,
            sender,
            watch.clone(),
            |enabled| json!({"enabled": enabled}),
        );
        Socket {
            place,
            watch,
            calls,
            _dir: dir,
        }
    }

    /// Studio's main thread, played by a thread that answers each call with what `answer`
    /// says, for as long as the control socket is open.
    fn studio(socket: &Socket, answer: fn(&Call) -> Option<Answer>) {
        let calls = socket.calls.clone();
        std::thread::spawn(move || {
            while let Ok(pending) = calls.recv_blocking() {
                if let Some(answer) = answer(&pending.call) {
                    pending.answer(answer);
                } else {
                    // Never answered: kept until the control socket is gone.
                    std::mem::forget(pending);
                }
            }
        });
    }

    struct Caller {
        lines: BufReader<Box<dyn Read + Send>>,
        writer: Box<dyn Write + Send>,
        timeouts: Box<dyn Fn(Option<Duration>) -> std::io::Result<()> + Send>,
    }

    fn caller(socket: &Socket) -> Caller {
        let connection = endpoint::connect(&socket.place).unwrap();
        Caller {
            lines: BufReader::new(connection.reader),
            writer: connection.writer,
            timeouts: connection.read_timeout,
        }
    }

    impl Caller {
        /// How long a read waits for Studio before the test gives up on it.
        fn set_read_timeout(&mut self, timeout: Duration) {
            (self.timeouts)(Some(timeout)).unwrap();
        }

        /// Writes a line; a control socket that closed at once (`busy`) is heard by the read after.
        fn send(&mut self, line: &str) {
            let mut text = line.to_owned();
            text.push('\n');
            self.writer.write_all(text.as_bytes()).ok();
        }

        fn read(&mut self) -> Option<AnswerLine> {
            let mut line = String::new();
            let read = self.lines.read_line(&mut line).unwrap_or(0);
            (read > 0).then(|| serde_json::from_str(&line).unwrap())
        }

        fn call(&mut self, line: &str) -> AnswerLine {
            self.send(line);
            self.read().expect("an answer")
        }
    }

    fn code(answer: &AnswerLine) -> Option<Code> {
        answer.error.as_ref().map(|error| error.code)
    }

    /// JSON lines in, each answered under its id; a line that is not a call is said so, and
    /// the connection takes the next one.
    #[test]
    fn calls_are_answered_by_line_under_their_id() {
        let socket = socket(Limits::default());
        studio(&socket, |call| Some(Ok(json!({"method": call.method}))));
        let mut caller = caller(&socket);

        let help = caller.call(r#"{"id": 1, "method": "help"}"#);
        assert_eq!(help.id, json!(1));
        assert_eq!(
            help.result,
            Some(json!({"enabled": true})),
            "help is the control socket's own"
        );

        let view = caller.call(r#"{"id": "a", "method": "view", "params": {}}"#);
        assert_eq!(view.id, json!("a"));
        assert_eq!(view.result, Some(json!({"method": "view"})));

        let bad = caller.call("not json");
        assert_eq!(code(&bad), Some(Code::BadRequest));
        assert_eq!(bad.id, Value::Null);
        let long_id = format!(r#"{{"id": "{}", "method": "view"}}"#, "x".repeat(200));
        assert_eq!(code(&caller.call(&long_id)), Some(Code::BadRequest));

        let again = caller.call(r#"{"id": 2, "method": "do", "params": {"name": "x"}}"#);
        assert_eq!(
            again.result,
            Some(json!({"method": "do"})),
            "still taking calls"
        );
    }

    /// A call Studio does not answer in time is answered `timeout`; one Studio had not taken up
    /// by then is never run.
    #[test]
    fn a_call_studio_does_not_answer_times_out() {
        let socket = socket(Limits {
            call_timeout: Duration::from_millis(200),
            ..Limits::default()
        });
        let mut caller = caller(&socket);
        let started = Instant::now();
        let late = caller.call(r#"{"id": 1, "method": "view"}"#);
        assert_eq!(code(&late), Some(Code::Timeout));
        assert!(started.elapsed() >= Duration::from_millis(200));
        let pending = socket.calls.try_recv().expect("the call is still queued");
        assert!(pending.expired(), "Studio sees it expired and drops it");

        studio(&socket, |_| None);
        let unanswered = caller.call(r#"{"id": 2, "method": "view"}"#);
        assert_eq!(code(&unanswered), Some(Code::Timeout));
    }

    /// With Studio's main thread stalled, the queue fills with calls that timed out; a call
    /// after them still answers `timeout` within its deadline, rather than waiting to be
    /// queued.
    #[test]
    fn the_deadline_holds_while_the_main_thread_is_stalled() {
        let socket = socket(Limits {
            connections: 2,
            call_timeout: Duration::from_millis(200),
        });
        // Studio's main thread takes up nothing: `socket.calls` is never read.
        let mut caller = caller(&socket);
        caller.set_read_timeout(Duration::from_secs(3));
        for n in 0..4 {
            let started = Instant::now();
            let answer = caller.call(&format!(r#"{{"id": {n}, "method": "view"}}"#));
            assert_eq!(code(&answer), Some(Code::Timeout), "call {n}");
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "call {n} took {:?}",
                started.elapsed()
            );
        }
    }

    /// A call that starts and never ends is answered `timeout` once its deadline passes, and
    /// the connection closes; one that waits to start is kept. A synchronous named pipe has no
    /// read timeout, so on Windows such a call holds its connection.
    #[cfg(unix)]
    #[test]
    fn a_call_arrives_whole_within_its_deadline() {
        let socket = socket(Limits {
            call_timeout: Duration::from_millis(200),
            ..Limits::default()
        });
        studio(&socket, |_| Some(Ok(json!({}))));
        let mut idle = caller(&socket);
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            idle.call(r#"{"id": 1, "method": "view"}"#).result.is_some(),
            "an idle caller is kept"
        );

        let mut slow = caller(&socket);
        slow.set_read_timeout(Duration::from_secs(3));
        slow.writer.write_all(br#"{"id": 2, "meth"#).unwrap();
        let started = Instant::now();
        let answer = slow.read().expect("told why");
        assert_eq!(code(&answer), Some(Code::Timeout));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(slow.read().is_none(), "then closed");
    }

    /// The control socket holds a fixed number of connections; one more is told `busy`, and a slot
    /// comes back when a caller leaves.
    #[test]
    fn the_control_socket_holds_a_fixed_number_of_connections() {
        let socket = socket(Limits {
            connections: 2,
            ..Limits::default()
        });
        studio(&socket, |_| Some(Ok(json!({}))));
        let mut first = caller(&socket);
        let mut second = caller(&socket);
        first.call(r#"{"id": 1, "method": "view"}"#);
        second.call(r#"{"id": 1, "method": "view"}"#);
        let mut third = caller(&socket);
        let busy = third.read().expect("told why");
        assert_eq!(code(&busy), Some(Code::Busy));
        assert!(third.read().is_none(), "then closed");

        drop(first);
        let mut fourth = None;
        for _ in 0..100 {
            let mut next = caller(&socket);
            let answer = next.call(r#"{"id": 1, "method": "help"}"#);
            if code(&answer) != Some(Code::Busy) {
                fourth = Some(answer);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(fourth.is_some(), "a slot came back");
    }

    /// An answer past the cap is replaced by `too_large`, and so is a call past its own, which
    /// also closes the connection.
    #[test]
    fn answers_and_calls_are_capped() {
        let socket = socket(Limits::default());
        studio(&socket, |call| {
            let bytes = call.params["bytes"].as_u64().unwrap_or(0) as usize;
            Some(Ok(json!("x".repeat(bytes))))
        });
        let mut caller = caller(&socket);
        let fits = caller.call(&format!(
            r#"{{"id": 1, "method": "view", "params": {{"bytes": {}}}}}"#,
            MAX_ANSWER_BYTES - 64
        ));
        assert!(fits.result.is_some());
        let over = caller.call(&format!(
            r#"{{"id": 2, "method": "view", "params": {{"bytes": {MAX_ANSWER_BYTES}}}}}"#
        ));
        assert_eq!(code(&over), Some(Code::TooLarge));
        assert_eq!(over.id, json!(2));

        let long = format!(
            r#"{{"id": 3, "method": "view", "params": "{}"}}"#,
            "y".repeat(MAX_CALL_BYTES)
        );
        caller.send(&long);
        assert_eq!(code(&caller.read().unwrap()), Some(Code::TooLarge));
        assert!(caller.read().is_none(), "the connection is closed");
    }

    /// `events` answers with the revision now, then a line each time it rises, and ends with
    /// `refused` when the person stops letting other programs control Studio.
    #[test]
    fn events_stream_each_revision_until_the_gate_closes() {
        let socket = socket(Limits::default());
        studio(&socket, |call| match call.method.as_str() {
            "events" => Some(Ok(json!({"revision": 5}))),
            _ => None,
        });
        let mut caller = caller(&socket);
        let first = caller.call(r#"{"id": 9, "method": "events"}"#);
        assert_eq!(first.result, Some(json!({"revision": 5})));
        socket.watch.set_revision(6);
        let next = caller.read().unwrap();
        assert_eq!(
            (next.id, next.result),
            (json!(9), Some(json!({"revision": 6})))
        );
        socket.watch.set_revision(8);
        assert_eq!(caller.read().unwrap().result, Some(json!({"revision": 8})));
        socket.watch.set_enabled(false);
        assert_eq!(code(&caller.read().unwrap()), Some(Code::Refused));
        assert!(caller.read().is_none());
    }

    /// A stream that began while the gate was open ends when it closes, even when it opens
    /// again before the stream wakes: that stream's consent is spent.
    #[test]
    fn closing_the_gate_ends_every_stream_begun_before() {
        let socket = socket(Limits::default());
        studio(&socket, |call| match call.method.as_str() {
            "events" => Some(Ok(json!({"revision": 1}))),
            _ => None,
        });
        let mut caller = caller(&socket);
        caller.set_read_timeout(Duration::from_secs(3));
        assert_eq!(
            caller.call(r#"{"id": 1, "method": "events"}"#).result,
            Some(json!({"revision": 1}))
        );
        socket.watch.set_enabled(false);
        socket.watch.set_enabled(true);
        let ended = caller.read().expect("the stream says it ended");
        assert_eq!(code(&ended), Some(Code::Refused));
        assert!(caller.read().is_none(), "and closes");
    }

    /// A caller that leaves an `events` stream gives its connection back without waiting for
    /// a revision.
    #[test]
    fn leaving_an_events_stream_frees_its_connection() {
        let socket = socket(Limits {
            connections: 1,
            ..Limits::default()
        });
        studio(&socket, |_| Some(Ok(json!({"revision": 1}))));
        let mut caller = caller(&socket);
        caller.call(r#"{"id": 1, "method": "events"}"#);
        drop(caller);
        let mut freed = false;
        for _ in 0..300 {
            let mut next = super::tests::caller(&socket);
            if code(&next.call(r#"{"id": 1, "method": "help"}"#)) != Some(Code::Busy) {
                freed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(freed);
    }
}
