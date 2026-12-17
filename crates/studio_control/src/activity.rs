//! What programs did through the control socket (spec 055, What the person sees): the one stream
//! of the actions the control socket ran, each with who asked, when it began and how it ended.
//! The status bar's item and its list of recent actions are views of it, and nothing else writes
//! or keeps a second account of them.
//!
//! A record holds only what Studio itself can vouch for, or what it says to the person anyway:
//! the caller's label (an untrusted name, shown and used for nothing else), the action's registry
//! name, whose title the registry makes ([`registry::title`]), the window it named, and its outcome.
//! A refusal before the action ran is said in fixed words by its code, and a decline in the
//! words the action gave the person in its window; neither holds the call's arguments, so no row
//! value and no query text reaches the record (AGENTS.md, Rules). The last [`KEPT`] records are
//! kept in memory; nothing is written anywhere.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Entity, EventEmitter, Global};
use studio_actions::registry;

use crate::protocol::{Answer, Code};

/// How many records the stream keeps: enough to see what an agent's last turns did, few enough to
/// read at a glance.
pub const KEPT: usize = 20;

/// How long an outcome stays in the status bar after the last action of a burst ends, before it
/// says "Control on" again. An agent's calls in one turn come within a second or so of each
/// other, and its turns a few seconds apart: three seconds of quiet joins a turn's calls into one
/// count rather than flickering between them, and leaves a five-word outcome long enough to read
/// at a glance (about a second and a half at reading speed, and as long again to notice it)
/// without keeping a stale one up after the agent has moved on.
pub const SETTLE: Duration = Duration::from_secs(3);

/// The most characters of a caller's label shown; a longer one is cut with an ellipsis.
pub const CALLER_MAX_CHARS: usize = 32;

/// The label of a caller that named nothing usable.
pub const UNNAMED: &str = "A program";

/// A caller's label as Studio shows it: its own name, untrusted, made one short line. Control
/// characters go, runs of white space are one space, and it is cut to [`CALLER_MAX_CHARS`].
pub fn caller_label(raw: Option<&str>) -> String {
    let words: Vec<&str> = raw
        .unwrap_or_default()
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    let joined = words.join(" ");
    if joined.is_empty() {
        return UNNAMED.to_owned();
    }
    let mut chars = joined.chars();
    let cut: String = chars.by_ref().take(CALLER_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{}…", cut.trim_end())
    } else {
        cut
    }
}

/// How an action ended. Part of the activity record's interface ([`Record`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// It did nothing, and says why.
    Declined(String),
    /// It was answered `pending`: what it started may still change what `view` describes (a read
    /// out, the person asked first). It turns `Done` when the work it held lands. It carries no
    /// words: those name what the call asked for.
    Pending,
}

impl Outcome {
    /// The outcome of a call answered with `answer`: done, or pending when the answer says what
    /// may still land, or names a `server` Studio cannot read from now, so what the call opened
    /// reads only once it answers; an action's decline in its own words, which the person was
    /// told in the window too; a refusal before the action ran in fixed words by its code, never
    /// the message, which may hold what the caller sent.
    pub fn of(answer: &Answer) -> Self {
        let error = match answer {
            Ok(answer) if answer.get("pending").is_some() || answer.get("server").is_some() => {
                return Outcome::Pending;
            }
            Ok(_) => return Outcome::Done,
            Err(error) => error,
        };
        let said = match error.code {
            Code::Declined => return Outcome::Declined(error.message.clone()),
            Code::Refused => "other programs can't control Studio",
            Code::NotOffered => "it is the person's alone",
            Code::BadArgs => "its arguments did not fit",
            Code::WindowNotFound => "no window fit",
            Code::Ambiguous => "more than one window fit",
            Code::NotAvailable => "it is not available where it was asked",
            Code::Timeout => "Studio did not answer in time",
            Code::TooLarge => "the answer was too large",
            Code::Busy | Code::BadRequest | Code::UnknownMethod | Code::Failed => {
                "Studio could not run it"
            }
        };
        Outcome::Declined(said.to_owned())
    }
}

