//! Studio's local control socket (spec 055): how a program outside Studio, such as a coding agent
//! in a terminal, reads what Studio's windows show and runs the actions the registry offers agents,
//! the same actions the person runs with keys and the palette.
//!
//! - [`endpoint`]: a socket in Studio's data directory that only its owner opens, or a named
//!   pipe on Windows.
//! - [`transport`]: JSON lines on it, a fixed number of connections, a timeout per call and a
//!   cap on each answer, off Studio's main thread.
//! - [`init`]: Studio's side. The gate (`control.enabled`), the window a call names
//!   ([`resolve`]), the arguments against their schema ([`check`]), the dispatch through
//!   `registry::dispatch`, and what changed ([`changes`]).
//! - [`activity`]: the stream of the actions it ran, who asked and how each ended, which the
//!   status bar shows.
//! - [`client`]: the `omnigraph-studio` subcommands, and [`skill`]: the guide for agents.

pub mod activity;
mod app;
pub mod caller;
pub mod changes;
pub mod check;
pub mod client;
pub mod endpoint;
pub mod protocol;
pub mod resolve;
pub mod skill;
pub mod transport;

use std::sync::OnceLock;

pub use app::{answer, enabled, init, open};
use serde_json::{Value, json};
use studio_actions::registry;

/// Studio's version, as `help` reports it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The registry's revision: 12 hex digits of a digest of everything it offers agents, each
/// action's name, description, schema, effect and availability. Another build that offers
/// agents anything else has another revision, so the client tells the running Studio from the
/// binary it was started as, and an agent knows to read `actions` again.
pub fn registry_revision() -> &'static str {
    static REVISION: OnceLock<String> = OnceLock::new();
    REVISION.get_or_init(|| {
        use sha2::Digest as _;
        let described = serde_json::to_vec(&registry::offered()).unwrap_or_default();
        let digest = sha2::Sha256::digest(&described);
        digest[..6]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    })
}

/// `help`'s answer, which the control socket gives whether or not other programs may control
/// Studio: Studio's version, the registry's revision, whether other programs may control Studio
/// (and how the person lets them when they may not), the methods and the actions offered.
pub fn help(enabled: bool) -> Value {
    let actions: Vec<&str> = registry::offered().iter().map(|d| d.name).collect();
    let mut help = json!({
        "studio": VERSION,
        "registry": registry_revision(),
        "enabled": enabled,
        "methods": protocol::METHODS,
        "do": protocol::do_params(),
        "actions": actions,
    });
    if !enabled {
        help["message"] = json!(protocol::GATE_CLOSED);
    }
    help
}

#[cfg(test)]
mod tests {
    use studio_actions::registry;

    /// Actions the control socket's text may name though agents cannot run them: those the
    /// guide tells an agent to ask the person to run.
    const THE_PERSONS_TO_RUN: &[&str] = &["studio::InstallCommand"];

    /// Each Studio action `text` names (`studio::ShowLink`, `studio_node::EditText`).
    fn named_actions(text: &str) -> Vec<&str> {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
            .filter(|word| {
                word.split_once("::").is_some_and(|(namespace, name)| {
                    namespace.starts_with("studio")
                        && name.starts_with(|c: char| c.is_ascii_uppercase())
                })
            })
            .collect()
    }

    /// Every action `text` names is one agents may run, or one an agent asks the person to.
    pub(crate) fn names_only_what_it_offers(text: &str) {
        let offered: Vec<&str> = registry::offered().iter().map(|d| d.name).collect();
        for name in named_actions(text) {
            if registry::describe(name).is_none() {
                continue;
            }
            assert!(
                offered.contains(&name) || THE_PERSONS_TO_RUN.contains(&name),
                "{name} is named to a program that cannot run it: {text}"
            );
        }
    }

    /// What the control socket tells a program to run is something it may run: every action
    /// its messages and its guide name is offered to agents, but those the guide says to ask
    /// the person for. A message pointing at one of the person's actions sends an agent to
    /// `not_offered` (spec 055).
    #[test]
    fn the_control_socket_names_only_actions_it_offers() {
        let sources = [
            include_str!("app.rs"),
            include_str!("check.rs"),
            include_str!("client.rs"),
            include_str!("protocol.rs"),
            include_str!("resolve.rs"),
            include_str!("transport.rs"),
            include_str!("studio_control.rs"),
        ];
        for source in sources {
            let code = source.split("#[cfg(test)]").next().unwrap_or(source);
            names_only_what_it_offers(code);
        }
        names_only_what_it_offers(&crate::skill::skill());
        assert_eq!(
            named_actions(
                "Show it with studio::ShowListedGraph, not studio_settings::StudioSettings."
            ),
            ["studio::ShowListedGraph", "studio_settings::StudioSettings"]
        );
    }
}
