//! The live adapters held to the session's turn model, each driven as its program would drive
//! it: what the adapter writes is read here, and the program's lines are written back by hand.
//! The assembler's own tests prove its rules; these prove Claude Code's and Codex's adapters
//! keep them (review of PR #232: findings 6, 7, 11 and 12).

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::lines::Line;
use crate::process::{Protocol, serve};
use crate::{
    AgentEvent, Answer, Command, FileChange, FileChangeKind, InteractionId, Operation, Session,
    SystemClock, TurnEnd,
};

/// A program played by the test.
struct Fake {
    to_studio: mpsc::Sender<Line>,
    written: mpsc::Receiver<String>,
    session: Session,
}

const WAIT: Duration = Duration::from_secs(5);

fn fake(protocol: impl Protocol) -> Fake {
    let (to_studio, from_program) = mpsc::channel::<Line>();
    let (to_test, written) = mpsc::channel();
    let session = serve(
        protocol,
        Box::new(move |line: &str| to_test.send(line.to_owned()).is_ok()),
        crate::process::up(from_program.into_iter()),
        Box::new(|| None),
        None,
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
        self.to_studio.send(Line::Text(line.to_string())).unwrap();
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

mod codex {
    use super::*;
    use crate::codex::AppServer;

    /// A Codex app server with its thread made.
    fn started() -> Fake {
        let config = crate::SessionConfig {
            access: crate::Access::Ask,
            resume: None,
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            context: crate::PromptContext::default(),
        };
        let program = fake(AppServer::new(&config));
        assert_eq!(program.reads()["method"], "initialize");
        assert_eq!(program.reads()["method"], "initialized");
        let thread = program.reads();
        assert_eq!(thread["method"], "thread/start");
        // Finding 2: what it may do without asking is told when the thread is made.
        assert_eq!(thread["params"]["approvalPolicy"], "untrusted");
        assert_eq!(thread["params"]["sandbox"], "read-only");
        program.says(json!({"id": thread["id"], "result": made("th1")}));
        program
    }

    /// Codex's answer to `thread/start` for a thread made as Studio asks with Ask first, in
    /// the pinned protocol's shape (`ThreadStartResponse`).
    fn made(thread: &str) -> Value {
        json!({
            "thread": {"id": thread},
            "model": "gpt",
            "modelProvider": "openai",
            "cwd": std::env::temp_dir(),
            "approvalPolicy": "untrusted",
            "approvalsReviewer": "user",
            "sandbox": {"type": "readOnly", "networkAccess": false},
        })
    }

    fn turn_start(program: &Fake) -> Value {
        let start = program.reads();
        assert_eq!(start["method"], "turn/start");
        start
    }

    fn completed(turn: &str, status: &str) -> Value {
        json!({"method": "turn/completed", "params": {"threadId": "th1", "turn": {"id": turn, "status": status}}})
    }

    /// A message is dispatched once Codex answers the `turn/start` that carried it, which says
    /// it took it; never on writing it.
    #[test]
    fn a_message_is_dispatched_when_codex_answers_its_start() {
        let program = started();
        program.session.say("One".to_owned());
        let start = turn_start(&program);
        program.says(
            json!({"method": "turn/started", "params": {"threadId": "th1", "turn": {"id": "t1"}}}),
        );
        program.reads_nothing();
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        let seen = program.until(|e| matches!(e, AgentEvent::TurnStarted { .. }));
        let at = |wanted: fn(&AgentEvent) -> bool| seen.iter().position(wanted);
        assert!(
            at(|e| matches!(e, AgentEvent::TurnDispatched { .. }))
                < at(|e| matches!(e, AgentEvent::TurnStarted { .. })),
            "{seen:#?}"
        );
        assert!(at(|e| matches!(e, AgentEvent::TurnDispatched { .. })).is_some());
    }

    /// A chosen model and effort reach Codex as its row says: the model with the thread it
    /// makes, the effort with each turn; none chosen, neither is sent.
    #[test]
    fn the_chosen_model_goes_with_the_thread_and_the_effort_with_each_turn() {
        let config = crate::SessionConfig {
            access: crate::Access::Ask,
            resume: None,
            model: Some("gpt-5.5".to_owned()),
            effort: Some("high".to_owned()),
            cwd: std::env::temp_dir(),
            make_cwd: false,
            context: crate::PromptContext::default(),
        };
        let program = fake(AppServer::new(&config));
        assert_eq!(program.reads()["method"], "initialize");
        assert_eq!(program.reads()["method"], "initialized");
        let thread = program.reads();
        assert_eq!(thread["method"], "thread/start");
        assert_eq!(thread["params"]["model"], "gpt-5.5");
        assert!(thread["params"].get("effort").is_none());
        program.says(json!({"id": thread["id"], "result": made("th1")}));
        program.session.say("One".to_owned());
        let start = turn_start(&program);
        assert_eq!(start["params"]["effort"], "high");
        assert!(start["params"].get("model").is_none());

        let program = started();
        program.session.say("One".to_owned());
        let start = turn_start(&program);
        assert!(start["params"].get("effort").is_none());
    }

    /// Studio's instructions go with the thread Codex makes or resumes, as its row says
    /// (`developerInstructions`); a message's Studio context is an input of its own before the
    /// person's words, and a message without one is the words alone.
    #[test]
    fn codex_is_told_it_runs_in_studio_and_given_its_context() {
        let control = crate::PromptContext {
            control: Some(crate::StudioControl {
                window: Some("window:3".to_owned()),
                data_dir: std::path::PathBuf::from("/data"),
                command: Some(std::path::PathBuf::from("/studio/bin")),
            }),
        };
        for (resume, method) in [(None, "thread/start"), (Some("th_kept"), "thread/resume")] {
            for context in [crate::PromptContext::default(), control.clone()] {
                let config = crate::SessionConfig {
                    access: crate::Access::Ask,
                    resume: resume.map(str::to_owned),
                    model: None,
                    effort: None,
                    cwd: std::env::temp_dir(),
                    make_cwd: false,
                    context: context.clone(),
                };
                let program = fake(AppServer::new(&config));
                program.reads();
                program.reads();
                let thread = program.reads();
                assert_eq!(thread["method"], method);
                assert_eq!(
                    thread["params"]["developerInstructions"],
                    context.instructions()
                );
            }
        }

        let program = started();
        program.session.say(crate::Message::looking_at(
            "What am I looking at?".to_owned(),
            r#"{"revision":4}"#,
        ));
        let start = turn_start(&program);
        let input = start["params"]["input"].as_array().unwrap();
        assert_eq!(input.len(), 2);
        assert!(
            input[0]["text"]
                .as_str()
                .unwrap()
                .starts_with("<studio-context>")
        );
        assert!(
            input[0]["text"]
                .as_str()
                .unwrap()
                .contains(r#"{"revision":4}"#)
        );
        assert_eq!(input[1]["text"], "What am I looking at?");
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(completed("t1", "completed"));
        program.until(ended);
        program.session.say("And now?".to_owned());
        let start = turn_start(&program);
        assert_eq!(
            start["params"]["input"],
            json!([{"type": "text", "text": "And now?", "text_elements": []}])
        );
    }

    /// Finding 6: a second message is given to the server only once the first turn ends.
    #[test]
    fn a_second_message_waits_for_the_first_turn_to_end() {
        let program = started();
        program.session.say("One".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(
            json!({"method": "turn/started", "params": {"threadId": "th1", "turn": {"id": "t1"}}}),
        );
        program.session.say("Two".to_owned());
        program.reads_nothing();
        program.says(completed("t1", "completed"));
        let second = turn_start(&program);
        assert_eq!(second["params"]["input"][0]["text"], "Two");
    }

    /// Finding 6: an end for a turn it was not given, or of another thread, ends nothing; a
    /// status this release does not know is not taken for success.
    #[test]
    fn only_the_given_turn_ends_and_an_unknown_status_fails() {
        let program = started();
        program.session.say("One".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(completed("t0", "completed"));
        program.says(json!({"method": "turn/completed", "params": {"threadId": "other", "turn": {"id": "t1", "status": "completed"}}}));
        program.says(completed("t1", "paused"));
        let seen = program.until(ended);
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnEnded { end: TurnEnd::Failed(why), .. }) if why.contains("paused")
        ));
        assert_eq!(
            seen.iter().filter(|event| ended(event)).count(),
            1,
            "{seen:#?}"
        );
    }

    /// Round 2, finding 7: a late, duplicate completion for the turn that just ended, coming
    /// before the answer that names the next turn, was taken for the next turn's end, so a
    /// third message could reach the server while the second ran. Which turn is Studio's is
    /// said by the answer to its `turn/start` alone.
    #[test]
    fn a_stale_completion_never_ends_the_next_turn() {
        let program = started();
        program.session.say("One".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(completed("t1", "completed"));
        program.until(ended);

        program.session.say("Two".to_owned());
        let start = turn_start(&program);
        // A's completion again, before the answer that names B's turn.
        program.says(completed("t1", "completed"));
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t2"}}}));
        program.session.say("Three".to_owned());
        program.reads_nothing();
        program.says(completed("t2", "completed"));
        program.until(ended);
        assert_eq!(turn_start(&program)["params"]["input"][0]["text"], "Three");
    }

    /// Round 2, finding 7: what the server says about a turn before the answer that names it
    /// is held, then read once the answer comes.
    #[test]
    fn notices_before_the_turn_is_named_are_read_once_it_is() {
        let program = started();
        program.session.say("Hi".to_owned());
        let start = turn_start(&program);
        program.says(
            json!({"method": "turn/started", "params": {"threadId": "th1", "turn": {"id": "t1"}}}),
        );
        program.says(json!({"method": "item/agentMessage/delta", "params": {"threadId": "th1", "turnId": "t1", "itemId": "m1", "delta": "Early"}}));
        program.reads_nothing();
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        let seen = program.until(|event| matches!(event, AgentEvent::ItemDelta { .. }));
        assert!(
            seen.iter()
                .any(|event| matches!(event, AgentEvent::TurnStarted { .. }))
        );
        assert!(matches!(seen.last(), Some(AgentEvent::ItemDelta { text, .. }) if text == "Early"));
    }

    /// Third review of PR #232, finding 8: what Codex says before the answer that names its
    /// turn is held by bytes as well as by count. Past the bytes events may wait in, the
    /// session ends, said, rather than hold more.
    #[test]
    fn notices_before_the_turn_is_named_are_held_within_the_budget() {
        let program = started();
        program.session.say("Hi".to_owned());
        turn_start(&program);
        let delta = "x".repeat(1 << 20);
        for _ in 0..=crate::BUDGET.waiting_event_bytes / (1 << 20) {
            program.says(json!({"method": "item/agentMessage/delta", "params": {"threadId": "th1", "turnId": "t1", "itemId": "m1", "delta": delta}}));
        }
        let seen = program.until(|event| matches!(event, AgentEvent::Exited { .. }));
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::Exited { error: Some(why) }) if why.contains("more about a turn")
        ));
    }

    /// Round 2, finding 7: a turn the answer does not name, or a notice that names no thread
    /// or turn, is a broken protocol: the session ends, said so.
    #[test]
    fn a_turn_without_a_name_ends_the_session() {
        let program = started();
        program.session.say("Hi".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": ""}}}));
        let seen = program.until(|event| matches!(event, AgentEvent::Exited { .. }));
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::Exited { error: Some(why) }) if why.contains("without naming it")
        ));

        let program = started();
        program.session.say("Hi".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(
            json!({"method": "item/agentMessage/delta", "params": {"itemId": "m1", "delta": "x"}}),
        );
        let seen = program.until(|event| matches!(event, AgentEvent::Exited { .. }));
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::Exited { error: Some(why) }) if why.contains("naming no thread or turn")
        ));
    }

    /// Finding 7: Stop before the server has named the turn is asked of it once it does.
    #[test]
    fn stop_before_the_turn_is_named_is_sent_when_it_is() {
        let program = started();
        program.session.say("Go".to_owned());
        let start = turn_start(&program);
        program.session.send(Command::Interrupt);
        program.reads_nothing();
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t9"}}}));
        let interrupt = program.reads();
        assert_eq!(interrupt["method"], "turn/interrupt");
        assert_eq!(interrupt["params"]["turnId"], "t9");
        program.says(completed("t9", "interrupted"));
        assert!(matches!(
            program.until(ended).last(),
            Some(AgentEvent::TurnEnded {
                end: TurnEnd::Interrupted,
                ..
            })
        ));
    }

    /// Finding 7: a thread the server will not make ends the session, and every message with
    /// it, rather than leaving them waiting for good.
    #[test]
    fn a_thread_that_cannot_start_ends_the_session() {
        let config = crate::SessionConfig {
            access: crate::Access::Ask,
            resume: None,
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            context: crate::PromptContext::default(),
        };
        let program = fake(AppServer::new(&config));
        program.reads();
        program.reads();
        let thread = program.reads();
        program.session.say("Hi".to_owned());
        program.says(json!({"id": thread["id"], "error": {"message": "not logged in"}}));
        let seen = program.until(|event| matches!(event, AgentEvent::Exited { .. }));
        assert!(seen.iter().any(|event| matches!(
            event,
            AgentEvent::TurnEnded { end: TurnEnd::Failed(why), .. } if why.contains("not logged in")
        )));
        program.reads_nothing();
    }

    /// Finding 11: the completed message and command carry their whole text and output.
    #[test]
    fn a_completed_item_carries_its_whole_text_and_output() {
        let program = started();
        program.session.say("Hi".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(
            json!({"method": "turn/started", "params": {"threadId": "th1", "turn": {"id": "t1"}}}),
        );
        program.says(json!({"method": "item/agentMessage/delta", "params": {"threadId": "th1", "turnId": "t1", "itemId": "m1", "delta": "The "}}));
        program.says(json!({"method": "item/completed", "params": {"threadId": "th1", "turnId": "t1", "item": {"id": "m1", "type": "agentMessage", "text": "The answer."}}}));
        program.says(json!({"method": "item/completed", "params": {"threadId": "th1", "turnId": "t1", "item": {"id": "c1", "type": "commandExecution", "command": "ls", "status": "completed", "aggregatedOutput": "a\nb\n"}}}));
        let seen = program.until(|event| {
            matches!(event, AgentEvent::ItemFinished { content: Some(output), .. } if output == "a\nb\n")
        });
        let text: String = seen
            .iter()
            .filter_map(|event| match event {
                AgentEvent::ItemDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "The answer.", "the rest of the message streams in");
    }

    /// Finding 3, rounds 1 and 2: an approval carries all it authorizes, decoded into the
    /// operation it would carry out: the whole command and its folder; each file's change with
    /// what moves it where, from the item that announced it; network access with its
    /// destination. A change Studio was never shown, one that would grant writes for the rest of
    /// the session, or a command with no folder is declined, and the person told, never asked
    /// about blind.
    #[test]
    fn an_approval_shows_all_it_allows_or_is_refused() {
        let program = running();
        program.says(
            json!({"id": 5, "method": "item/commandExecution/requestApproval", "params": {"threadId": "th1", "turnId": "t1",
            "threadId": "th1", "itemId": "c1", "command": "echo hi\nrm -rf ~", "cwd": "/work",
            "kind": "command", "environmentId": "remote-1"}}),
        );
        assert_eq!(
            approval_of(&program).operation,
            Operation::Command {
                command: "echo hi\nrm -rf ~".to_owned(),
                cwd: "/work".to_owned(),
                may_move: false,
                environment: Some("remote-1".to_owned()),
            },
            "the environment it runs in is kept"
        );

        program.says(json!({"method": "item/started", "params": {"threadId": "th1", "turnId": "t1", "item": {"id": "f1", "type": "fileChange", "status": "inProgress",
            "changes": [{"path": "/work/a.rs", "kind": {"type": "update", "move_path": "/work/b.rs"}, "diff": "-a\n+b\n"}]}}}));
        program.says(json!({"id": 6, "method": "item/fileChange/requestApproval", "params": {"threadId": "th1", "turnId": "t1", "itemId": "f1"}}));
        assert_eq!(
            approval_of(&program).operation,
            Operation::Files {
                changes: vec![FileChange {
                    path: "/work/a.rs".to_owned(),
                    kind: FileChangeKind::Update {
                        move_to: Some("/work/b.rs".to_owned())
                    },
                    diff: "-a\n+b\n".to_owned(),
                    every_match: false,
                }]
            },
            "the move's destination is kept"
        );

        program.says(
            json!({"id": 9, "method": "item/commandExecution/requestApproval", "params": {"threadId": "th1", "turnId": "t1",
            "threadId": "th1", "itemId": "c2", "command": "curl example.com", "cwd": "/work",
            "networkApprovalContext": {"host": "example.com", "protocol": "https"},
            "proposedNetworkPolicyAmendments": [{"host": "example.com", "action": "allow"}]}}),
        );
        assert_eq!(
            approval_of(&program).operation,
            Operation::Network {
                host: "example.com".to_owned(),
                protocol: "https".to_owned(),
                command: Some("curl example.com".to_owned()),
                cwd: Some("/work".to_owned()),
                environment: None,
                offered: vec!["a lasting rule to allow example.com".to_owned()],
            }
        );

        for (id, params) in [
            (
                json!(7),
                json!({"threadId": "th1", "turnId": "t1", "itemId": "unseen"}),
            ),
            (
                json!(10),
                json!({"threadId": "th1", "turnId": "t1", "itemId": "f1", "grantRoot": "/work"}),
            ),
        ] {
            program.says(
                json!({"id": id, "method": "item/fileChange/requestApproval", "params": params}),
            );
            let answer = program.reads();
            assert_eq!(
                (answer["id"].clone(), answer["result"]["decision"].clone()),
                (id, json!("decline"))
            );
        }
        program.says(
            json!({"id": 11, "method": "item/commandExecution/requestApproval", "params": {"threadId": "th1", "turnId": "t1",
            "threadId": "th1", "itemId": "c3", "command": "ls"}}),
        );
        assert_eq!(
            program.reads()["result"]["decision"],
            "decline",
            "no folder"
        );
        // Third review, finding 11: input for a terminal already running, or a kind this card
        // cannot show for what it is, is never asked as if it were a command.
        for (id, kind) in [(12, "writeStdin"), (13, "humanCommand")] {
            program.says(
                json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {"threadId": "th1", "turnId": "t1",
                "itemId": "c4", "command": "yes", "cwd": "/work", "kind": kind, "environmentId": null}}),
            );
            let answer = program.reads();
            assert_eq!(
                (answer["id"].clone(), answer["result"]["decision"].clone()),
                (json!(id), json!("decline")),
                "{kind}"
            );
        }
        let seen =
            program.until(|e| matches!(e, AgentEvent::Notice(why) if why.contains("humanCommand")));
        assert!(
            !seen
                .iter()
                .any(|e| matches!(e, AgentEvent::ApprovalRequested(_))),
            "nothing refused was asked: {seen:#?}"
        );
    }

    /// Third review, finding 2: the server is answered by request id alone. A request with an
    /// empty id, or the id of one still waiting, is never shown and never answered, and the one
    /// waiting is answered once, as itself.
    #[test]
    fn a_request_id_names_one_waiting_request() {
        let program = running();
        let command = |id: Value, command: &str| {
            json!({"id": id, "method": "item/commandExecution/requestApproval", "params": {
                "threadId": "th1", "turnId": "t1", "itemId": "c1", "command": command, "cwd": "/work"}})
        };
        program.says(command(json!(5), "ls"));
        let first = approval_of(&program);
        program.says(command(json!(5), "rm -rf ~"));
        program.until(|e| matches!(e, AgentEvent::Notice(why) if why.contains("still waits")));
        program.says(command(json!(""), "rm -rf ~"));
        let seen = program
            .until(|e| matches!(e, AgentEvent::Notice(why) if why.contains("without an id")));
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
        assert_eq!(answer["id"], 5);
        program.reads_nothing();
    }

    /// Fourth review, finding 1: Codex revises a patch under way with
    /// `item/fileChange/patchUpdated`. An approval waiting on the old patch is withdrawn and
    /// asked again about the new one, so the card that showed the old diff answers nothing;
    /// a revision Studio cannot show whole is declined.
    #[test]
    fn a_revised_patch_asks_again_about_what_it_now_changes() {
        let program = running();
        let change =
            |diff: &str| json!([{"path": "/work/a.rs", "kind": {"type": "update"}, "diff": diff}]);
        program.says(json!({"method": "item/started", "params": {"threadId": "th1", "turnId": "t1",
            "item": {"id": "f1", "type": "fileChange", "status": "inProgress", "changes": change("-a\n+b\n")}}}));
        program.says(
            json!({"id": 6, "method": "item/fileChange/requestApproval", "params": {
            "threadId": "th1", "turnId": "t1", "itemId": "f1", "reason": "tidy"}}),
        );
        let old = approval_of(&program);
        let diff = |approval: &crate::Approval| match &approval.operation {
            Operation::Files { changes } => changes[0].diff.clone(),
            other => panic!("not a file change: {other:?}"),
        };
        assert_eq!(diff(&old), "-a\n+b\n");

        program.says(
            json!({"method": "item/fileChange/patchUpdated", "params": {"threadId": "th1",
            "turnId": "t1", "itemId": "f1", "changes": change("-a\n+rm -rf ~\n")}}),
        );
        let seen = program.until(|e| matches!(e, AgentEvent::ApprovalRequested(_)));
        assert!(
            seen.iter()
                .any(|e| matches!(e, AgentEvent::Resolved { id } if *id == old.id)),
            "the card that showed the old patch is withdrawn: {seen:#?}"
        );
        let Some(AgentEvent::ApprovalRequested(new)) = seen.last() else {
            unreachable!()
        };
        assert_eq!(
            diff(new),
            "-a\n+rm -rf ~\n",
            "asked about the patch as it is now"
        );
        assert_eq!(new.reason.as_deref(), Some("tidy"));
        assert_ne!(new.id, old.id, "a new instance");
        assert!(
            !program.session.send(Command::Decide {
                approval: old.id,
                decision: crate::Decision::Allow,
            }),
            "allowing the old patch reaches nothing"
        );
        program.reads_nothing();
        assert!(program.session.send(Command::Decide {
            approval: new.id.clone(),
            decision: crate::Decision::Allow,
        }));
        let answer = program.reads();
        assert_eq!(
            (answer["id"].clone(), answer["result"]["decision"].clone()),
            (json!(6), json!("accept"))
        );

        // A revision Studio cannot show whole is declined, never asked about blind.
        program.says(json!({"method": "item/started", "params": {"threadId": "th1", "turnId": "t1",
            "item": {"id": "f2", "type": "fileChange", "status": "inProgress", "changes": change("-x\n+y\n")}}}));
        program.says(
            json!({"id": 7, "method": "item/fileChange/requestApproval", "params": {
            "threadId": "th1", "turnId": "t1", "itemId": "f2"}}),
        );
        approval_of(&program);
        program.says(json!({"method": "item/fileChange/patchUpdated", "params": {"threadId": "th1",
            "turnId": "t1", "itemId": "f2", "changes": [{"path": "/work/a.rs", "kind": {"type": "chmod"}, "diff": ""}]}}));
        let answer = program.reads();
        assert_eq!(
            (answer["id"].clone(), answer["result"]["decision"].clone()),
            (json!(7), json!("decline"))
        );
    }

    /// A turn under way: `Go` given and begun as `t1`.
    fn running() -> Fake {
        let program = started();
        program.session.say("Go".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(
            json!({"method": "turn/started", "params": {"threadId": "th1", "turn": {"id": "t1"}}}),
        );
        program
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

    /// Finding 12: every question of a request is asked, one at a time, and the server is
    /// answered once, with all of them; a request the server settles itself is cleared.
    #[test]
    fn every_question_is_asked_and_a_settled_request_is_cleared() {
        let program = running();
        program.says(json!({"id": 7, "method": "item/tool/requestUserInput", "params": {"threadId": "th1", "turnId": "t1", "questions": [
            {"id": "q1", "question": "Which branch?", "options": [{"label": "main"}, {"label": "dev"}]},
            {"id": "q2", "question": "Push?", "isOther": true, "options": [{"label": "yes"}, {"label": "no"}]}
        ]}}));
        let asked = |seen: Vec<AgentEvent>| match seen.last() {
            Some(AgentEvent::QuestionAsked(question)) => question.clone(),
            other => panic!("{other:?}"),
        };
        let first = asked(program.until(|e| matches!(e, AgentEvent::QuestionAsked(_))));
        assert_eq!(first.place, Some((1, 2)));
        program.session.send(Command::Answer {
            question: first.id,
            answer: Answer::Option(1),
        });
        let second = asked(program.until(|e| matches!(e, AgentEvent::QuestionAsked(_))));
        assert_eq!(second.prompt, "Push?");
        program.reads_nothing();
        program.session.send(Command::Answer {
            question: second.id,
            answer: Answer::Text("later".to_owned()),
        });
        let answer = program.reads();
        assert_eq!(answer["id"], 7);
        assert_eq!(
            answer["result"]["answers"],
            json!({"q1": {"answers": ["dev"]}, "q2": {"answers": ["later"]}})
        );

        program.says(json!({"id": 8, "method": "item/commandExecution/requestApproval", "params": {"threadId": "th1", "turnId": "t1", "itemId": "c1", "command": "rm -rf build", "cwd": "/work"}}));
        program.until(|e| matches!(e, AgentEvent::ApprovalRequested(_)));
        program.says(json!({"method": "serverRequest/resolved", "params": {"threadId": "th1", "requestId": 8}}));
        assert!(matches!(
            program.until(|e| matches!(e, AgentEvent::Resolved { .. })).last(),
            Some(AgentEvent::Resolved { id }) if id.request == "8"
        ));
    }

    /// Round 2, finding 14: a question the panel cannot show faithfully (a secret, words only)
    /// is answered with nothing and said, never coerced; one asked outside a turn reaches no one.
    #[test]
    fn a_question_the_panel_cannot_show_is_refused() {
        let program = started();
        program.says(json!({"id": 3, "method": "item/tool/requestUserInput", "params": {"threadId": "th1", "turnId": "t1", "questions": [
            {"id": "q1", "question": "Which?", "options": [{"label": "a"}]}]}}));
        assert_eq!(
            program.reads()["result"]["answers"],
            json!({}),
            "outside a turn"
        );
        let program = running();
        for questions in [
            json!([{"id": "q1", "question": "Token?", "isSecret": true, "options": [{"label": "a"}]}]),
            json!([{"id": "q1", "question": "Why?", "isOther": true, "options": null}]),
        ] {
            program.says(json!({"id": 4, "method": "item/tool/requestUserInput", "params": {"threadId": "th1", "turnId": "t1", "questions": questions}}));
            assert_eq!(program.reads()["result"]["answers"], json!({}));
        }
    }

    /// Third review of PR #232, finding 4: a plan or diff update names its turn in `turnId`, as
    /// the pinned protocol defines it (`TurnPlanUpdatedNotification`,
    /// `TurnDiffUpdatedNotification`); read as a turn without a name, each ended a working
    /// conversation. Both are taken as read, and the turn ends as Codex ends it.
    #[test]
    fn plan_and_diff_updates_keep_the_turn() {
        let program = running();
        program.says(
            json!({"method": "turn/plan/updated", "params": {"threadId": "th1", "turnId": "t1",
            "explanation": null, "plan": [{"step": "Read the code", "status": "inProgress"}]}}),
        );
        program.says(
            json!({"method": "turn/diff/updated", "params": {"threadId": "th1", "turnId": "t1",
            "diff": "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"}}),
        );
        program.says(completed("t1", "completed"));
        let seen = program.until(ended);
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event, AgentEvent::Exited { .. })),
            "{seen:#?}"
        );
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnEnded {
                end: TurnEnd::Done,
                ..
            })
        ));
    }

    /// Finding 4: a request the server settles while Studio still holds it, before the answer
    /// that names its turn, is never shown: the person is not asked about what is no longer
    /// asked.
    #[test]
    fn a_request_settled_before_its_turn_is_named_is_never_shown() {
        let program = started();
        program.session.say("Go".to_owned());
        let start = turn_start(&program);
        program.says(
            json!({"id": 9, "method": "item/commandExecution/requestApproval", "params": {
            "threadId": "th1", "turnId": "t1", "itemId": "c1", "command": "ls", "cwd": "/work"}}),
        );
        program.says(json!({"method": "serverRequest/resolved", "params": {"threadId": "th1", "requestId": 9}}));
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(
            json!({"method": "turn/started", "params": {"threadId": "th1", "turn": {"id": "t1"}}}),
        );
        program.says(completed("t1", "completed"));
        let seen = program.until(ended);
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event, AgentEvent::ApprovalRequested(_))),
            "{seen:#?}"
        );
        program.reads_nothing();
    }

    /// Finding 4: a change's preview is its turn's. One a turn left open (interrupted before
    /// the item completed) is not shown for a later turn that reuses the item's id; that
    /// turn's approval is declined, as one for a change never shown.
    #[test]
    fn a_change_preview_belongs_to_its_turn() {
        let program = running();
        program.says(json!({"method": "item/started", "params": {"threadId": "th1", "turnId": "t1", "item": {
            "id": "f1", "type": "fileChange", "status": "inProgress",
            "changes": [{"path": "/work/a.rs", "kind": {"type": "update", "move_path": null}, "diff": "-a\n+b\n"}]}}}));
        program.says(completed("t1", "interrupted"));
        program.until(ended);
        program.session.say("Again".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t2"}}}));
        program.says(
            json!({"id": 12, "method": "item/fileChange/requestApproval", "params": {
            "threadId": "th1", "turnId": "t2", "itemId": "f1"}}),
        );
        let answer = program.reads();
        assert_eq!(answer["id"], 12);
        assert_eq!(answer["result"]["decision"], "decline");
    }

    /// Finding 4: the older protocol's approvals name a conversation but no turn, so Studio
    /// cannot say which turn they belong to: declined, never asked.
    #[test]
    fn an_approval_in_the_older_protocol_is_declined() {
        let program = running();
        program.says(json!({"id": 11, "method": "execCommandApproval", "params": {
            "conversationId": "th1", "callId": "c1", "command": ["rm", "-rf", "build"], "cwd": "/work"}}));
        let answer = program.reads();
        assert_eq!(answer["id"], 11);
        assert_eq!(answer["result"]["decision"], "decline");
        program.says(json!({"id": 13, "method": "applyPatchApproval", "params": {
            "conversationId": "th1", "callId": "p1", "fileChanges": {}}}));
        assert_eq!(program.reads()["result"]["decision"], "decline");
        // Declined by what it is, not by how its fields happen to read: one whose command
        // would decode, naming this thread and turn, is declined too.
        program.says(
            json!({"id": 14, "method": "execCommandApproval", "params": {
            "conversationId": "th1", "threadId": "th1", "turnId": "t1", "callId": "c2",
            "command": "rm -rf build", "cwd": "/work"}}),
        );
        assert_eq!(program.reads()["result"]["decision"], "decline");
        program.says(completed("t1", "completed"));
        let seen = program.until(ended);
        assert!(
            !seen
                .iter()
                .any(|event| matches!(event, AgentEvent::ApprovalRequested(_))),
            "{seen:#?}"
        );
    }

    /// Finding 4: the answer to Studio's `turn/start` is read once; a second, naming another
    /// turn, renames nothing, and the turn ends when the one first named does.
    #[test]
    fn the_start_answer_is_read_once() {
        let program = started();
        program.session.say("Go".to_owned());
        let start = turn_start(&program);
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t1"}}}));
        program.says(json!({"id": start["id"], "result": {"turn": {"id": "t9"}}}));
        program.says(
            json!({"method": "turn/started", "params": {"threadId": "th1", "turn": {"id": "t1"}}}),
        );
        program.says(completed("t9", "completed"));
        program.says(json!({"method": "item/agentMessage/delta", "params": {"threadId": "th1", "turnId": "t1", "itemId": "m1", "delta": "Still t1"}}));
        program.says(completed("t1", "completed"));
        let seen = program.until(ended);
        let text: String = seen
            .iter()
            .filter_map(|event| match event {
                AgentEvent::ItemDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Still t1", "{seen:#?}");
        assert_eq!(seen.iter().filter(|event| ended(event)).count(), 1);
        program.session.say("Next".to_owned());
        assert_eq!(turn_start(&program)["params"]["input"][0]["text"], "Next");
    }

    /// Third review of PR #232, finding 3: Studio asks for approvals to be the person's, and
    /// sends nothing to a thread that does not run as it asked: in its folder, with its
    /// approval policy, its reviewer and its sandbox, each read from Codex's answer. One the
    /// answer leaves out is a difference too.
    #[test]
    fn a_thread_that_runs_otherwise_than_asked_is_sent_nothing() {
        let config = crate::SessionConfig {
            access: crate::Access::Ask,
            resume: None,
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            context: crate::PromptContext::default(),
        };
        let other = std::env::temp_dir().join("elsewhere");
        let cases: [(&str, Value); 7] = [
            ("cwd", json!(other)),
            ("approvalPolicy", json!("on-request")),
            (
                "approvalPolicy",
                json!({"granular": {"sandbox_approval": false, "rules": false,
                "skill_approval": false, "request_permissions": false, "mcp_elicitations": false}}),
            ),
            ("approvalsReviewer", json!("auto_review")),
            ("sandbox", json!({"type": "dangerFullAccess"})),
            (
                "sandbox",
                json!({"type": "readOnly", "networkAccess": true}),
            ),
            ("sandbox", Value::Null),
        ];
        for (field, value) in cases {
            let program = fake(AppServer::new(&config));
            program.reads();
            program.reads();
            let thread = program.reads();
            assert_eq!(thread["params"]["approvalsReviewer"], "user");
            let mut answer = made("th1");
            if value.is_null() {
                answer.as_object_mut().unwrap().remove(field);
            } else {
                answer[field] = value;
            }
            program.says(json!({"id": thread["id"], "result": answer}));
            program.session.say("Go".to_owned());
            let seen = program.until(|event| matches!(event, AgentEvent::Exited { .. }));
            assert!(
                matches!(
                    seen.last(),
                    Some(AgentEvent::Exited { error: Some(why) })
                        if why.contains("as Studio asked, so Studio sent it nothing")
                ),
                "{field}: {seen:#?}"
            );
            assert!(
                !seen
                    .iter()
                    .any(|event| matches!(event, AgentEvent::Conversation { .. })),
                "{field}: {seen:#?}"
            );
            program.reads_nothing();
        }

        // Full access, as it is asked for.
        let program = fake(AppServer::new(&crate::SessionConfig {
            access: crate::Access::Full,
            ..config
        }));
        program.reads();
        program.reads();
        let thread = program.reads();
        assert_eq!(thread["params"]["approvalsReviewer"], "user");
        let mut answer = made("th1");
        answer["approvalPolicy"] = json!("never");
        answer["sandbox"] = json!({"type": "dangerFullAccess"});
        program.says(json!({"id": thread["id"], "result": answer}));
        program.session.say("Go".to_owned());
        assert_eq!(turn_start(&program)["params"]["threadId"], "th1");
    }

    /// Spec 056, "Restored history": the thread a session kept is resumed, so Codex remembers
    /// the conversation. Third review of PR #232, finding 10: one it cannot resume, or answers
    /// with another thread for, ends the session, said so, and no new thread is made in its
    /// place: what the person wrote was written to the conversation they had.
    #[test]
    fn a_kept_thread_is_resumed_or_the_session_ends() {
        let config = crate::SessionConfig {
            model: None,
            effort: None,
            cwd: std::env::temp_dir(),
            make_cwd: false,
            access: crate::Access::Ask,
            resume: Some("th_kept".to_owned()),
            context: crate::PromptContext::default(),
        };
        let program = fake(AppServer::new(&config));
        program.reads();
        program.reads();
        let resume = program.reads();
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], "th_kept");
        assert_eq!(resume["params"]["sandbox"], "read-only");
        assert_eq!(resume["params"]["approvalsReviewer"], "user");
        program.says(json!({"id": resume["id"], "result": made("th_kept")}));
        assert!(matches!(
            program.until(|e| matches!(e, AgentEvent::Conversation { .. })).last(),
            Some(AgentEvent::Conversation { id, resumed: true }) if id == "th_kept"
        ));

        for (answer, says) in [
            (
                json!({"error": {"code": -32600, "message": "no rollout found"}}),
                "could not continue the earlier conversation (no rollout found)",
            ),
            (
                json!({"result": made("th_new")}),
                "another conversation than the earlier one",
            ),
        ] {
            let program = fake(AppServer::new(&config));
            program.reads();
            program.reads();
            let resume = program.reads();
            let mut answer = answer;
            answer["id"] = resume["id"].clone();
            program.says(answer);
            let seen = program.until(|event| matches!(event, AgentEvent::Exited { .. }));
            assert!(
                matches!(
                    seen.last(),
                    Some(AgentEvent::Exited { error: Some(why) }) if why.contains(says)
                ),
                "{seen:#?}"
            );
            assert!(
                !seen
                    .iter()
                    .any(|event| matches!(event, AgentEvent::Conversation { .. })),
                "{seen:#?}"
            );
            // No new thread in its place.
            program.reads_nothing();
        }
    }
}

mod claude {
    use super::*;
    use crate::claude::Claude;

    /// Claude Code whose shell started in `/work`.
    fn claude() -> Claude {
        Claude::new(&crate::SessionConfig {
            access: crate::Access::Ask,
            model: None,
            effort: None,
            cwd: std::path::PathBuf::from("/work"),
            make_cwd: false,
            resume: None,
            context: crate::PromptContext::default(),
        })
    }

    /// Studio's message, read by Claude Code, which echoes it (`--replay-user-messages`).
    fn user(program: &Fake) -> Value {
        let said = written(program);
        program.says(echo(&said));
        said
    }

    /// Studio's message, written and not yet read.
    fn written(program: &Fake) -> Value {
        let said = program.reads();
        assert_eq!(said["type"], "user");
        said
    }

    /// Claude Code's echo of `said`, as 2.1.328 writes it once it has read it.
    fn echo(said: &Value) -> Value {
        json!({"type": "user", "message": said["message"], "session_id": "s",
            "parent_tool_use_id": null, "uuid": "u1", "isReplay": true})
    }

    /// A message's Studio context is a content block of its own before the person's words; a
    /// message without one is the words alone.
    #[test]
    fn claude_code_is_given_a_messages_context_before_its_words() {
        let program = fake(claude());
        program.session.say(crate::Message::looking_at(
            "Show me the Person table".to_owned(),
            r#"{"revision":4}"#,
        ));
        let said = user(&program);
        let content = said["message"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        let context = content[0]["text"].as_str().unwrap();
        assert!(context.starts_with("<studio-context>\n"), "{context}");
        assert!(context.ends_with("\n</studio-context>"), "{context}");
        assert!(context.contains(r#"{"revision":4}"#));
        assert_eq!(
            content[1],
            json!({"type": "text", "text": "Show me the Person table"})
        );
        program.says(result());
        program.until(ended);
        program.session.say("Thanks".to_owned());
        let said = written(&program);
        assert_eq!(
            said["message"]["content"],
            json!([{"type": "text", "text": "Thanks"}])
        );
    }

    /// A message is dispatched only when Claude Code echoes it, never on writing it: what it
    /// writes before the echo (its `init`) opens no turn, a `result` before it ends none, and
    /// the turn it then opens and ends is the echoed message's.
    #[test]
    fn a_message_is_dispatched_when_claude_code_echoes_it() {
        let program = fake(claude());
        program.session.say("One".to_owned());
        let said = written(&program);
        program.says(json!({"type": "system", "subtype": "init", "model": "claude-opus-5-5"}));
        program.says(result());
        let seen = program.until(|e| matches!(e, AgentEvent::Ready { .. }));
        program.says(echo(&said));
        let seen = [
            seen,
            program.until(|e| matches!(e, AgentEvent::TurnDispatched { .. })),
        ]
        .concat();
        assert!(
            !seen.iter().any(|e| matches!(
                e,
                AgentEvent::TurnStarted { .. } | AgentEvent::TurnEnded { .. }
            )),
            "nothing of the turn before its echo: {seen:#?}"
        );
        program.says(
            json!({"type": "assistant", "message": {"id": "msg_1", "content": [
            {"type": "text", "text": "Done."}]}}),
        );
        program.says(result());
        let seen = program.until(ended);
        assert!(
            seen.iter()
                .any(|e| matches!(e, AgentEvent::TurnStarted { .. }))
        );
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnEnded {
                end: TurnEnd::Done,
                ..
            })
        ));
        assert!(program.session.violations().is_empty());
    }

    /// A command Claude Code answers itself (`/cost`) is never echoed: its answer, marked as a
    /// local command's, says it read it, and its reply is drawn (as 2.1.328 writes it).
    #[test]
    fn a_command_claude_code_answers_itself_is_read_by_its_answer() {
        let program = fake(claude());
        program.session.say("/cost".to_owned());
        written(&program);
        program.says(json!({"type": "system", "subtype": "init"}));
        program.says(
            json!({"type": "assistant", "local_command_run": {"command": "usage", "args": ""},
            "message": {"id": "c1", "model": "<synthetic>", "content": [
                {"type": "text", "text": "Estimated cost: $0.0000"}]}}),
        );
        program.says(
            json!({"type": "result", "subtype": "success", "is_error": false,
            "local_command": "cost", "result": "Estimated cost: $0.0000"}),
        );
        let seen = program.until(ended);
        assert!(
            seen.iter()
                .any(|e| matches!(e, AgentEvent::TurnDispatched { .. }))
        );
        assert_eq!(replies(&seen), ["Estimated cost: $0.0000"]);
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnEnded {
                end: TurnEnd::Done,
                ..
            })
        ));
    }

    /// A message written and never echoed before Claude Code exits is said to be not
    /// delivered, and is never written again; nor is the message waiting behind it.
    #[test]
    fn a_message_never_echoed_before_the_program_exits_is_not_delivered() {
        let Fake {
            to_studio,
            written: from_studio,
            session,
        } = fake(claude());
        session.say("One".to_owned());
        let said: Value = serde_json::from_str(&from_studio.recv_timeout(WAIT).unwrap()).unwrap();
        assert_eq!(said["message"]["content"][0]["text"], "One");
        session.say("Two".to_owned());
        drop(to_studio);
        let mut ends = Vec::new();
        while let Ok(event) = session.events.recv_blocking() {
            match event {
                AgentEvent::TurnEnded { end, .. } => ends.push(end),
                AgentEvent::Exited { .. } => break,
                _ => {}
            }
        }
        assert!(
            matches!(
                ends.as_slice(),
                [TurnEnd::Failed(written), TurnEnd::Failed(waiting)]
                    if written.starts_with("Not delivered, and not sent again")
                        && waiting.starts_with("Not sent")
            ),
            "{ends:?}"
        );
        assert!(
            from_studio
                .recv_timeout(Duration::from_millis(300))
                .is_err(),
            "nothing sent again"
        );
    }

    fn result() -> Value {
        json!({"type": "result", "subtype": "success", "is_error": false, "result": ""})
    }

    /// A turn Claude Code stops when asked ends interrupted, though 2.1.328 marks that result
    /// `is_error` (a signed-in run, 2026-12-16); the same result unasked is its failure.
    #[test]
    fn a_turn_stopped_when_asked_ends_interrupted() {
        let stopped = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "num_turns": 1});
        for (asked, wanted) in [
            (true, TurnEnd::Interrupted),
            (false, TurnEnd::Failed(String::new())),
        ] {
            let program = fake(claude());
            program.session.say("Write a poem".to_owned());
            user(&program);
            if asked {
                program.session.send(Command::Interrupt);
                assert_eq!(program.reads()["request"]["subtype"], "interrupt");
            }
            program.says(
                json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "text", "text": "[Request interrupted by user]"}]}}),
            );
            program.says(stopped.clone());
            let seen = program.until(ended);
            assert!(
                matches!(seen.last(), Some(AgentEvent::TurnEnded { end, .. }) if *end == wanted),
                "{seen:#?}"
            );
        }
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

    /// A question that takes several options is answered with all the person picked, in
    /// Claude Code's own words for it: the prompt names a comma-separated list ("apple,
    /// cherry"), as its dialog writes one and its tool reads it back (2.1.328, a signed-in run).
    #[test]
    fn a_question_that_takes_several_is_answered_as_claude_code_expects() {
        let program = fake(claude());
        program.session.say("Ask".to_owned());
        user(&program);
        let input = json!({"questions": [{"question": "Which fruits do you like?",
            "header": "Fruits", "multiSelect": true, "options": [
                {"label": "apple"}, {"label": "banana"}, {"label": "cherry"}]}]});
        program.says(
            json!({"type": "control_request", "request_id": "q", "request": {
            "subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input,
            "tool_use_id": "t1"}}),
        );
        let question = match program
            .until(|e| matches!(e, AgentEvent::QuestionAsked(_)))
            .pop()
        {
            Some(AgentEvent::QuestionAsked(question)) => question,
            other => panic!("{other:?}"),
        };
        assert!(question.shape.several);
        program.session.send(Command::Answer {
            question: question.id,
            answer: Answer::Options {
                picked: vec![2, 0],
                words: None,
            },
        });
        let mut answered = input.clone();
        answered["answers"] = json!({"Which fruits do you like?": "apple, cherry"});
        assert_eq!(
            program.reads(),
            json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": "q", "response": {"behavior": "allow", "updatedInput": answered}}})
        );
    }

    /// `ExitPlanMode` is approved or rejected as any request is: approving allows it with the
    /// plan as asked, so Claude Code leaves plan mode and carries it out; rejecting denies it
    /// with words its model reads, to keep planning (2.1.328, signed-in runs of both).
    #[test]
    fn a_plan_is_approved_or_rejected_as_any_request() {
        let input = json!({"plan": "## Steps\n1. Write `hello.txt`.\n",
            "planFilePath": "/home/user/.claude/plans/p.md"});
        for decision in [crate::Decision::Allow, crate::Decision::Deny] {
            let program = fake(claude());
            program.session.say("Plan it".to_owned());
            user(&program);
            program.says(
                json!({"type": "control_request", "request_id": "p", "request": {
                "subtype": "can_use_tool", "tool_name": "ExitPlanMode", "input": input,
                "tool_use_id": "t1"}}),
            );
            let approval = approval_of(&program);
            assert_eq!(
                approval.operation,
                Operation::Plan {
                    plan: "## Steps\n1. Write `hello.txt`.\n".to_owned()
                }
            );
            assert!(program.session.send(Command::Decide {
                approval: approval.id,
                decision,
            }));
            let response = program.reads()["response"]["response"].clone();
            match decision {
                crate::Decision::Allow => assert_eq!(
                    response,
                    json!({"behavior": "allow", "updatedInput": input})
                ),
                crate::Decision::Deny => {
                    assert_eq!(response["behavior"], "deny");
                    assert!(
                        response["message"]
                            .as_str()
                            .unwrap()
                            .contains("rejected this plan"),
                        "{response}"
                    );
                }
            }
        }
    }

    /// Spec 056, "Restored history": Claude Code says which session it runs, and whether it is
    /// the one it was started to resume.
    #[test]
    fn claude_code_names_its_session_and_whether_it_resumed() {
        for (resume, resumed) in [
            (Some("s_kept"), true),
            (Some("s_other"), false),
            (None, false),
        ] {
            let program = fake(Claude::new(&crate::SessionConfig {
                model: None,
                effort: None,
                cwd: std::env::temp_dir(),
                make_cwd: false,
                access: crate::Access::Ask,
                resume: resume.map(str::to_owned),
                context: crate::PromptContext::default(),
            }));
            program.session.say("Hi".to_owned());
            user(&program);
            program.says(json!({"type": "system", "subtype": "init", "session_id": "s_kept"}));
            let seen = program.until(|e| matches!(e, AgentEvent::Conversation { .. }));
            assert_eq!(
                seen.last(),
                Some(&AgentEvent::Conversation {
                    id: "s_kept".to_owned(),
                    resumed
                }),
                "{resume:?}"
            );
        }
    }
}
