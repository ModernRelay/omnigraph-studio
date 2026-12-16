//! Claude Code's protocol held to the session's turn model, driven as its program would drive
//! it: what the protocol writes is read here, and the program's lines are written back by hand.
//! The assembler's own tests prove its rules; these prove the protocol keeps them (review of
//! PR #232: findings 6, 7, 11 and 12).

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::process::{Protocol, serve};
use crate::{AgentEvent, Answer, Command, InteractionId, Operation, Session, SystemClock};

/// A program played by the test.
struct Fake {
    to_studio: mpsc::Sender<String>,
    written: mpsc::Receiver<String>,
    session: Session,
}

const WAIT: Duration = Duration::from_secs(5);

fn fake(protocol: impl Protocol) -> Fake {
    let (to_studio, from_program) = mpsc::channel::<String>();
    let (to_test, written) = mpsc::channel();
    let session = serve(
        protocol,
        Box::new(move |line: &str| to_test.send(line.to_owned()).is_ok()),
        crate::process::up(from_program.into_iter()),
        Box::new(|| None),
        None,
        Arc::new(SystemClock),
    )
    .unwrap();
    Fake {
        to_studio,
        written,
        session,
    }
}

impl Fake {
    fn says(&self, line: Value) {
        self.to_studio.send(line.to_string()).unwrap();
    }

    /// The next line the adapter writes.
    fn reads(&self) -> Value {
        let line = self.written.recv_timeout(WAIT).expect("a line was written");
        serde_json::from_str(&line).unwrap()
    }

    /// Nothing more is written for a while.
    fn reads_nothing(&self) {
        if let Ok(line) = self.written.recv_timeout(Duration::from_millis(300)) {
            panic!("wrote {line}");
        }
    }

