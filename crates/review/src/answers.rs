//! How a branch changes the answers to the graph's saved questions (spec 060).
//!
//! A saved view of a stored read can be put into branch review. The review then asks that read
//! twice, with the view's saved values, at the two commits it reviews: the one the branch forked
//! from and the branch's reviewed head. It shows how many rows each answer has and, only when
//! both are exact, by how many the count changed. It is information: it never holds a merge.
//!
//! Studio cannot say what a stored query returns beyond its rows (the server keeps its text), so
//! a count is the number of rows the query returned, and a query with a `limit` of its own
//! counts at most that. An answer too large to read, one that failed, and a side not read yet
//! each say so, and none of them is turned into a number.

use gpui::{Context, Entity, IntoElement, Render, Task, Window};
use graph_client::ReadError;
use graph_store::GraphSession;
use serde_json::Value;
use studio_ui::ds::{self, Tipped as _, space};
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
    /// More than [`MAX_ROWS`], or past the size one answer may be.
    TooMany,
    /// The rows held are not the number the server counted: the answer was cut.
    Cut,
    /// Why the read did not answer.
    Failed(String),
}

impl Answer {
    /// The count, when the answer is whole.
    fn rows(&self) -> Option<i64> {
        match self {
            Answer::Rows(rows) => Some(*rows),
            _ => None,
        }
    }

