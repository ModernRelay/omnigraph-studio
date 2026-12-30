//! The result workspace (spec 066): what a query tab holds of the answer it shows, apart from the
//! text it was asked with.
//!
//! One model for four things that used to be loose fields of the tab:
//!
//! - **the answer** ([`Output`]): rows, a plan, a write's outcome or a failure, with the exact read
//!   that made it ([`RanFrom`]: query, values, graph and place), which nothing the person types
//!   afterwards changes;
//! - **the selection**, which is of the answer's own cells;
//! - **the presentation** ([`Presentation`]): who owns the answer and how it is arranged. A view owns
//!   the answer of its own query; every other answer is the tab's and starts plain. Arrangements
//!   are held by the query they are of, so there is no second slot for "the other one";
//! - **the execution** ([`Execution`]): nothing, a read asked for and not yet run, or a read in
//!   flight. A read is run only when asked, and an ask that no longer matches where the tab is
//!   (another graph, branch or snapshot, another view) is dropped instead of running later.
//!
//! The tab (`QueryEditor`) holds a draft, a file and a window onto this; it never reaches into
//! the answer to decide what it means. Nothing here reads a network or draws.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::{AnyWindowHandle, SharedString, Task};
use gq_language::{ResultColumn, SchemaModel};
use graph_client::api::{ErrorCode, RankingOutput, ReadOutput, ReadPageOutput};
use graph_client::{ReadError, Unauthorized};
use serde_json::{Map, Value};
use studio_settings::{Arrangement, ViewShape};
use studio_ui::projection::{Projection, Whole};
use studio_ui::short_commit_id;
use studio_workspace::InspectedNode;

use crate::results::{
    PlanItem, ResultGraph, ResultTable, ServerDiagnostic, SourceMap, WriteEffect, is_plan,
    server_diagnostic,
};
use crate::view::Prepared;

/// Where a read's rows came from, as its answer says.
/// What the inspector shows of a result's selected cell (spec 020).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Picked {
    /// The cell holds a whole node: that node, read where the rows were.
    Node(InspectedNode),
    /// The cell holds a value: its row, by its place in the result, every column in full
    /// ([`RowNote`]).
    Row(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadAt {
    Branch(String),
    Commit(String),
    /// A statement, which names its own branches: no branch or commit of the tab's. A diff's
    /// page names the commits it compared.
    Statement,
}

impl ReadAt {
    /// ` on main`, ` on commit 01JABC`, or nothing for a statement, which names its own.
    pub(crate) fn suffix(&self) -> String {
        match self {
            ReadAt::Branch(branch) => format!(" on {branch}"),
            ReadAt::Commit(commit) => format!(" on commit {}", short_commit_id(commit)),
            ReadAt::Statement => String::new(),
        }
    }
}

pub(crate) enum Output {
    /// Nothing has run yet.
    Empty,
    Running {
        label: SharedString,
    },
    /// Boxed: its table and its next page's run make it many times the others' size.
    Rows(Box<RowsOutput>),
    Plan(PlanOutput),
    Written(WriteResult),
    Failed(Failure),
}

/// A result's graph with the links it was made under.
pub(crate) type GraphCache = (GraphKey, Option<Arc<ResultGraph>>);

/// What a result's graph was made under: the key columns linked to node types, and the column
/// chosen to name the nodes of each.
#[derive(Default, PartialEq)]
pub(crate) struct GraphKey {
    pub(crate) linked: BTreeMap<usize, String>,
    pub(crate) shown_by: BTreeMap<usize, usize>,
    /// Which arrangement of the rows the graph is of: 0 for every row in the order read.
    pub(crate) arranged: u64,
}

/// The query an answer was read with, as it ran (spec 065): what a view made from the answer
/// keeps, not what the editor or the inputs hold by the time it is saved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RanFrom {
    /// The stored query it invoked by name, or `None` for a query sent as text.
    pub(crate) stored: Option<String>,
    /// The text that ran: the query's declaration with what it needs ahead of it. Empty for a
    /// stored query, which the server holds.
    pub(crate) text: String,
    pub(crate) name: Option<String>,
    /// The values sent, an empty optional one left out.
    pub(crate) params: Map<String, Value>,
    /// It was a statement, a plan, or a read of a page: not a query a view can run.
    pub(crate) statement: bool,
    /// The graph, branch and commit it was read on (spec 066): an answer is of the place it was
    /// read as much as of the query.
    pub(crate) context: ReadContext,
}

