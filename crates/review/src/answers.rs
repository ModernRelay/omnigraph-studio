//! How a branch changes the answers to the graph's saved questions (spec 060).
//!
//! A saved view of a stored read can be put into branch review. The review then asks that read
//! twice, with the view's saved values, at the two commits it reviews: the one the branch forked
//! from and the branch's reviewed head. It shows how many rows each answer has and, only when
//! both are exact, by how many the count changed. It is information: it never holds a merge.
//!
//! Studio cannot say what a stored query returns beyond its rows (the server keeps its text), so
//! a count is the number of rows the query returned, and a query with a `limit` of its own
//! counts at most that. An answer past [`MAX_ROWS`] rows, one too large for the bytes a read may
//! be, one cut short, one that failed, a side not read yet and a query not asked each say so,
//! and none of them is turned into a number.
//!
//! The section follows what it depends on, and asks again only when that changes: the commits
//! and the saved questions with their values ([`Basis`]) are compared, never text made of them;
//! the graph's stored-query catalog, which says whether a query still exists and reads, arrives
//! after the review is opened and moves the questions that waited for it
//! ([`ReviewAnswers::refresh`]); and a reply that belongs to an earlier basis is dropped.

use gpui::{Context, Entity, IntoElement, Render, Subscription, Task, Window};
use graph_client::ReadError;
use graph_store::{GraphSession, Loadable, SessionEvent};
use serde_json::{Map, Value};
use studio_settings::{Arrangement, SavedFilter};
use studio_ui::ds::{self, Tipped as _, space};
use studio_ui::projection::{Objects, Projection, Whole};
use ui::prelude::*;

/// Questions a review asks at most; the rest are named and left unasked, so a graph with many
/// saved views does not read twice as many answers each time a review opens (constitution IX).
pub const MAX_QUESTIONS: usize = 8;

/// An answer with more rows than this is not counted: it is too large to say a delta of.
pub const MAX_ROWS: i64 = 10_000;

/// What one commit answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Reading,
    /// The number of rows the read returned, whole.
    Rows(i64),
    /// More than [`MAX_ROWS`] rows: counted by the server, not by Studio.
    TooMany,
    /// Larger than the bytes one answer may be: it was never decoded, so it has no count.
    TooLarge,
    /// The rows held are not the number the server counted: the answer was cut.
    Cut,
    /// The rows the view's saved filters keep of the `total` the answer holds, counted here from
    /// the whole answer (spec 063).
    Filtered {
        shown: i64,
        total: i64,
    },
    /// The answer is whole but the view's saved filters cannot be applied to it (a column left
    /// the answer, a value no longer fits): no count is made up, and the reason is kept.
    Unfiltered {
        total: i64,
        why: String,
    },
    /// Why the read did not answer.
    Failed(String),
}

impl Answer {
    /// The count, when the answer is whole.
    fn rows(&self) -> Option<i64> {
        match self {
            Answer::Rows(rows) => Some(*rows),
            Answer::Filtered { shown, .. } => Some(*shown),
            _ => None,
        }
    }

    /// The answer as a person reads it.
    fn words(&self) -> String {
        match self {
            Answer::Reading => "reading…".to_owned(),
            Answer::Rows(1) => "1 row".to_owned(),
            Answer::Rows(rows) => format!("{} rows", studio_ui::group_digits(*rows as usize)),
            Answer::Filtered { shown, total } => format!(
                "{} of {} rows",
                studio_ui::group_digits(*shown as usize),
                studio_ui::group_digits(*total as usize)
            ),
            Answer::Unfiltered { .. } => "filter not applied".to_owned(),
            Answer::TooMany => format!(
                "more than {} rows",
                studio_ui::group_digits(MAX_ROWS as usize)
            ),
            Answer::TooLarge => "too large to read".to_owned(),
            Answer::Cut => "cut short".to_owned(),
            Answer::Failed(_) => "not read".to_owned(),
        }
    }
}

/// How an answer's rows changed between two commits, said only when both are whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A side is not read yet, or could not be counted: no number is made up for it.
    Unknown,
    /// The same number of rows. It does not say the rows are the same ones.
    Same(i64),
    /// The rows after, less the rows before.
    Delta(i64),
}

impl Change {
    pub fn of(before: &Answer, after: &Answer) -> Self {
        match (before.rows(), after.rows()) {
            (Some(before), Some(after)) if before == after => Change::Same(after),
            (Some(before), Some(after)) => Change::Delta(after - before),
            _ => Change::Unknown,
        }
    }

    fn words(&self) -> Option<String> {
        match self {
            Change::Unknown => None,
            Change::Same(_) => Some("same count".to_owned()),
            Change::Delta(delta) => Some(format!(
                "{} {}",
                delta.unsigned_abs(),
                if *delta > 0 { "more" } else { "fewer" }
            )),
        }
    }
}

/// Reads an answer's rows: whole, too many, or cut.
pub fn classify(row_count: i64, rows: &Value) -> Answer {
    let held = rows.as_array().map(|rows| rows.len() as i64);
    if row_count > MAX_ROWS {
        Answer::TooMany
    } else if held != Some(row_count) {
        Answer::Cut
    } else {
        Answer::Rows(row_count)
    }
}

