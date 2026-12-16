//! Makes a fixture of a captured recording: the one way from what Studio's recorder wrote
//! (`STUDIO_AGENT_RECORD_DIR`) to a file tests and the demo may read
//! (`agent_provider::Recording::fixture`). The home folder is written as `/home/user`; anything
//! else that may be private (a token, an email address, another home folder's path) is named by
//! entry and kind, never shown, and nothing is written until it has been edited out by hand.
//!
//!     cargo run -p agent_provider --example fixture -- <captured.ndjson> <fixture.ndjson>
//!
//! A person reads every line of the fixture before it is checked in, and that reading is what
//! makes it safe to publish: the sanitizer finds the shapes it knows, not every
//! private thing a conversation can hold.

use std::process::ExitCode;

use agent_provider::{Origin, Recording, describe};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [from, to] = args.as_slice() else {
        eprintln!("usage: fixture <captured.ndjson> <fixture.ndjson>");
        return ExitCode::FAILURE;
    };
    let text = match std::fs::read_to_string(from) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("could not read {from}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let recording = match Recording::parse(&text) {
        Ok(recording) => recording,
        Err(error) => {
            eprintln!("{from} is not a recording: {error}");
            return ExitCode::FAILURE;
        }
    };
    if recording.origin != Origin::Captured {
        eprintln!("{from} is {}, not a capture", recording.origin.name());
        return ExitCode::FAILURE;
    }
    match recording.sanitized(std::env::home_dir().as_deref()) {
        Ok(fixture) => {
            if let Err(error) = std::fs::write(to, fixture.to_text()) {
                eprintln!("could not write {to}: {error}");
                return ExitCode::FAILURE;
            }
            println!("wrote {to}; read it before checking it in");
            ExitCode::SUCCESS
        }
        Err(flagged) => {
            eprintln!(
                "not written; edit these out of {from} first: {}",
                describe(&flagged)
            );
            ExitCode::FAILURE
        }
    }
}