pub(crate) struct RowsOutput {
    pub(crate) label: String,
    /// What the answer was read with (spec 065).
    pub(crate) ran: RanFrom,
    pub(crate) table: ResultTable,
    /// The result's nodes and the links between those that share a row, for its tree and its
    /// canvas (spec 061): built once when the result arrived from the columns that return
    /// whole nodes, and again when the person links a key column, which is what the map in
    /// front names ([`QueryEditor::result_graph`]).
    pub(crate) graph: std::cell::RefCell<GraphCache>,
    pub(crate) widths: Vec<f32>,
    pub(crate) right_aligned: Vec<bool>,
    /// Which rows and columns are shown, in what order (spec 063): the answer arranged as the
    /// tab's view says, worked out once when the rows or the arrangement change, never in a
    /// frame. The table itself is never changed.
    pub(crate) projection: Projection,
    /// Whether the answer holds every row its question has. Filters, order and groups apply
    /// only to a whole one.
    pub(crate) whole: Whole,
    /// 0 while every row is shown in the order read; otherwise a number made for each
    /// projection, so the graph of the rows shown is made again for it.
    pub(crate) arranged: u64,
    /// What each row's cells show, made the first time the row is drawn rather than every
    /// frame it is.
    pub(crate) shown: Vec<std::cell::OnceCell<Box<[SharedString]>>>,
    pub(crate) row_count: i64,
    pub(crate) elapsed: Duration,
    pub(crate) read_at: ReadAt,
    pub(crate) commit: Option<String>,
    /// A paged read's page (`branch diff`): the commits it compares and its continuation.
    pub(crate) page: Option<ReadPageOutput>,
    /// How a read ordered by a search ranked its rows (Omnigraph 0.15); `None` for any other
    /// read, and from an earlier server, which does not say.
    pub(crate) ranking: Option<RankingOutput>,
    /// Which page this is, from 1; 0 for a read that is not paged.
    pub(crate) page_number: usize,
    /// The run that reads the next page, when the server says there is one.
    pub(crate) next: Option<Prepared>,
    /// The read that made these rows, which Refresh sends again; none for a statement, which
    /// names its own branches, or a read at a pinned commit, which never moves.
    pub(crate) rerun: Option<Prepared>,
    /// The branch the rows were read at moved past the commit they were read at
    /// (constitution II): while it is the session's branch, the tab offers Refresh, and it
    /// never reads again by itself. Kept when the session moves to another branch and back.
    pub(crate) newer: bool,
    /// The head of that branch the session knew when the rows were shown, which may lag the
    /// commit they were read at: a later head other than both is a newer one.
    pub(crate) head_seen: Option<String>,
}

impl RowsOutput {
    /// The commit the rows were read at when the tab held its query at one; `None` for rows
    /// read at a branch head, and for a statement, which names its own branches.
    pub(crate) fn held_at(&self) -> Option<&str> {
        match &self.read_at {
            ReadAt::Commit(commit) => Some(commit),
            ReadAt::Branch(_) | ReadAt::Statement => None,
        }
    }
}

/// A read's rows made ready to show: the table, each column's width from its content, which
/// columns align right, the graph the node columns make, and a place for each row's cells.
pub(crate) struct BuiltRows {
    pub(crate) table: ResultTable,
    pub(crate) widths: Vec<f32>,
    pub(crate) right_aligned: Vec<bool>,
    pub(crate) graph: Option<Arc<ResultGraph>>,
    pub(crate) shown: Vec<std::cell::OnceCell<Box<[SharedString]>>>,
}

/// A read's answer as a run shows it, made off the main thread: a plan, rows built into the
/// table, or the refusal.
pub(crate) enum Answer {
    Plan(ReadOutput),
    Rows(ReadOutput, Box<BuiltRows>),
    Refused(ReadError),
}