/// Reads an answer's rows as a view's saved `filters` keep them (spec 063): the same
/// [`studio_ui::projection::Projection`] the view's tab draws, over the whole answer, so a count
/// here is the number of rows that tab shows. With no filters it is [`classify`]. An answer that
/// is not whole is not filtered, and a filter that cannot be tested gives no count.
pub fn classify_filtered(
    output: &graph_client::api::ReadOutput,
    filters: &[SavedFilter],
) -> Answer {
    // A page of an answer is not counted: its rows are not the answer, whatever the count says.
    if output.has_more_pages() {
        return Answer::Cut;
    }
    let whole = classify(output.row_count, &output.rows);
    let Answer::Rows(total) = whole else {
        return whole;
    };
    if filters.is_empty() {
        return whole;
    }
    let rows = output
        .rows
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let cells = Objects {
        columns: &output.columns,
        rows,
    };
    let arrangement = Arrangement {
        filters: filters.to_vec(),
        ..Arrangement::default()
    };
    let projection = Projection::of(&cells, &arrangement, Whole::Yes);
    match projection.issues.first() {
        Some(issue) => Answer::Unfiltered {
            total,
            why: issue.words(),
        },
        None => Answer::Filtered {
            shown: projection.shown() as i64,
            total,
        },
    }
}

/// An answer that did not come: too large for one answer, or why not, in words.
pub fn failure(error: &ReadError) -> Answer {
    match error {
        ReadError::TooLarge { .. } => Answer::TooLarge,
        error => Answer::Failed(error.to_string()),
    }
}

/// The commits a review compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub fork: String,
    pub head: String,
}

/// One saved question in review, as the settings hold it.
#[derive(Debug, Clone, PartialEq)]
pub struct Watched {
    /// The view's name, which is how the person knows it.
    pub name: String,
    /// The stored query it runs.
    pub query: String,
    /// The values the view saved, which both commits are asked with.
    pub params: Map<String, Value>,
    /// The filters the view saved, which both answers are counted under (spec 063).
    pub filters: Vec<SavedFilter>,
}

/// What the answers are for: the commits and the questions with their values. Equal bases are
/// not asked again; anything else is.
#[derive(Debug, Clone, PartialEq)]
pub struct Basis {
    pub range: Range,
    pub watched: Vec<Watched>,
}

/// What the review is of, as it last told the section.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Scope {
    /// Not told yet.
    Unset,
    /// One commit of the branch: no pair of commits of its own.
    OneCommit,
    /// Everything since the fork, whose commit is not known.
    NoFork,
    Whole(Range),
}

/// Why a question is not asked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Unasked {
    /// The catalog is not read yet; it will be asked for, and the question asked when it comes.
    Waiting,
    /// The catalog could not be read: nothing is known of the query.
    CatalogFailed(String),
    /// The catalog was read and does not list it.
    Removed,
    /// It changes data.
    Writes,
}

impl Unasked {
    fn words(&self) -> &'static str {
        match self {
            Unasked::Waiting => "waiting for the graph's stored queries",
            Unasked::CatalogFailed(_) => "the graph's stored queries could not be read",
            Unasked::Removed => "this graph no longer serves its stored query",
            Unasked::Writes => "it changes data",
        }
    }
}

/// One saved question and what each reviewed commit answered.
struct Question {
    watched: Watched,
    before: Answer,
    after: Answer,
    /// Why it is not asked (yet); `None` once its reads are out.
    unasked: Option<Unasked>,
}

