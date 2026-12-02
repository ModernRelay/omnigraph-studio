//! What Studio supports of an Omnigraph server and its CLI, and which server features it may
//! use on a connection (specs 003 and 052).
//!
//! This module is the one owner of the supported range: the floor, the releases CI proves
//! ([`TESTED`]), the CLI's first releases, and the table of features ([`FEATURES`]). Prose that
//! states any of it (`AGENTS.md`, the docs, the release notes, the constitution) is checked
//! against it by `script/check-compat-docs.py`, and CI's rows and the live test's by tests
//! below and in `tests/live_compat.rs`. Nothing else types a release number as a claim.
//!
//! Every server Studio connects to speaks HTTP contract 0.14 (`graph_client::CONTRACT`), and a
//! later release adds to it without changing the header: a field an answer may carry, a
//! parameter a route accepts, a rule a write must meet; and may take it away again (a rule
//! served in 0.17.0 and not in 0.17.1). Answers are decoded tolerantly whatever the server
//! (`graph_client` reads every later field as optional). [`FEATURES`] is every later addition
//! Studio uses, as the spans of releases that serve it, worked out once per health answer from
//! the release `/healthz` reports: most say what Studio may *ask for*, how it must *save* or
//! what an answer *means*; two (`RankedReadOutput`, `AccessClientId`) are read from the answer
//! alone, and are listed so that the table, and the docs it is checked against, name every
//! addition Studio follows.
//!
//! A feature a later server serves goes in [`FEATURES`] with the releases that serve it, and in
//! `docs/deferred-engine-changes.md` beside the first; code asks [`ServerFeatures::has`], never
//! compares versions itself.
//!
//! The server will one day declare its own capabilities (stage 2 of spec 052); this table is
//! then the frozen fallback for servers that predate the declaration.

use semver::Version;

/// The oldest Omnigraph release Studio supports, which every server is taken to be at least: one
/// whose version cannot be read is taken to be this. It fixed HTTP contract 0.14.
pub const FLOOR: &str = "0.14.0";

/// The releases CI runs Studio against (`.github/workflows/compat.yml`, and the rows of
/// `tests/live_compat.rs`): the floor, every release since, and the version the managed cluster
/// pins. What Studio claims to support is this set; a release outside it, newer or between, is
/// taken on the strength of the contract and the table, and reported as untested.
pub const TESTED: &[&str] = &["0.14.0", "0.15.0", "0.16.0", "0.17.0", "0.17.1"];

/// The first CLI release Studio drives for a server's targets (`omnigraph version --json`
/// reports the protocols in [`CLI_PROTOCOLS`]).
pub const CLI_FIRST_RELEASE: &str = "0.14.0";

/// The first CLI release the agent panel drives: 0.14.0's CLI does not read the version-1
/// operator configuration Studio writes for the agent's CLI (found by the compatibility job,
/// 2026-12-02).
pub const AGENT_CLI_FIRST_RELEASE: &str = "0.15.0";

/// The protocols a CLI's `version --json` reports, with the one number of each Studio drives.
/// Exact equality today; a set of numbers is stage 2.
pub const CLI_PROTOCOLS: &[(&str, u64)] = &[("target", 2), ("credential", 2), ("access", 2)];

/// A server feature Studio uses where the server serves it, and does without otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerFeature {
    /// A read ordered by `nearest`, `bm25` or `rrf()` says how it ranked its rows
    /// (`ReadOutput.ranking`, #1130). Read from the answer; the query editor shows it.
    RankedReadOutput,
    /// `GET /branches?detailed=true` answers each branch's head, start and times in one request
    /// (`BranchListOutput.details`, #1012). Without it each branch's head is its own read.
    DetailedBranchList,
    /// `GET /access` names the OAuth client a signed-in person acts through
    /// (`AccessOutput.client_id`, #1196). Read from the answer.
    AccessClientId,
    /// A `@card` minimum is checked on every write that inserts or updates a source node
    /// (#1212): a new node must be saved with the edges it needs in one mutation, and a node
    /// already below its minimum is refused even a property-only update.
    CardMinimumOnEveryWrite,
    /// A valid OIDC token whose subject the server admits no principal for is answered 403
    /// `not_admitted` on every route (#1185), where 0.14 answered 401. The connection takes
    /// that 403 as not admitted, and on such a server a 401 to a sign-in held means its token
    /// was refused, which a new sign-in may replace, not that the account is not admitted.
    NotAdmittedCode,
    /// A schema apply refuses `@unique` on a list or vector property (#1306), which no write
    /// could satisfy; a graph that already has one opens, but every apply keeping it is refused.
    /// The schema view says which the server does.
    UniqueOnScalarsOnly,
}