impl Answer {
    pub(crate) fn of(
        result: Result<ReadOutput, ReadError>,
        columns: Option<&[ResultColumn]>,
        schema: Option<Arc<SchemaModel>>,
        explain: bool,
    ) -> Self {
        match result {
            Ok(output) if explain && is_plan(&output.columns) => Answer::Plan(output),
            Ok(mut output) => {
                let built = BuiltRows::new(&mut output, columns, schema);
                Answer::Rows(output, Box::new(built))
            }
            Err(error) => Answer::Refused(error),
        }
    }
}

impl BuiltRows {
    /// Takes the answer's rows into the table.
    pub(crate) fn new(
        output: &mut ReadOutput,
        columns: Option<&[ResultColumn]>,
        schema: Option<Arc<SchemaModel>>,
    ) -> Self {
        let rows = Arc::unwrap_or_clone(std::mem::take(&mut output.rows));
        let table = ResultTable::new(output.columns.clone(), rows, columns);
        let widths = (0..table.columns.len())
            .map(|i| table.column_width(i))
            .collect();
        let right_aligned = table.numeric.clone();
        let graph = schema
            .and_then(|schema| table.graph(&schema, &BTreeMap::new(), &BTreeMap::new()))
            .map(Arc::new);
        let shown = table.rows.iter().map(|_| Default::default()).collect();
        Self {
            table,
            widths,
            right_aligned,
            graph,
            shown,
        }
    }
}

pub(crate) struct PlanOutput {
    pub(crate) label: String,
    /// The planned declaration's name, to find it again in the text as it is now.
    pub(crate) name: Option<String>,
    pub(crate) items: Vec<PlanItem>,
    pub(crate) elapsed: Duration,
    pub(crate) commit: Option<String>,
}

pub(crate) enum WriteResult {
    /// The server committed the write: what it did ([`WriteEffect`]), and a mutation's or a
    /// load's counts (`None` for a branch or commit statement, which reports none).
    Done {
        effect: WriteEffect,
        counts: Option<(i64, i64)>,
        elapsed: Duration,
    },
    Refused {
        status: u16,
        message: String,
        diagnostic: Option<ServerDiagnostic>,
    },
    /// The write was never sent (its connection retired, the server refusing the connection,
    /// or the request not made): nothing was written.
    NotSent {
        reason: String,
    },
    Unknown {
        reason: String,
    },
}

pub(crate) struct Failure {
    pub(crate) title: String,
    pub(crate) hint: Option<String>,
    pub(crate) diagnostic: Option<ServerDiagnostic>,
}

impl Failure {
    pub(crate) fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            hint: None,
            diagnostic: None,
        }
    }

    /// A failed read; a refusal's diagnostic is placed in the editor through `map`, from the
    /// text `sent`, which its position and edits count in.
    pub(crate) fn from_read(error: &ReadError, map: SourceMap, sent: &str) -> Self {
        let (title, hint) = match error {
            ReadError::Refused(summary) => {
                let hint = match (summary.unauthorized, summary.code) {
                    // What became of the token, as the Open dialog says it: one that never
                    // arrived would be dropped again, and none sent was not refused.
                    (Some(Unauthorized::TokenRefused), _) => {
                        "The server refused the token. Sign in again or update it, then run the \
                         query again."
                    }
                    (Some(unauthorized), _) => unauthorized.reason(),
                    (None, Some(ErrorCode::Forbidden)) => {
                        "Your token may not read this graph or branch."
                    }
                    (None, Some(ErrorCode::NotAdmitted)) => {
                        "The server has not admitted your sign-in, and signing in again will not \
                         help. Ask the server's operator to admit you."
                    }
                    (None, Some(ErrorCode::BadRequest)) => {
                        "Fix the query (the problems list shows what the compiler sees) and run it again."
                    }
                    (None, Some(ErrorCode::GraphUnavailable | ErrorCode::ServiceUnavailable)) => {
                        "The graph is not serving right now. Try again in a moment."
                    }
                    (None, Some(ErrorCode::TooManyRequests)) => {
                        "The server is busy. Try again in a moment."
                    }
                    _ => "Check the query and the server, then run it again.",
                };
                (
                    format!(
                        "The server refused the read ({}): {}",
                        summary.status, summary.message
                    ),
                    hint,
                )
            }
            ReadError::Transport(_) => (
                error.to_string(),
                "Check the connection in the status bar, then run it again.",
            ),
            ReadError::ContractMismatch { .. } | ReadError::Decode(_) => (
                error.to_string(),
                "This server speaks a different Omnigraph contract than Studio.",
            ),
            // Nothing of it is shown: a part would read as the whole answer.
            ReadError::TooLarge { .. } => (
                format!("{error}."),
                "Add a `limit` to the query, or return fewer properties, then run it again.",
            ),
        };
        let diagnostic = match error {
            ReadError::Refused(summary) => summary
                .diagnostic
                .as_deref()
                .and_then(|d| server_diagnostic(d, sent, map)),
            _ => None,
        };
        Self {
            title,
            hint: Some(hint.into()),
            diagnostic,
        }
    }
}

