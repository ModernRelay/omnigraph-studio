//! A conversation that runs: the channel its events come out of, the one its commands go in by,
//! and between them its [`Pipeline`], where every delta its protocol reads passes through the
//! assembler on the session's clock. The assembler decides what the program is given and when
//! ([`Action`]): the pipeline carries it out by handing the protocol a message or a Stop on its
//! input thread, never anything the assembler did not ask for. A watchdog thread asks the
//! assembler, now and then, whether a message has waited too long to start.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crate::assembler::Action;
use crate::process::Workers;
use crate::supervise::Tree;
use crate::{AgentEvent, Assembler, Clock, Command, Delta, RequestId, StartError, Violation};

/// How often the watchdog looks.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// How many events may wait to be taken before the program's output is read no further: it
/// waits, and the program with it once its pipe is full (review of PR #232, finding 9). Events
/// the person's own actions make never wait. Their bytes count too
/// ([`crate::Budget::waiting_event_bytes`], second review, finding 9).
pub(crate) const EVENTS_WAITING: usize = crate::BUDGET.waiting_events;

/// How many bytes an event holds, counted on everything it carries: every variant and every
/// field, a permission's options and a question's choices as much as a reply's text, so no
/// event waits uncounted (third review of PR #232, finding 8). Its debug form is at least its
/// text and at most a few times it, and is counted, not kept.
pub(crate) fn weight(event: &AgentEvent) -> usize {
    struct Count(usize);
    impl std::fmt::Write for Count {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0 += text.len();
            Ok(())
        }
    }
    let mut count = Count(0);
    std::fmt::write(&mut count, format_args!("{event:?}")).ok();
    count.0
}

/// The assembler, where what it makes goes, and the protocol's input, which carries out what
/// it decides.
pub(crate) struct Pipeline {
    assembler: Mutex<Assembler>,
    /// Told when the assembler may have something new to watch: the watchdog waits on it, not
    /// on the session's clock, while nothing is due.
    due: std::sync::Condvar,
    events: smol::channel::Sender<AgentEvent>,
    input: smol::channel::Sender<Input>,
    clock: Arc<dyn Clock>,
    /// Ends the program at once, when it would not stop ([`Action::End`]).
    end: Mutex<Option<EndProgram>>,
    /// The bytes of the events sent since the queue was last seen empty: at least those that
    /// wait, so the output waits while they are many.
    waiting_bytes: std::sync::atomic::AtomicUsize,
}

/// Ends a session's program at once.
pub(crate) type EndProgram = Box<dyn FnOnce() + Send>;

impl Pipeline {
    pub fn new(
        assembler: Assembler,
        input: smol::channel::Sender<Input>,
        clock: Arc<dyn Clock>,
        end: Option<EndProgram>,
        workers: &Workers,
    ) -> Result<(Arc<Self>, smol::channel::Receiver<AgentEvent>), StartError> {
        let (events, events_rx) = smol::channel::unbounded();
        let pipeline = Arc::new(Self {
            assembler: Mutex::new(assembler),
            due: std::sync::Condvar::new(),
            events,
            input,
            clock,
            end: Mutex::new(end),
            waiting_bytes: std::sync::atomic::AtomicUsize::new(0),
        });
        Self::watch(Arc::downgrade(&pipeline), workers)?;
        Ok((pipeline, events_rx))
    }