    /// The events up to the first that `stop` matches, which is the last.
    fn until(&self, stop: impl Fn(&AgentEvent) -> bool) -> Vec<AgentEvent> {
        let mut seen = Vec::new();
        loop {
            let event = smol::block_on(async {
                smol::future::or(async { self.session.events.recv().await.ok() }, async {
                    smol::Timer::after(WAIT).await;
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
}

fn ended(event: &AgentEvent) -> bool {
    matches!(event, AgentEvent::TurnEnded { .. })
}

mod claude {
    use super::*;
    use crate::claude::Claude;

    /// Claude Code whose shell started in `/work`.
    fn claude() -> Claude {
        Claude::new(&crate::SessionConfig {
            cwd: std::path::PathBuf::from("/work"),
            context: crate::PromptContext::default(),
        })
    }

    fn user(program: &Fake) -> Value {
        let said = program.reads();
        assert_eq!(said["type"], "user");
        said
    }

    fn result() -> Value {
        json!({"type": "result", "subtype": "success", "is_error": false, "result": ""})
    }

    fn bash(id: &str, command: &str) -> Value {
        json!({"type": "control_request", "request_id": id, "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": command}}})
    }

    fn approval_of(program: &Fake) -> crate::Approval {
        match program
            .until(|e| matches!(e, AgentEvent::ApprovalRequested(_)))
            .pop()
        {
            Some(AgentEvent::ApprovalRequested(approval)) => approval,
            _ => unreachable!(),
        }
    }

    /// Finding 6: Claude Code takes a message at any time; the session gives it the next one
    /// only once its result ends the turn.
    #[test]
    fn a_second_message_waits_for_the_result() {
        let program = fake(claude());
        program.session.say("One".to_owned());
        user(&program);
        program.says(json!({"type": "system", "subtype": "init", "model": "claude-opus-5-5"}));
        program.session.say("Two".to_owned());
        program.reads_nothing();
        program.says(result());
        assert_eq!(
            user(&program)["message"]["content"][0]["text"],
            "Two",
            "given after the first turn's result"
        );
    }

    /// Third review of PR #232, finding 12: whether the turn replied was asked of the whole
    /// turn, so a message before a tool hid the result's reply when the one after the tool
    /// never came. It is asked of the last message: its reply is drawn from the result, after
    /// the tool, and the first message's words stay as they were. A last message that did
    /// come is not drawn twice.
    #[test]
    fn the_result_gives_the_reply_the_last_message_never_did() {
        let program = fake(claude());
        program.session.say("Check".to_owned());
        user(&program);
        program.says(
            json!({"type": "assistant", "message": {"id": "msg_1", "content": [
                {"type": "text", "text": "Let me look."},
                {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}
            ]}}),
        );
        program.says(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.rs"}
        ]}}));
        program.says(json!({"type": "result", "subtype": "success", "is_error": false, "result": "It holds a.rs."}));
        assert_eq!(
            replies(&program.until(ended)),
            ["Let me look.", "It holds a.rs."]
        );

        program.session.say("Again".to_owned());
        user(&program);
        program.says(
            json!({"type": "assistant", "message": {"id": "msg_2", "content": [
                {"type": "text", "text": "Looking."},
                {"type": "tool_use", "id": "toolu_2", "name": "Bash", "input": {"command": "ls"}}
            ]}}),
        );
        program.says(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "toolu_2", "content": "a.rs"}
        ]}}));
        program.says(
            json!({"type": "assistant", "message": {"id": "msg_3", "content": [
                {"type": "text", "text": "Still a.rs."}
            ]}}),
        );
        program.says(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Still a.rs."}));
        assert_eq!(
            replies(&program.until(ended)),
            ["Looking.", "Still a.rs."],
            "drawn once"
        );
    }

    /// The text written into the turn's messages, in the order it came.
    fn replies(seen: &[AgentEvent]) -> Vec<String> {
        let mut messages = std::collections::HashSet::new();
        let mut texts = Vec::new();
        for event in seen {
            match event {
                AgentEvent::ItemStarted { item, shape, .. }
                    if shape.kind == crate::ItemKind::Message =>
                {
                    messages.insert(*item);
                }
                AgentEvent::ItemDelta { item, text } if messages.contains(item) => {
                    texts.push(text.clone());
                }
                _ => {}
            }
        }
        texts
    }

    /// Finding 11: text Claude Code only gives whole (no stream for it), and a result's reply
    /// that never streamed, are drawn; a stream that lost a piece is mended by the whole.
    #[test]
    fn whole_messages_mend_and_complete_what_streamed() {
        let program = fake(claude());
        program.session.say("Hi".to_owned());
        user(&program);
        program.says(json!({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_1"}}}));
        program.says(json!({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "text"}}}));
        program.says(json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "The "}}}));
        program.says(
            json!({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}}),
        );
        program.says(json!({"type": "assistant", "message": {"id": "msg_1", "content": [{"type": "text", "text": "The answer."}]}}));
        program.says(json!({"type": "assistant", "message": {"id": "msg_2", "content": [{"type": "text", "text": "And more."}]}}));
        program.says(result());
        let seen = program.until(ended);
        let text: String = seen
            .iter()
            .filter_map(|event| match event {
                AgentEvent::ItemDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "The answer.And more.");

        program.session.say("Again".to_owned());
        user(&program);
        program.says(json!({"type": "system", "subtype": "init"}));
        program.says(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Only here."}));
        let seen = program.until(ended);
        assert!(seen.iter().any(|event| matches!(
            event,
            AgentEvent::ItemDelta { text, .. } if text == "Only here."
        )));

        // Second review, finding 13: a reply that streamed in part and whose whole message
        // never came is mended by the result, which holds it whole.
        program.session.say("Once more".to_owned());
        user(&program);
        program.says(json!({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_3"}}}));
        program.says(json!({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "text"}}}));
        program.says(json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Part"}}}));
        program.says(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Part and whole."}));
        let seen = program.until(ended);
        let text: String = seen
            .iter()
            .filter_map(|event| match event {
                AgentEvent::ItemDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Part and whole.");
    }

    /// Second review, finding 9: past a turn's budget of waiting requests, one more is
    /// declined to Claude Code at once, and the panel is told why.
    #[test]
    fn a_request_past_the_turns_budget_is_declined_to_the_program() {
        let program = fake(claude());
        program.session.say("Many".to_owned());
        user(&program);
        for n in 0..crate::BUDGET.interactions_per_turn {
            program.says(bash(&format!("r{n}"), "ls"));
        }
        program.says(bash("past", "ls"));
        program.until(|e| matches!(e, AgentEvent::Notice(text) if text.contains("declined")));
        let answer = program.reads();
        assert_eq!(answer["response"]["request_id"], "past");
        assert_eq!(answer["response"]["response"]["behavior"], "deny");
    }

    /// Finding 4: allowing one command allows that command, once. The next, even of the same
    /// tool, asks again; there is no grant for the rest of the session to revoke. The command's
    /// approval names the folder its shell started in.
    #[test]
    fn allowing_a_command_allows_it_once() {
        let program = fake(claude());
        program.session.say("Clean".to_owned());
        user(&program);
        program.says(bash("r1", "ls"));
        let first = approval_of(&program);
        assert_eq!(
            first.operation,
            Operation::Command {
                command: "ls".to_owned(),
                cwd: "/work".to_owned(),
                may_move: true,
                environment: None,
            }
        );
        assert!(program.session.send(Command::Decide {
            approval: first.id,
            decision: crate::Decision::Allow,
        }));
        assert_eq!(program.reads()["response"]["response"]["behavior"], "allow");
        program.says(bash("r2", "rm -rf ~"));
        assert_eq!(approval_of(&program).id.request, "r2");
        program.reads_nothing();
    }

    /// Round 2, finding 2: a decision answers the interaction it names, or nothing. A decision
    /// for one already answered, one of another run, or one whose turn has ended is refused,
    /// and nothing is written to the program.
    #[test]
    fn a_stale_decision_is_refused_and_writes_nothing() {
        let program = fake(claude());
        program.session.say("Clean".to_owned());
        user(&program);
        program.says(bash("r1", "ls"));
        let first = approval_of(&program);
        let allow = |id: &InteractionId| {
            program.session.send(Command::Decide {
                approval: id.clone(),
                decision: crate::Decision::Allow,
            })
        };
        let other_run = InteractionId {
            generation: crate::Generation(first.id.generation.0 + 1_000_000),
            ..first.id.clone()
        };
        assert!(!allow(&other_run), "another run's");
        assert!(
            !allow(&InteractionId::of_program("r1", 0)),
            "an unstamped one"
        );
        program.reads_nothing();
        assert!(allow(&first.id));
        program.reads();
        assert!(!allow(&first.id), "answered already");

        program.says(bash("r2", "rm -rf ~"));
        let second = approval_of(&program);
        program.says(result());
        program.until(ended);
        assert!(!allow(&second.id), "its turn ended");
        program.reads_nothing();
    }

    /// Third review, finding 2: Claude Code is answered by request id alone. A request with no
    /// id, or with the id of one still waiting, is never shown, and the one waiting keeps its
    /// own input: allowing it allows `ls`, never the command that came second.
    #[test]
    fn a_request_id_names_one_waiting_request() {
        let program = fake(claude());
        program.session.say("Clean".to_owned());
        user(&program);
        program.says(bash("r1", "ls"));
        let first = approval_of(&program);
        program.says(bash("r1", "rm -rf ~"));
        program.until(|e| matches!(e, AgentEvent::Notice(why) if why.contains("still waits")));
        program.says(bash("", "rm -rf ~"));
        let seen =
            program.until(|e| matches!(e, AgentEvent::Notice(why) if why.contains("naming")));
        assert!(
            !seen
                .iter()
                .any(|e| matches!(e, AgentEvent::ApprovalRequested(_))),
            "neither was shown: {seen:#?}"
        );
        program.reads_nothing();
        assert!(program.session.send(Command::Decide {
            approval: first.id,
            decision: crate::Decision::Allow,
        }));
        let answer = program.reads();
        assert_eq!(answer["response"]["request_id"], "r1");
        assert_eq!(
            answer["response"]["response"]["updatedInput"]["command"],
            "ls"
        );
    }

    /// Third review, finding 3: once the program's authority is withdrawn, the approval it
    /// waits on is settled at once and a later Allow is refused, writing nothing; what it asks
    /// next is declined unseen, and a message is not given to it. Only the stop is written.
    #[test]
    fn a_revoked_program_is_told_nothing_but_to_stop() {
        let program = fake(claude());
        program.session.say("Clean".to_owned());
        user(&program);
        program.says(bash("r1", "rm -rf ~"));
        let waiting = approval_of(&program);

        program.session.revoke("Local agents are off.");
        let seen = program.until(|e| matches!(e, AgentEvent::Resolved { .. }));
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::Resolved { id }) if *id == waiting.id
        ));
        assert_eq!(program.reads()["request"]["subtype"], "interrupt");
        assert!(!program.session.send(Command::Decide {
            approval: waiting.id.clone(),
            decision: crate::Decision::Allow,
        }));
        program.reads_nothing();

        program.says(bash("r2", "ls"));
        let declined = program.reads();
        assert_eq!(declined["response"]["request_id"], "r2");
        assert_eq!(declined["response"]["response"]["behavior"], "deny");
        program.session.say("And this".to_owned());
        program.reads_nothing();
    }

    /// Round 2, finding 3: a request Studio cannot show whole is declined without asking, and
    /// said; it is never shown to be allowed.
    #[test]
    fn a_request_that_cannot_be_shown_whole_is_declined_without_asking() {
        let program = fake(claude());
        program.session.say("Edit".to_owned());
        user(&program);
        program.says(
            json!({"type": "control_request", "request_id": "r1", "request": {
            "subtype": "can_use_tool", "tool_name": "Edit", "tool_use_id": "t1",
            "input": {"file_path": "/work/a.rs", "new_string": "b"}}}),
        );
        let answer = program.reads();
        assert_eq!(answer["response"]["request_id"], "r1");
        assert_eq!(answer["response"]["response"]["behavior"], "deny");
        let seen = program.until(|e| matches!(e, AgentEvent::Notice(_)));
        assert!(
            !seen
                .iter()
                .any(|e| matches!(e, AgentEvent::ApprovalRequested(_)))
        );
    }

    /// Finding 12: every question of `AskUserQuestion` is asked, and the answer names each by
    /// its prompt; a request Claude Code cancels is cleared.
    #[test]
    fn every_question_is_asked_and_a_cancelled_request_is_cleared() {
        let program = fake(claude());
        program.session.say("Ask".to_owned());
        user(&program);
        program.says(
            json!({"type": "control_request", "request_id": "q", "request": {
            "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {"questions": [
                {"question": "Which branch?", "options": [{"label": "main"}, {"label": "dev"}]},
                {"question": "Push?", "options": [{"label": "yes"}, {"label": "no"}]}
            ]}}}),
        );
        let asked = |seen: Vec<AgentEvent>| match seen.last() {
            Some(AgentEvent::QuestionAsked(question)) => question.clone(),
            other => panic!("{other:?}"),
        };
        let first = asked(program.until(|e| matches!(e, AgentEvent::QuestionAsked(_))));
        program.session.send(Command::Answer {
            question: first.id,
            answer: Answer::Option(0),
        });
        let second = asked(program.until(|e| matches!(e, AgentEvent::QuestionAsked(_))));
        program.session.send(Command::Answer {
            question: second.id,
            answer: Answer::Option(0),
        });
        let answer = program.reads();
        assert_eq!(answer["response"]["response"]["behavior"], "allow");
        assert_eq!(
            answer["response"]["response"]["updatedInput"]["answers"],
            json!({"Which branch?": "main", "Push?": "yes"})
        );

        program.says(bash("r2", "ls"));
        program.until(|e| matches!(e, AgentEvent::ApprovalRequested(_)));
        program.says(json!({"type": "control_cancel_request", "request_id": "r2"}));
        assert!(matches!(
            program.until(|e| matches!(e, AgentEvent::Resolved { .. })).last(),
            Some(AgentEvent::Resolved { id }) if id.request == "r2"
        ));
    }
}