/// Where an answer was read: the graph, the branch the tab read, and the commit it was pinned to
/// (spec 066). The same query read elsewhere is another answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReadContext {
    /// The graph, as settings key its views (`GraphSession::overrides_key`).
    pub(crate) graph: String,
    pub(crate) branch: String,
    pub(crate) at_commit: Option<String>,
}

impl RanFrom {
    /// The read `prepared` makes: exactly what is sent and where, which nothing typed after it
    /// changes.
    pub(crate) fn new(prepared: &Prepared) -> Self {
        let params = match &prepared.params {
            Some(Value::Object(params)) => params
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            _ => Map::new(),
        };
        RanFrom {
            stored: prepared.stored.clone(),
            text: if prepared.stored.is_some() {
                String::new()
            } else {
                prepared.text.clone()
            },
            name: prepared.name.clone(),
            params,
            statement: prepared.statement || prepared.explain || prepared.page > 0,
            context: prepared.context.clone(),
        }
    }

    /// Which query the answer is of, for deciding whose it is.
    pub(crate) fn key(&self) -> AnswerKey {
        if self.statement {
            AnswerKey::Statement
        } else {
            match self.stored.as_ref().or(self.name.as_ref()) {
                Some(name) => AnswerKey::Query(name.clone()),
                None => AnswerKey::Unnamed,
            }
        }
    }
}

/// The query an answer is of: what decides whose arrangement it takes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AnswerKey {
    /// A query or a stored query, by name.
    Query(String),
    /// A statement, a plan or a page of a diff: no query of anyone's.
    Statement,
    /// A declaration with no name.
    Unnamed,
}

/// Who owns the answer shown and how it is arranged (spec 066).
///
/// A saved view owns the answer of its own query; every other answer in its tab is the tab's, and
/// starts plain. The arrangements are kept by the query they are of: the owner's for as long as
/// the tab lives, and the other answer's until another one arrives. One rule reads all of them,
/// so "the view's arrangement" and "the arrangement shown" are never two fields to keep apart.
pub(crate) struct Presentation {
    /// The query of the saved view this tab is, when it is one.
    owner: Option<AnswerKey>,
    arrangements: BTreeMap<AnswerKey, Arrangement>,
    /// The query of the answer shown.
    shown: Option<AnswerKey>,
    /// What an answer that has no arrangement yet is arranged as.
    plain: Arrangement,
}

impl Presentation {
    /// A tab that is no view's: whatever it shows is its own.
    pub(crate) fn unowned() -> Self {
        Self {
            owner: None,
            arrangements: BTreeMap::new(),
            shown: None,
            plain: Arrangement::default(),
        }
    }

    /// The tab is the view of `owner`, as its settings arrange it.
    pub(crate) fn own(&mut self, owner: AnswerKey, arrangement: Arrangement) {
        self.arrangements.insert(owner.clone(), arrangement);
        self.owner = Some(owner);
    }

    /// The tab becomes the view of `owner`, which it was showing: the arrangement it has stays.
    pub(crate) fn adopt_owner(&mut self, owner: AnswerKey) {
        self.arrangements.entry(owner.clone()).or_default();
        self.owner = Some(owner);
    }

    /// The tab is no longer a view's (it was saved to another file): what it shows stays, as its
    /// own.
    pub(crate) fn disown(&mut self) {
        self.owner = None;
    }