/// The releases that serve a feature: from `from`, up to but not including `until`, or with no
/// end. A rule a release served and a later one took back is a span with an `until`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Served {
    pub from: &'static str,
    pub until: Option<&'static str>,
}

/// From `from`, with no end.
const fn since(from: &'static str) -> Served {
    Served { from, until: None }
}

/// One feature and the spans of releases that serve it.
pub type Row = (ServerFeature, &'static [Served]);

/// Every feature, with the releases that serve it. Keep it in step with the "Server features"
/// table in `docs/deferred-engine-changes.md` (a test checks it).
pub const FEATURES: &[Row] = &[
    (ServerFeature::RankedReadOutput, &[since("0.15.0")]),
    (ServerFeature::DetailedBranchList, &[since("0.15.0")]),
    (ServerFeature::AccessClientId, &[since("0.15.0")]),
    (ServerFeature::CardMinimumOnEveryWrite, &[since("0.15.0")]),
    (ServerFeature::NotAdmittedCode, &[since("0.15.0")]),
    (ServerFeature::UniqueOnScalarsOnly, &[since("0.15.0")]),
];

/// Whether `release` is in one of `spans`.
fn served(spans: &[Served], release: &Version) -> bool {
    spans.iter().any(|span| {
        *release >= version(span.from) && span.until.is_none_or(|until| *release < version(until))
    })
}

/// Which side of a contract mismatch is out of date, from the numbers: the server's contract
/// against the one Studio speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The server speaks an older contract: it is the one to upgrade.
    ServerOlder,
    /// The server speaks a newer contract: Studio is the one to update.
    ServerNewer,
    /// The server named no contract, or one that is not `major.minor`: not clear it is an
    /// Omnigraph server.
    Unknown,
}

/// What a refused contract means, in the words a person is told: which side is out of date, the
/// numbers, and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub side: Side,
    /// What is wrong, with the versions.
    pub headline: String,
    /// What to do about it.
    pub remedy: String,
}

impl Mismatch {
    /// Headline and remedy as one text.
    pub fn text(&self) -> String {
        format!("{} {}", self.headline, self.remedy)
    }
}

/// `major.minor` as the contract header writes it.
fn contract_number(text: &str) -> Option<(u64, u64)> {
    let (major, minor) = text.trim().split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The newest release in [`TESTED`].
pub fn newest_tested() -> &'static str {
    TESTED.last().expect("TESTED names the floor at least")
}

/// What a server that answers contract `served` (the `omnigraph-http-api` header; `None` when it
/// sent none) is to Studio, which speaks `graph_client::CONTRACT`.
pub fn contract_mismatch(served: Option<&str>) -> Mismatch {
    let ours = graph_client::CONTRACT;
    let theirs = served.and_then(contract_number);
    let side = match (theirs, contract_number(ours)) {
        (Some(theirs), Some(ours)) if theirs < ours => Side::ServerOlder,
        (Some(theirs), Some(ours)) if theirs > ours => Side::ServerNewer,
        _ => Side::Unknown,
    };
    let served = served.unwrap_or("none");
    let (headline, remedy) = match side {
        Side::ServerOlder => (
            format!(
                "This server is older than Studio supports: it speaks contract {served}, and \
                 Studio speaks {ours} (Omnigraph {FLOOR} or later)."
            ),
            format!("Ask its administrator to upgrade it to Omnigraph {FLOOR} or later."),
        ),
        Side::ServerNewer => (
            format!(
                "This server is newer than this Studio: it speaks contract {served}, and Studio \
                 speaks {ours} (tested with Omnigraph {FLOOR} to {}).",
                newest_tested()
            ),
            "Update Studio (Check for updates). If there is no newer Studio yet, this one \
             cannot read this server."
                .to_owned(),
        ),
        Side::Unknown => (
            format!(
                "This server did not say which contract it speaks (got {served}); Studio needs \
                 {ours}."
            ),
            "Check the address: it may not be an Omnigraph server, or a proxy may strip its \
             headers."
                .to_owned(),
        ),
    };
    Mismatch {
        side,
        headline,
        remedy,
    }
}

