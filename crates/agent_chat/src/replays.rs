//! Recorded conversations replayed through the whole path a live agent takes: the program's
//! lines through its protocol, the deltas through the assembler, the events into a
//! `Conversation`. The recordings are the demo's (Claude Code) and one of Codex's that streams a
//! thought and a reply at once and is stopped mid-command (`agent_provider/fixtures/`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_provider::{
    AgentEvent, Answer, Command, ContextUsage, DEMO_PROMPT, Decision, DemoProvider, Matching,
    Provider, Recording, ReplayProvider, Session, SessionConfig, SystemClock, ToolKind,
};

use crate::conversation::{Conversation, EntryKind, Item, Step, ToolCall, ToolStatus, Trace};

const CODEX: &str =
    include_str!("../../agent_provider/fixtures/codex-interleaved-interrupt.ndjson");

fn config() -> SessionConfig {
    SessionConfig {
        access: agent_provider::Access::Ask,
        resume: None,
        model: None,
        effort: None,
        cwd: std::env::temp_dir(),
        make_cwd: false,
        context: Default::default(),
    }
}

fn demo() -> Session {
    DemoProvider {
        clock: Arc::new(SystemClock),
    }
    .replay(Duration::ZERO)
    .start(config())
    .unwrap()
}

/// How long one replayed exchange may take, from its start to its verdict: a missing line
/// fails the test within it, never hangs it (finding 13 of PR #232's third review).
const EXCHANGE: Duration = Duration::from_secs(30);

/// A replayed session and the conversation its events build.
struct Played {
    /// The session, until the test closes it ([`Played::seal`]).
    session: Option<Session>,
    conversation: Conversation,
    /// When the exchange must be over.
    deadline: Instant,
}

impl Played {
    fn new(session: Session) -> Self {
        Self {
            session: Some(session),
            conversation: Conversation::default(),
            deadline: Instant::now() + EXCHANGE,
        }
    }

    fn session(&self) -> &Session {
        self.session.as_ref().expect("the session is open")
    }

    /// Closes the session: Studio's side of a strict replay closes with it, so its verdict
    /// can be final.
    fn seal(&mut self) {
        self.session = None;
    }