/// The review's saved questions, asked at the two commits it reviews.
pub struct ReviewAnswers {
    session: Entity<GraphSession>,
    scope: Scope,
    basis: Option<Basis>,
    questions: Vec<Question>,
    /// Views in review beyond [`MAX_QUESTIONS`], not asked.
    left_out: usize,
    /// What the section says when nothing is compared.
    note: Option<&'static str>,
    /// Counts each basis; a reply made for an earlier one is dropped.
    epoch: u64,
    reads: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ReviewAnswers {
    pub fn new(session: Entity<GraphSession>, cx: &mut Context<Self>) -> Self {
        // The catalog arrives after the review opens, and the person puts views in and out of
        // review, or changes what they saved, in another tab: both move the questions.
        let catalog = cx.subscribe(&session, |this, _, event: &SessionEvent, cx| {
            if let SessionEvent::StoredQueriesChanged = event {
                this.refresh(cx);
            }
        });
        let settings = cx.observe_global::<studio_settings::StudioSettings>(|this, cx| {
            this.refresh(cx);
        });
        Self {
            session,
            scope: Scope::Unset,
            basis: None,
            questions: Vec::new(),
            left_out: 0,
            note: None,
            epoch: 0,
            reads: Vec::new(),
            _subscriptions: vec![catalog, settings],
        }
    }

    /// Whether anything is to be drawn.
    pub fn shown(&self) -> bool {
        !self.questions.is_empty() || self.note.is_some()
    }

    /// The review read the changes between `fork` and `head`. With `whole`, it is of everything
    /// since the fork; one commit's review has no pair of commits of its own to compare. A
    /// catalog that could not be read is read again, once, with each review read.
    pub fn compare(
        &mut self,
        whole: bool,
        fork: Option<String>,
        head: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.scope = match (whole, fork, head) {
            (false, ..) => Scope::OneCommit,
            (true, Some(fork), Some(head)) => Scope::Whole(Range { fork, head }),
            (true, ..) => Scope::NoFork,
        };
        if !self.watched(cx).is_empty() {
            let failed = matches!(self.session.read(cx).stored_queries, Loadable::Failed(_));
            self.session.update(cx, |session, cx| {
                if failed {
                    session.reload_stored_queries(cx);
                } else {
                    session.want_stored_queries(cx);
                }
            });
        }
        self.refresh(cx);
    }

    /// The saved questions the person put into review, as the settings hold them now.
    fn watched(&self, cx: &App) -> Vec<Watched> {
        let graph = self.session.read(cx).overrides_key();
        cx.try_global::<studio_settings::StudioSettings>()
            .map(|settings| settings.graph_views(&graph))
            .unwrap_or_default()
            .iter()
            .filter(|view| view.in_review)
            .filter_map(|view| {
                let query = view
                    .query
                    .as_ref()
                    .filter(|query| !query.stored.is_empty())?;
                Some(Watched {
                    name: view.name.clone(),
                    query: query.stored.clone(),
                    params: query.params.clone(),
                    filters: view.filters.clone(),
                })
            })
            .collect()
    }

    /// Brings the section to what it depends on: the review's commits, the settings and the
    /// catalog. Asks nothing already asked, and never asks the catalog or the settings to
    /// change, so it cannot loop on the events it answers.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let mut watched = self.watched(cx);
        if watched.is_empty() {
            return self.clear(cx);
        }
        let range = match &self.scope {
            Scope::Unset => return,
            Scope::OneCommit | Scope::NoFork => {
                let note = match self.scope {
                    Scope::NoFork => "Not compared: the commit the branch forked at is not known.",
                    _ => {
                        "Saved questions are compared over the whole branch: review everything \
                         since the fork."
                    }
                };
                self.epoch += 1;
                self.reads.clear();
                self.basis = None;
                self.questions.clear();
                self.left_out = 0;
                self.note = Some(note);
                cx.notify();
                return;
            }
            Scope::Whole(range) => range.clone(),
        };
        let left_out = watched.len().saturating_sub(MAX_QUESTIONS);
        watched.truncate(MAX_QUESTIONS);
        let basis = Basis { range, watched };
        if self.basis.as_ref() != Some(&basis) {
            // Another commit or another question: what was asked is no longer this.
            self.epoch += 1;
            self.reads.clear();
            self.left_out = left_out;
            self.note = None;
            self.questions = basis
                .watched
                .iter()
                .map(|watched| Question {
                    watched: watched.clone(),
                    before: Answer::Reading,
                    after: Answer::Reading,
                    unasked: Some(Unasked::Waiting),
                })
                .collect();
            self.basis = Some(basis);
        }
        self.ask_ready(cx);
        cx.notify();
    }

    /// Asks each question the catalog now says reads, and says why each other is not asked.
    fn ask_ready(&mut self, cx: &mut Context<Self>) {
        let Some(range) = self.basis.as_ref().map(|basis| basis.range.clone()) else {
            return;
        };
        for at in 0..self.questions.len() {
            if self.questions[at].unasked.is_none() {
                continue;
            }
            let query = self.questions[at].watched.query.clone();
            let session = self.session.read(cx);
            let unasked = match &session.stored_queries {
                Loadable::NotLoaded | Loadable::Loading => Some(Unasked::Waiting),
                Loadable::Failed(why) => Some(Unasked::CatalogFailed(why.clone())),
                Loadable::Loaded(_) => match session.stored_query(&query) {
                    None => Some(Unasked::Removed),
                    Some(entry) if entry.mutation => Some(Unasked::Writes),
                    Some(_) => None,
                },
            };
            self.questions[at].unasked = unasked.clone();
            if unasked.is_some() {
                continue;
            }
            // The same saved values on both commits; only the commit differs.
            let params = &self.questions[at].watched.params;
            let params = (!params.is_empty()).then(|| Value::Object(params.clone()));
            let filters = self.questions[at].watched.filters.clone();
            for (side, commit) in [
                (Side::Before, range.fork.clone()),
                (Side::After, range.head.clone()),
            ] {
                let task = self.session.update(cx, |session, cx| {
                    session.invoke_stored_read(&query, params.clone(), Some(commit), cx)
                });
                let filters = filters.clone();
                let epoch = self.epoch;
                self.reads.push(cx.spawn(async move |this, cx| {
                    let answer = match task.await {
                        Ok(output) => classify_filtered(&output, &filters),
                        Err(error) => failure(&error),
                    };
                    this.update(cx, |this, cx| {
                        // A reply for an earlier basis belongs to nothing shown now.
                        if this.epoch != epoch {
                            return;
                        }
                        if let Some(question) = this.questions.get_mut(at) {
                            match side {
                                Side::Before => question.before = answer,
                                Side::After => question.after = answer,
                            }
                        }
                        cx.notify();
                    })
                    .ok();
                }));
            }
        }
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let changed = self.shown() || self.basis.is_some();
        self.epoch += 1;
        self.questions.clear();
        self.note = None;
        self.basis = None;
        self.left_out = 0;
        self.reads.clear();
        if changed {
            cx.notify();
        }
    }
}