/// What Studio knows of a server's release against what CI proves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// The release is one of [`TESTED`].
    Tested,
    /// Newer than every tested release: Studio works from the contract and its table.
    NewerThanTested,
    /// Not tested, though not newer than the newest tested: a release between two, or an edge
    /// build.
    Untested,
    /// The server did not say which release it is: Studio assumes [`FLOOR`].
    Unreadable,
}

/// The message when a health answer cannot be read at all, as the state names it.
pub fn unreadable_answer(route: &str, detail: &str) -> String {
    format!(
        "Studio could not read the answer of {route} ({detail}). This Studio was built for \
         Omnigraph {FLOOR} to {}, so the server may be newer. Update Studio (Check for \
         updates), or ask the server's administrator which release it runs.",
        newest_tested()
    )
}

/// What a server serves, by its release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerFeatures {
    /// The release the features were worked out for: the server's, or [`FLOOR`]
    /// when its version could not be read.
    release: Version,
    /// The version text `/healthz` reported could be read.
    read: bool,
}

impl Default for ServerFeatures {
    /// A server not yet heard from: the oldest supported release, which asks nothing new of it.
    fn default() -> Self {
        Self::oldest()
    }
}

impl ServerFeatures {
    /// The features of the oldest supported release: none of [`FEATURES`].
    pub fn oldest() -> Self {
        Self {
            release: oldest(),
            read: false,
        }
    }

    /// The features of a server reporting `version` (`HealthOutput.version`).
    ///
    /// The version is read as semver. An edge or dev build (`0.15.1-edge+54ced5d`,
    /// `0.15.0-dev`) has a prerelease, which sorts before its release: Omnigraph names an edge
    /// build after the release it leads to, so `0.15.1-edge` serves everything 0.15.0 does, and a
    /// `0.15.0-edge` build, made before 0.15.0, is not taken to serve 0.15.0's features. Build
    /// metadata is ignored. A version that does not parse, or one older than
    /// [`FLOOR`], is taken to be the oldest supported release.
    pub fn of(version: Option<&str>) -> Self {
        let parsed = version
            .map(str::trim)
            .map(|v| v.strip_prefix('v').unwrap_or(v))
            .and_then(|v| Version::parse(v).ok());
        match parsed {
            Some(release) if release >= oldest() => Self {
                release,
                read: true,
            },
            Some(_) | None => Self::oldest(),
        }
    }

    /// Whether the server serves `feature`.
    pub fn has(&self, feature: ServerFeature) -> bool {
        FEATURES
            .iter()
            .find(|(f, _)| *f == feature)
            .is_some_and(|(_, spans)| served(spans, &self.release))
    }

    /// Whether `other` serves the same features: another release can serve the same ones.
    pub fn serves_same(&self, other: &Self) -> bool {
        FEATURES
            .iter()
            .all(|(feature, _)| self.has(*feature) == other.has(*feature))
    }

    /// The release the features were worked out for.
    pub fn release(&self) -> &Version {
        &self.release
    }

    /// Whether the server's version could be read; when not, it is taken to be
    /// [`FLOOR`].
    pub fn version_read(&self) -> bool {
        self.read
    }

    /// Where the server's release stands against what CI proves.
    pub fn standing(&self) -> Standing {
        if !self.read {
            Standing::Unreadable
        } else if TESTED.iter().any(|tested| self.release == version(tested)) {
            Standing::Tested
        } else if self.release > version(newest_tested()) {
            Standing::NewerThanTested
        } else {
            Standing::Untested
        }
    }

    /// The line the connection's card shows of the server's release: the release, and where it
    /// stands. Says nothing alarming of a release that is merely newer: everything Studio uses
    /// is read from the contract and the table.
    pub fn standing_text(&self) -> String {
        let release = &self.release;
        match self.standing() {
            Standing::Tested => format!("Omnigraph {release} · tested"),
            Standing::NewerThanTested => format!(
                "Omnigraph {release} · newer than this Studio was tested with ({}); update \
                 Studio if something does not work",
                newest_tested()
            ),
            Standing::Untested => format!("Omnigraph {release} · not among the tested releases"),
            Standing::Unreadable => {
                format!("This server did not say which release it is; Studio assumes {FLOOR}")
            }
        }
    }
}

fn version(text: &str) -> Version {
    Version::parse(text).expect("compat names releases as semver")
}