    /// What is left of the exchange's time.
    fn left(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    fn say(&mut self, text: &str) {
        self.conversation.push_user(text.to_owned(), Instant::now());
        assert!(self.session().say(text.to_owned()));
    }

    /// Applies events until `stop` holds for one, which is returned; fails, never hangs, when
    /// none comes before the exchange's deadline.
    fn until(&mut self, mut stop: impl FnMut(&AgentEvent) -> bool) -> AgentEvent {
        loop {
            let event = loop {
                match self.session().events.try_recv() {
                    Ok(event) => break event,
                    Err(error) if error.is_closed() => {
                        panic!("the replay ended before the event the test waits for")
                    }
                    Err(_) => {
                        assert!(
                            Instant::now() < self.deadline,
                            "the exchange did not happen within {EXCHANGE:?}"
                        );
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
            };
            let done = stop(&event);
            self.conversation.apply(event.clone(), Instant::now());
            if done {
                return event;
            }
        }
    }

    /// Closes the session and awaits the strict replay's verdict within what is left of the
    /// exchange's time.
    fn verdict(&mut self, verdict: &agent_provider::Verdict) -> Result<(), String> {
        self.seal();
        verdict.finished(self.left())
    }

    fn turn_ended(&mut self) {
        self.until(|event| matches!(event, AgentEvent::TurnEnded { .. }));
        let now = Instant::now();
        self.conversation
            .advance(Duration::from_secs(60), now, true);
        assert_eq!(
            self.session().violations(),
            [],
            "the program kept the grammar"
        );
    }

    fn trace(&self, index: usize) -> &Trace {
        match &self.conversation.entries[index].kind {
            EntryKind::Trace(trace) => trace,
            other => panic!("not a trace: {other:?}"),
        }
    }

    fn calls(&self, index: usize) -> Vec<&ToolCall> {
        self.trace(index)
            .steps
            .iter()
            .filter_map(|step| match step {
                Step::Phase(phase) => Some(phase.calls()),
                Step::Note { .. } => None,
            })
            .flatten()
            .collect()
    }

    fn shape(&self, index: usize) -> Vec<String> {
        self.trace(index)
            .steps
            .iter()
            .map(|step| match step {
                Step::Note { text, .. } => format!("note: {text}"),
                Step::Phase(phase) if phase.hidden => "hidden".to_owned(),
                Step::Phase(phase) => crate::activity::summary(&phase.calls(), false).title,
            })
            .collect()
    }

    fn reply(&self, index: usize) -> &str {
        match &self.conversation.entries[index].kind {
            EntryKind::Reply(reply) => &reply.shown,
            other => panic!("not a reply: {other:?}"),
        }
    }

    fn last_notice(&self) -> Option<&str> {
        self.conversation
            .entries
            .iter()
            .rev()
            .find_map(|entry| match &entry.kind {
                EntryKind::Notice { text, .. } => Some(text.as_str()),
                _ => None,
            })
    }
}

/// Streaming, tool calls, an approval and a question: the demo as the person allows its edit
/// and answers "Not now".
#[test]
fn the_demo_streams_runs_tools_and_waits_for_the_person() {
    let mut played = Played::new(demo());
    played.say(DEMO_PROMPT);
    let AgentEvent::ApprovalRequested(approval) =
        played.until(|event| matches!(event, AgentEvent::ApprovalRequested(_)))
    else {
        unreachable!()
    };
    assert_eq!(approval.title, "Edit cards.rs");
    let (old, new) = (
        "        self.measured_heights.clear();",
        "        self.measured_heights[ix] = None;",
    );
    let agent_provider::Operation::Files { changes } = &approval.operation else {
        panic!("{:?}", approval.operation)
    };
    assert_eq!(
        changes[0].diff,
        format!("- {old}\n+ {new}"),
        "the approval shows the change"
    );
    assert!(approval.item.is_some(), "it holds the edit");
    let waiting = played
        .calls(1)
        .iter()
        .any(|call| call.kind == ToolKind::Edit && call.status == ToolStatus::Waiting);
    assert!(waiting, "the edit waits on the person");
    assert!(played.conversation.is_running());

    let decided = played.conversation.take_approval(&approval.id).unwrap();
    played.session().send(Command::Decide {
        approval: decided.id,
        decision: Decision::Allow,
    });
    let AgentEvent::QuestionAsked(question) =
        played.until(|event| matches!(event, AgentEvent::QuestionAsked(_)))
    else {
        unreachable!()
    };
    assert_eq!(question.options.len(), 3);
    // Answered as a view answers it: the person's choice is said in the conversation.
    let answered = played
        .conversation
        .answer(&question.id, &Answer::Option(1), Instant::now())
        .expect("the question in front takes its option");
    played.session().send(Command::Answer {
        question: answered.id,
        answer: Answer::Option(1),
    });
    played.turn_ended();

    let conversation = &played.conversation;
    assert!(!conversation.is_running());
    assert_eq!(conversation.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(
        conversation.usage,
        Some(ContextUsage {
            used: 41_300,
            window: 200_000
        })
    );
    // The person's answer is said where they gave it: below the reply that asked, above the
    // one that answers it (fourth review of #235, finding 2).
    let kinds: Vec<&str> = conversation
        .entries
        .iter()
        .map(|entry| match &entry.kind {
            EntryKind::User { .. } => "user",
            EntryKind::Trace(_) => "trace",
            EntryKind::Reply(_) => "reply",
            EntryKind::Notice { .. } => "notice",
        })
        .collect();
    assert_eq!(kinds, ["user", "trace", "reply", "user", "reply"]);
    assert_eq!(
        played.shape(1),
        [
            "hidden",
            "note: I'll start with how the cards view measures each card.",
            "Ran 2 commands · Searched the project",
            "note: Found it: one change clears every card's measured height.",
            "Edited cards.rs · Ran a command",
        ]
    );
    let calls = played.calls(1);
    assert!(calls.iter().all(|call| call.status == ToolStatus::Done));
    // Each row draws from its presentation: its verb, its icon, what it acts on.
    let first = &calls[0].presentation;
    assert_eq!(first.label.completed, "Ran");
    assert_eq!(first.icon, agent_provider::glyph::COMMAND);
    assert_eq!(
        first.detail.as_deref(),
        Some("sed -n 200,232p crates/type_table/src/cards.rs")
    );
    assert_eq!(first.title.as_deref(), Some("Read the measuring code"));
    assert!(calls[0].output.contains("measured_heights.clear()"));
    let reply = played.reply(2);
    assert!(reply.starts_with("The flicker came from clearing **every**"));
    assert!(
        reply.ends_with("All 13 type table tests pass."),
        "the reply that asked ends where it asked: {reply}"
    );
    assert!(matches!(
        &conversation.entries[3].kind,
        EntryKind::User { text: said, .. } if said == &answered.options[1].label
    ));
    assert_eq!(
        played.reply(4),
        "Okay, leaving it at the one-line fix.",
        "what the turn wrote after the answer is a reply below it"
    );
}

/// The person declines the edit: the recording where they did plays on, the edit is cancelled
/// rather than failed, and the agent says so.
#[test]
fn a_declined_edit_is_cancelled_and_the_agent_says_so() {
    let mut played = Played::new(demo());
    played.say(DEMO_PROMPT);
    played.until(|event| matches!(event, AgentEvent::ApprovalRequested(_)));
    let approval = played.conversation.approvals[0].0.clone();
    played.conversation.take_approval(&approval.id).unwrap();
    played.session().send(Command::Decide {
        approval: approval.id,
        decision: Decision::Deny,
    });
    played.turn_ended();
    let edit = played
        .calls(1)
        .into_iter()
        .find(|call| call.kind == ToolKind::Edit)
        .unwrap();
    assert_eq!(edit.status, ToolStatus::Declined);
    assert_eq!(edit.verb(), "Declined");
    assert!(
        played
            .reply(2)
            .starts_with("Understood, I won't change the file.")
    );
}

/// Stopped while it works: what the turn left open is cancelled, the turn ends, and what is
/// said next is answered.
#[test]
fn the_demo_stopped_mid_turn_cancels_what_it_left_open() {
    let mut played = Played::new(demo());
    played.say(DEMO_PROMPT);
    played.until(|event| matches!(event, AgentEvent::ItemStarted { .. }));
    played.session().send(Command::Interrupt);
    played.turn_ended();
    assert!(!played.conversation.is_running());
    assert!(
        played
            .calls(1)
            .iter()
            .all(|call| !matches!(call.status, ToolStatus::Running | ToolStatus::Waiting)),
        "nothing is left running"
    );
    assert_eq!(played.last_notice(), Some("Stopped"));
    assert!(played.conversation.approvals.is_empty());

    played.say("Are you there?");
    played.turn_ended();
    let reply = match &played.conversation.entries.last().unwrap().kind {
        EntryKind::Reply(reply) => reply.shown.clone(),
        other => panic!("{other:?}"),
    };
    assert!(reply.contains("**demo** conversation"));
}

/// Codex streams its thought and its reply at once, piece by piece; each goes to its own
/// place. Then it runs a build whose output streams, and the person stops it: the recorded
/// interrupt ends the turn, and the build is cancelled.
#[test]
fn codex_interleaves_its_streams_and_stops_when_interrupted() {
    let recording = Recording::fixture(CODEX).unwrap();
    let (session, verdict) = ReplayProvider {
        recordings: vec![recording],
        afterwards: None,
        clock: Arc::new(SystemClock),
        max_pause: Duration::ZERO,
        matching: Matching::Strict,
    }
    .play(config())
    .unwrap();
    let mut played = Played::new(session);
    played.say("Why is the build slow?");
    played.until(|event| {
        matches!(event, AgentEvent::ItemDelta { text, .. } if text.contains("Compiling studio"))
    });
    played.session().send(Command::Interrupt);
    played.turn_ended();

    assert_eq!(
        played.shape(1),
        [
            "hidden",
            "note: The build spends most of its time linking.",
            // Interrupted mid-build: it did not run (finding 13).
            "Stopped a command",
        ]
    );
    let Step::Phase(phase) = &played.trace(1).steps[0] else {
        panic!()
    };
    let Item::Thought(thought) = &phase.items[0] else {
        panic!()
    };
    assert_eq!(thought.text, "Checking the timings.");
    let build = played.calls(1)[0];
    assert_eq!(build.status, ToolStatus::Stopped);
    assert_eq!(build.verb(), "Stopped");
    assert_eq!(build.output.lines().count(), 2);
    assert_eq!(
        build.presentation.detail.as_deref(),
        Some("cargo build --timings")
    );
    assert_eq!(played.last_notice(), Some("Stopped"));
    assert_eq!(
        played.conversation.usage,
        Some(ContextUsage {
            used: 18_200,
            window: 272_000
        })
    );
    assert!(!played.conversation.is_running());
    // Studio wrote exactly what the recording holds, in its order (strict replay).
    assert_eq!(played.verdict(&verdict), Ok(()));
}

/// Plays `fixture` strictly, as a protocol test must: Studio has to write exactly the lines the
/// recording holds, in order.
fn strict(fixture: &str) -> (Played, agent_provider::Verdict) {
    let (session, verdict) = ReplayProvider {
        recordings: vec![Recording::fixture(fixture).unwrap()],
        afterwards: None,
        clock: Arc::new(SystemClock),
        max_pause: Duration::ZERO,
        matching: Matching::Strict,
    }
    .play(config())
    .unwrap();
    (Played::new(session), verdict)
}

/// An approval exchanged through each adapter against its program's recorded protocol (review
/// of PR #232, "test coverage"): the program asks, the card carries the whole command and
/// where it runs, the person allows it once, and the adapter answers in the program's own
/// words, which the strict replay checks line for line; then the command runs, its output and
/// the reply arrive whole, and the turn ends.
fn approval_exchange(fixture: &str, operation: agent_provider::Operation, reply: &str) {
    let (mut played, verdict) = strict(fixture);
    let said = if fixture.contains("\"program\": \"claude\"") {
        "Clear the incremental build files"
    } else {
        "Clean the studio package"
    };
    played.say(said);
    let AgentEvent::ApprovalRequested(approval) =
        played.until(|event| matches!(event, AgentEvent::ApprovalRequested(_)))
    else {
        unreachable!()
    };
    assert_eq!(approval.operation, operation);
    assert!(approval.item.is_some(), "the card holds its command's row");
    let waiting = played.calls(1)[0].status;
    assert_eq!(waiting, ToolStatus::Waiting);
    played.conversation.take_approval(&approval.id);
    played.session().send(Command::Decide {
        approval: approval.id,
        decision: Decision::Allow,
    });
    played.turn_ended();
    played
        .verdict(&verdict)
        .expect("the adapter wrote exactly what was recorded");
    let call = played.calls(1)[0];
    assert_eq!(call.status, ToolStatus::Done);
    assert!(played.conversation.approvals.is_empty());
    assert_eq!(played.reply(2), reply);
}

#[test]
fn claude_code_asks_and_is_answered_as_recorded() {
    approval_exchange(
        include_str!("../../agent_provider/fixtures/claude-approval.ndjson"),
        agent_provider::Operation::Command {
            command: "rm -rf target/debug/incremental".to_owned(),
            // The folder its shell started in, the session's (round 2, finding 3).
            cwd: config().cwd.to_string_lossy().into_owned(),
            may_move: true,
            environment: None,
        },
        "Cleared target/debug/incremental.",
    );
}

#[test]
fn codex_asks_and_is_answered_as_recorded() {
    approval_exchange(
        include_str!("../../agent_provider/fixtures/codex-approval.ndjson"),
        agent_provider::Operation::Command {
            command: "cargo clean -p studio".to_owned(),
            cwd: "/work/studio".to_owned(),
            may_move: false,
            environment: None,
        },
        "Cleaned the studio package: 312 files, 1.2 GiB.",
    );
}

const REAL_APPROVALS: &str =
    include_str!("../../agent_provider/fixtures/claude-real-approvals.ndjson");
const REAL_QUESTION_QUEUE: &str =
    include_str!("../../agent_provider/fixtures/claude-real-question-queue.ndjson");

/// Parity with signed-in Claude Code (second review of PR #232, acceptance matrix): a real
/// capture, sanitized, played strictly. The person asks for a file and allows the write, then
/// asks for another and denies it; Studio must write exactly what it wrote against the real
/// program, word for word and in order.
#[test]
fn claude_code_parity_allow_then_deny() {
    let (mut played, verdict) = strict(REAL_APPROVALS);
    for (said, decision) in [
        (
            "Create a file named allowed.txt that contains the word yes. Use the Write tool.",
            Decision::Allow,
        ),
        (
            "Now create a file named denied.txt that contains the word no. Use the Write tool.",
            Decision::Deny,
        ),
    ] {
        played.say(said);
        let AgentEvent::ApprovalRequested(approval) =
            played.until(|event| matches!(event, AgentEvent::ApprovalRequested(_)))
        else {
            unreachable!()
        };
        assert!(matches!(
            &approval.operation,
            agent_provider::Operation::Files { .. }
        ));
        played.conversation.take_approval(&approval.id);
        played.session().send(Command::Decide {
            approval: approval.id,
            decision,
        });
        played.turn_ended();
    }
    played
        .verdict(&verdict)
        .expect("Studio wrote exactly what it wrote to the real program");
    let statuses: Vec<ToolStatus> = [1, 4]
        .iter()
        .flat_map(|entry| played.calls(*entry).into_iter().map(|call| call.status))
        .collect();
    assert!(statuses.contains(&ToolStatus::Done), "{statuses:?}");
    assert!(statuses.contains(&ToolStatus::Declined), "{statuses:?}");
    // The gauge measures against the window the program reported in its result, a million
    // tokens for the model it ran, not the provider's assumed row.
    let usage = played
        .conversation
        .usage
        .expect("the program reported usage");
    assert_eq!(usage.window, 1_000_000);
    assert_ne!(
        usage.window,
        agent_provider::ProviderId::ClaudeCode.info().context_window
    );
}

/// Parity with signed-in Claude Code: a question answered with its first option, then a message
/// sent while the next turn still ran, which reached the program only after that turn's result.
#[test]
fn claude_code_parity_question_then_queued_message() {
    let (mut played, verdict) = strict(REAL_QUESTION_QUEUE);
    played.say(
        "Use the AskUserQuestion tool to ask me whether I prefer red or blue. After I answer, \
         tell me my answer in one sentence.",
    );
    let AgentEvent::QuestionAsked(question) =
        played.until(|event| matches!(event, AgentEvent::QuestionAsked(_)))
    else {
        unreachable!()
    };
    played.conversation.take_question(&question.id);
    played.session().send(Command::Answer {
        question: question.id,
        answer: agent_provider::Answer::Option(0),
    });
    played.turn_ended();
    played.say("Write a 250-word story about a lighthouse keeper.");
    played.say("Reply with only the word QUEUED.");
    played.turn_ended();
    played.turn_ended();
    played
        .verdict(&verdict)
        .expect("the queued message was written only after the story's result");
    assert!(!played.conversation.is_running());
}
