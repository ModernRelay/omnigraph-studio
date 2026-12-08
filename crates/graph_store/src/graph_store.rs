//! GPUI entities over `graph_client`: the server registry, connections, graph sessions with
//! schema and counts, and the outcome log of every write.
//!
//! Layer 3 (`docs/architecture.md`). Plan: `specs/003-connections/plan.md`.

mod access;
pub mod carry;
mod changes;
mod compat;
mod connection;
pub mod control_plane;
mod control_token;
mod degrees;
pub mod deletes;
mod entity_groups;
mod exploration;
pub mod fixes;
pub mod graph_list;
pub mod ledger;
mod memo;
pub mod node_history;
pub mod node_search;
pub mod operator_file;
mod refusal;
mod registry;
pub mod scope;
pub mod server_token;
mod session;
pub mod sign_in;
#[cfg(any(test, feature = "test-support"))]
pub mod test_server;
pub mod token;
mod transport;

use std::sync::Arc;

use gpui::App;

pub use access::{AccessScope, Allowed};
pub use changes::{
    ChangeFold, FoldedChange, FoldedChanges, ForkSearch, NetChange, PropertyDiff,
    REVIEW_CHANGE_CAP, TypeCounts, contains_merge_of, summary_sentence,
};
pub use compat::{
    FEATURES, FLOOR, Served, ServerFeature, ServerFeatures, TESTED, legacy_capabilities,
};
pub use connection::{
    Connection, ConnectionEvent, ConnectionState, ConnectionWatch, GraphListing, HeldRefusal,
    PromptAction, ServerEntry, ServerSource, SignInPrompt,
};
pub use control_client::OrganizationSummary;
pub use control_plane::{ClusterIdentity, ClusterRead, ControlPlane, Listing, Organizations};
pub use degrees::page_counts;
pub use entity_groups::{
    EntityGroup, EntityGroups, GroupRelationship, GroupRun, GroupSection, NodeNames,
    RelationshipEntry, RelationshipLines, entity_name, relationship_words,
};
pub use exploration::*;
pub use fixes::{
    RevertUnavailable, Undo, UndoPart, UndoWrite, WriteBounds, revert_query, undo_queries,
    undo_queries_within,
};
pub use graph_client::api::{AccessAction, EntityKind};
pub use refusal::CardViolation;
pub use registry::{ConnectionRegistry, Found};

pub use session::{
    BranchStart, DraftEntry, DraftKey, FollowUp, GraphSession, HeadWatch, HeldAs, LastChange,
    Loadable, MergeEntry, MergeSent, MergeSettled, NAME_LIMIT, OutcomeEntry, OutcomeKind,
    SchemaFailure, SessionEvent, Wrote, nothing_sent, open_session, open_session_behind,
};

/// The user agent of Studio's requests.
pub(crate) const USER_AGENT: &str = concat!("Omnigraph-Studio/", env!("CARGO_PKG_VERSION"));

/// Sets up the HTTP client and loads every known server. Call once at startup. Every request
/// goes through one [`Transport`](transport::Transport), which reaches each server's origin
/// with the certificate authority its settings name.
pub fn init(cx: &mut App) {
    let transport = Arc::new(transport::Transport::new(
        Arc::new(
            reqwest_client::ReqwestClient::user_agent(USER_AGENT).expect("the HTTP client starts"),
        ),
        USER_AGENT,
    ));
    let take_authorities = {
        let transport = transport.clone();
        move |cx: &mut App| {
            let Some(settings) = cx.try_global::<studio_settings::StudioSettings>() else {
                return;
            };
            transport.set_authorities(settings.servers.iter().filter_map(|(address, server)| {
                Some((address.as_str(), server.certificate_authority.as_deref()?))
            }));
        }
    };
    take_authorities(cx);
    cx.observe_global::<studio_settings::StudioSettings>(take_authorities)
        .detach();
    let http: Arc<dyn http_client::HttpClient> = transport;
    cx.set_http_client(http.clone());
    ConnectionRegistry::init(http, cx);
}