    /// The answer as a person reads it.
    fn words(&self) -> String {
        match self {
            Answer::Reading => "reading…".to_owned(),
            Answer::Rows(1) => "1 row".to_owned(),
            Answer::Rows(rows) => format!("{} rows", studio_ui::group_digits(*rows as usize)),
            Answer::TooMany => format!(
                "more than {} rows",
                studio_ui::group_digits(MAX_ROWS as usize)
            ),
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
            Change::Same(_) => Some("no change".to_owned()),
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

/// An answer that did not come: why, in words.
pub fn failure(error: &ReadError) -> Answer {
    match error {
        ReadError::TooLarge { .. } => Answer::TooMany,
        error => Answer::Failed(error.to_string()),
    }
}

/// One saved question and what each reviewed commit answered.
struct Question {
    /// The view's name, which is how the person knows it.
    name: String,
    /// The stored query it runs, for its tooltip.
    query: String,
    before: Answer,
    after: Answer,
    /// Why it was not asked: the graph no longer serves it, or it changes data.
    skipped: Option<String>,
}

/// The review's saved questions, asked at the two commits it reviews.
pub struct ReviewAnswers {
    session: Entity<GraphSession>,
    questions: Vec<Question>,
    /// Views in review beyond [`MAX_QUESTIONS`], not asked.
    left_out: usize,
    /// What the section says when nothing is compared: the review is of one commit, or the
    /// commit the branch forked at is not known.
    note: Option<&'static str>,
    /// The commits the answers are for: a review of the same commits is not asked again.
    basis: Option<(String, String, Vec<String>)>,
    reads: Vec<Task<()>>,
}

impl ReviewAnswers {
    pub fn new(session: Entity<GraphSession>) -> Self {
        Self {
            session,
            questions: Vec::new(),
            left_out: 0,
            note: None,
            basis: None,
            reads: Vec::new(),
        }
    }

    /// Whether anything is to be drawn.
    pub fn shown(&self) -> bool {
        !self.questions.is_empty() || self.note.is_some()
    }

    /// The review read the changes between `fork` and `head`. With `whole`, it is of everything
    /// since the fork; one commit's review has no pair of commits of its own to compare.
    pub fn compare(
        &mut self,
        whole: bool,
        fork: Option<String>,
        head: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let graph = self.session.read(cx).overrides_key();
        let views: Vec<_> = cx
            .try_global::<studio_settings::StudioSettings>()
            .map(|settings| settings.graph_views(&graph))
            .unwrap_or_default()
            .iter()
            .filter(|view| view.in_review)
            .filter_map(|view| {
                let query = view
                    .query
                    .as_ref()
                    .filter(|query| !query.stored.is_empty())?;
                Some((
                    view.name.clone(),
                    query.stored.clone(),
                    query.params.clone(),
                ))
            })
            .collect();
        if views.is_empty() {
            self.clear(cx);
            return;
        }
        let (Some(fork), Some(head), true) = (fork, head, whole) else {
            self.reads.clear();
            self.basis = None;
            self.questions.clear();
            self.note = Some(if whole {
                "Not compared: the commit the branch forked at is not known."
            } else {
                "Saved questions are compared over the whole branch: review everything since the fork."
            });
            cx.notify();
            return;
        };
        let names: Vec<String> = views
            .iter()
            .map(|(name, query, params)| format!("{name}\u{1f}{query}\u{1f}{params:?}"))
            .collect();
        if self.basis.as_ref() == Some(&(fork.clone(), head.clone(), names.clone())) {
            return;
        }
        self.basis = Some((fork.clone(), head.clone(), names));
        self.note = None;
        self.reads.clear();
        self.left_out = views.len().saturating_sub(MAX_QUESTIONS);
        self.questions.clear();
        for (at, (name, query, params)) in views.into_iter().take(MAX_QUESTIONS).enumerate() {
            let entry = self.session.read(cx).stored_query(&query);
            let skipped = match &entry {
                None => Some("this graph no longer serves its stored query".to_owned()),
                Some(entry) if entry.mutation => Some("it changes data".to_owned()),
                Some(_) => None,
            };
            self.questions.push(Question {
                name,
                query: query.clone(),
                before: Answer::Reading,
                after: Answer::Reading,
                skipped: skipped.clone(),
            });
            if skipped.is_some() {
                continue;
            }
            // The same saved values on both commits; only the commit differs.
            let params = (!params.is_empty()).then_some(Value::Object(params));
            for (side, commit) in [(Side::Before, fork.clone()), (Side::After, head.clone())] {
                let task = self.session.update(cx, |session, cx| {
                    session.invoke_stored_read(&query, params.clone(), Some(commit), cx)
                });
                self.reads.push(cx.spawn(async move |this, cx| {
                    let answer = match task.await {
                        Ok(output) => classify(output.row_count, &output.rows),
                        Err(error) => failure(&error),
                    };
                    this.update(cx, |this, cx| {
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
        cx.notify();
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let changed = self.shown() || self.basis.is_some();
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
                let summary = match &question.skipped {
                    Some(why) => format!("not asked: {why}"),
                    None => format!("{} → {}", question.before.words(), question.after.words()),
                };
                // The reason an answer is missing, kept for the tooltip: an error is not drawn
                // in the row, but it is not lost.
                let why: Vec<String> = [&question.before, &question.after]
                    .into_iter()
                    .filter_map(|answer| match answer {
                        Answer::Failed(why) => Some(why.clone()),
                        _ => None,
                    })
                    .collect();
                let tip = if why.is_empty() {
                    format!(
                        "Stored query {}, read at the fork and at the reviewed head",
                        question.query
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
                        ds::text::body(question.name.clone())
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
    use super::*;
    use serde_json::json;

    /// A count is whole, too many, or cut; a delta is made only from two whole counts.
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
            Answer::Cut,
            Answer::Failed("no".into()),
        ] {
            assert_eq!(Change::of(&Answer::Rows(5), &unsure), Change::Unknown);
            assert_eq!(Change::of(&unsure, &Answer::Rows(5)), Change::Unknown);
        }
        assert_eq!(Change::Delta(-1).words().as_deref(), Some("1 fewer"));
        assert_eq!(Change::Delta(3).words().as_deref(), Some("3 more"));
        assert_eq!(Change::Same(3).words().as_deref(), Some("no change"));
        assert_eq!(Change::Unknown.words(), None);
    }

    use std::sync::{Arc, Mutex};

    use gpui::TestAppContext;
    use graph_store::{Connection, ServerEntry, ServerSource};
    use http_client::{AsyncBody, FakeHttpClient, Response};

    /// A session on a fake server whose stored queries are `outstanding` (5 rows at commit `f1`,
    /// 4 at `h1`), `flaky` (answers at `f1`, refuses at `h1`), `huge` (too many rows) and
    /// `close` (a write); every stored read asked is kept as `name@snapshot params`.
    fn served(cx: &mut TestAppContext) -> (Entity<GraphSession>, Arc<Mutex<Vec<String>>>) {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = asked.clone();
        let http = FakeHttpClient::create(move |request| {
            let path = request.uri().path().to_owned();
            let seen = seen.clone();
            async move {
                use futures::AsyncReadExt as _;
                let mut sent = String::new();
                request.into_body().read_to_string(&mut sent).await.ok();
                let sent: Value = serde_json::from_str(&sent).unwrap_or(Value::Null);
                let rows =
                    |n: usize| json!((0..n).map(|i| json!({"t.slug": i})).collect::<Vec<_>>());
                let (status, body) = if path.ends_with("/queries") {
                    (
                        200,
                        json!({"queries": [
                            {"name": "outstanding", "params": []},
                            {"name": "flaky", "params": []},
                            {"name": "huge", "params": []},
                            {"name": "close", "mutation": true, "params": []},
                        ]}),
                    )
                } else if let Some(name) = path.rsplit_once("/queries/").map(|(_, name)| name) {
                    let snapshot = sent["snapshot"].as_str().unwrap_or("?").to_owned();
                    seen.lock()
                        .unwrap()
                        .push(format!("{name}@{snapshot} {}", sent["params"]));
                    match (name, snapshot.as_str()) {
                        ("outstanding", "f1") => (200, answer(5, rows(5))),
                        ("outstanding", "h1") => (200, answer(4, rows(4))),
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
                    .header(graph_client::CONTRACT_HEADER, graph_client::CONTRACT)
                    .body(AsyncBody::from(body.to_string()))
                    .unwrap())
            }
        });
        let server = ServerEntry {
            name: "dev".into(),
            url: "http://127.0.0.1:8787".into(),
            source: ServerSource::Environment,
            cluster: None,
            known_graphs: Vec::new(),
        };
        let connection = cx.new(|_| Connection::new(server, Some("t".into()), http).unwrap());
        let session =
            cx.new(|cx| GraphSession::new(connection, "tasks".into(), "feature".into(), cx));
        session.update(cx, |session, cx| session.want_stored_queries(cx));
        cx.run_until_parked();
        (session, asked)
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

    /// Spec 060: a saved view in review is asked at the fork and at the reviewed head with the
    /// same saved values; the delta is said only from two whole counts; a read that failed, one
    /// too large to count and a write each say so and make no number; a review of one commit
    /// asks nothing; the same commits are not asked twice; no view in review shows nothing.
    #[gpui::test]
    async fn a_saved_question_is_asked_at_both_commits_and_says_only_what_it_knows(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            studio_theme::init_test(cx);
            studio_settings::init_test(cx);
            studio_settings::keep_changes_in_memory(cx);
        });
        let (session, asked) = served(cx);
        let graph = session.read_with(cx, |session, _| session.overrides_key());
        cx.update(|cx| {
            studio_settings::update(cx, |settings| {
                let mut params = serde_json::Map::new();
                params.insert("owner".into(), json!("ada"));
                for (name, stored, in_review) in [
                    ("Outstanding", "outstanding", true),
                    ("Flaky", "flaky", true),
                    ("Huge", "huge", true),
                    ("Close", "close", true),
                    ("Not in review", "outstanding", false),
                ] {
                    let id = settings
                        .save_query_view(
                            &graph,
                            name,
                            studio_settings::ViewQuery {
                                stored: stored.into(),
                                params: params.clone(),
                                ..Default::default()
                            },
                        )
                        .unwrap();
                    settings.set_view_in_review(&graph, &id, in_review);
                }
            });
        });
        let answers = cx.new(|_| ReviewAnswers::new(session));
        let compare = |whole: bool, cx: &mut TestAppContext| {
            answers.update(cx, |answers, cx| {
                answers.compare(whole, Some("f1".into()), Some("h1".into()), cx)
            });
            cx.run_until_parked();
        };

        // One commit's review: no pair of commits, nothing asked.
        compare(false, cx);
        assert!(asked.lock().unwrap().is_empty());
        answers.read_with(cx, |answers, _| {
            assert!(answers.shown() && answers.questions.is_empty() && answers.note.is_some());
        });

        compare(true, cx);
        answers.read_with(cx, |answers, _| {
            let by = |name: &str| {
                let question = answers.questions.iter().find(|q| q.name == name).unwrap();
                (
                    question.before.clone(),
                    question.after.clone(),
                    question.skipped.clone(),
                )
            };
            assert_eq!(
                answers.questions.len(),
                4,
                "the view not in review is not asked"
            );
            let (before, after, _) = by("Outstanding");
            assert_eq!((&before, &after), (&Answer::Rows(5), &Answer::Rows(4)));
            assert_eq!(Change::of(&before, &after), Change::Delta(-1));
            let (before, after, _) = by("Flaky");
            assert_eq!(before, Answer::Rows(2));
            assert!(matches!(after, Answer::Failed(_)));
            assert_eq!(
                Change::of(&before, &after),
                Change::Unknown,
                "no delta from one side"
            );
            let (_, after, _) = by("Huge");
            assert_eq!(after, Answer::TooMany);
            let (_, _, skipped) = by("Close");
            assert_eq!(skipped.as_deref(), Some("it changes data"));
        });
        {
            let asked = asked.lock().unwrap();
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

        // The same commits and views are not read again; other commits are.
        compare(true, cx);
        assert_eq!(asked.lock().unwrap().len(), 6);
        answers.update(cx, |answers, cx| {
            answers.compare(true, Some("f1".into()), Some("h2".into()), cx)
        });
        cx.run_until_parked();
        assert_eq!(asked.lock().unwrap().len(), 12);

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
        compare(true, cx);
        answers.read_with(cx, |answers, _| assert!(!answers.shown()));
    }
}
