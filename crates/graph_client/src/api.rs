//! Request and response types for the Omnigraph HTTP API, contract 0.14.
//!
//! Field names and optionality follow the pinned release's document in `openapi/` (see `pinned`),
//! document of contract 0.14; the test at the bottom of this file fails if a type here and the
//! contract disagree. Add fields only as surfaces need them, and add each new type to the test.
//! A field a later release added is optional, so an answer from a `v0.14.0` server, the oldest
//! Studio supports, still decodes.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

// ---- health and graphs ----

/// `GET /healthz`.
#[derive(Debug, Clone, Deserialize)]
pub struct HealthOutput {
    pub status: String,
    pub version: String,
    /// The highest storage format the server writes. Studio reads nothing from it, so a server
    /// that stops sending it is still one Studio can use: only what Studio uses is required.
    #[serde(default)]
    pub internal_schema_version: Option<i32>,
    #[serde(default)]
    pub source_version: Option<String>,
}

/// `GET /graphs`.
#[derive(Debug, Clone, Deserialize)]
pub struct GraphListResponse {
    pub graphs: Vec<GraphInfo>,
}

/// `GET /graphs/discovery`: the graphs an identity credential (managed or OIDC) may know of,
/// with no storage or serving metadata. A static token is refused it.
#[derive(Debug, Clone, Deserialize)]
pub struct GraphDiscoveryResponse {
    pub graphs: Vec<GraphDiscoveryEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GraphDiscoveryEntry {
    pub graph_id: String,
    /// The graph's id for now: the server configures no separate display name.
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphInfo {
    pub graph_id: String,
    pub uri: String,
    pub state: GraphAvailability,
    pub read_available: bool,
    pub write_available: bool,
    pub action: GraphAvailabilityAction,
    #[serde(default)]
    pub failure: Option<GraphStartupFailure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphAvailability {
    Loading,
    Ready,
    Transitioning,
    Blocked,
    Stopping,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphAvailabilityAction {
    None,
    WaitForStartup,
    WaitForTransition,
    ApplyCorrectionOrRestart,
    WaitForRestart,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphStartupFailure {
    InvalidConfiguration,
    InvalidPolicy,
    InvalidExternalBlobPolicy,
    OpenFailed,
    InvalidStoredQueries,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

// ---- schema and snapshot ----

/// `GET /graphs/{id}/schema`.
#[derive(Debug, Clone, Deserialize)]
pub struct SchemaOutput {
    pub schema_source: String,
    /// Contract 1 sends the engine catalogue's built-in `@` types as read-only declarations. Not
    /// shown: a graph's schema is its own `schema_source`.
    #[serde(default)]
    pub catalogue_source: Option<String>,
    /// Contract 1 sends the physical spellings of the system columns (`__id`, `__src`, `__dst`).
    /// Not read: queries Studio builds use the meta-fields (`@id`), which every contract has.
    /// Kept as the server sent it, so a change of its shape cannot lose a schema.
    #[serde(default)]
    pub system_columns: Option<serde_json::Value>,
}

/// `GET /graphs/{id}/snapshot?branch=`.
#[derive(Debug, Clone, Deserialize)]
pub struct SnapshotOutput {
    pub graph_branch: String,
    /// A Lance version, `u64` on the server: the contract's `int64` is narrower than what it
    /// sends (`docs/deferred-engine-changes.md`).
    pub graph_manifest_version: u64,
    pub internal_schema_version: i32,
    pub datasets: Vec<SnapshotDatasetOutput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SnapshotDatasetOutput {
    pub entity_kind: EntityKind,
    pub type_name: String,
    pub dataset_path: String,
    /// A Lance version, `u64` on the server, as the manifest's is.
    pub published_dataset_version: u64,
    pub entity_count: i64,
    #[serde(default)]
    pub native_dataset_branch: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Node,
    Edge,
}

// ---- query and mutate ----

/// `POST /graphs/{id}/query`. Set `snapshot` to pin a read to a commit (constitution II).
#[derive(Debug, Clone, Default, Serialize)]
pub struct QueryRequest {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
}

/// `POST /graphs/{id}/queries/{name}`: runs the stored query the path names. Only its inputs
/// travel; the query's text stays on the server. `branch` and `snapshot` are exclusive.
#[derive(Debug, Clone, Default, Serialize)]
pub struct InvokeStoredQueryRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    /// The kind the caller expects; the server refuses (400) a stored query of the other kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect_mutation: Option<bool>,
}

/// `GET /graphs/{id}/queries`: the graph's stored queries, each with typed parameters.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct QueriesCatalogOutput {
    #[serde(default)]
    pub queries: Vec<QueryCatalogEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct QueryCatalogEntry {
    /// The registry name, and the last segment of the invoke route.
    pub name: String,
    #[serde(default)]
    pub tool_name: Option<String>,
    /// From the query's `@description(…)`.
    #[serde(default)]
    pub description: Option<String>,
    /// From the query's `@instruction(…)`.
    #[serde(default)]
    pub instruction: Option<String>,
    /// The stored query changes data.
    #[serde(default)]
    pub mutation: bool,
    #[serde(default)]
    pub params: Vec<ParamDescriptor>,
    /// The graph's declaration of the node type whose key each parameter takes, by the
    /// parameter's exact bare name (E68). A release that does not declare it sends nothing, which
    /// is no declaration of any parameter.
    #[serde(default, deserialize_with = "declared_nodes")]
    pub param_nodes: BTreeMap<String, DeclaredNode>,
    /// The graph's declaration of the node type whose key each returned column holds, by the
    /// column's exact name, an alias included (E68).
    #[serde(default, deserialize_with = "declared_nodes")]
    pub row_nodes: BTreeMap<String, DeclaredNode>,
}

/// What the catalog declares for one parameter or column (E68): a node type, or a declaration
/// Studio cannot read (a value that is not a non-empty string). An unreadable declaration is
/// still a declaration: it is never taken for none, so the field is not linked by another
/// source's word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclaredNode {
    Type(String),
    Unreadable,
}

/// Reads a `{name: type}` map tolerantly: a map that is not an object declares nothing, and a
/// value that is not a non-empty string is [`DeclaredNode::Unreadable`] rather than an error that
/// would lose the whole catalog.
fn declared_nodes<'de, D>(deserializer: D) -> Result<BTreeMap<String, DeclaredNode>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    let Some(Value::Object(map)) = value else {
        return Ok(BTreeMap::new());
    };
    Ok(map
        .into_iter()
        .map(|(name, declared)| {
            let declared = match declared {
                Value::String(type_name) if !type_name.is_empty() => DeclaredNode::Type(type_name),
                _ => DeclaredNode::Unreadable,
            };
            (name, declared)
        })
        .collect())
}

impl QueryCatalogEntry {
    /// The query's name in words, for a person who never sees its code (spec 060):
    /// `outstanding_tasks` → "Outstanding tasks". The technical name stays the identity; this
    /// is only how it is read.
    pub fn title(&self) -> String {
        humanize(&self.name)
    }
}

/// A technical name in words: `close_task` → "Close task", `addMember` → "Add member",
/// `link-blocks` → "Link blocks". Underscores, hyphens and spaces separate words, and so does
/// a capital after a lower-case letter or digit; a run of capitals stays one word (`HTTPRoute`
/// → "HTTP route"). The first letter is a capital and the rest is as written, so an acronym
/// keeps its case.
pub fn humanize(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    for (at, &ch) in chars.iter().enumerate() {
        if matches!(ch, '_' | '-' | ' ') {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        let before = at.checked_sub(1).map(|b| chars[b]);
        let after = chars.get(at + 1).copied();
        let starts_word = ch.is_uppercase()
            && !word.is_empty()
            && (before.is_some_and(|b| b.is_lowercase() || b.is_ascii_digit())
                || (before.is_some_and(char::is_uppercase)
                    && after.is_some_and(char::is_lowercase)));
        if starts_word {
            words.push(std::mem::take(&mut word));
        }
        word.push(ch);
    }
    if !word.is_empty() {
        words.push(word);
    }
    // Words that are not all capitals read in lower case after the first.
    let mut text = String::new();
    for (at, word) in words.iter().enumerate() {
        if at > 0 {
            text.push(' ');
        }
        let all_capitals = word.chars().count() > 1 && word.chars().all(char::is_uppercase);
        let word = if all_capitals {
            word.clone()
        } else {
            word.to_lowercase()
        };
        if at == 0 {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                text.extend(first.to_uppercase());
                text.push_str(chars.as_str());
            }
        } else {
            text.push_str(&word);
        }
    }
    text
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ParamDescriptor {
    pub name: String,
    pub kind: ParamKind,
    /// The element kind of a `list`.
    #[serde(default)]
    pub item_kind: Option<ParamKind>,
    /// The dimension of a `vector`.
    #[serde(default)]
    pub vector_dim: Option<u32>,
    /// The parameter may be left out.
    #[serde(default)]
    pub nullable: bool,
}

impl ParamDescriptor {
    /// The parameter's name in words ([`humanize`]).
    pub fn label(&self) -> String {
        humanize(&self.name)
    }

    /// What a person types or picks for it, in words: a whole number, a date, yes or no.
    pub fn expects(&self) -> &'static str {
        match self.kind {
            ParamKind::String => "text",
            ParamKind::Bool => "true or false",
            ParamKind::Int | ParamKind::BigInt => "a whole number",
            ParamKind::Float => "a number",
            ParamKind::Date => "a date, like 2026-12-31",
            ParamKind::DateTime => "a date and time, like 2026-12-31T09:00:00Z",
            ParamKind::List => "a list, items separated by commas",
            ParamKind::Blob | ParamKind::Vector | ParamKind::Other => "a value",
        }
    }
}

/// A stored-query parameter's kind, as the catalog names it. One Studio does not know
/// is `Other`: its value is sent as text, for the server to read or refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    String,
    Bool,
    Int,
    #[serde(rename = "bigint")]
    BigInt,
    Float,
    Date,
    #[serde(rename = "datetime")]
    DateTime,
    Blob,
    Vector,
    List,
    #[serde(other)]
    Other,
}

/// The response of `POST /query`. Rows are JSON objects; a null cell's key is omitted.
#[derive(Debug, Clone, Deserialize)]
pub struct ReadOutput {
    pub query_name: String,
    pub target: ReadTargetOutput,
    pub row_count: i64,
    #[serde(default)]
    pub columns: Vec<String>,
    /// Shared: an answer kept for its commit is handed to every reader that asks again, and a
    /// copy is made only by one that takes the rows for its own (`Arc::unwrap_or_clone`).
    #[serde(deserialize_with = "shared_value")]
    pub rows: Arc<Value>,
    #[serde(default)]
    pub graph_commit_id: Option<String>,
    /// Where a paged statement read (`branch diff`) stands; `None` for every other answer.
    #[serde(default)]
    pub page: Option<ReadPageOutput>,
    /// How a read ordered by a search (`nearest`, `bm25`, `rrf`) ranked its rows; `None` for
    /// any other order, and from a server before Omnigraph 0.15.0. Decoded, not yet shown.
    #[serde(default)]
    pub ranking: Option<RankingOutput>,
}

impl ReadOutput {
    /// Whether the server says another page follows: the rows held are then a page of the
    /// answer, never the whole of it, whatever `row_count` says.
    pub fn has_more_pages(&self) -> bool {
        self.page
            .as_ref()
            .is_some_and(|page| page.next_page_token.is_some())
    }
}

/// The ranking a read ordered its rows by (Omnigraph 0.15.0 and later).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RankingOutput {
    /// The search function the leading `order` key names.
    pub by: SearchFunction,
    /// Whether a smaller score ranks first (a `nearest` distance) or a larger one.
    pub order: RankOrder,
    /// Whether no row the search admitted and did not return outranks a returned one: `false`
    /// when a nearer row may exist.
    pub exhaustive: bool,
    /// The returned columns that hold the ranking's own score, in return order.
    pub score_columns: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchFunction {
    Nearest,
    Bm25,
    Rrf,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RankOrder {
    Ascending,
    Descending,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

/// A `branch diff` answer's page: the commits it compares, and the token `after page "<token>"`
/// continues it with, which its last page has none of.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ReadPageOutput {
    #[serde(default)]
    pub from_commit_id: Option<String>,
    #[serde(default)]
    pub to_commit_id: Option<String>,
    /// The merge base, for a branch's diff since it.
    #[serde(default)]
    pub base_commit_id: Option<String>,
    #[serde(default)]
    pub next_page_token: Option<String>,
}

/// A JSON value read once and shared.
fn shared_value<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<Value>, D::Error> {
    Value::deserialize(deserializer).map(Arc::new)
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReadTargetOutput {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub snapshot: Option<String>,
}

impl ReadOutput {
    /// The answer of no rows to `query_name` at `commit`, for a read its reader knows holds
    /// none without asking.
    pub fn empty(query_name: &str, commit: String) -> Self {
        Self {
            query_name: query_name.to_owned(),
            target: ReadTargetOutput {
                branch: None,
                snapshot: Some(commit.clone()),
            },
            row_count: 0,
            columns: Vec::new(),
            rows: Arc::new(Value::Array(Vec::new())),
            graph_commit_id: Some(commit),
            page: None,
            ranking: None,
        }
    }
}

/// `POST /graphs/{id}/mutate` and `/mutate/if-graph-commit`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ChangeRequest {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// A write's result. `commit` is `None` when the mutation changed nothing.
#[derive(Debug, Clone, Deserialize)]
pub struct ChangeOutput {
    pub branch: String,
    pub query_name: String,
    pub affected_nodes: i64,
    pub affected_edges: i64,
    pub commit: Option<CommitOutput>,
    #[serde(default)]
    pub actor_id: Option<String>,
    /// Present for branch statements; kept raw until a surface needs it.
    #[serde(default)]
    pub outcome: Option<Value>,
}

// ---- branches and commits ----

/// `GET /graphs/{id}/branches`.
#[derive(Debug, Clone, Deserialize)]
pub struct BranchListOutput {
    pub branches: Vec<String>,
    /// Each readable branch's head and start, sent only for `detailed=true` (Omnigraph 0.15.0
    /// and later), which Studio does not ask for yet.
    #[serde(default)]
    pub details: Option<Vec<BranchDetailOutput>>,
}

/// One live branch as `GET /branches?detailed=true` reports it. The optional fields are absent
/// on `main`.
#[derive(Debug, Clone, Deserialize)]
pub struct BranchDetailOutput {
    pub name: String,
    /// The commit a read of the branch sees.
    pub head: CommitOutput,
    /// When the head last moved, in Unix epoch microseconds.
    pub updated_at: i64,
    /// When the branch was created, in Unix epoch microseconds recorded to the second.
    #[serde(default)]
    pub created_at: Option<i64>,
    /// The branch this one started from, as it was named then.
    #[serde(default)]
    pub from: Option<String>,
    /// The commit the branch started at; a later merge does not move it.
    #[serde(default)]
    pub from_commit_id: Option<String>,
    /// The branch's current writer epoch, `u64` on the server (Omnigraph 0.18.0 and later). Not
    /// read yet.
    #[serde(default)]
    pub writer_epoch: Option<u64>,
    /// Whether the answering process holds that epoch (Omnigraph 0.18.0 and later). Not read
    /// yet.
    #[serde(default)]
    pub held: Option<bool>,
}

/// `POST /graphs/{id}/branches`: the new branch starts at `from`'s head, or at the published
/// commit `from_commit` names; never both.
#[derive(Debug, Clone, Serialize)]
pub struct BranchCreateRequest {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_commit: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BranchCreateOutput {
    pub uri: String,
    /// The branch the new one started from; for a commit start, the branch that wrote it.
    pub from: String,
    pub name: String,
    /// The commit the new branch starts at.
    pub from_commit_id: String,
    #[serde(default)]
    pub actor_id: Option<String>,
}

/// `DELETE /graphs/{id}/branches/{branch}`: the receipt of a branch deletion.
#[derive(Debug, Clone, Deserialize)]
pub struct BranchDeleteOutput {
    /// The graph's URI, as the server names it.
    pub uri: String,
    /// The branch deleted, as the request's path named it.
    pub name: String,
    #[serde(default)]
    pub actor_id: Option<String>,
}

/// A branch create refused at the commit `from_commit` named (409, or 410 for `not_retained`
/// up to Omnigraph 0.17.1); nothing was created.
#[derive(Debug, Clone, Deserialize)]
pub struct BranchStartRefusalOutput {
    pub reason: BranchStartRefusalReason,
    pub graph_commit_id: String,
    /// For `branch_deleted`, the branch that wrote the commit.
    #[serde(default)]
    pub branch: Option<String>,
    /// For `not_retained`, the type whose stored version cleanup reclaimed (Omnigraph 0.17.1
    /// and earlier).
    #[serde(default)]
    pub type_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchStartRefusalReason {
    /// Cleanup reclaimed a version the commit names (Omnigraph 0.17.1 and earlier; 0.18.0
    /// answers [`ErrorCode::SnapshotReleased`] instead).
    NotRetained,
    /// The schema changed since the commit.
    SchemaChanged,
    /// The commit predates the graph's storage format.
    EarlierStorageFormat,
    /// The branch that wrote the commit was deleted.
    BranchDeleted,
    UnpublishedCommit,
    UnattachedSnapshot,
    Unknown,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

/// A commit's changes the server cannot compare with its parent's (409); nothing was read. It
/// is an error's [`ErrorOutput::change_diff_refusal`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChangeDiffRefusalOutput {
    pub reason: ChangeDiffRefusalReason,
    pub graph_commit_id: String,
    /// For `schema_boundary`, the type at the boundary.
    #[serde(default)]
    pub type_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeDiffRefusalReason {
    /// The commit has no first parent: the graph's first commit.
    ParentlessCommit,
    /// The commit and its parent are on either side of a schema change the server cannot
    /// compare across.
    SchemaBoundary,
    Unknown,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

// ---- access ----

/// `GET /graphs/{id}/access`: what the caller's own credential may do on one graph, by its
/// installed policy.
#[derive(Debug, Clone, Deserialize)]
pub struct AccessOutput {
    pub graph_id: String,
    /// The actor the credential resolves to; none on a server without authentication.
    #[serde(default)]
    pub actor_id: Option<String>,
    /// Actions allowed with no branch named: the graph-scoped ones, and those a single rule
    /// allows on every branch. An action allowed on every branch only by two rules together
    /// is missing here; `actions` for a branch has it.
    pub graph_wide: Vec<AccessAction>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub target_branch: Option<String>,
    /// With `branch`, the actions allowed on it (with `target_branch`, also `branch_create`
    /// and `branch_merge` from it into that one). Empty without `branch`.
    pub actions: Vec<AccessAction>,
    /// The OAuth client a verified OIDC access token was issued to (Omnigraph 0.15.0 and
    /// later); the actor stays the person's. Text the client chose, so shown escaped if ever.
    #[serde(default)]
    pub client_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessAction {
    Read,
    Export,
    Change,
    SchemaApply,
    BranchCreate,
    BranchDelete,
    BranchMerge,
    CommitPublish,
    CommitDrop,
    InvokeQuery,
    /// Maintenance (Omnigraph 0.16.0 and later).
    Maintain,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

/// `POST /graphs/{id}/branches/merge`.
#[derive(Debug, Clone, Serialize)]
pub struct BranchMergeRequest {
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub delete_branch: bool,
    /// Classify and validate only: the outcome the merge would have now, or its conflicts, with
    /// nothing written. The server reads both branches without the merge's write gate.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
}

/// `GET /graphs/{id}/branches/merge-base`: the commit a merge of `source` into `target` would
/// classify against, and both branches' heads.
#[derive(Debug, Clone, Deserialize)]
pub struct MergeBaseOutput {
    pub merge_base: CommitOutput,
    pub source: String,
    pub source_commit_id: String,
    pub target: String,
    pub target_commit_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BranchMergeOutput {
    pub source: String,
    pub target: String,
    pub outcome: BranchMergeOutcome,
    pub commit: Option<CommitOutput>,
    #[serde(default)]
    pub actor_id: Option<String>,
    #[serde(default)]
    pub branch_deleted: Option<bool>,
    #[serde(default)]
    pub branch_delete_error_details: Option<ErrorOutput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchMergeOutcome {
    AlreadyUpToDate,
    FastForward,
    Merged,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

/// `GET /graphs/{id}/commits?branch=`: the whole history, or with `limit` or `page_token` a
/// page of it.
#[derive(Debug, Clone, Deserialize)]
pub struct CommitListOutput {
    pub commits: Vec<CommitOutput>,
    /// The head a paged listing resolved: later pages answer for its history.
    #[serde(default)]
    pub head_commit_id: Option<String>,
    /// Where a paged listing goes on, sent back as `page_token`; none on its last page and on
    /// a whole history.
    #[serde(default)]
    pub next_page_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommitOutput {
    pub graph_commit_id: String,
    /// The `__manifest` version holding the commit, `u64` on the server. An unpublished commit
    /// or an unattached snapshot is held in a detached version, which Lance numbers with the
    /// high bit set: past `i64::MAX`.
    pub graph_manifest_version: u64,
    /// Unix microseconds.
    pub created_at: i64,
    /// The branch the commit was published on, `None` for main, as the server records it: a
    /// commit keeps the branch that wrote it, so a branch's first-parent chain lists its own
    /// commits, then those of the branch it forked from. A held commit names the branch it was
    /// written on, which it is not on.
    #[serde(default)]
    pub graph_branch: Option<String>,
    #[serde(default)]
    pub parent_commit_id: Option<String>,
    #[serde(default)]
    pub merged_parent_commit_id: Option<String>,
    #[serde(default)]
    pub actor_id: Option<String>,
    pub kind: CommitKind,
    /// Contract 1 sends it too: always `kind == published`. Studio reads `kind`, which every
    /// contract sends, and never this.
    #[serde(default)]
    pub published: Option<bool>,
}

/// Which kind of commit a commit is (`CommitKindOutput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitKind {
    /// A commit of a branch's history.
    Published,
    /// A proposal written `as commit`, awaiting `commit publish`.
    Unpublished,
    /// An unattached snapshot, written `as unattached branch`, which never publishes.
    Unattached,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

// ---- changes ----

/// `GET /graphs/{id}/changes` (one page).
#[derive(Debug, Clone, Deserialize)]
pub struct ChangeFeedOutput {
    pub blocks: Vec<ChangeBlockOutput>,
    #[serde(default)]
    pub next_page_token: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub caught_up: Option<bool>,
}

/// `GET /graphs/{id}/diff` (one page): the net entity changes between two commits, with no
/// cause, since a range has no single author.
#[derive(Debug, Clone, Deserialize)]
pub struct DiffOutput {
    pub from_commit_id: String,
    pub to_commit_id: String,
    /// Shared, as [`CommitChanges::changes`] is: a page kept for its two commits is handed to
    /// every reader that asks again, and a copy is made only by one that takes the changes
    /// for its own (`Arc::unwrap_or_clone`).
    #[serde(deserialize_with = "shared_changes")]
    pub changes: Arc<Vec<EntityChangeOutput>>,
    #[serde(default)]
    pub next_page_token: Option<String>,
}

/// `GET /graphs/{id}/commits/{commit_id}/changes` (one page, `CommitChangesOutput`): a commit's
/// entity changes against its first parent, with the commit as their cause.
#[derive(Debug, Clone, Deserialize)]
pub struct CommitChanges {
    pub cause: ChangeCauseOutput,
    /// Shared, as `ReadOutput.rows` is: a page kept for its commit is handed to every reader
    /// that asks again, and a copy is made only by one that takes the changes for its own
    /// (`Arc::unwrap_or_clone`).
    #[serde(deserialize_with = "shared_changes")]
    pub changes: Arc<Vec<EntityChangeOutput>>,
    #[serde(default)]
    pub next_page_token: Option<String>,
}

/// A page's changes read once and shared.
fn shared_changes<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Arc<Vec<EntityChangeOutput>>, D::Error> {
    Vec::deserialize(deserializer).map(Arc::new)
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChangeBlockOutput {
    pub cause: ChangeCauseOutput,
    pub changes: Vec<EntityChangeOutput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChangeCauseOutput {
    pub graph_commit_id: String,
    pub authored_branch: String,
    /// Unix microseconds.
    pub authored_at: i64,
    #[serde(default)]
    pub parent_commit_id: Option<String>,
    #[serde(default)]
    pub merged_parent_commit_id: Option<String>,
    #[serde(default)]
    pub actor_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EntityChangeOutput {
    pub kind: EntityKind,
    #[serde(rename = "type")]
    pub entity_type: ChangeTypeOutput,
    pub id: String,
    pub op: ChangeOp,
    #[serde(default)]
    pub before: Option<ChangeImageOutput>,
    #[serde(default)]
    pub after: Option<ChangeImageOutput>,
}

/// A type in a change: `id` is opaque and stable across renames; `name` is the current name.
#[derive(Debug, Clone, Deserialize)]
pub struct ChangeTypeOutput {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOp {
    Insert,
    Update,
    Delete,
    /// An operation a newer server names: the change still decodes, read by its images.
    #[serde(other)]
    Other,
}

/// An entity's properties at one side of a change. A null keeps its key; an absent key means
/// the property was outside that commit's schema. `endpoints` is present for edges only.
#[derive(Debug, Clone, Deserialize)]
pub struct ChangeImageOutput {
    pub properties: serde_json::Map<String, Value>,
    #[serde(default)]
    pub endpoints: Option<Value>,
}

// ---- Blob writes ----

/// The largest body `PUT /graphs/{id}/blob` takes, inclusive: 32 MiB, the most any server
/// stores in one value. A server configured for less refuses a larger body with 413.
pub const BLOB_PUT_MAX: u64 = 32 * 1024 * 1024;

/// `PUT`/`DELETE /graphs/{id}/blob`: the receipt of a Blob put or clear. A put leaves managed
/// bytes, with their `size` and `etag`; a clear leaves null, with neither. The `etag` is the
/// one a read at `commit` reports.
#[derive(Debug, Clone, Deserialize)]
pub struct BlobWriteOutput {
    pub selector: BlobSelectorOutput,
    /// The branch the write published to.
    pub branch: String,
    pub kind: BlobWriteState,
    /// The write's own publication; `None` only for a clear of a cell that was already null,
    /// which publishes nothing.
    pub commit: Option<CommitOutput>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub actor_id: Option<String>,
}

/// The cell a Blob write named.
#[derive(Debug, Clone, Deserialize)]
pub struct BlobSelectorOutput {
    pub entity: EntityKind,
    #[serde(rename = "type")]
    pub type_name: String,
    pub id: String,
    pub property: String,
}

/// What a Blob write left its cell holding (`BlobWriteStateOutput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobWriteState {
    Managed,
    Null,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

/// A Blob write's `If-Match` did not hold for its cell (HTTP 412), and the write changed
/// nothing. `current_etag` is the cell's validator when it holds a managed value; a null or
/// external value has none.
#[derive(Debug, Clone, Deserialize)]
pub struct BlobPreconditionFailureOutput {
    #[serde(default)]
    pub current_etag: Option<String>,
}

// ---- errors ----

/// Every refusal's body. Typed details are added as surfaces need them; the rest stay in
/// `other` so nothing the server sent is lost. `Default` is an empty body, for building one
/// field by field.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ErrorOutput {
    pub error: String,
    #[serde(default)]
    pub code: Option<ErrorCode>,
    /// The code as the server wrote it, kept when [`Self::code`] is [`ErrorCode::Other`]: a
    /// code this build does not know is still named in what the person sees. Set by
    /// [`Self::from_body`]; plain decoding leaves it empty.
    #[serde(skip)]
    pub unknown_code: Option<String>,
    /// What the request did and what to do next; Omnigraph 0.14.0 and later send it on every
    /// error. Without it a write's outcome is unknown ([`crate::judge_write`]).
    #[serde(default)]
    pub disposition: Option<DispositionOutput>,
    #[serde(default)]
    pub merge_conflicts: Option<Vec<MergeConflictOutput>>,
    #[serde(default)]
    pub precondition_failure: Option<PreconditionFailureOutput>,
    /// Set with a 412 when a Blob write's `If-Match` did not hold: the value changed since it
    /// was read.
    #[serde(default)]
    pub blob_precondition_failure: Option<BlobPreconditionFailureOutput>,
    /// Set when a branch could not start at the commit `from_commit` named.
    #[serde(default)]
    pub branch_start_refusal: Option<BranchStartRefusalOutput>,
    /// Set with a 409 when a commit's changes cannot be compared with its parent's: the graph's
    /// first commit, or a schema change between them.
    #[serde(default)]
    pub change_diff_refusal: Option<ChangeDiffRefusalOutput>,
    #[serde(default)]
    pub diagnostic: Option<Value>,
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
}

impl ErrorOutput {
    /// An error body read, keeping the code's own text when the code is one this build does not
    /// know ([`Self::unknown_code`]). Fails as decoding does.
    pub fn from_body(body: &[u8]) -> Result<Self, serde_json::Error> {
        let mut error: Self = serde_json::from_slice(body)?;
        if error.code == Some(ErrorCode::Other) {
            error.unknown_code = serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|value| value.get("code")?.as_str().map(str::to_owned));
        }
        Ok(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthorized,
    Forbidden,
    /// A valid OIDC token whose subject the server admits no principal for (403, Omnigraph
    /// 0.15.0 and later; 0.14 answered 401). Signing in again cannot help: the server's
    /// operator must admit the identity.
    NotAdmitted,
    BadRequest,
    ApiContractMismatch,
    NotFound,
    MethodNotAllowed,
    Conflict,
    TooManyRequests,
    ServiceUnavailable,
    GraphUnavailable,
    Internal,
    /// `commit publish` of an unattached snapshot, which never publishes.
    UnattachedCannotPublish,
    /// The credential resolves to another actor than `Omnigraph-If-Actor` named (412).
    ActorMismatch,
    /// The server cannot say whether the request's effects happened; its disposition says to
    /// reconcile (settle it by reading history, never by sending it again).
    OutcomeUnknown,
    /// A condition the request set did not hold (412): nothing was done.
    PreconditionFailed,
    /// The graph needs recovery before it takes this request.
    RecoveryRequired,
    /// An external Blob source refused or failed.
    ExternalBlobSource,
    /// The change feed no longer holds the position asked for; read a new baseline.
    ChangeFeedGap,
    /// A cleanup released the graph snapshot the request needs: a branch started at a commit,
    /// a merge, or a read or write of an old commit (410, Omnigraph 0.18.0 and later, where
    /// 0.17 answered a branch start with `branch_start_refusal` `not_retained`). Choose a
    /// retained commit or a branch head. Nothing was written.
    SnapshotReleased,
    /// The request did not arrive whole in time (408).
    RequestTimeout,
    /// A branch could not start at the commit named; see `branch_start_refusal`.
    BranchStartRefusal,
    /// The request body is larger than the server takes (413).
    PayloadTooLarge,
    /// The request body's media type is not one the route takes (415).
    UnsupportedMediaType,
    /// A Blob byte range that cannot be satisfied (416); see `blob_range`.
    RangeNotSatisfiable,
    /// The request was cancelled before it finished.
    Cancelled,
    /// The request ran out of its server-side time.
    DeadlineExceeded,
    /// The result is larger than the server returns.
    ResultTooLarge,
    /// The branch's writer epoch refused the write: another process claimed the branch, or the
    /// serving process holds no claim on it (409, Omnigraph 0.16.0 and later). Nothing was
    /// written.
    WriterFenced,
    /// `branch create` names a branch that exists, live or above or below it in the `/`
    /// hierarchy (409, Omnigraph 0.17.0 and later). Nothing was created.
    BranchExists,
    /// A read or write of a branch whose delete has begun, or a `branch create` whose source was
    /// deleted under it (409, Omnigraph 0.17.0 and later). Nothing was written.
    BranchDeleted,
    /// The branch's create wrote the branch and no tree: it refuses reads and writes until
    /// `branch delete` removes it (409, Omnigraph 0.17.0 and later). Nothing was written.
    BranchNotReady,
    /// A file the write staged was collected, or is old enough that a cleanup may collect it,
    /// before the write could publish (409, Omnigraph 0.18.0 and later). Nothing was published;
    /// the same write sent again stages new files.
    StagedObjectExpired,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

/// What a refused or failed request did and what its caller should do next, stated by the
/// server on every error since 0.14.0 (RFC #1017, "Dispositions and refusals").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct DispositionOutput {
    pub action: DispositionAction,
    pub effects: DispositionEffects,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispositionAction {
    Fix,
    Refresh,
    Retry,
    Recover,
    Reconcile,
    #[serde(other)]
    Other,
}

/// Whether the request's effects happened: none, some, or the server cannot say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispositionEffects {
    None,
    Partial,
    Unknown,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MergeConflictOutput {
    pub entity_kind: EntityKind,
    pub type_name: String,
    pub kind: MergeConflictKind,
    pub message: String,
    #[serde(default)]
    pub entity_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeConflictKind {
    DivergentInsert,
    DivergentUpdate,
    DeleteVsUpdate,
    OrphanEdge,
    UniqueViolation,
    CardinalityViolation,
    ValueConstraintViolation,
    /// A value a later build speaking contract 0.14 may send, so an answer still decodes.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PreconditionFailureOutput {
    pub expected: String,
    #[serde(default)]
    pub actual: Option<String>,
}

#[cfg(test)]
mod title_tests {
    use super::humanize;

    /// Spec 060: a technical name reads as words, never guessed further than its spelling.
    #[test]
    fn names_read_as_words() {
        assert_eq!(humanize("outstanding_tasks"), "Outstanding tasks");
        assert_eq!(humanize("addMember"), "Add member");
        assert_eq!(humanize("link-blocks"), "Link blocks");
        assert_eq!(humanize("HTTPRoute"), "HTTP route");
        assert_eq!(humanize("close"), "Close");
        assert_eq!(humanize("tasks_by_owner2"), "Tasks by owner2");
        assert_eq!(humanize("__"), "");
    }

    /// A list parameter's field is one line the parser reads: items separated by commas.
    #[test]
    fn a_lists_hint_is_a_single_line() {
        let list = super::ParamDescriptor {
            name: "ids".into(),
            kind: super::ParamKind::List,
            item_kind: Some(super::ParamKind::String),
            vector_dim: None,
            nullable: false,
        };
        assert_eq!(list.expects(), "a list, items separated by commas");
        assert!(!list.expects().contains("line"));
    }
}

#[cfg(test)]
mod declared_nodes_tests {
    use super::{DeclaredNode, QueriesCatalogOutput};
    use serde_json::json;

    fn decode(value: serde_json::Value) -> QueriesCatalogOutput {
        serde_json::from_value(value).expect("a catalog always decodes")
    }

    /// E68 is additive: a catalog of a release that does not declare it (every release the
    /// contract documents, `v0.14.0` to `v0.18.1`) declares nothing, and a declaring one is read
    /// by exact name, alias included.
    #[test]
    fn old_catalogs_declare_nothing_and_new_ones_declare_by_exact_name() {
        let old = decode(json!({"queries": [
            {"name": "outstanding", "params": [{"name": "slug", "kind": "string"}]}
        ]}));
        assert!(old.queries[0].param_nodes.is_empty() && old.queries[0].row_nodes.is_empty());

        let new = decode(json!({"queries": [{
            "name": "open_refs",
            "params": [{"name": "slug", "kind": "string"}],
            "param_nodes": {"slug": "Task"},
            "row_nodes": {"ref": "Task", "t.owner": "Person"},
        }]}));
        let entry = &new.queries[0];
        assert_eq!(entry.param_nodes["slug"], DeclaredNode::Type("Task".into()));
        assert_eq!(entry.row_nodes["ref"], DeclaredNode::Type("Task".into()));
        assert_eq!(
            entry.row_nodes["t.owner"],
            DeclaredNode::Type("Person".into())
        );
        assert!(!entry.param_nodes.contains_key("Slug"), "exact, not folded");
    }

    /// The catalog a real contract 1 server answered (Omnigraph's `main` at omnigraph#1813, for
    /// `queries/tasks.gq` with `@param_node` and `@row_node`; synthetic tasks) is the contract
    /// spec 064 agreed: the maps are keyed by the exact parameter name and result column
    /// (`t.slug`, and the alias `owner`), omitted when empty, and a mutation has parameters only.
    #[test]
    fn a_real_contract_1_catalog_declares_what_the_agreed_contract_reads() {
        let catalog: QueriesCatalogOutput =
            serde_json::from_str(include_str!("../tests/fixtures/contract-1-catalog.json"))
                .unwrap();
        let entry = |name: &str| catalog.queries.iter().find(|q| q.name == name).unwrap();
        let task = || DeclaredNode::Type("Task".into());
        let person = || DeclaredNode::Type("Person".into());
        let close = entry("close_task");
        assert!(close.mutation && close.row_nodes.is_empty());
        assert_eq!(close.param_nodes["slug"], task());
        let owners = entry("open_tasks_with_owners");
        assert_eq!(owners.row_nodes["t.slug"], task());
        assert_eq!(owners.row_nodes["owner"], person());
        assert!(owners.param_nodes.is_empty());
        let details = entry("task_details");
        assert_eq!(details.param_nodes["slug"], task());
        assert_eq!(details.row_nodes["t.slug"], task());
        assert_eq!(
            details.row_nodes.len(),
            1,
            "the owner column is not declared"
        );
        let plain = entry("outstanding_tasks");
        assert!(plain.param_nodes.is_empty() && plain.row_nodes.is_empty());
    }

    /// Decoding stays tolerant: a declaration that is not a type name is kept as one Studio
    /// cannot read, and a map that is no object declares nothing; neither loses the catalog.
    #[test]
    fn a_declaration_that_is_not_a_type_name_never_loses_the_catalog() {
        let catalog = decode(json!({"queries": [
            {"name": "a", "param_nodes": {"x": 3, "y": "", "z": null, "w": ["Task"]},
             "row_nodes": "Task"},
            {"name": "b", "param_nodes": null, "row_nodes": [1]},
            {"name": "c", "param_nodes": {"x": "Task"}},
        ]}));
        let a = &catalog.queries[0];
        assert_eq!(a.param_nodes.len(), 4);
        assert!(
            a.param_nodes
                .values()
                .all(|d| *d == DeclaredNode::Unreadable)
        );
        assert!(a.row_nodes.is_empty());
        let b = &catalog.queries[1];
        assert!(b.param_nodes.is_empty() && b.row_nodes.is_empty());
        assert_eq!(
            catalog.queries[2].param_nodes["x"],
            DeclaredNode::Type("Task".into())
        );
    }
}

#[cfg(test)]
mod contract_tests {
    use std::collections::BTreeSet;

    use serde_json::Value;

    /// The pinned release's document ([`crate::pinned`]).
    fn contract() -> String {
        crate::pinned::document()
    }

    /// (schema name, the fields our type declares). Fields we declare must exist in the
    /// contract or the floor's ([`named_by_the_floor`]), and every field the contract requires
    /// must be declared.
    const OBJECTS: &[(&str, &[&str])] = &[
        (
            "HealthOutput",
            &[
                "status",
                "version",
                "internal_schema_version",
                "source_version",
            ],
        ),
        ("GraphListOutput", &["graphs"]),
        (
            "MergeBaseOutput",
            &[
                "merge_base",
                "source",
                "source_commit_id",
                "target",
                "target_commit_id",
            ],
        ),
        (
            "GraphInfo",
            &[
                "graph_id",
                "uri",
                "state",
                "read_available",
                "write_available",
                "action",
                "failure",
            ],
        ),
        (
            "SchemaOutput",
            &["schema_source", "catalogue_source", "system_columns"],
        ),
        (
            "SnapshotOutput",
            &[
                "graph_branch",
                "graph_manifest_version",
                "internal_schema_version",
                "datasets",
            ],
        ),
        (
            "SnapshotDatasetOutput",
            &[
                "entity_kind",
                "type_name",
                "dataset_path",
                "published_dataset_version",
                "entity_count",
                "native_dataset_branch",
            ],
        ),
        (
            "QueryRequest",
            &["query", "name", "params", "branch", "snapshot"],
        ),
        (
            "ReadOutput",
            &[
                "query_name",
                "target",
                "row_count",
                "columns",
                "rows",
                "graph_commit_id",
                "page",
                "ranking",
            ],
        ),
        (
            "RankingOutput",
            &["by", "order", "exhaustive", "score_columns"],
        ),
        (
            "ReadPageOutput",
            &[
                "from_commit_id",
                "to_commit_id",
                "base_commit_id",
                "next_page_token",
            ],
        ),
        ("ReadTargetOutput", &["branch", "snapshot"]),
        ("ChangeRequest", &["query", "name", "params", "branch"]),
        (
            "ChangeOutput",
            &[
                "branch",
                "query_name",
                "affected_nodes",
                "affected_edges",
                "commit",
                "actor_id",
                "outcome",
            ],
        ),
        ("BranchListOutput", &["branches", "details"]),
        (
            "BranchDetailOutput",
            &[
                "name",
                "head",
                "updated_at",
                "created_at",
                "from",
                "from_commit_id",
                "writer_epoch",
                "held",
            ],
        ),
        ("BranchCreateRequest", &["name", "from", "from_commit"]),
        (
            "BranchCreateOutput",
            &["uri", "from", "name", "from_commit_id", "actor_id"],
        ),
        ("BranchDeleteOutput", &["uri", "name", "actor_id"]),
        (
            "BranchStartRefusalOutput",
            &["reason", "graph_commit_id", "branch", "type_name"],
        ),
        (
            "ChangeDiffRefusalOutput",
            &["reason", "graph_commit_id", "type_name"],
        ),
        (
            "AccessOutput",
            &[
                "graph_id",
                "actor_id",
                "graph_wide",
                "branch",
                "target_branch",
                "actions",
                "client_id",
            ],
        ),
        (
            "BranchMergeRequest",
            &["source", "target", "delete_branch", "dry_run"],
        ),
        (
            "BranchMergeOutput",
            &[
                "source",
                "target",
                "outcome",
                "commit",
                "actor_id",
                "branch_deleted",
                "branch_delete_error_details",
            ],
        ),
        ("GraphDiscoveryOutput", &["graphs"]),
        ("GraphDiscoveryEntry", &["graph_id", "display_name"]),
        (
            "CommitListOutput",
            &["commits", "head_commit_id", "next_page_token"],
        ),
        (
            "CommitOutput",
            &[
                "graph_commit_id",
                "graph_manifest_version",
                "created_at",
                "graph_branch",
                "parent_commit_id",
                "merged_parent_commit_id",
                "actor_id",
                "kind",
                "published",
            ],
        ),
        (
            "ChangeFeedOutput",
            &["blocks", "next_page_token", "cursor", "caught_up"],
        ),
        ("ChangeBlockOutput", &["cause", "changes"]),
        (
            "ChangeCauseOutput",
            &[
                "graph_commit_id",
                "authored_branch",
                "authored_at",
                "parent_commit_id",
                "merged_parent_commit_id",
                "actor_id",
            ],
        ),
        (
            "EntityChangeOutput",
            &["kind", "type", "id", "op", "before", "after"],
        ),
        ("ChangeTypeOutput", &["id", "name"]),
        ("ChangeImageOutput", &["properties", "endpoints"]),
        (
            "BlobWriteOutput",
            &[
                "selector", "branch", "kind", "commit", "size", "etag", "actor_id",
            ],
        ),
        ("BlobSelectorOutput", &["entity", "type", "id", "property"]),
        ("BlobPreconditionFailureOutput", &["current_etag"]),
        (
            "ErrorOutput",
            &[
                "error",
                "code",
                "disposition",
                "merge_conflicts",
                "precondition_failure",
                "blob_precondition_failure",
                "branch_start_refusal",
                "change_diff_refusal",
                "diagnostic",
            ],
        ),
        (
            "MergeConflictOutput",
            &["entity_kind", "type_name", "kind", "message", "entity_id"],
        ),
        ("PreconditionFailureOutput", &["expected", "actual"]),
        ("DispositionOutput", &["action", "effects"]),
        (
            "InvokeStoredQueryRequest",
            &["params", "branch", "snapshot", "expect_mutation"],
        ),
        ("QueriesCatalogOutput", &["queries"]),
        (
            "QueryCatalogEntry",
            &[
                "name",
                "tool_name",
                "description",
                "instruction",
                "mutation",
                "params",
            ],
        ),
        (
            "ParamDescriptor",
            &["name", "kind", "item_kind", "vector_dim", "nullable"],
        ),
        (
            "DiffOutput",
            &[
                "from_commit_id",
                "to_commit_id",
                "changes",
                "next_page_token",
            ],
        ),
        // Read as `CommitChanges`.
        (
            "CommitChangesOutput",
            &["cause", "changes", "next_page_token"],
        ),
    ];

    /// (schema name, the variants our enum declares, in serde's spelling).
    const ENUMS: &[(&str, &[&str])] = &[
        (
            "GraphAvailability",
            &["loading", "ready", "transitioning", "blocked", "stopping"],
        ),
        (
            "GraphAvailabilityAction",
            &[
                "none",
                "wait_for_startup",
                "wait_for_transition",
                "apply_correction_or_restart",
                "wait_for_restart",
            ],
        ),
        (
            "GraphStartupFailure",
            &[
                "invalid_configuration",
                "invalid_policy",
                "invalid_external_blob_policy",
                "open_failed",
                "invalid_stored_queries",
            ],
        ),
        ("EntityKind", &["node", "edge"]),
        ("BlobWriteState", &["managed", "null"]),
        (
            "BranchMergeOutcome",
            &["already_up_to_date", "fast_forward", "merged"],
        ),
        ("ChangeOp", &["insert", "update", "delete"]),
        ("SearchFunction", &["nearest", "bm25", "rrf"]),
        ("RankOrder", &["ascending", "descending"]),
        (
            "ErrorCode",
            &[
                "unauthorized",
                "forbidden",
                "not_admitted",
                "bad_request",
                "api_contract_mismatch",
                "not_found",
                "method_not_allowed",
                "conflict",
                "too_many_requests",
                "service_unavailable",
                "graph_unavailable",
                "internal",
                "unattached_cannot_publish",
                "actor_mismatch",
                "outcome_unknown",
                "precondition_failed",
                "recovery_required",
                "external_blob_source",
                "change_feed_gap",
                "request_timeout",
                "branch_start_refusal",
                "payload_too_large",
                "unsupported_media_type",
                "range_not_satisfiable",
                "cancelled",
                "deadline_exceeded",
                "result_too_large",
                "writer_fenced",
                "branch_exists",
                "branch_deleted",
                "branch_not_ready",
                "snapshot_released",
                "staged_object_expired",
            ],
        ),
        (
            "DispositionAction",
            &["fix", "refresh", "retry", "recover", "reconcile"],
        ),
        ("DispositionEffects", &["none", "partial", "unknown"]),
        (
            "ChangeDiffRefusalReason",
            &["parentless_commit", "schema_boundary", "unknown"],
        ),
        (
            "BranchStartRefusalReason",
            &[
                "not_retained",
                "schema_changed",
                "earlier_storage_format",
                "branch_deleted",
                "unpublished_commit",
                "unattached_snapshot",
                "unknown",
            ],
        ),
        (
            "AccessAction",
            &[
                "read",
                "export",
                "change",
                "schema_apply",
                "branch_create",
                "branch_delete",
                "branch_merge",
                "commit_publish",
                "commit_drop",
                "invoke_query",
                "maintain",
            ],
        ),
        ("CommitKind", &["published", "unpublished", "unattached"]),
        (
            "ParamKind",
            &[
                "string", "bool", "int", "bigint", "float", "date", "datetime", "blob", "vector",
                "list",
            ],
        ),
        (
            "MergeConflictKind",
            &[
                "divergent_insert",
                "divergent_update",
                "delete_vs_update",
                "orphan_edge",
                "unique_violation",
                "cardinality_violation",
                "value_constraint_violation",
            ],
        ),
    ];

    /// A document's schemas, taken out of it whole.
    fn schemas_of(mut document: Value) -> serde_json::Map<String, Value> {
        match document["components"]["schemas"].take() {
            Value::Object(schemas) => schemas,
            other => panic!("schemas is not an object: {other}"),
        }
    }

    fn schemas() -> serde_json::Map<String, Value> {
        schemas_of(serde_json::from_str(&contract()).expect("contract parses"))
    }

    /// Every contract's document Studio reads, with its name: the pinned release's (contract
    /// 0.14) and the commit that introduced contract 1.
    fn documents() -> Vec<(&'static str, serde_json::Map<String, Value>)> {
        vec![
            ("contract 0.14", schemas()),
            (
                "contract 1",
                schemas_of(crate::pinned::contract_1_document()),
            ),
        ]
    }

    /// What the floor release's document names under `schema`: its fields, or its values. A
    /// field or value a later release took back is still sent by the servers before it, so
    /// Studio still declares it, and it is checked against the floor's document instead.
    fn named_by_the_floor<'a>(
        floor: &'a serde_json::Map<String, Value>,
        schema: &str,
    ) -> BTreeSet<&'a str> {
        let Some(schema) = floor.get(schema) else {
            return BTreeSet::new();
        };
        let fields = schema["properties"]
            .as_object()
            .into_iter()
            .flat_map(|p| p.keys().map(String::as_str));
        let values = schema["enum"].as_array().into_iter().flatten();
        fields.chain(values.filter_map(Value::as_str)).collect()
    }

    #[test]
    fn object_types_match_the_contract() {
        let floor = floor_schemas();
        for (document, schemas) in documents() {
            for (name, ours) in OBJECTS {
                let schema = schemas
                    .get(*name)
                    .unwrap_or_else(|| panic!("{name} not in contract"));
                let theirs: BTreeSet<&str> = schema["properties"]
                    .as_object()
                    .unwrap_or_else(|| panic!("{name} has no properties"))
                    .keys()
                    .map(String::as_str)
                    .collect();
                let required: BTreeSet<&str> = schema["required"]
                    .as_array()
                    .map(|r| r.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let ours: BTreeSet<&str> = ours.iter().copied().collect();
                let floor = named_by_the_floor(&floor, name);
                let unknown: Vec<_> = ours
                    .difference(&theirs)
                    .filter(|field| !floor.contains(**field))
                    .collect();
                assert!(
                    unknown.is_empty(),
                    "{document}, {name}: fields not in the contract: {unknown:?}"
                );
                let missing: Vec<_> = required.difference(&ours).collect();
                assert!(
                    missing.is_empty(),
                    "{document}, {name}: required fields not declared: {missing:?}"
                );
            }
        }
    }

    #[test]
    fn enum_types_match_the_contract() {
        let floor = floor_schemas();
        for (document, schemas) in documents() {
            for (name, ours) in ENUMS {
                let schema = schemas
                    .get(*name)
                    .unwrap_or_else(|| panic!("{name} not in contract"));
                let theirs: BTreeSet<&str> = schema["enum"]
                    .as_array()
                    .unwrap_or_else(|| panic!("{name} is not an enum"))
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                let ours: BTreeSet<&str> = ours.iter().copied().collect();
                let missing: Vec<_> = theirs.difference(&ours).collect();
                assert!(
                    missing.is_empty(),
                    "{document}, {name}: variants not declared: {missing:?}"
                );
                let floor = named_by_the_floor(&floor, name);
                let unknown: Vec<_> = ours
                    .difference(&theirs)
                    .filter(|value| !floor.contains(**value))
                    .collect();
                assert!(
                    unknown.is_empty(),
                    "{document}, {name}: variants not in the contract: {unknown:?}"
                );
            }
        }
    }

    fn floor_schemas() -> serde_json::Map<String, Value> {
        schemas_of(crate::pinned::floor_document())
    }

    /// The oldest supported server (`v0.14.0`) still sends what Studio reads: every field its
    /// document requires of an object Studio declares is declared (so a type Studio requires of
    /// it is not missing), and every value of an enum Studio declares is one it names.
    /// What a later release added is read as optional (the tests above).
    #[test]
    fn what_the_floor_release_sends_is_read() {
        let schemas = floor_schemas();
        for (name, ours) in OBJECTS {
            let Some(schema) = schemas.get(*name) else {
                continue; // added after the floor
            };
            let required: BTreeSet<&str> = schema["required"]
                .as_array()
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let ours: BTreeSet<&str> = ours.iter().copied().collect();
            let missing: Vec<_> = required.difference(&ours).collect();
            assert!(missing.is_empty(), "{name}: the floor requires {missing:?}");
        }
        for (name, ours) in ENUMS {
            let Some(values) = schemas.get(*name).and_then(|s| s["enum"].as_array()) else {
                continue;
            };
            let ours: BTreeSet<&str> = ours.iter().copied().collect();
            let theirs: BTreeSet<&str> = values.iter().filter_map(Value::as_str).collect();
            let missing: Vec<_> = theirs.difference(&ours).collect();
            assert!(missing.is_empty(), "{name}: the floor sends {missing:?}");
        }
    }

    /// A writer epoch is read in the server's whole range, and an answer from a release before
    /// 0.18.0, which sends none, still decodes.
    #[test]
    fn a_branch_detail_reads_any_writer_epoch_or_none() {
        use super::BranchDetailOutput;
        let head = r#""head":{"graph_commit_id":"c1","graph_manifest_version":1,"kind":"published","created_at":0}"#;
        let detail: BranchDetailOutput = serde_json::from_str(&format!(
            r#"{{"name":"f",{head},"updated_at":0,"writer_epoch":{},"held":true}}"#,
            u64::MAX
        ))
        .unwrap();
        assert_eq!(
            (detail.writer_epoch, detail.held),
            (Some(u64::MAX), Some(true))
        );
        let older: BranchDetailOutput =
            serde_json::from_str(&format!(r#"{{"name":"f",{head},"updated_at":0}}"#)).unwrap();
        assert_eq!((older.writer_epoch, older.held), (None, None));
    }

    /// Only what Studio uses of a health answer is required: a server that stops sending the
    /// storage format is still read, and one that stops sending its version is not.
    #[test]
    fn a_health_answer_needs_only_what_studio_uses() {
        use super::HealthOutput;
        let health: HealthOutput =
            serde_json::from_str(r#"{"status":"ok","version":"0.18.0"}"#).unwrap();
        assert_eq!(health.internal_schema_version, None);
        assert!(serde_json::from_str::<HealthOutput>(r#"{"status":"ok"}"#).is_err());
    }

    /// An unknown error code is named in the refusal's text, from a read and from a write, as
    /// the server wrote it; a known one is not repeated.
    #[test]
    fn an_unknown_error_code_is_named() {
        use super::{ErrorCode, ErrorOutput};
        let error =
            ErrorOutput::from_body(br#"{"error":"slow down","code":"brand_new_code"}"#).unwrap();
        assert_eq!(error.code, Some(ErrorCode::Other));
        assert_eq!(error.unknown_code.as_deref(), Some("brand_new_code"));
        let known = ErrorOutput::from_body(br#"{"error":"no","code":"forbidden"}"#).unwrap();
        assert_eq!(
            (known.code, known.unknown_code),
            (Some(ErrorCode::Forbidden), None)
        );
    }

    /// A value a newer server sends decodes as `Other`, so its answer is still read: an error
    /// with a new code is still a refusal, with its message.
    #[test]
    fn a_value_this_build_does_not_know_still_decodes() {
        use super::{ErrorCode, ErrorOutput, GraphAvailability};
        let error: ErrorOutput =
            serde_json::from_str(r#"{"error":"slow down","code":"brand_new_code"}"#).unwrap();
        assert_eq!(error.code, Some(ErrorCode::Other));
        assert_eq!(error.error, "slow down");
        let state: GraphAvailability = serde_json::from_str(r#""draining""#).unwrap();
        assert_eq!(state, GraphAvailability::Other);
        let op: super::ChangeOp = serde_json::from_str(r#""upsert""#).unwrap();
        assert_eq!(op, super::ChangeOp::Other);
    }

    /// An answer from a `v0.14.0` server, without the fields 0.15 added, still decodes, and
    /// one from `v0.15.0` decodes with them: a read's ranking, a detailed branch list, the OAuth
    /// client on an access answer, and the `not_admitted` code.
    #[test]
    fn answers_of_both_releases_decode() {
        use super::{
            AccessOutput, BranchListOutput, ErrorCode, ErrorOutput, RankOrder, RankingOutput,
            ReadOutput, SearchFunction,
        };
        // 0.14.0.
        let read: ReadOutput = serde_json::from_str(
            r#"{"query_name":"near","target":{"branch":"main"},"row_count":0,"columns":["id"],"rows":[]}"#,
        )
        .unwrap();
        assert_eq!(read.ranking, None);
        let branches: BranchListOutput =
            serde_json::from_str(r#"{"branches":["feature","main"]}"#).unwrap();
        assert!(branches.details.is_none());
        let access: AccessOutput = serde_json::from_str(
            r#"{"graph_id":"g","actor_id":"act-ada","graph_wide":["read"],"actions":[]}"#,
        )
        .unwrap();
        assert_eq!(access.client_id, None);
        let refused: ErrorOutput = serde_json::from_str(
            r#"{"error":"token expired","code":"unauthorized","disposition":{"action":"fix","effects":"none"}}"#,
        )
        .unwrap();
        assert_eq!(refused.code, Some(ErrorCode::Unauthorized));

        // 0.15.0.
        let read: ReadOutput = serde_json::from_str(
            r#"{"query_name":"near","target":{"branch":"main"},"row_count":0,"columns":["id","d"],"rows":[],
                "ranking":{"by":"nearest","order":"ascending","exhaustive":false,"score_columns":["d"]}}"#,
        )
        .unwrap();
        assert_eq!(
            read.ranking,
            Some(RankingOutput {
                by: SearchFunction::Nearest,
                order: RankOrder::Ascending,
                exhaustive: false,
                score_columns: vec!["d".into()],
            })
        );
        let unranked: ReadOutput = serde_json::from_str(
            r#"{"query_name":"q","target":{"branch":"main"},"row_count":0,"rows":[],"ranking":null}"#,
        )
        .unwrap();
        assert_eq!(unranked.ranking, None);
        let branches: BranchListOutput = serde_json::from_value(serde_json::json!({
            "branches": ["feature", "main"],
            "details": [
                {
                    "name": "feature",
                    "head": {
                        "graph_commit_id": "c2", "graph_manifest_version": 7, "created_at": 2,
                        "graph_branch": "feature", "parent_commit_id": "c1",
                        "merged_parent_commit_id": null, "actor_id": "act-ada",
                        "published": true, "kind": "published"
                    },
                    "updated_at": 1714000000000000_i64, "created_at": 1713000000000000_i64,
                    "from": "main", "from_commit_id": "c1"
                },
                {
                    "name": "main",
                    "head": {
                        "graph_commit_id": "c1", "graph_manifest_version": 5, "created_at": 1,
                        "graph_branch": null, "parent_commit_id": null,
                        "merged_parent_commit_id": null, "actor_id": null,
                        "published": true, "kind": "published"
                    },
                    "updated_at": 1713000000000000_i64
                }
            ]
        }))
        .unwrap();
        let details = branches.details.unwrap();
        assert_eq!(details[0].from.as_deref(), Some("main"));
        assert_eq!(details[0].head.graph_commit_id, "c2");
        assert_eq!(details[1].created_at, None);
        let access: AccessOutput = serde_json::from_str(
            r#"{"graph_id":"g","actor_id":"act-ada","graph_wide":["read"],"actions":[],"client_id":"studio"}"#,
        )
        .unwrap();
        assert_eq!(access.client_id.as_deref(), Some("studio"));
        let not_admitted: ErrorOutput = serde_json::from_str(
            r#"{"error":"identity not admitted","code":"not_admitted","disposition":{"action":"fix","effects":"none"}}"#,
        )
        .unwrap();
        assert_eq!(not_admitted.code, Some(ErrorCode::NotAdmitted));
        // A search function or order a later build adds still decodes.
        let later: RankingOutput = serde_json::from_str(
            r#"{"by":"hybrid","order":"sideways","exhaustive":true,"score_columns":[]}"#,
        )
        .unwrap();
        assert_eq!(
            (later.by, later.order),
            (SearchFunction::Other, RankOrder::Other)
        );
    }

    /// A commit held in a detached `__manifest` version decodes: Lance sets the high bit of a
    /// detached version, so it is past `i64::MAX`, as the server answers a write `as commit`.
    /// A snapshot's versions are as wide.
    #[test]
    fn a_detached_manifest_version_decodes() {
        use super::{CommitKind, CommitOutput, SnapshotOutput};
        let detached: u64 = 10_415_222_161_995_537_841;
        assert!(detached > i64::MAX as u64);
        let commit: CommitOutput = serde_json::from_value(serde_json::json!({
            "graph_commit_id": "01JPROPOSAL", "graph_branch": null,
            "graph_manifest_version": detached, "parent_commit_id": "c1",
            "merged_parent_commit_id": null, "actor_id": "act-dev", "created_at": 0,
            "published": false, "kind": "unpublished", "root_commit_id": null
        }))
        .unwrap();
        assert_eq!(commit.graph_manifest_version, detached);
        assert_eq!(commit.kind, CommitKind::Unpublished);
        let snapshot: SnapshotOutput = serde_json::from_value(serde_json::json!({
            "graph_branch": "main", "graph_manifest_version": u64::MAX,
            "internal_schema_version": 16,
            "datasets": [{
                "entity_kind": "node", "type_name": "Person", "dataset_path": "nodes/1",
                "published_dataset_version": detached, "native_dataset_branch": null,
                "entity_count": 3
            }]
        }))
        .unwrap();
        assert_eq!(snapshot.graph_manifest_version, u64::MAX);
        assert_eq!(snapshot.datasets[0].published_dataset_version, detached);
    }

    /// A `branch diff` answer says where its page stands, as `branch_diff_read_output` writes
    /// it; any other answer has no page.
    #[test]
    fn a_branch_diff_answer_carries_its_page() {
        use super::{ReadOutput, ReadPageOutput};
        let diff: ReadOutput = serde_json::from_str(
            r#"{"query_name":"branch diff","target":{"branch":null,"snapshot":null},"row_count":0,"columns":["kind","type","id","op","before","after"],"rows":[],"page":{"from_commit_id":"c1","to_commit_id":"c2","next_page_token":"t2"}}"#,
        )
        .unwrap();
        assert_eq!(
            diff.page,
            Some(ReadPageOutput {
                from_commit_id: Some("c1".into()),
                to_commit_id: Some("c2".into()),
                base_commit_id: None,
                next_page_token: Some("t2".into()),
            })
        );
        let read: ReadOutput = serde_json::from_str(
            r#"{"query_name":"q","target":{"branch":"main"},"row_count":0,"rows":[]}"#,
        )
        .unwrap();
        assert_eq!(read.page, None);
    }
}
