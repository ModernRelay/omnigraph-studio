//! Starts an agent on this computer, sends one message and prints what comes back, as the panel
//! would receive it. For checking a provider by hand:
//!
//!     cargo run -p agent_provider --example agent_events -- claude "Say hello"
//!     cargo run -p agent_provider --example agent_events -- codex "Say hello"
//!     cargo run -p agent_provider --example agent_events -- demo "anything"

use std::sync::Arc;
use std::time::Duration;

use agent_provider::{
    AgentEvent, Command, DemoProvider, Provider, ProviderId, SessionConfig, SystemClock,
};

fn main() {
    let mut args = std::env::args().skip(1);
    let which = args.next().unwrap_or_else(|| "demo".to_owned());
    let message = args
        .next()
        .unwrap_or_else(|| "Say hello in five words.".to_owned());
    let provider: Box<dyn Provider> = match which.as_str() {
        "claude" => agent_provider::local(ProviderId::ClaudeCode),
        "codex" => agent_provider::local(ProviderId::Codex),
        _ => Box::new(DemoProvider {
            clock: Arc::new(SystemClock),
        }),
    };
    let session = match provider.start(SessionConfig {
        access: agent_provider::Access::Ask,
        resume: None,
        model: None,
        effort: None,
        // Canonical, as the panel resolves it: an agent starts only where its folder leads.
        cwd: std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir()),
        make_cwd: false,
        context: Default::default(),
    }) {
        Ok(session) => session,
        Err(error) => {
            eprintln!("could not start: {}", error.0);
            std::process::exit(1);
        }
    };
    session.say(message);
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    while std::time::Instant::now() < deadline {
        let Ok(event) = smol::block_on(async {
            smol::future::or(
                async { session.events.recv().await.map_err(|_| ()) },
                async {
                    smol::Timer::after(Duration::from_secs(30)).await;
                    Err(())
                },
            )
            .await
        }) else {
            println!("(no event for 30 s)");
            break;
        };
        println!("{}", shown(&event));
        if matches!(
            event,
            AgentEvent::TurnEnded { .. } | AgentEvent::Exited { .. }
        ) {
            break;
        }
        if let AgentEvent::ApprovalRequested(approval) = &event {
            session.send(Command::Decide {
                approval: approval.id.clone(),
                decision: agent_provider::Decision::Deny,
            });
        }
    }
}

/// An event as a line.
fn shown(event: &AgentEvent) -> String {
    format!("{event:?}")
}
