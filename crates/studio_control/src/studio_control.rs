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
//! - [`client`]: the `omnigraph-studio` subcommands, and [`skill`]: the guide for agents.

mod app;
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
        "actions": actions,
    });
    if !enabled {
        help["message"] = json!(protocol::GATE_CLOSED);
    }
    help
}
