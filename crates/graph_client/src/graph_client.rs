//! The only crate that makes HTTP requests: the contract header, request and response types,
//! typed errors, write outcomes, change-feed paging. No GPUI.
//!
//! Layer 2 (`docs/architecture.md`). Plan: `specs/003-connections/plan.md`.
//!
//! Built on Zed's `http_client::HttpClient` (Apache-2.0): the app passes `reqwest_client`,
//! tests pass Zed's fake client. The contract is the Omnigraph document in `openapi/`
//! (MIT), copied from the release the workspace pins `omnigraph-compiler` at (`pinned`). It
//! describes contract `0.14`, which `v0.14.0` fixed; that release is the oldest server Studio
//! supports, so what a later release adds is read as optional. Contract `1` is read from
//! Omnigraph's own document at the commit that introduced it (spec 065).

pub mod api;
mod client;
#[cfg(test)]
mod pinned;

pub use api::{CommitChanges, ErrorOutput};
pub use client::{
    ApiErrorSummary, BlobAt, BlobCell, BlobMeta, CHANGE_READ_TIMEOUT, Challenge, FeedAt,
    GraphClient, HistoricalGap, MergePreview, NoAnswer, PropertyThen, READ_CONCURRENCY, ReadError,
    ServerHealth, Unauthorized, is_loopback, judge_write, server_root,
};
pub use http_client::{
    AsyncBody,
    http::{HeaderMap, Method, StatusCode},
};

/// Header every protected request sends and every response echoes
/// (`omnigraph-api-types` `HTTP_API_CONTRACT_HEADER`).
pub const CONTRACT_HEADER: &str = "omnigraph-http-api";

/// An HTTP contract Studio speaks, named by the exact header value its server answers with
/// (`omnigraph-api-types` `HTTP_API_CONTRACT`).
///
/// A server speaks one contract and refuses a request that does not send exactly that value
/// (missing, repeated and alternate spellings such as `1.0` or `01` included), so a client does
/// not choose one: it reads which the server speaks from `/healthz`, a public route, before its
/// first protected request ([`GraphClient::contract`]), and sends that. A value that is not one
/// of these is a server Studio cannot read, however near it looks.
///
/// - [`Contract::V0_14`]: Omnigraph `v0.14.0` to `v0.18.1`, the releases `compat::TESTED` names.
///   Its document is `openapi/`'s.
/// - [`Contract::V1`]: the contract Omnigraph's `main` has spoken since #1796, with no release
///   yet. What it changes for Studio is in spec 065.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Contract {
    V0_14,
    V1,
}

impl Contract {
    /// Every contract Studio speaks, oldest first.
    pub const ALL: [Contract; 2] = [Contract::V0_14, Contract::V1];

    /// The header value, exactly as the server writes it.
    pub const fn header_value(self) -> &'static str {
        match self {
            Contract::V0_14 => "0.14",
            Contract::V1 => "1",
        }
    }

    /// The contract a header value names: an exact match of one in [`Contract::ALL`], never a
    /// numeric reading (`01`, `1.0`, ` 1` and `1,1` are none of them).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|contract| contract.header_value() == value)
    }
}

impl std::fmt::Display for Contract {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.header_value())
    }
}

/// Whether a response's contract header names `contract`, the one the request that drew it
/// sent. A server answers in the contract it speaks, so another value is not an answer to this
/// request.
pub fn speaks_contract(served: Option<&str>, contract: Contract) -> bool {
    served == Some(contract.header_value())
}

/// Header that binds a write to the commit it was read at.
pub const IF_GRAPH_COMMIT_HEADER: &str = "Omnigraph-If-Graph-Commit";

/// How a write ended (constitution III). A write is never retried by this crate.
// A value of this type is returned once per write and matched at once; boxing the refusal
// would only add an allocation.
#[expect(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum WriteOutcome<T> {
    /// The server published the change.
    Committed(T),
    /// The server refused the change; nothing was written.
    Refused(ApiError),
    /// Studio never sent the write: its client was retired ([`GraphClient::retire`]), the
    /// server refused the connection, or the request could not be made. A refusal in the
    /// constitution's sense (III): nothing was written, and there is nothing to settle, as with
    /// [`Self::Refused`], though no server answered.
    NotSent { reason: String },
    /// The response was lost, timed out, or lacked the contract header. Settle it by reading
    /// history, never by sending the write again.
    Unknown { reason: String },
}

/// What a server's answer to a write says of it ([`judge_write`]): an answer means the write was
/// sent, so it was made, refused, or may have been made. [`WriteOutcome`] adds the write never
/// sent.
#[expect(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum Answered<T> {
    /// The server published the change.
    Committed(T),
    /// The server refused the change; nothing was written.
    Refused(ApiError),
    /// The answer cannot say whether the change was made.
    Unknown { reason: String },
}

/// A refusal from the server: the HTTP status, the parsed `ErrorOutput` body, and what a 401
/// says of the token the write carried.
#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub body: ErrorOutput,
    /// What a 401 says of the token the write carried; `None` for any other status, and from
    /// [`judge_write`], which sees no request.
    pub unauthorized: Option<Unauthorized>,
    /// The token the write carried was replaced before its answer came: a 401 says nothing of
    /// the one held now.
    pub token_replaced: bool,
}

impl ApiError {
    /// Why the server refused the write, as a sentence: a 401's in Studio's words, which say
    /// what became of the token (every write site says it alike), any other's as the server
    /// put it.
    pub fn reason(&self) -> &str {
        match self.unauthorized {
            Some(unauthorized) => unauthorized.reason(),
            None => &self.body.error,
        }
    }
}