    /// An answer of `key` is another query's than the view's; a tab that is no view's has none
    /// to be other than.
    pub(crate) fn is_other(&self, key: &AnswerKey) -> bool {
        self.owner.as_ref().is_some_and(|owner| owner != key)
    }

    /// An answer of `key` arrives. It starts plain unless it is the owner's, or of the query
    /// already shown: a filter of one query is never carried to another's columns. True when it
    /// started plain, so what was being written for the old one goes.
    pub(crate) fn arrive(&mut self, key: AnswerKey) -> bool {
        let fresh = self.owner.as_ref() != Some(&key) && self.shown.as_ref() != Some(&key);
        if fresh {
            let owner = self.owner.clone();
            self.arrangements
                .retain(|held, _| Some(held) == owner.as_ref());
            self.arrangements
                .insert(key.clone(), Arrangement::default());
        }
        self.shown = Some(key);
        fresh
    }

    /// The answer shown is gone (the tab took another view, or was emptied).
    pub(crate) fn clear_shown(&mut self) {
        self.shown = None;
        let owner = self.owner.clone();
        self.arrangements
            .retain(|held, _| Some(held) == owner.as_ref());
    }

    fn key_in_use(&self) -> Option<&AnswerKey> {
        self.shown.as_ref().or(self.owner.as_ref())
    }

    /// The arrangement the answer shown is under: the one every control draws and edits.
    pub(crate) fn in_use(&self) -> &Arrangement {
        self.key_in_use()
            .and_then(|key| self.arrangements.get(key))
            .unwrap_or(&self.plain)
    }

    /// The view's own arrangement: what Save writes, and what Revert brings back.
    pub(crate) fn owners(&self) -> Arrangement {
        self.owner
            .as_ref()
            .and_then(|owner| self.arrangements.get(owner))
            .cloned()
            .unwrap_or_default()
    }

    /// Takes `arrangement` for the answer shown. False when it was that already.
    pub(crate) fn set(&mut self, arrangement: Arrangement) -> bool {
        let key = self.key_in_use().cloned().unwrap_or(AnswerKey::Unnamed);
        let slot = self.arrangements.entry(key).or_default();
        if slot.same_as(&arrangement) && *slot == arrangement {
            return false;
        }
        *slot = arrangement;
        true
    }

    /// Takes `arrangement` as the view's own, whatever answer is shown.
    pub(crate) fn set_owners(&mut self, arrangement: Arrangement) {
        if let Some(owner) = self.owner.clone() {
            self.arrangements.insert(owner, arrangement);
        }
    }
}

/// A read the person asked for that has not run yet: which view or stored query asked, and where
/// it was asked (spec 066).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ask {
    pub(crate) what: Asked,
    pub(crate) context: ReadContext,
    /// The exact draft and declaration the ask is for, once the tab's text is in. An ask with
    /// none never runs; one whose draft, cursor or inputs move off it is dropped.
    pub(crate) bound: Option<Bound>,
}

/// What a view's ask was made against: the draft, the declaration in it and the parameter
/// inputs, as they stood when the text was in and the cursor sent to the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bound {
    pub(crate) text: Arc<str>,
    /// The declaration's bytes in `text`; the cursor stays within.
    pub(crate) range: std::ops::Range<usize>,
    /// Each parameter input's text.
    pub(crate) params: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// The saved view `id`, whose query is `query` in the tab's text.
    View { id: String, query: String },
    /// The stored query of this name, once the catalog says it is a read.
    Stored(String),
}

/// What the tab is doing about a read.
#[derive(Default)]
pub(crate) enum Execution {
    #[default]
    Idle,
    /// Asked for, and run by the next check that finds the tab as it was asked.
    Asked(Ask),
    /// Sent. Dropping the task cancels the read.
    Running { _task: Task<()> },
}

impl Execution {
    /// Asks for a read, which replaces any other: a read in flight lands nowhere.
    pub(crate) fn ask(&mut self, ask: Ask) {
        *self = Execution::Asked(ask);
    }

    /// Nothing runs and nothing waits: a run made by hand, a tab that took another view, a
    /// write that has to be answered first.
    pub(crate) fn stop(&mut self) {
        *self = Execution::Idle;
    }