    /// Waits while [`EVENTS_WAITING`] events wait to be taken, unless no one takes them any
    /// more. Only the thread that reads the program's output waits here, and never under a
    /// lock.
    pub fn wait_for_room(&self) {
        use std::sync::atomic::Ordering;
        while !self.events.is_closed() {
            if self.events.is_empty() {
                // All taken: none of the counted bytes wait any more.
                self.waiting_bytes.store(0, Ordering::SeqCst);
                return;
            }
            let bytes = self.waiting_bytes.load(Ordering::SeqCst);
            if self.events.len() < EVENTS_WAITING && bytes < crate::BUDGET.waiting_event_bytes {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Whether no one reads the events any more.
    pub fn is_closed(&self) -> bool {
        self.events.is_closed()
    }

    /// Passes a delta through the assembler, then gives the program what it should have now.
    /// What it makes is sent while the assembler is held, so events from the program's output
    /// and from the person's commands keep one order.
    pub fn delta(&self, delta: Delta) {
        let now = self.clock.now();
        let Ok(mut assembler) = self.assembler.lock() else {
            return;
        };
        let events = assembler.apply(delta, now);
        self.send(events);
        self.pump(&mut assembler, now);
        self.due.notify_all();
    }

    fn send(&self, events: Vec<AgentEvent>) {
        use std::sync::atomic::Ordering;
        for event in events {
            if self.events.is_empty() {
                self.waiting_bytes.store(0, Ordering::SeqCst);
            }
            self.waiting_bytes
                .fetch_add(weight(&event), Ordering::SeqCst);
            self.events.try_send(event).ok();
        }
    }

    /// Gives the program its next message, if the assembler says it should have one.
    fn pump(&self, assembler: &mut Assembler, now: std::time::Instant) {
        // What it declined for want of room is answered now.
        for decline in assembler.take_declines() {
            self.act(decline);
        }
        let (action, events) = assembler.next(now);
        self.send(events);
        if let Some(action) = action {
            self.act(action);
        }
    }

    /// Carries out what the assembler decided: a message or a Stop on the protocol's input
    /// thread, or the program ended.
    fn act(&self, action: Action) {
        let input = match action {
            Action::Dispatch { request, message } => Input::Say { request, message },
            Action::Interrupt => Input::Command(Command::Interrupt),
            Action::Decline { id, question: true } => Input::Command(Command::Answer {
                question: id,
                answer: crate::Answer::Skip,
            }),
            Action::Decline {
                id,
                question: false,
            } => Input::Command(Command::Decide {
                approval: id,
                decision: crate::Decision::Deny,
            }),
            Action::End => {
                if let Some(end) = self.end.lock().ok().and_then(|mut end| end.take()) {
                    end();
                }
                return;
            }
        };
        self.input.try_send(input).ok();
    }

    /// Accepts a message of the person's, and gives it to the program if it is free.
    fn accept(&self, message: crate::Message) -> Option<RequestId> {
        let now = self.clock.now();
        let mut assembler = self.assembler.lock().ok()?;
        let (request, events) = assembler.accept(message, now);
        self.send(events);
        self.pump(&mut assembler, now);
        self.due.notify_all();
        Some(request)
    }

    /// The person stops the agent.
    /// Whether interaction `id` waits now; if so it no longer does (the person answered it).
    fn take_interaction(&self, id: &crate::InteractionId) -> bool {
        self.assembler
            .lock()
            .is_ok_and(|mut assembler| assembler.take_interaction(id))
    }

    fn interrupt(&self) {
        let now = self.clock.now();
        let Ok(mut assembler) = self.assembler.lock() else {
            return;
        };
        let (action, events) = assembler.interrupt(now);
        self.send(events);
        if let Some(action) = action {
            self.act(action);
        }
        self.due.notify_all();
    }

    /// Withdraws the program's authority, for good ([`Assembler::revoke`]).
    fn revoke(&self, why: String) {
        let now = self.clock.now();
        let Ok(mut assembler) = self.assembler.lock() else {
            return;
        };
        let (action, events) = assembler.revoke(why, now);
        self.send(events);
        if let Some(action) = action {
            self.act(action);
        }
        // A turn asked to stop has a deadline to watch.
        self.due.notify_all();
    }

    fn check(&self) {
        let now = self.clock.now();
        let Ok(mut assembler) = self.assembler.lock() else {
            return;
        };
        for event in assembler.check(now) {
            self.events.try_send(event).ok();
        }
        if let Some((action, events)) = assembler.overdue(now) {
            self.send(events);
            self.act(action);
        }
    }

    /// Waits, in the system's time and at most `within`, until the assembler has something to
    /// watch; whether it has.
    fn await_watching(&self, within: Duration) -> bool {
        let Ok(assembler) = self.assembler.lock() else {
            return false;
        };
        if assembler.watching() {
            return true;
        }
        self.due
            .wait_timeout(assembler, within)
            .is_ok_and(|(assembler, _)| assembler.watching())
    }

    /// The watchdog: ends when the session's events are no longer read, or its input is
    /// closed (the session has ended). It sleeps on the session's clock only while something
    /// is due (a turn that may stall, a Stop's deadline): a session at rest asks nothing of
    /// its clock, which for the demo is moved by the main thread (fourth review of #235,
    /// finding 8).
    fn watch(pipeline: Weak<Self>, workers: &Workers) -> Result<(), StartError> {
        workers.spawn("agent-watchdog", move || {
            loop {
                let Some(held) = pipeline.upgrade() else {
                    return;
                };
                if held.is_closed() || held.input.is_closed() {
                    return;
                }
                if !held.await_watching(WATCH_EVERY) {
                    continue;
                }
                let clock = held.clock.clone();
                drop(held);
                clock.sleep(WATCH_EVERY);
                match pipeline.upgrade() {
                    Some(pipeline) if !pipeline.is_closed() && !pipeline.input.is_closed() => {
                        pipeline.check()
                    }
                    _ => return,
                }
            }
        })
    }
}

/// What the session hands its protocol.
pub(crate) enum Input {
    Say {
        request: RequestId,
        message: crate::Message,
    },
    Command(Command),
}

/// A conversation that runs: its events, the channel commands go in by, and whatever keeps it
/// alive (a child process is ended when its session is dropped).
///
/// The session owns its end: dropped or shut down, it closes its input channel, which ends the
/// input worker however many handles to the pipeline remain, and stops its program's tree.
pub struct Session {
    pub events: smol::channel::Receiver<AgentEvent>,
    input: smol::channel::Sender<Input>,
    pipeline: Arc<Pipeline>,
    /// What keeps a program with no tree running (a replay): let go when the session is, or
    /// when the session ends its program ([`Action::End`]).
    keep: Keep,
    /// The program's process tree, ended when the session is dropped or shut down.
    tree: Option<Tree>,
    #[cfg(test)]
    workers: Workers,
    /// Its recorder, when recording was asked for: what the panel shows of it.
    recording: Option<Arc<crate::RecordingStatus>>,
}

/// What keeps a session's program running, shared with what ends it.
type Keep = Arc<Mutex<Option<Box<dyn Send>>>>;

impl Drop for Session {
    fn drop(&mut self) {
        self.input.close();
        let kept = self.keep.lock().ok().and_then(|mut keep| keep.take());
        drop(kept);
    }
}

impl Session {
    pub(crate) fn new(
        pipeline: Arc<Pipeline>,
        events: smol::channel::Receiver<AgentEvent>,
        input: smol::channel::Sender<Input>,
        keep: Option<Box<dyn Send>>,
        tree: Option<Tree>,
        workers: Workers,
    ) -> Self {
        #[cfg(not(test))]
        let _ = workers;
        let keep: Keep = Arc::new(Mutex::new(keep));
        // A program with no tree to stop is ended by letting go of what keeps it, so ending one
        // that would not stop, or whose authority was withdrawn, always ends it.
        if let Ok(mut end) = pipeline.end.lock()
            && end.is_none()
        {
            let keep = keep.clone();
            *end = Some(Box::new(move || {
                let kept = keep.lock().ok().and_then(|mut keep| keep.take());
                drop(kept);
            }));
        }
        Self {
            events,
            input,
            pipeline,
            keep,
            tree,
            #[cfg(test)]
            workers,
            recording: None,
        }
    }

    /// Its worker threads, counted until each ends (for tests).
    #[cfg(test)]
    pub(crate) fn workers(&self) -> Workers {
        self.workers.clone()
    }

    /// The session with its recorder's status. A recording that cannot start or stops is told
    /// in the session's own events, once, as a notice: the session's holder hears it when it
    /// happens, with no flag of its own to keep or reset (third review, finding 14).
    pub(crate) fn recorded(mut self, recording: Option<Arc<crate::RecordingStatus>>) -> Self {
        if let Some(status) = &recording {
            let pipeline = Arc::downgrade(&self.pipeline);
            status.tell_to(Arc::new(move |why| {
                if let Some(pipeline) = pipeline.upgrade() {
                    pipeline.send(vec![AgentEvent::Notice(why)]);
                }
            }));
        }
        self.recording = recording;
        self
    }

    /// Whether its program is being recorded, as it stands: `None` when recording is off (and
    /// for a replay, the demo included, which is never recorded).
    pub fn recording(&self) -> Option<crate::RecordingState> {
        self.recording.as_ref().map(|status| status.get())
    }

    /// Ends the session: its program's tree is given `grace` after TERM, then killed. Resolves
    /// once the tree is ended and reaped (at once for a session with no program). Dropping a
    /// session ends it the same way with [`crate::supervise::GRACE`], and waits for nothing.
    pub fn shutdown(mut self, grace: Duration) -> impl std::future::Future<Output = ()> + use<> {
        let done = self.tree.take().map(|tree| {
            tree.stop.now(grace);
            tree.done
        });
        drop(self);
        async move {
            if let Some(done) = done {
                done.recv().await.ok();
            }
        }
    }

    /// Ends the session as dropping it does, with the supervisor's own grace, and resolves once
    /// its program's tree is reaped: the moment its run is over.
    pub fn end(self) -> impl std::future::Future<Output = ()> + use<> {
        self.shutdown(crate::supervise::GRACE)
    }

    /// Hands a message of the person's to the agent: the session accepts a turn for it, and
    /// the program is given it once it is free. False when the agent has gone.
    pub fn say(&self, message: impl Into<crate::Message>) -> bool {
        let message = message.into();
        // Over the budget, a message is the caller's to refuse, in the person's words; one that
        // reaches here anyway is not taken (round 2, finding 9). What Studio adds has its own.
        if self.input.is_closed()
            || crate::BUDGET.refuse_message(&message.text).is_some()
            || message
                .context
                .as_ref()
                .is_some_and(|context| context.len() > crate::BUDGET.context_bytes)
        {
            return false;
        }
        self.pipeline.accept(message).is_some()
    }

    /// Hands a command to the agent; false when it has gone. Stop goes by the assembler, which
    /// alone knows whether there is a turn to stop.
    pub fn send(&self, command: Command) -> bool {
        if self.input.is_closed() {
            return false;
        }
        match command {
            Command::Interrupt => {
                self.pipeline.interrupt();
                true
            }
            // A decision or an answer reaches the program only for an interaction that waits
            // now, exactly as it was asked: one already settled, of a turn that ended, or of an
            // earlier run is refused here (round 2, finding 2).
            Command::Decide {
                approval: ref id, ..
            }
            | Command::Answer {
                question: ref id, ..
            } => {
                if !self.pipeline.take_interaction(id) {
                    log::debug!("agent: a decision for an interaction that no longer waits");
                    return false;
                }
                self.input.try_send(Input::Command(command)).is_ok()
            }
        }
    }

    /// Withdraws the authority the program runs with, for good (third review of PR #232,
    /// finding 3): from now on no decision, answer or message reaches it; what it waits on is
    /// settled, its turn is stopped, and it is ended once the turn has, or past its deadline.
    /// Everything it leaves arrives as events, as any end does.
    pub fn revoke(&self, why: impl Into<String>) {
        self.pipeline.revoke(why.into());
    }

    /// This run of the program, which every interaction it asks names.
    pub fn generation(&self) -> crate::Generation {
        self.pipeline
            .assembler
            .lock()
            .map(|assembler| assembler.generation())
            .unwrap_or(crate::Generation(0))
    }

    /// Whether a message it accepted has not ended yet. Known the moment [`Session::say`]
    /// returns, before any event is taken: what keeps a session alive, or keeps its program
    /// from being replaced, is the work it accepted (round 2 of the PR #232 review, finding 6).
    pub fn has_work(&self) -> bool {
        self.pipeline
            .assembler
            .lock()
            .is_ok_and(|assembler| assembler.has_work())
    }

    /// The rules the session's deltas broke so far (none, from a well-formed program), for
    /// tests and diagnostics.
    pub fn violations(&self) -> Vec<Violation> {
        self.pipeline
            .assembler
            .lock()
            .map(|assembler| assembler.violations().to_vec())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod weight_tests {
    use super::weight;
    use crate::{
        AgentEvent, AnswerShape, Approval, InteractionId, Operation, Question, QuestionOption,
        TurnEnd, TurnId,
    };

    /// Third review of PR #232, finding 8: every event weighs what it carries, an approval's
    /// command, a question's choices and a failure's words as much as a reply's text.
    #[test]
    fn every_event_weighs_what_it_carries() {
        let big = "x".repeat(1 << 20);
        let approval = AgentEvent::ApprovalRequested(Approval {
            id: InteractionId::of_program("r", 0),
            item: None,
            title: "run".to_owned(),
            reason: None,
            operation: Operation::Command {
                command: big.clone(),
                cwd: "/".to_owned(),
                may_move: false,
                environment: None,
            },
        });
        let question = AgentEvent::QuestionAsked(Question {
            id: InteractionId::of_program("q", 0),
            header: None,
            prompt: "which?".to_owned(),
            options: (0..4)
                .map(|_| QuestionOption {
                    label: big[..1 << 18].to_owned(),
                    detail: None,
                })
                .collect(),
            shape: AnswerShape {
                words: false,
                several: false,
            },
            place: None,
        });
        let failed = AgentEvent::TurnEnded {
            turn: TurnId(1),
            end: TurnEnd::Failed(big.clone()),
        };
        for event in [approval, question, failed] {
            assert!(weight(&event) >= big.len(), "{} bytes", weight(&event));
        }
        assert!(weight(&AgentEvent::TurnStarted { turn: TurnId(1) }) < 64);
    }
}

#[cfg(test)]
mod watchdog_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use crate::{AgentEvent, Clock, DemoProvider, Provider, SessionConfig, SystemClock};

    /// The system's clock, counting the pauses taken on it.
    #[derive(Default)]
    struct Counted(AtomicUsize);

    impl Clock for Counted {
        fn now(&self) -> Instant {
            SystemClock.now()
        }

        fn sleep(&self, duration: Duration) {
            self.0.fetch_add(1, Ordering::SeqCst);
            SystemClock.sleep(duration);
        }
    }

    /// Fourth review of #235, finding 8: the watchdog slept on the session's clock every second
    /// for as long as the session lived, and the demo's clock is moved by the main thread for
    /// as long as anything sleeps on it. A session at rest (nothing said, or its turn over)
    /// takes no pause on its clock; a message said is watched until its turn starts.
    #[test]
    fn a_session_at_rest_takes_no_pause_on_its_clock() {
        let clock = Arc::new(Counted::default());
        let session = DemoProvider {
            clock: clock.clone(),
        }
        .replay(Duration::ZERO)
        .start(SessionConfig {
            access: crate::Access::Ask,
            resume: None,
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            context: Default::default(),
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            clock.0.load(Ordering::SeqCst),
            0,
            "nothing said, nothing due"
        );

        assert!(session.say(crate::DEMO_PROMPT.to_owned()));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match session.events.try_recv() {
                Ok(AgentEvent::ApprovalRequested(_)) => break,
                Ok(_) => {}
                Err(_) => {
                    assert!(Instant::now() < deadline, "the demo asked for approval");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        // Started, the turn may stall no more: the watchdog's last pause ends, and no other
        // is taken while the demo waits on the person.
        std::thread::sleep(Duration::from_millis(1200));
        let resting = clock.0.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(
            clock.0.load(Ordering::SeqCst),
            resting,
            "waiting on the person, nothing sleeps on the clock"
        );
    }
}

#[cfg(test)]
mod recording_tests {
    use std::sync::Arc;

    use crate::{AgentEvent, RecordingState, RecordingStatus, SystemClock};

    /// Third review of PR #232, finding 14: a recording's failure reached the panel only when
    /// some other event made it look, and a flag kept across sessions said it once in all.
    /// Each session is told of its own recording's failure in its own events, at once, once.
    #[test]
    fn a_sessions_recording_failure_is_told_in_its_events_once() {
        let status = RecordingStatus::new(RecordingState::Starting);
        let session = crate::process::serve(
            crate::claude::Claude::default(),
            Box::new(|_: &str| true),
            crate::process::up(std::iter::from_fn(|| {
                std::thread::sleep(std::time::Duration::from_millis(50));
                None
            })),
            Box::new(|| None),
            None,
            None,
            Arc::new(SystemClock),
        )
        .unwrap()
        .recorded(Some(status.clone()));
        status.fail("Recording stopped: the disk is full.".to_owned());
        status.fail("Recording stopped: again.".to_owned());
        let mut notices = Vec::new();
        while let Ok(event) = session.events.recv_blocking() {
            match event {
                AgentEvent::Notice(text) => notices.push(text),
                AgentEvent::Exited { .. } => break,
                _ => {}
            }
        }
        assert_eq!(
            notices,
            vec!["Recording stopped: the disk is full.".to_owned()]
        );
    }
}