/// One action a program asked for: the activity record, an interface (spec 055, The activity
/// record). The status bar's item and list read it, and so does the agent panel (spec 056), which
/// makes each of its calls a line from `caller`, [`Record::title`] and `outcome`. Its fields and
/// their meaning change only deliberately: `the_records_shape_is_an_interface` pins them. No
/// field carries the call's arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub id: u64,
    /// Who asked, by its own label ([`caller_label`]).
    pub caller: String,
    /// The action's registry name.
    pub action: &'static str,
    /// The window it acted in, once it was found.
    pub window: Option<String>,
    /// The graph that window showed, by its key.
    pub graph: Option<String>,
    pub began: Instant,
    pub ended: Option<Instant>,
    pub outcome: Option<Outcome>,
}

impl Record {
    /// The action's title, as the registry makes it ([`registry::title`]).
    pub fn title(&self) -> String {
        registry::title(self.action)
    }
}

/// The stream's change: a record began or ended.
pub struct ActivityChanged;

/// The stream of the control socket's actions. One for the app, made when first asked for.
#[derive(Default)]
pub struct Activity {
    records: VecDeque<Record>,
    next: u64,
}

struct GlobalActivity(Entity<Activity>);

impl Global for GlobalActivity {}

impl EventEmitter<ActivityChanged> for Activity {}

impl Activity {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(global) = cx.try_global::<GlobalActivity>() {
            return global.0.clone();
        }
        let entity = cx.new(|_| Activity::default());
        cx.set_global(GlobalActivity(entity.clone()));
        entity
    }

    /// The records, oldest first.
    pub fn records(&self) -> &VecDeque<Record> {
        &self.records
    }

    /// Begins a record of `action` asked for by `caller` at `now`; its id ends it. The control
    /// socket writes the stream, and the snapshot tool stages one to draw.
    pub fn begin(
        &mut self,
        caller: String,
        action: &'static str,
        now: Instant,
        cx: &mut gpui::Context<Self>,
    ) -> u64 {
        self.next += 1;
        let id = self.next;
        self.records.push_back(Record {
            id,
            caller,
            action,
            window: None,
            graph: None,
            began: now,
            ended: None,
            outcome: None,
        });
        while self.records.len() > KEPT {
            self.records.pop_front();
        }
        cx.emit(ActivityChanged);
        cx.notify();
        id
    }

    /// The window a record's action acts in, and the graph it shows.
    pub fn place(
        &mut self,
        id: u64,
        window: String,
        graph: Option<String>,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(record) = self.records.iter_mut().find(|record| record.id == id) {
            record.window = Some(window);
            record.graph = graph;
            cx.notify();
        }
    }

    /// Closes a pending record as done at `now`: the work it held landed.
    pub fn land(&mut self, id: u64, now: Instant, cx: &mut gpui::Context<Self>) {
        if let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.id == id && record.outcome == Some(Outcome::Pending))
        {
            record.ended = Some(now);
            record.outcome = Some(Outcome::Done);
            cx.emit(ActivityChanged);
            cx.notify();
        }
    }

    /// Ends a record with its outcome at `now`.
    pub fn end(&mut self, id: u64, outcome: Outcome, now: Instant, cx: &mut gpui::Context<Self>) {
        if let Some(record) = self.records.iter_mut().find(|record| record.id == id) {
            record.ended = Some(now);
            record.outcome = Some(outcome);
            cx.emit(ActivityChanged);
            cx.notify();
        }
    }
}