    pub(crate) fn start(&mut self, task: Task<()>) {
        *self = Execution::Running { _task: task };
    }

    /// The read in flight is in. An ask made meanwhile is its own and stays.
    pub(crate) fn finished(&mut self) {
        if matches!(self, Execution::Running { .. }) {
            *self = Execution::Idle;
        }
    }

    #[cfg(test)]
    pub(crate) fn asked(&self) -> Option<&Ask> {
        match self {
            Execution::Asked(ask) => Some(ask),
            _ => None,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(self, Execution::Running { .. })
    }

    /// The ask, if it is still what the tab was asked for: one that `holds` refuses is dropped
    /// here and now (another graph, branch or snapshot; another view), never kept to run later.
    pub(crate) fn held_ask(&mut self, holds: impl Fn(&Ask) -> bool) -> Option<Ask> {
        match self {
            Execution::Asked(ask) if holds(ask) => Some(ask.clone()),
            Execution::Asked(_) => {
                *self = Execution::Idle;
                None
            }
            _ => None,
        }
    }

    /// What the held ask is bound to, if it is.
    pub(crate) fn bound(&self) -> Option<&Bound> {
        match self {
            Execution::Asked(ask) => ask.bound.as_ref(),
            _ => None,
        }
    }

    /// Binds a held view ask to `bound`, replacing an earlier binding.
    pub(crate) fn bind_ask(&mut self, bound: Bound) {
        if let Execution::Asked(ask) = self {
            ask.bound = Some(bound);
        }
    }

    /// The ask is taken to be run.
    pub(crate) fn take_ask(&mut self) -> Option<Ask> {
        match std::mem::take(self) {
            Execution::Asked(ask) => Some(ask),
            other => {
                *self = other;
                None
            }
        }
    }
}

/// The answer a tab shows, who owns it, how it is arranged, which cell is selected and what is
/// being run for it (spec 066).
pub(crate) struct ResultWorkspace {
    pub(crate) output: Output,
    /// The selected cell, by the answer's own row and column.
    pub(crate) selected: Option<(usize, usize)>,
    pub(crate) presentation: Presentation,
    pub(crate) execution: Execution,
    /// The mode the saved view was last shown in, when the person opened it to see its answer
    /// (spec 061): taken once the answer is in.
    pub(crate) present: Option<(ViewShape, AnyWindowHandle)>,
}

impl ResultWorkspace {
    pub(crate) fn new() -> Self {
        Self {
            output: Output::Empty,
            selected: None,
            presentation: Presentation::unowned(),
            execution: Execution::Idle,
            present: None,
        }
    }

    /// The answer shown is of another query than the view this tab is: the tab's own answer, not
    /// the view's, so its arrangement, Save and mode are not the view's.
    pub(crate) fn shows_other_answer(&self) -> bool {
        self.rows()
            .is_some_and(|rows| self.presentation.is_other(&rows.ran.key()))
    }

    pub(crate) fn rows(&self) -> Option<&RowsOutput> {
        match &self.output {
            Output::Rows(rows) => Some(rows),
            _ => None,
        }
    }

    /// Takes `output` as the answer shown, and gives back the one it replaces, which a caller
    /// drops off the main thread.
    pub(crate) fn replace_output(&mut self, output: Output) -> Output {
        std::mem::replace(&mut self.output, output)
    }

    /// Everything the tab held of an answer, and of asking for one, goes: it takes a view whole.
    pub(crate) fn clear(&mut self) -> Output {
        self.execution.stop();
        self.selected = None;
        self.present = None;
        self.presentation.clear_shown();
        std::mem::replace(&mut self.output, Output::Empty)
    }

    /// Rows arrive from a read. They are arranged as their owner says (the view's, for the
    /// view's own query; plain otherwise), the projection and its number are made here, once,
    /// and `make` builds the answer with them. True when the answer started plain.
    pub(crate) fn arrive_rows(
        &mut self,
        key: AnswerKey,
        table: ResultTable,
        whole: Whole,
        make: impl FnOnce(ResultTable, Projection, u64) -> RowsOutput,
    ) -> bool {
        let fresh = self.presentation.arrive(key);
        let projection = Projection::of(&table, self.presentation.in_use(), whole);
        let arranged = arrangement_number(&projection);
        self.output = Output::Rows(Box::new(make(table, projection, arranged)));
        fresh
    }

