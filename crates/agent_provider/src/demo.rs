//! The demo: a recorded conversation with Claude Code, played back with nothing installed or
//! signed in. It thinks, writes as it streams, runs tools, waits for the person's approval of
//! an edit and asks them a question; what they choose picks the recording that plays on
//! (`fixtures/demo/`, written by `examples/demo_recording.rs`). For trying the panel, and for
//! filming it.
//!
//! It is a [`ReplayProvider`], so the demo takes the path a live agent does: Claude Code's
//! protocol reads the recording's lines, the assembler orders what it reads, and the panel draws
//! the events.

use std::sync::Arc;
use std::time::Duration;

use crate::{
    Clock, Matching, Provider, ProviderId, Recording, ReplayProvider, Session, SessionConfig,
    StartError,
};

/// The prompt the demo starts with, as if the person had written it; the recordings wait for
/// it.
pub const DEMO_PROMPT: &str = "The cards view flickers when a card's height changes while I \
                               scroll. Can you find out why and fix it?";

/// The demo's recordings, as checked in.
const RECORDINGS: &[&str] = &[
    include_str!("../fixtures/demo/allowed-0.ndjson"),
    include_str!("../fixtures/demo/allowed-1.ndjson"),
    include_str!("../fixtures/demo/allowed-2.ndjson"),
    include_str!("../fixtures/demo/declined.ndjson"),
];
const AFTERWARDS: &str = include_str!("../fixtures/demo/afterwards.ndjson");

/// The longest pause the demo plays, however long its recording waited.
const MAX_PAUSE: Duration = Duration::from_millis(1_500);

/// The demo's recordings, read: those of its conversation, and the one played for anything
/// said after.
pub fn demo_recordings() -> (Vec<Recording>, Recording) {
    let read =
        |text: &str| Recording::fixture(text).expect("the demo's recordings are clean fixtures");
    (
        RECORDINGS.iter().map(|text| read(text)).collect(),
        read(AFTERWARDS),
    )
}

/// The demo, its pauses timed by `clock`.
pub struct DemoProvider {
    pub clock: Arc<dyn Clock>,
}

impl DemoProvider {
    /// The demo as a replay that pauses at most `max_pause` (zero for a test).
    pub fn replay(&self, max_pause: Duration) -> ReplayProvider {
        let (recordings, afterwards) = demo_recordings();
        ReplayProvider {
            recordings,
            afterwards: Some(afterwards),
            clock: self.clock.clone(),
            max_pause,
            // The demo is the one replay that forgives what no recording wrote.
            matching: Matching::Branching,
        }
    }
}

impl Provider for DemoProvider {
    fn id(&self) -> ProviderId {
        ProviderId::ClaudeCode
    }

    fn start(&self, config: SessionConfig) -> Result<Session, StartError> {
        self.replay(MAX_PAUSE).start(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentEvent, Command, Decision, Direction, Outcome, SystemClock, TurnEnd};

    fn demo() -> Session {
        DemoProvider {
            clock: Arc::new(SystemClock),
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
        .unwrap()
    }

    fn until(session: &Session, mut stop: impl FnMut(&AgentEvent) -> bool) -> Vec<AgentEvent> {
        let mut seen = Vec::new();
        while let Ok(event) = session.events.recv_blocking() {
            let done = stop(&event);
            seen.push(event);
            if done {
                break;
            }
        }
        seen
    }

    /// The person's decision picks the recording that plays on: declined, the edit is
    /// cancelled, not failed, and the agent says so.
    #[test]
    fn the_persons_choice_picks_the_recording() {
        let session = demo();
        session.say(DEMO_PROMPT.to_owned());
        let seen = until(&session, |e| matches!(e, AgentEvent::ApprovalRequested(_)));
        let Some(AgentEvent::ApprovalRequested(approval)) = seen.last() else {
            unreachable!()
        };
        let edit = approval.item.expect("the approval names its edit");
        session.send(Command::Decide {
            approval: approval.id.clone(),
            decision: Decision::Deny,
        });
        let seen = until(&session, |e| matches!(e, AgentEvent::TurnEnded { .. }));
        assert!(seen.iter().any(|event| matches!(
            event,
            AgentEvent::ItemFinished { item, outcome: Outcome::Declined, .. } if *item == edit
        )));
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnEnded {
                end: TurnEnd::Done,
                ..
            })
        ));
        assert_eq!(session.violations(), []);
    }

    /// An interrupt no recording made is answered as the program answers one: the turn ends
    /// interrupted, and what is said next plays `afterwards`.
    #[test]
    fn an_interrupt_no_recording_made_is_answered_in_the_dialect() {
        let session = demo();
        session.say(DEMO_PROMPT.to_owned());
        until(&session, |e| matches!(e, AgentEvent::ItemStarted { .. }));
        session.send(Command::Interrupt);
        let seen = until(&session, |e| matches!(e, AgentEvent::TurnEnded { .. }));
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnEnded {
                end: TurnEnd::Interrupted,
                ..
            })
        ));
        session.say("And now?".to_owned());
        let seen = until(&session, |e| matches!(e, AgentEvent::TurnEnded { .. }));
        assert!(seen.iter().any(|event| matches!(
            event,
            AgentEvent::ItemDelta { text, .. } if text.contains("demo")
        )));
        assert_eq!(session.violations(), []);
    }

    /// The recordings agree up to where the person chooses, so the choice alone picks which
    /// plays on.
    #[test]
    fn the_recordings_part_only_where_the_person_chooses() {
        let (recordings, afterwards) = demo_recordings();
        assert_eq!(afterwards.program, "claude");
        let first = &recordings[0];
        for other in &recordings[1..] {
            let parting = first
                .entries
                .iter()
                .zip(&other.entries)
                .position(|(a, b)| a != b)
                .expect("each recording parts from the first");
            assert_eq!(
                first.entries[parting].direction,
                Direction::In,
                "they part on what Studio writes"
            );
        }
        let says_the_prompt = first.entries[0].line.contains(DEMO_PROMPT);
        assert!(
            says_the_prompt,
            "the recordings begin with the demo's prompt"
        );
    }
}