/// What the status bar says of the stream at `now` (spec 055, What the person sees).
#[derive(Clone, Debug, PartialEq)]
pub enum Glance {
    /// Nothing ran within [`SETTLE`]: "Control on".
    Idle,
    /// A burst of actions, each begun within [`SETTLE`] of the end of the one before: the last
    /// burst, while one of it runs and for [`SETTLE`] after the last ended.
    Burst(Burst),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Burst {
    /// The caller, when one asked for all of them; else how many callers did.
    pub caller: Result<String, usize>,
    pub count: usize,
    /// The newest action's title.
    pub title: String,
    pub running: usize,
    pub declined: usize,
    pub pending: usize,
    /// The newest action's outcome.
    pub last: Option<Outcome>,
    /// When the burst's last action ended, if none runs: the glance turns idle [`SETTLE`] later.
    pub settles_at: Option<Instant>,
}

/// What the item shows of `records` at `now`: one burst, so that calls in quick succession are a
/// count rather than a flicker between them.
pub fn glance<'a>(records: impl DoubleEndedIterator<Item = &'a Record>, now: Instant) -> Glance {
    let mut burst: Vec<&Record> = Vec::new();
    for record in records.rev() {
        // The record before this one in time is in the burst when the newer one began within
        // SETTLE of its end, or while it ran.
        if let Some(newer) = burst.last()
            && record
                .ended
                .is_some_and(|ended| newer.began > ended + SETTLE)
        {
            break;
        }
        burst.push(record);
    }
    let Some(newest) = burst.first() else {
        return Glance::Idle;
    };
    let running = burst.iter().filter(|record| record.ended.is_none()).count();
    let last_end = burst.iter().filter_map(|record| record.ended).max();
    let settles_at = (running == 0)
        .then(|| last_end.map(|ended| ended + SETTLE))
        .flatten();
    if settles_at.is_some_and(|at| now >= at) {
        return Glance::Idle;
    }
    let mut callers: Vec<&str> = burst.iter().map(|record| record.caller.as_str()).collect();
    callers.sort_unstable();
    callers.dedup();
    Glance::Burst(Burst {
        caller: match callers.as_slice() {
            [one] => Ok((*one).to_owned()),
            many => Err(many.len()),
        },
        count: burst.len(),
        title: newest.title(),
        running,
        declined: burst
            .iter()
            .filter(|record| matches!(record.outcome, Some(Outcome::Declined(_))))
            .count(),
        pending: burst
            .iter()
            .filter(|record| record.outcome == Some(Outcome::Pending))
            .count(),
        last: newest.outcome.clone(),
        settles_at,
    })
}

/// The item's words for `glance`: a short line, and what its tooltip adds.
pub fn words(glance: &Glance) -> (String, Option<String>) {
    let Glance::Burst(burst) = glance else {
        return ("Control on".to_owned(), None);
    };
    let who = match &burst.caller {
        Ok(caller) => caller.clone(),
        Err(callers) => format!("{callers} programs"),
    };
    if burst.count == 1 {
        return match &burst.last {
            None => (format!("{who}: {}…", burst.title), None),
            Some(Outcome::Done) => (format!("{who}: {} · done", burst.title), None),
            Some(Outcome::Pending) => (
                format!("{who}: {} · pending", burst.title),
                Some("Answered; what it started is still landing.".to_owned()),
            ),
            Some(Outcome::Declined(reason)) => (
                format!("{who}: {} · declined: {reason}", burst.title),
                Some(format!("Declined: {reason}")),
            ),
        };
    }
    let tail = if burst.running > 0 {
        "…".to_owned()
    } else {
        let mut said = Vec::new();
        if burst.declined > 0 {
            said.push(format!("{} declined", burst.declined));
        }
        if burst.pending > 0 {
            said.push(format!("{} pending", burst.pending));
        }
        if said.is_empty() {
            said.push("done".to_owned());
        }
        format!(" · {}", said.join(" · "))
    };
    (format!("{who}: {} actions{tail}", burst.count), None)
}

/// A record as the list of recent actions shows it, at `now`, in the window `here`: who and the
/// action's title, then its outcome, the window it acted in and how long ago.
pub fn row(record: &Record, now: Instant, here: &str) -> (String, String) {
    let outcome = match &record.outcome {
        None => "Running".to_owned(),
        Some(Outcome::Done) => "Done".to_owned(),
        Some(Outcome::Declined(reason)) => format!("Declined: {reason}"),
        Some(Outcome::Pending) => "Pending: still landing".to_owned(),
    };
    let window = match (&record.window, &record.graph) {
        (Some(window), _) if window == here => "this window".to_owned(),
        (Some(_), Some(graph)) => format!("the window showing {}", short_graph(graph)),
        (Some(window), None) => window.clone(),
        (None, _) => "no window".to_owned(),
    };
    (
        format!("{}: {}", record.caller, record.title()),
        format!("{outcome} · {window} · {}", ago(record.began, now)),
    )
}

/// A graph's key as a person reads it: its last part, the graph's id.
fn short_graph(key: &str) -> &str {
    key.rsplit('/').next().unwrap_or(key)
}