    /// Arranges the answer held as the presentation says, again. The table is untouched; a
    /// selection the new arrangement does not show is let go. False when there are no rows.
    pub(crate) fn reproject(&mut self) -> bool {
        let Output::Rows(rows) = &mut self.output else {
            return false;
        };
        rows.projection = Projection::of(&rows.table, self.presentation.in_use(), rows.whole);
        rows.arranged = arrangement_number(&rows.projection);
        let projection = &rows.projection;
        if let Some((row, column)) = self.selected
            && !(projection.shows_row(row) && projection.shows_column(column))
        {
            self.selected = None;
        }
        true
    }

    /// Takes `arrangement` for the answer shown and arranges it. False when nothing changed.
    pub(crate) fn arrange(&mut self, arrangement: Arrangement) -> bool {
        if !self.presentation.set(arrangement) {
            return false;
        }
        self.reproject();
        true
    }

    /// Selects a cell; true when nothing was selected before.
    pub(crate) fn select(&mut self, row: usize, column: usize) -> bool {
        self.selected.replace((row, column)).is_none()
    }

    /// The cell `rows` rows and `columns` columns from the selected one, among the rows and
    /// columns shown (spec 063), selected; with nothing selected, the first. `None` when there
    /// is none to go to. True with it when nothing was selected before.
    pub(crate) fn step(&mut self, rows: isize, columns: isize) -> Option<(usize, usize, bool)> {
        let projection = &self.rows()?.projection;
        let first = self.selected.is_none();
        let (row, column) = match self.selected {
            None => (
                projection.step_row(None, 1),
                projection.step_column(None, 1),
            ),
            Some((row, column)) => (
                projection.step_row(Some(row), rows),
                projection.step_column(Some(column), columns),
            ),
        };
        let (row, column) = (row?, column?);
        self.selected = Some((row, column));
        Some((row, column, first))
    }