fn oldest() -> Version {
    version(FLOOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_all(features: &ServerFeatures) -> Vec<ServerFeature> {
        FEATURES
            .iter()
            .map(|(f, _)| *f)
            .filter(|f| features.has(*f))
            .collect()
    }

    /// Each release serves the features of its own and earlier releases, none later.
    #[test]
    fn each_release_serves_its_features() {
        let every: Vec<_> = FEATURES.iter().map(|(f, _)| *f).collect();
        assert_eq!(has_all(&ServerFeatures::of(Some("0.14.0"))), []);
        assert_eq!(has_all(&ServerFeatures::of(Some("0.14.3"))), []);
        assert_eq!(has_all(&ServerFeatures::of(Some("0.15.0"))), every);
        assert_eq!(has_all(&ServerFeatures::of(Some("0.15.2"))), every);
        assert_eq!(has_all(&ServerFeatures::of(Some("0.16.0"))), every);
        assert_eq!(has_all(&ServerFeatures::of(Some("1.0.0"))), every);
        assert!(ServerFeatures::of(Some("0.15.0")).version_read());
    }

    /// An edge build serves what the release before it does: `0.15.1-edge` came after 0.15.0,
    /// `0.14.1-edge` before it, and a `0.15.0` prerelease is not 0.15.0.
    #[test]
    fn an_edge_build_serves_the_release_before_it() {
        let every: Vec<_> = FEATURES.iter().map(|(f, _)| *f).collect();
        assert_eq!(
            has_all(&ServerFeatures::of(Some("0.15.1-edge+54ced5d"))),
            every
        );
        assert_eq!(
            has_all(&ServerFeatures::of(Some("0.14.1-edge+7711e4a"))),
            []
        );
        assert_eq!(
            has_all(&ServerFeatures::of(Some("0.15.0-edge+50283ce"))),
            []
        );
        assert_eq!(has_all(&ServerFeatures::of(Some("0.15.0-dev"))), []);
        assert_eq!(has_all(&ServerFeatures::of(Some("v0.15.0"))), every);
    }

    /// A version Studio cannot read, or none, is the oldest supported release: nothing new is
    /// asked of the server.
    #[test]
    fn an_unreadable_version_is_the_oldest_supported() {
        for version in [
            None,
            Some(""),
            Some("unknown"),
            Some("0.15"),
            Some("0.13.2"),
        ] {
            let features = ServerFeatures::of(version);
            assert_eq!(features, ServerFeatures::oldest(), "{version:?}");
            assert_eq!(has_all(&features), [], "{version:?}");
            assert_eq!(features.release().to_string(), FLOOR);
        }
        assert!(!ServerFeatures::default().version_read());
        assert!(ServerFeatures::default().serves_same(&ServerFeatures::of(Some("0.14.2"))));
        assert!(!ServerFeatures::default().serves_same(&ServerFeatures::of(Some("0.15.0"))));
    }

    /// Every feature is in the docs' table with the release its first span begins at, so the two
    /// cannot drift.
    #[test]
    fn every_feature_is_named_in_the_docs_with_its_release() {
        const DOC: &str = include_str!("../../../docs/deferred-engine-changes.md");
        for (feature, spans) in FEATURES {
            let name = format!("`{feature:?}`");
            let row = DOC
                .lines()
                .find(|line| line.starts_with(&format!("| {name} |")))
                .unwrap_or_else(|| panic!("{name} is not in docs/deferred-engine-changes.md"));
            let first = spans[0].from;
            assert!(
                row.contains(&format!("`{first}`")),
                "{name}'s row does not name release {first}: {row}"
            );
        }
        let names: std::collections::HashSet<_> = FEATURES.iter().map(|(f, _)| *f).collect();
        assert_eq!(names.len(), FEATURES.len(), "a feature is listed twice");
    }

    /// A rule served in one release and taken back in the next (Omnigraph 0.17.0's graph
    /// listing, reverted in 0.17.1) is a span with an end: no arithmetic on "first release"
    /// could say it.
    #[test]
    fn a_revert_is_a_span_with_an_end() {
        let spans = [Served {
            from: "0.17.0",
            until: Some("0.17.1"),
        }];
        let has = |v: &str| served(&spans, &version(v));
        assert!(!has("0.16.0") && has("0.17.0") && !has("0.17.1") && !has("0.18.0"));
        // An edge build names the release it leads to and serves what the one before did, so
        // `0.17.1-edge` is still in the span, and 0.17.1 itself is the first past the revert.
        assert!(has("0.17.1-edge+abc") && !has("0.16.0"));
        // A feature can be served twice.
        let twice = [since_to("0.15.0", "0.16.0"), since_to("0.17.0", "0.17.1")];
        let has = |v: &str| served(&twice, &version(v));
        assert!(has("0.15.2") && !has("0.16.0") && has("0.17.0") && !has("0.17.1"));
    }

    fn since_to(from: &'static str, until: &'static str) -> Served {
        Served {
            from,
            until: Some(until),
        }
    }

    /// The table is well formed: spans in order, not touching, each beginning at or after the
    /// floor, and every release named is semver.
    #[test]
    fn the_table_is_well_formed() {
        for (feature, spans) in FEATURES {
            assert!(!spans.is_empty(), "{feature:?} has no span");
            let mut at = oldest();
            for span in *spans {
                let from = version(span.from);
                assert!(from >= at, "{feature:?}: spans out of order or touching");
                if let Some(until) = span.until {
                    let until = version(until);
                    assert!(until > from, "{feature:?}: a span ends before it begins");
                    at = until;
                } else {
                    at = Version::new(u64::MAX, 0, 0);
                }
            }
        }
    }

    /// The tested set begins at the floor and is ascending. `script/check-compat-docs.py`
    /// checks that CI's rows and the live test's are these.
    #[test]
    fn the_tested_set_begins_at_the_floor() {
        assert_eq!(TESTED[0], FLOOR);
        assert!(TESTED.windows(2).all(|w| version(w[0]) < version(w[1])));
    }

    /// The agent's CLI is the same as or newer than the CLI Studio drives for targets.
    #[test]
    fn the_agent_cli_is_no_older_than_the_targets_cli() {
        assert!(version(AGENT_CLI_FIRST_RELEASE) >= version(CLI_FIRST_RELEASE));
        assert!(version(CLI_FIRST_RELEASE) >= oldest());
    }

    fn features(version: &str) -> ServerFeatures {
        ServerFeatures::of(Some(version))
    }

    /// Which side is out of date comes from the numbers; each text names both versions and says
    /// what to do.
    #[test]
    fn a_contract_mismatch_says_which_side_is_out_of_date() {
        let older = contract_mismatch(Some("0.13"));
        assert_eq!(older.side, Side::ServerOlder);
        assert!(older.headline.contains("0.13") && older.headline.contains("0.14"));
        assert!(older.remedy.contains("upgrade it to Omnigraph 0.14.0"));
        let newer = contract_mismatch(Some("0.15"));
        assert_eq!(newer.side, Side::ServerNewer);
        assert!(newer.headline.contains("0.15") && newer.headline.contains("0.17.1"));
        assert!(newer.remedy.starts_with("Update Studio"));
        assert_eq!(contract_mismatch(Some("1.0")).side, Side::ServerNewer);
        assert_eq!(contract_mismatch(Some("0.9")).side, Side::ServerOlder);
        for odd in [None, Some(""), Some("abc"), Some("0")] {
            assert_eq!(contract_mismatch(odd).side, Side::Unknown, "{odd:?}");
        }
    }

    /// A release is tested, newer than any tested, or neither; one that cannot be read says so.
    #[test]
    fn a_release_stands_against_the_tested_set() {
        for tested in TESTED {
            assert_eq!(features(tested).standing(), Standing::Tested, "{tested}");
        }
        assert_eq!(features("0.18.0").standing(), Standing::NewerThanTested);
        assert_eq!(features("1.2.3").standing(), Standing::NewerThanTested);
        assert_eq!(features("0.16.1").standing(), Standing::Untested);
        assert_eq!(features("0.17.0-edge+abc").standing(), Standing::Untested);
        assert_eq!(
            features("0.17.2-edge+abc").standing(),
            Standing::NewerThanTested
        );
        assert_eq!(features("unknown").standing(), Standing::Unreadable);
        assert_eq!(
            features("0.17.1").standing_text(),
            "Omnigraph 0.17.1 · tested"
        );
        assert!(
            features("0.18.0")
                .standing_text()
                .contains("newer than this Studio")
        );
        assert!(
            features("")
                .standing_text()
                .contains("did not say which release")
        );
    }
}