/// How long ago `then` was, at `now`, in a few words.
pub fn ago(then: Instant, now: Instant) -> String {
    let seconds = now.saturating_duration_since(then).as_secs();
    match seconds {
        0..5 => "just now".to_owned(),
        5..60 => format!("{seconds} s ago"),
        60..3600 => format!("{} min ago", seconds / 60),
        _ => format!("{} h ago", seconds / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::CallError;

    /// The activity record is an interface others read (spec 055, The activity record): its
    /// fields, their types and the outcomes are pinned here, so that changing any of them changes
    /// this test, and the spec with it. The bindings below name every field with its type and
    /// match every outcome: a field or an outcome added, removed, renamed or retyped fails to
    /// build.
    #[test]
    fn the_records_shape_is_an_interface() {
        let began = Instant::now();
        let record = Record {
            id: 1,
            caller: "Agent panel".to_owned(),
            action: "studio_graph::OpenType",
            window: Some("window:1".to_owned()),
            graph: Some("server:http://127.0.0.1:8787/notes".to_owned()),
            began,
            ended: Some(began),
            outcome: Some(Outcome::Done),
        };
        let Record {
            id,
            caller,
            action,
            window,
            graph,
            began: began_at,
            ended,
            outcome,
        } = record.clone();
        let _: u64 = id;
        let _: Instant = began_at;
        let _: String = caller;
        let _: &'static str = action;
        let _: Option<String> = window;
        let _: Option<String> = graph;
        let _: Option<Instant> = ended;
        let said = |outcome: &Option<Outcome>| match outcome {
            None => "running".to_owned(),
            Some(Outcome::Done) => "done".to_owned(),
            Some(Outcome::Declined(reason)) => format!("declined: {reason}"),
            Some(Outcome::Pending) => "pending".to_owned(),
        };
        assert_eq!(said(&outcome), "done");
        assert_eq!(said(&Some(Outcome::Pending)), "pending");
        assert_eq!(
            said(&Some(Outcome::Declined(
                "The schema has no type Planet.".into()
            ))),
            "declined: The schema has no type Planet."
        );
        // The title is the registry's, made from the action's name, not a field of its own.
        assert_eq!(record.title(), "Graph: open type");
        assert_eq!(record.title(), registry::title(record.action));
    }

    fn record(
        id: u64,
        caller: &str,
        action: &'static str,
        began: Instant,
        took: Option<Duration>,
        outcome: Option<Outcome>,
    ) -> Record {
        Record {
            id,
            caller: caller.into(),
            action,
            window: Some("window:1".into()),
            graph: None,
            began,
            ended: took.map(|took| began + took),
            outcome,
        }
    }

    /// A burst of calls is one count, from its first call until it settles, and never says
    /// "Control on" between them; it settles [`SETTLE`] after its last call ends.
    #[test]
    fn a_burst_is_one_count_and_does_not_flicker() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let records = [
            record(
                1,
                "claude",
                "studio_graph::OpenType",
                start,
                Some(ms(40)),
                Some(Outcome::Done),
            ),
            record(
                2,
                "claude",
                "studio_graph::ShowSetInCards",
                start + ms(900),
                Some(ms(30)),
                Some(Outcome::Done),
            ),
            record(
                3,
                "claude",
                "studio_graph::OpenAsTable",
                start + ms(2500),
                Some(ms(20)),
                Some(Outcome::Done),
            ),
        ];
        // At every moment from the first call until SETTLE after the last, a burst is shown.
        let mut at = start;
        let settled = start + ms(2520) + SETTLE;
        while at < settled {
            let shown = records
                .iter()
                .filter(|record| record.began <= at)
                .map(|record| {
                    if record.ended.is_some_and(|ended| ended > at) {
                        Record {
                            ended: None,
                            outcome: None,
                            ..record.clone()
                        }
                    } else {
                        record.clone()
                    }
                });
            let shown: Vec<Record> = shown.collect();
            assert_ne!(
                glance(shown.iter(), at),
                Glance::Idle,
                "at {:?}",
                at - start
            );
            at += ms(50);
        }
        let all = glance(records.iter(), start + ms(2600));
        assert_eq!(
            words(&all).0,
            "claude: 3 actions · done",
            "three calls are one count"
        );
        assert_eq!(glance(records.iter(), settled), Glance::Idle);
        assert_eq!(words(&Glance::Idle).0, "Control on");

        // A call long after is a burst of its own.
        let later = record(
            4,
            "codex",
            "studio::CloseTab",
            settled + ms(10),
            Some(ms(5)),
            Some(Outcome::Done),
        );
        let records: Vec<Record> = records.into_iter().chain([later]).collect();
        assert_eq!(
            words(&glance(records.iter(), settled + ms(100))).0,
            "codex: Studio: close tab · done"
        );
    }

    /// A declined action says why, in the words its window gave the person; a refusal before
    /// it ran says so in fixed words, never in its message, which may hold what was sent.
    #[test]
    fn a_declined_action_shows_its_reason() {
        let start = Instant::now();
        let declined = Outcome::of(&Err(CallError::new(
            Code::Declined,
            "The schema has no type Planet.",
        )));
        let records = [record(
            1,
            "Agent panel",
            "studio_graph::OpenType",
            start,
            Some(Duration::from_millis(10)),
            Some(declined),
        )];
        let (line, tip) = words(&glance(records.iter(), start + Duration::from_millis(20)));
        assert_eq!(
            line,
            "Agent panel: Graph: open type · declined: The schema has no type Planet."
        );
        assert_eq!(
            tip.as_deref(),
            Some("Declined: The schema has no type Planet.")
        );
        let refused = Outcome::of(&Err(CallError::new(
            Code::BadArgs,
            "`view.filters[0].value` is not \"Acme Holdings\"",
        )));
        assert_eq!(
            refused,
            Outcome::Declined("its arguments did not fit".into())
        );
        assert_eq!(Outcome::of(&Ok(serde_json::json!({}))), Outcome::Done);
        assert_eq!(
            Outcome::of(&Ok(
                serde_json::json!({"pending": ["reading whether Person p9 exists"]})
            )),
            Outcome::Pending,
            "pending, and without its words, which name what was asked for"
        );
    }

    /// A caller's label is one short line of its own words, or "A program".
    #[test]
    fn a_callers_label_is_a_short_line() {
        assert_eq!(caller_label(Some("claude")), "claude");
        assert_eq!(caller_label(Some("  Agent\n\tpanel\u{7} ")), "Agent panel");
        assert_eq!(caller_label(Some("")), UNNAMED);
        assert_eq!(caller_label(None), UNNAMED);
        let long = "x".repeat(80);
        let label = caller_label(Some(&long));
        assert_eq!(label.chars().count(), CALLER_MAX_CHARS + 1);
        assert!(label.ends_with('…'));
    }

    /// Several callers in one burst are counted, and one still running is said to run.
    #[test]
    fn several_callers_and_one_running() {
        let start = Instant::now();
        let records = [
            record(
                1,
                "claude",
                "studio_graph::OpenType",
                start,
                Some(Duration::from_millis(5)),
                Some(Outcome::Done),
            ),
            record(
                2,
                "codex",
                "studio_graph::OpenType",
                start + Duration::from_millis(100),
                None,
                None,
            ),
        ];
        assert_eq!(
            words(&glance(records.iter(), start + Duration::from_millis(200))).0,
            "2 programs: 2 actions…"
        );
        assert_eq!(
            words(&glance(
                records[1..].iter(),
                start + Duration::from_millis(200)
            ))
            .0,
            "codex: Graph: open type…"
        );
    }

    /// A row says who, what, how it ended, where and when.
    #[test]
    fn a_row_says_who_what_how_where_and_when() {
        let start = Instant::now();
        let mut done = record(
            1,
            "claude",
            "studio_graph::OpenType",
            start,
            Some(Duration::from_millis(5)),
            Some(Outcome::Done),
        );
        let now = start + Duration::from_secs(12);
        assert_eq!(
            row(&done, now, "window:1"),
            (
                "claude: Graph: open type".into(),
                "Done · this window · 12 s ago".into()
            )
        );
        done.window = Some("window:2".into());
        done.graph = Some("server:http://127.0.0.1:8787/notes".into());
        done.outcome = Some(Outcome::Declined("The schema has no type Planet.".into()));
        assert_eq!(
            row(&done, now, "window:1").1,
            "Declined: The schema has no type Planet. · the window showing notes · 12 s ago"
        );
    }

    #[test]
    fn how_long_ago_in_a_few_words() {
        let now = Instant::now() + Duration::from_secs(10_000);
        assert_eq!(ago(now, now), "just now");
        assert_eq!(ago(now - Duration::from_secs(12), now), "12 s ago");
        assert_eq!(ago(now - Duration::from_secs(150), now), "2 min ago");
        assert_eq!(ago(now - Duration::from_secs(7300), now), "2 h ago");
    }
}