    /// What a tab gives another that takes its answer over: the answer, its selection and its
    /// arrangement, leaving this one empty.
    pub(crate) fn hand_over(&mut self) -> ResultWorkspace {
        let mut taken = ResultWorkspace::new();
        std::mem::swap(&mut taken.output, &mut self.output);
        taken.selected = self.selected.take();
        std::mem::swap(&mut taken.presentation, &mut self.presentation);
        self.presentation = Presentation::unowned();
        taken
    }
}

/// 0 while every row is shown in the order read; otherwise a number made for each projection,
/// so the graph of the rows shown is made again for it.
fn arrangement_number(projection: &Projection) -> u64 {
    if projection.narrowed() || projection.sorted || projection.grouped.is_some() {
        crate::view::next_arrangement()
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> AnswerKey {
        AnswerKey::Query(name.to_owned())
    }

    fn hiding(column: &str) -> Arrangement {
        Arrangement {
            hidden: vec![column.to_owned()],
            ..Default::default()
        }
    }

    /// One rule decides whose an answer is, and where its arrangement is kept: the owner's
    /// returns with its answer, and every other answer starts plain and is dropped when another
    /// comes, so there is nothing for a view's arrangement to be mixed up with.
    #[test]
    fn an_answer_is_arranged_by_whose_it_is() {
        let mut presentation = Presentation::unowned();
        presentation.own(named("all"), hiding("p.slug"));
        assert_eq!(
            *presentation.in_use(),
            hiding("p.slug"),
            "before any answer"
        );

        // The view's own answer takes the view's arrangement; nothing starts plain.
        assert!(!presentation.arrive(named("all")));
        assert_eq!(*presentation.in_use(), hiding("p.slug"));
        assert!(presentation.set(hiding("p.name")));
        assert_eq!(presentation.owners(), hiding("p.name"));

        // Another query's answer is plain, and arranging it leaves the view's alone.
        assert!(presentation.arrive(named("other")));
        assert!(presentation.is_other(&named("other")));
        assert!(presentation.in_use().is_plain());
        assert!(presentation.set(hiding("p.id")));
        assert_eq!(
            presentation.owners(),
            hiding("p.name"),
            "the view's, untouched"
        );
        // The same other query again keeps what was done to it; a different one starts plain.
        assert!(!presentation.arrive(named("other")));
        assert_eq!(*presentation.in_use(), hiding("p.id"));
        assert!(presentation.arrive(AnswerKey::Statement));
        assert!(presentation.in_use().is_plain());

        // The view's answer returns with the view's arrangement.
        assert!(!presentation.arrive(named("all")));
        assert_eq!(*presentation.in_use(), hiding("p.name"));
        assert!(!presentation.is_other(&named("all")));
    }

    /// A tab that is no view's owns nothing: an answer starts plain when its query changes, and
    /// stays arranged while the same query is read again.
    #[test]
    fn a_tab_without_a_view_arranges_the_query_it_read() {
        let mut presentation = Presentation::unowned();
        assert!(presentation.arrive(named("q")));
        presentation.set(hiding("a"));
        assert!(!presentation.arrive(named("q")), "read again: kept");
        assert_eq!(*presentation.in_use(), hiding("a"));
        assert!(presentation.arrive(named("r")), "another query: plain");
        assert!(presentation.in_use().is_plain());
        assert!(
            !presentation.is_other(&named("r")),
            "nothing to be other than"
        );
        // Saved as a view, the tab becomes its owner and keeps what is arranged.
        presentation.set(hiding("b"));
        presentation.adopt_owner(named("r"));
        assert_eq!(presentation.owners(), hiding("b"));
        assert!(presentation.is_other(&named("q")));
        // Saved as a file elsewhere, it is no view's again, and what is shown stays.
        presentation.disown();
        assert_eq!(*presentation.in_use(), hiding("b"));
        assert!(!presentation.is_other(&named("q")));
    }

    fn context(branch: &str) -> ReadContext {
        ReadContext {
            graph: "g".into(),
            branch: branch.into(),
            at_commit: None,
        }
    }

    fn ask(view: &str, branch: &str) -> Ask {
        Ask {
            what: Asked::View {
                id: view.into(),
                query: "all".into(),
            },
            context: context(branch),
            bound: None,
        }
    }

    /// An ask is held only while it is what the tab was asked for; one that is not is dropped
    /// where it is found, never left to run later.
    #[test]
    fn an_ask_that_no_longer_matches_is_dropped_not_kept() {
        let mut execution = Execution::Idle;
        execution.ask(ask("v1", "main"));
        let now = ask("v1", "main");
        assert_eq!(
            execution.held_ask(|ask| *ask == now),
            Some(now.clone()),
            "as asked: held"
        );
        assert!(execution.asked().is_some(), "and kept until taken");
        // The branch moved before the check found it.
        let moved = ask("v1", "dev");
        assert_eq!(execution.held_ask(|ask| *ask == moved), None);
        assert!(execution.asked().is_none(), "dropped, not waiting");
        assert!(execution.take_ask().is_none());

        // Taken, it is gone; a read finishing leaves a later ask alone.
        execution.ask(ask("v1", "main"));
        assert!(execution.take_ask().is_some());
        assert!(execution.take_ask().is_none());
        execution.ask(ask("v2", "main"));
        execution.finished();
        assert!(execution.asked().is_some(), "an ask made meanwhile stays");
        execution.stop();
        assert!(execution.asked().is_none());
    }

    /// The answer, its selection and its arrangement go to the tab that takes them over, and the
    /// tab that gave them is left empty.
    #[test]
    fn an_answer_can_be_handed_to_another_tab_whole() {
        let mut workspace = ResultWorkspace::new();
        workspace.presentation.arrive(named("all"));
        workspace.presentation.set(hiding("p.slug"));
        workspace.selected = Some((1, 0));
        let taken = workspace.hand_over();
        assert_eq!(taken.selected, Some((1, 0)));
        assert_eq!(*taken.presentation.in_use(), hiding("p.slug"));
        assert!(workspace.selected.is_none());
        assert!(workspace.presentation.in_use().is_plain());
        assert!(matches!(workspace.output, Output::Empty));
    }
}