#[derive(Clone, Copy)]
enum Side {
    Before,
    After,
}

impl Render for ReviewAnswers {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rule = ds::surface::rule(cx);
        v_flex()
            .id("review-answers")
            .flex_none()
            .px(px(space::EDGE))
            .py(px(space::MD))
            .gap(px(space::XS))
            .border_t_1()
            .border_color(rule)
            .child(ds::text::muted("Saved questions · how the answer changes"))
            .children(self.note.map(ds::text::meta))
            .children(self.questions.iter().enumerate().map(|(at, question)| {
                let change = Change::of(&question.before, &question.after);
                let summary = match &question.unasked {
                    Some(why) => format!("not asked: {}", why.words()),
                    None => format!("{} → {}", question.before.words(), question.after.words()),
                };
                // The reason an answer is missing, kept for the tooltip: an error is not drawn
                // in the row, but it is not lost.
                let mut why: Vec<String> = Vec::new();
                if let Some(Unasked::CatalogFailed(error)) = &question.unasked {
                    why.push(error.clone());
                }
                why.extend(
                    [&question.before, &question.after].into_iter().filter_map(
                        |answer| match answer {
                            Answer::Failed(why) | Answer::Unfiltered { why, .. } => {
                                Some(why.clone())
                            }
                            _ => None,
                        },
                    ),
                );
                let tip = if why.is_empty() {
                    format!(
                        "Stored query {}, read at the fork and at the reviewed head",
                        question.watched.query
                    )
                } else {
                    why.join(" · ")
                };
                h_flex()
                    .id(("review-answer", at))
                    .gap(px(space::MD))
                    .items_center()
                    .min_h(px(ds::size::ROW))
                    .tip(ds::tooltip(tip))
                    .child(
                        ds::text::body(question.watched.name.clone())
                            .single_line()
                            .truncate(),
                    )
                    .child(ds::text::meta(summary).single_line())
                    .children(change.words().map(|words| ds::tag(words, cx)))
            }))
            .when(self.left_out > 0, |column| {
                column.child(ds::text::meta(format!(
                    "{} more saved {} not asked",
                    self.left_out,
                    if self.left_out == 1 {
                        "question"
                    } else {
                        "questions"
                    }
                )))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use gpui::TestAppContext;
    use graph_store::{Connection, ServerEntry, ServerSource};
    use http_client::{AsyncBody, FakeHttpClient, Response};
    use serde_json::json;

    use super::*;

    /// A count is whole, too many, or cut; a delta is made only from two whole counts, and equal
    /// counts say the count is the same, not that nothing changed.
    #[test]
    fn a_delta_needs_two_whole_counts() {
        let rows = |n: usize| Value::Array(vec![json!({}); n]);
        assert_eq!(classify(5, &rows(5)), Answer::Rows(5));
        assert_eq!(
            classify(4, &rows(3)),
            Answer::Cut,
            "the rows are not the count"
        );
        assert_eq!(classify(MAX_ROWS + 1, &rows(0)), Answer::TooMany);
        assert_eq!(
            classify(MAX_ROWS, &rows(MAX_ROWS as usize)),
            Answer::Rows(MAX_ROWS)
        );
        assert_eq!(
            Change::of(&Answer::Rows(5), &Answer::Rows(4)),
            Change::Delta(-1)
        );
        assert_eq!(
            Change::of(&Answer::Rows(2), &Answer::Rows(5)),
            Change::Delta(3)
        );
        assert_eq!(
            Change::of(&Answer::Rows(3), &Answer::Rows(3)),
            Change::Same(3)
        );
        for unsure in [
            Answer::Reading,
            Answer::TooMany,
            Answer::TooLarge,
            Answer::Cut,
            Answer::Failed("no".into()),
        ] {
            assert_eq!(Change::of(&Answer::Rows(5), &unsure), Change::Unknown);
            assert_eq!(Change::of(&unsure, &Answer::Rows(5)), Change::Unknown);
        }
        assert_eq!(Change::Delta(-1).words().as_deref(), Some("1 fewer"));
        assert_eq!(Change::Delta(3).words().as_deref(), Some("3 more"));
        assert_eq!(
            Change::Same(3).words().as_deref(),
            Some("same count"),
            "equal counts are not 'no change': other rows can have come and gone"
        );
        assert_eq!(Change::Unknown.words(), None);
    }

    fn output(row_count: i64, rows: Value) -> graph_client::api::ReadOutput {
        serde_json::from_value(json!({
            "query_name": "q",
            "target": {},
            "row_count": row_count,
            "columns": ["slug", "status"],
            "rows": rows,
        }))
        .unwrap()
    }

    fn status_is(value: &str) -> SavedFilter {
        SavedFilter {
            property: "status".into(),
            op: "eq".into(),
            value: json!(value),
        }
    }

    /// A watched view's filters count the rows its tab shows, on both sides: from the whole
    /// answer only, never made up when a filter cannot be tested (spec 063).
    #[test]
    fn a_count_is_of_the_rows_the_views_filters_keep() {
        let rows = json!([
            {"slug": "a", "status": "open"},
            {"slug": "b", "status": "done"},
            {"slug": "c", "status": "open"},
        ]);
        let whole = output(3, rows.clone());
        assert_eq!(classify_filtered(&whole, &[]), Answer::Rows(3));
        assert_eq!(
            classify_filtered(&whole, &[status_is("open")]),
            Answer::Filtered { shown: 2, total: 3 }
        );
        assert_eq!(
            classify_filtered(&whole, &[status_is("none")]),
            Answer::Filtered { shown: 0, total: 3 },
            "zero matches is a count"
        );
        // A column that left the answer: the filter cannot be tested, so there is no count.
        let drifted = SavedFilter {
            property: "owner".into(),
            op: "eq".into(),
            value: json!("x"),
        };
        let unknown = classify_filtered(&whole, &[drifted]);
        assert!(matches!(&unknown, Answer::Unfiltered { total: 3, why } if why.contains("owner")));
        assert_eq!(unknown.rows(), None);
        assert_eq!(
            Change::of(&unknown, &Answer::Filtered { shown: 1, total: 3 }),
            Change::Unknown
        );
        // An answer that is cut is not filtered.
        assert_eq!(
            classify_filtered(&output(9, rows), &[status_is("open")]),
            Answer::Cut
        );
        assert_eq!(
            classify_filtered(&output(MAX_ROWS + 1, json!([])), &[status_is("open")]),
            Answer::TooMany
        );
        // Both sides filtered alike say how the kept rows changed.
        assert_eq!(
            Change::of(
                &Answer::Filtered { shown: 2, total: 5 },
                &Answer::Filtered { shown: 4, total: 9 }
            ),
            Change::Delta(2)
        );
        assert_eq!(
            Answer::Filtered {
                shown: 2,
                total: 1_500
            }
            .words(),
            "2 of 1,500 rows"
        );
    }

    /// A page of an answer is never counted, with or without filters; a saved filter whose
    /// operator cannot test the column as it is now (its type changed) gives no count, with the
    /// reason, where a valid filtered view still counts.
    #[test]
    fn a_page_is_not_counted_and_an_untestable_filter_gives_no_count() {
        let rows = json!([
            {"slug": "a", "status": "open"},
            {"slug": "b", "status": "done"},
        ]);
        let mut paged = output(2, rows.clone());
        paged.page = Some(serde_json::from_value(json!({"next_page_token": "p2"})).unwrap());
        assert!(paged.has_more_pages());
        assert_eq!(classify_filtered(&paged, &[]), Answer::Cut);
        assert_eq!(classify_filtered(&paged, &[status_is("open")]), Answer::Cut);
        // A last page (no token) is whole.
        let mut last = output(2, rows.clone());
        last.page = Some(serde_json::from_value(json!({})).unwrap());
        assert_eq!(
            classify_filtered(&last, &[status_is("open")]),
            Answer::Filtered { shown: 1, total: 2 }
        );
        // "starts with" on a column that holds numbers is not a zero: it is unknown, and says why.
        let numbers = output(
            2,
            json!([{"slug": "1", "status": 10}, {"slug": "2", "status": 20}]),
        );
        let starts = SavedFilter {
            property: "status".into(),
            op: "starts_with".into(),
            value: json!("1"),
        };
        let answer = classify_filtered(&numbers, &[starts]);
        assert!(
            matches!(&answer, Answer::Unfiltered { total: 2, why } if why.contains("cannot test"))
        );
        assert_eq!(answer.rows(), None);
        // The same column, tested as numbers, counts.
        let at_least = SavedFilter {
            property: "status".into(),
            op: "ge".into(),
            value: json!("15"),
        };
        assert_eq!(
            classify_filtered(&numbers, &[at_least]),
            Answer::Filtered { shown: 1, total: 2 }
        );
    }

    /// An answer past the bytes one may be is not a count of rows: it is labelled as too large
    /// to read, never as more than [`MAX_ROWS`], and it makes no delta.
    #[test]
    fn a_byte_limit_is_not_a_row_count() {
        let too_large = failure(&ReadError::TooLarge { limit: 32 << 20 });
        assert_eq!(too_large, Answer::TooLarge);
        assert_ne!(too_large, Answer::TooMany);
        assert_eq!(too_large.words(), "too large to read");
        assert_eq!(Answer::TooMany.words(), "more than 10,000 rows");
        assert_eq!(Change::of(&Answer::Rows(3), &too_large), Change::Unknown);
        assert_eq!(Change::of(&too_large, &too_large), Change::Unknown);
        assert!(matches!(
            failure(&ReadError::Transport("down".into())),
            Answer::Failed(_)
        ));
    }

    /// What the fake server answers, switched by tests.
    #[derive(Default)]
    struct Server {
        /// The catalog read fails while false.
        catalog_up: AtomicBool,
        /// The stored queries the catalog lists.
        listed: Mutex<Vec<&'static str>>,
        /// Every stored read asked, as `name@snapshot params`.
        asked: Mutex<Vec<String>>,
        /// How many times the catalog was read.
        catalogs: Mutex<usize>,
    }

    /// A session on a fake server whose stored queries are `outstanding` (5 rows at commit `f1`,
    /// 4 at `h1`, 9 at `h2`), `flaky` (answers at `f1`, refuses at `h1`), `huge` (too many rows)
    /// and `close` (a write). The catalog is not read until something asks for it.
    fn served(cx: &mut TestAppContext) -> (Entity<GraphSession>, Arc<Server>) {
        let server = Arc::new(Server::default());
        server.catalog_up.store(true, Ordering::SeqCst);
        *server.listed.lock().unwrap() = vec!["outstanding", "flaky", "huge", "close"];
        let state = server.clone();
        let http = FakeHttpClient::create(move |request| {
            let path = request.uri().path().to_owned();
            let state = state.clone();
            async move {
                use futures::AsyncReadExt as _;
                let mut sent = String::new();
                request.into_body().read_to_string(&mut sent).await.ok();
                let sent: Value = serde_json::from_str(&sent).unwrap_or(Value::Null);
                let rows =
                    |n: usize| json!((0..n).map(|i| json!({"t.slug": i})).collect::<Vec<_>>());
                let (status, body) = if path.ends_with("/queries") {
                    *state.catalogs.lock().unwrap() += 1;
                    if state.catalog_up.load(Ordering::SeqCst) {
                        let queries: Vec<Value> = state
                            .listed
                            .lock()
                            .unwrap()
                            .iter()
                            .map(|name| json!({"name": name, "mutation": *name == "close"}))
                            .collect();
                        (200, json!({ "queries": queries }))
                    } else {
                        (500, json!({"error": "the catalog is down"}))
                    }
                } else if let Some(name) = path.rsplit_once("/queries/").map(|(_, name)| name) {
                    let snapshot = sent["snapshot"].as_str().unwrap_or("?").to_owned();
                    state
                        .asked
                        .lock()
                        .unwrap()
                        .push(format!("{name}@{snapshot} {}", sent["params"]));
                    match (name, snapshot.as_str()) {
                        ("outstanding", "f1") => (200, answer(5, rows(5))),
                        ("outstanding", "h1") => (200, answer(4, rows(4))),
                        ("outstanding", "h2") => (200, answer(9, rows(9))),
                        ("flaky", "f1") => (200, answer(2, rows(2))),
                        ("flaky", _) => (500, json!({"error": "the server fell over"})),
                        ("huge", _) => (200, answer(MAX_ROWS + 1, rows(0))),
                        _ => (400, json!({"error": "not a read"})),
                    }
                } else {
                    (200, json!({"branches": ["main"]}))
                };
                Ok(Response::builder()
                    .status(status)
                    .header(
                        graph_client::CONTRACT_HEADER,
                        graph_client::Contract::V0_14.header_value(),
                    )
                    .body(AsyncBody::from(body.to_string()))
                    .unwrap())
            }
        });
        let entry = ServerEntry {
            name: "dev".into(),
            url: "http://127.0.0.1:8787".into(),
            source: ServerSource::Environment,
            cluster: None,
            known_graphs: Vec::new(),
        };
        let connection = cx.new(|_| Connection::new(entry, Some("t".into()), http).unwrap());
        let session =
            cx.new(|cx| GraphSession::new(connection, "tasks".into(), "feature".into(), cx));
        cx.run_until_parked();
        (session, server)
    }

    fn answer(row_count: i64, rows: Value) -> Value {
        json!({
            "query_name": "q",
            "target": {"branch": "feature", "snapshot": null},
            "row_count": row_count,
            "columns": ["t.slug"],
            "rows": rows,
        })
    }

    fn init(cx: &mut TestAppContext) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
        });
    }

    /// Puts a view of the stored query `stored` with `owner` as its saved value into review.
    fn watch(
        cx: &mut TestAppContext,
        graph: &str,
        name: &str,
        stored: &str,
        owner: &str,
    ) -> String {
        cx.update(|cx| {
            let mut id = String::new();
            studio_settings::update(cx, |settings| {
                let mut params = serde_json::Map::new();
                params.insert("owner".into(), json!(owner));
                id = settings
                    .save_query_view(
                        graph,
                        name,
                        studio_settings::ViewQuery {
                            stored: stored.into(),
                            params,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                settings.set_view_in_review(graph, &id, true);
            });
            id
        })
    }

    fn compare(answers: &Entity<ReviewAnswers>, head: &str, cx: &mut TestAppContext) {
        answers.update(cx, |answers, cx| {
            answers.compare(true, Some("f1".into()), Some(head.into()), cx)
        });
    }

    fn question(
        answers: &Entity<ReviewAnswers>,
        name: &str,
        cx: &TestAppContext,
    ) -> (Answer, Answer, Option<Unasked>) {
        answers.read_with(cx, |answers, _| {
            let q = answers
                .questions
                .iter()
                .find(|q| q.watched.name == name)
                .unwrap_or_else(|| panic!("no question {name}"));
            (q.before.clone(), q.after.clone(), q.unasked.clone())
        })
    }

    /// Spec 060: a saved view in review is asked at the fork and at the reviewed head with the
    /// same saved values; the delta is said only from two whole counts; a read that failed, one
    /// too many to count and a write each say so and make no number; a review of one commit asks
    /// nothing; the same commits are not asked twice; no view in review shows nothing.
    #[gpui::test]
    async fn a_saved_question_is_asked_at_both_commits_and_says_only_what_it_knows(
        cx: &mut TestAppContext,
    ) {
        init(cx);
        let (session, server) = served(cx);
        session.update(cx, |session, cx| session.want_stored_queries(cx));
        cx.run_until_parked();
        let graph = session.read_with(cx, |session, _| session.overrides_key());
        for (name, stored) in [
            ("Outstanding", "outstanding"),
            ("Flaky", "flaky"),
            ("Huge", "huge"),
            ("Close", "close"),
        ] {
            watch(cx, &graph, name, stored, "ada");
        }
        let out = cx.update(|cx| {
            let mut out = String::new();
            studio_settings::update(cx, |settings| {
                out = settings
                    .save_query_view(
                        &graph,
                        "Not in review",
                        studio_settings::ViewQuery {
                            stored: "outstanding".into(),
                            ..Default::default()
                        },
                    )
                    .unwrap();
            });
            out
        });
        let _ = out;
        let answers = cx.new(|cx| ReviewAnswers::new(session.clone(), cx));

        // One commit's review: no pair of commits, nothing asked.
        answers.update(cx, |answers, cx| answers.compare(false, None, None, cx));
        cx.run_until_parked();
        assert!(server.asked.lock().unwrap().is_empty());
        answers.read_with(cx, |answers, _| {
            assert!(answers.shown() && answers.questions.is_empty() && answers.note.is_some());
        });

        compare(&answers, "h1", cx);
        cx.run_until_parked();
        answers.read_with(cx, |answers, _| {
            assert_eq!(
                answers.questions.len(),
                4,
                "the view not in review is not asked"
            );
        });
        let (before, after, _) = question(&answers, "Outstanding", cx);
        assert_eq!((&before, &after), (&Answer::Rows(5), &Answer::Rows(4)));
        assert_eq!(Change::of(&before, &after), Change::Delta(-1));
        let (before, after, _) = question(&answers, "Flaky", cx);
        assert_eq!(before, Answer::Rows(2));
        assert!(matches!(after, Answer::Failed(_)));
        assert_eq!(
            Change::of(&before, &after),
            Change::Unknown,
            "no delta from one side"
        );
        assert_eq!(question(&answers, "Huge", cx).1, Answer::TooMany);
        assert_eq!(question(&answers, "Close", cx).2, Some(Unasked::Writes));
        {
            let asked = server.asked.lock().unwrap();
            assert!(
                !asked.iter().any(|a| a.starts_with("close@")),
                "a write is never invoked"
            );
            assert!(
                asked.contains(&"outstanding@f1 {\"owner\":\"ada\"}".to_owned()),
                "{asked:?}"
            );
            assert!(
                asked.contains(&"outstanding@h1 {\"owner\":\"ada\"}".to_owned()),
                "{asked:?}"
            );
            assert_eq!(
                asked.len(),
                6,
                "two reads for each of three reads: {asked:?}"
            );
        }

        // The same commits and views are not read again, nor by an idle refresh; other commits
        // are.
        compare(&answers, "h1", cx);
        cx.run_until_parked();
        assert_eq!(server.asked.lock().unwrap().len(), 6);
        compare(&answers, "h2", cx);
        cx.run_until_parked();
        assert_eq!(server.asked.lock().unwrap().len(), 12);

        // A fork that is not known is said, not guessed.
        answers.update(cx, |answers, cx| {
            answers.compare(true, None, Some("h1".into()), cx)
        });
        answers.read_with(cx, |answers, _| {
            assert!(answers.questions.is_empty() && answers.note.is_some());
        });

        // Nothing in review: nothing shown.
        cx.update(|cx| {
            studio_settings::update(cx, |settings| {
                let ids: Vec<_> = settings
                    .graph_views(&graph)
                    .iter()
                    .map(|v| v.key())
                    .collect();
                for id in ids {
                    settings.set_view_in_review(&graph, &id, false);
                }
            });
        });
        cx.run_until_parked();
        answers.read_with(cx, |answers, _| assert!(!answers.shown()));
    }

    /// Spec 060: a review opened before the catalog was ever asked for asks for it, says it
    /// waits, and asks its questions when the catalog comes: a catalog not read is not a query
    /// removed, and the wait is not remembered by the commits and names it was made for.
    #[gpui::test]
    async fn a_review_opened_without_the_catalog_asks_for_it_and_answers_when_it_comes(
        cx: &mut TestAppContext,
    ) {
        init(cx);
        let (session, server) = served(cx);
        session.read_with(cx, |session, _| {
            assert!(matches!(session.stored_queries, Loadable::NotLoaded));
        });
        let graph = session.read_with(cx, |session, _| session.overrides_key());
        watch(cx, &graph, "Outstanding", "outstanding", "ada");
        let answers = cx.new(|cx| ReviewAnswers::new(session.clone(), cx));
        compare(&answers, "h1", cx);
        assert_eq!(
            question(&answers, "Outstanding", cx).2,
            Some(Unasked::Waiting),
            "not removed: the catalog has not answered"
        );
        assert!(server.asked.lock().unwrap().is_empty());
        cx.run_until_parked();
        let (before, after, unasked) = question(&answers, "Outstanding", cx);
        assert_eq!(unasked, None);
        assert_eq!((before, after), (Answer::Rows(5), Answer::Rows(4)));
        assert_eq!(
            *server.catalogs.lock().unwrap(),
            1,
            "the catalog is asked for once"
        );

        // Nothing loops: no more reads of the catalog or the views while idle.
        cx.run_until_parked();
        compare(&answers, "h1", cx);
        cx.run_until_parked();
        assert_eq!(*server.catalogs.lock().unwrap(), 1);
        assert_eq!(server.asked.lock().unwrap().len(), 2);
    }

    /// Spec 060: a catalog that could not be read says so, which is not a query removed; the
    /// next read of the review reads it again and the questions are asked; a catalog that no
    /// longer lists a query says it was removed.
    #[gpui::test]
    async fn a_catalog_that_failed_is_told_apart_and_recovers(cx: &mut TestAppContext) {
        init(cx);
        let (session, server) = served(cx);
        server.catalog_up.store(false, Ordering::SeqCst);
        let graph = session.read_with(cx, |session, _| session.overrides_key());
        watch(cx, &graph, "Outstanding", "outstanding", "ada");
        let answers = cx.new(|cx| ReviewAnswers::new(session.clone(), cx));
        compare(&answers, "h1", cx);
        cx.run_until_parked();
        let (_, _, unasked) = question(&answers, "Outstanding", cx);
        assert!(
            matches!(unasked, Some(Unasked::CatalogFailed(_))),
            "unread, not removed: {unasked:?}"
        );
        assert!(server.asked.lock().unwrap().is_empty());
        // Idle: the failure is not read again by itself.
        let reads = *server.catalogs.lock().unwrap();
        cx.run_until_parked();
        assert_eq!(*server.catalogs.lock().unwrap(), reads);

        // The server is back; the review is read again with the same commits.
        server.catalog_up.store(true, Ordering::SeqCst);
        compare(&answers, "h1", cx);
        cx.run_until_parked();
        let (before, after, unasked) = question(&answers, "Outstanding", cx);
        assert_eq!(unasked, None);
        assert_eq!((before, after), (Answer::Rows(5), Answer::Rows(4)));

        // The graph stops serving the query: the catalog read says removed, and the person
        // refreshing the catalog sees it.
        *server.listed.lock().unwrap() = vec!["flaky"];
        session.update(cx, |session, cx| session.reload_stored_queries(cx));
        cx.run_until_parked();
        watch(cx, &graph, "Gone", "outstanding", "ada");
        cx.run_until_parked();
        assert_eq!(question(&answers, "Gone", cx).2, Some(Unasked::Removed));
    }

    /// Spec 060: the saved values are the question: changing them asks again with the new
    /// ones, taking the view out of review clears the section, and a reply made for earlier
    /// commits never lands over the answer for the later ones.
    #[gpui::test]
    async fn settings_and_commits_that_move_ask_again_and_old_replies_are_dropped(
        cx: &mut TestAppContext,
    ) {
        init(cx);
        let (session, server) = served(cx);
        let graph = session.read_with(cx, |session, _| session.overrides_key());
        let id = watch(cx, &graph, "Outstanding", "outstanding", "ada");
        let answers = cx.new(|cx| ReviewAnswers::new(session.clone(), cx));
        compare(&answers, "h1", cx);
        cx.run_until_parked();
        assert_eq!(question(&answers, "Outstanding", cx).1, Answer::Rows(4));

        // Other saved values: asked again with them, and an unrelated settings change is not.
        cx.update(|cx| {
            studio_settings::update(cx, |settings| {
                let mut shown = settings.view(&graph, &id).unwrap().clone();
                shown
                    .query
                    .as_mut()
                    .unwrap()
                    .params
                    .insert("owner".into(), json!("grace"));
                settings.update_view(&graph, &id, &shown);
            });
        });
        cx.run_until_parked();
        {
            let asked = server.asked.lock().unwrap();
            assert_eq!(asked.len(), 4, "{asked:?}");
            assert!(
                asked
                    .iter()
                    .any(|a| a == "outstanding@h1 {\"owner\":\"grace\"}")
            );
        }
        cx.update(|cx| {
            studio_settings::update(cx, |settings| {
                settings.set_row_node(&graph, "outstanding", "t.slug", Some("Task".into()))
            });
        });
        cx.run_until_parked();
        assert_eq!(
            server.asked.lock().unwrap().len(),
            4,
            "a link is not a question"
        );

        // Commits that move before the replies land: only the later answer is shown.
        compare(&answers, "h1", cx);
        compare(&answers, "h2", cx);
        cx.run_until_parked();
        assert_eq!(question(&answers, "Outstanding", cx).1, Answer::Rows(9));
        compare(&answers, "h1", cx);
        compare(&answers, "h2", cx);
        cx.run_until_parked();
        assert_eq!(question(&answers, "Outstanding", cx).1, Answer::Rows(9));

        // Unwatched in another tab: gone, and nothing more is asked.
        let asked = server.asked.lock().unwrap().len();
        cx.update(|cx| {
            studio_settings::update(cx, |settings| {
                settings.set_view_in_review(&graph, &id, false);
            });
        });
        cx.run_until_parked();
        answers.read_with(cx, |answers, _| assert!(!answers.shown()));
        assert_eq!(server.asked.lock().unwrap().len(), asked);
    }
}
