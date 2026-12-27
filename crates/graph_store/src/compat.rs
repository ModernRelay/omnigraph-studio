//! What Studio supports of an Omnigraph server and its CLI, and which server features it may
//! use on a connection (specs 003 and 052).
//!
//! This module is the one owner of the supported range: the floor, the releases CI proves
//! ([`TESTED`]) and the table of features ([`FEATURES`]). Prose that states any of it
//! (`AGENTS.md`, the docs, the release notes, the constitution) is checked against it by
//! `script/check-compat-docs.py`, as are CI's range and the live test's rows, and by tests below
//! and in `tests/live_compat.rs`. Nothing else types a release number as a claim.
//!
//! Every server Studio connects to speaks one HTTP contract ([`graph_client::Contract`]): `0.14`, which every release up to 0.18.1 speaks, or `1`, which no release speaks yet (spec 065). Within a contract a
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

/// The releases CI proves Studio against, the rows of `tests/live_compat.rs`: the floor, every
/// release since, and the version the managed cluster pins. CI runs every published release from
/// the floor up (`.github/workflows/compat.yml`), so a release with no row fails there until it
/// is added. What Studio claims to support is this set; a release outside it, newer or between,
/// is taken on the strength of the contract and the table, and reported as untested.
pub const TESTED: &[&str] = &[
    "0.14.0", "0.15.0", "0.16.0", "0.17.0", "0.17.1", "0.18.0", "0.18.1",
];

/// A build of Omnigraph that no release carries yet and that speaks a contract no release does,
/// which Studio has been run against (spec 065). It is not [`TESTED`]: CI runs releases, and this
/// is a source tree's build, so what Studio claims of it is what the live test and the spec's
/// validation log record, and no more. When a release carries the contract, it becomes a row of
/// [`TESTED`] and leaves this table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreleased {
    /// The contract it answers in.
    pub contract: graph_client::Contract,
    /// What its `/healthz` calls its version.
    pub version: &'static str,
    /// The change that introduced the contract.
    pub source: &'static str,
    /// The commit whose OpenAPI document `graph_client/openapi/contract-1/` holds.
    pub commit: &'static str,
}

/// Every [`Unreleased`] build Studio speaks to. `script/check-compat-docs.py` checks the live
/// test's rows and the document against it.
pub const UNRELEASED: &[Unreleased] = &[Unreleased {
    contract: graph_client::Contract::V1,
    version: "0.19.0",
    source: "ModernRelay/omnigraph#1796 and #1813",
    commit: "0ed1c735",
}];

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
    /// `GET /graphs/discovery` lists only the graphs the caller holds some permission on
    /// (Omnigraph 0.17.0, #1544); 0.17.1 took it back (#1562) and lists every graph to an
    /// admitted identity again, as 0.16 and earlier did. Studio reads graph ids only, so nothing
    /// it does changes; the rule is recorded here because it is the case a "first release"
    /// table cannot express, and so that it has one owner, not the six copies #179 wrote.
    GraphDiscoveryHeldOnly,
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

/// One feature: the name of the capability it is, and the spans of releases that serve it.
///
/// The capability name is the name Omnigraph's declaration (`capabilities` of `/healthz`,
/// omnigraph#1629) will give the same rule: dotted, naming a client-visible rule and never a
/// release or a pull request, and a rule that changes incompatibly gets a new name. Studio
/// proposes the names for rules the declaration does not list yet (omnigraph#1635 lists
/// `schema.unique.scalars_only` among its first); reconcile the others when it ships. Once a
/// server declares, the declared set decides and this table is the frozen fallback for servers
/// that predate it ([`legacy_capabilities`]).
#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub feature: ServerFeature,
    pub capability: &'static str,
    pub served: &'static [Served],
}

const fn row(feature: ServerFeature, capability: &'static str, served: &'static [Served]) -> Row {
    Row {
        feature,
        capability,
        served,
    }
}

/// Every feature, with its capability name and the releases that serve it. Keep it in step with
/// the "Server features" table in `docs/deferred-engine-changes.md` (a test checks it).
pub const FEATURES: &[Row] = &[
    row(
        ServerFeature::RankedReadOutput,
        "reads.ranking",
        &[since("0.15.0")],
    ),
    row(
        ServerFeature::DetailedBranchList,
        "branches.list.detailed",
        &[since("0.15.0")],
    ),
    row(
        ServerFeature::AccessClientId,
        "access.client_id",
        &[since("0.15.0")],
    ),
    row(
        ServerFeature::CardMinimumOnEveryWrite,
        "writes.card_minimum_on_every_write",
        &[since("0.15.0")],
    ),
    row(
        ServerFeature::NotAdmittedCode,
        "http.not_admitted_403",
        &[since("0.15.0")],
    ),
    row(
        ServerFeature::UniqueOnScalarsOnly,
        "schema.unique.scalars_only",
        &[since("0.15.0")],
    ),
    // Served by 0.17.0 only: #1544 and its revert #1562.
    row(
        ServerFeature::GraphDiscoveryHeldOnly,
        "graphs.discovery.permission_filtered",
        &[Served {
            from: "0.17.0",
            until: Some("0.17.1"),
        }],
    ),
];

/// The capability names the table says a server of `version` serves, sorted: the frozen legacy
/// answer for a server that declares none, in the form a declaration will take.
pub fn legacy_capabilities(version: Option<&str>) -> Vec<&'static str> {
    let features = ServerFeatures::of(version);
    let mut names: Vec<_> = FEATURES
        .iter()
        .filter(|row| features.has(row.feature))
        .map(|row| row.capability)
        .collect();
    names.sort_unstable();
    names
}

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

/// A contract header value as a position among the contracts: the dotted `0.N` form that
/// Omnigraph wrote until contract 1, and the decimal integer it writes since. Nothing else is a
/// contract, so `1.0`, `01` and `v1` are none (the server refuses them too).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Numbered {
    /// `0.N`, the form up to `0.14` and the edge builds `0.15` and `0.16`.
    Dotted(u64),
    /// `N`, an exact decimal integer from 1 up.
    Whole(u64),
}

fn numbered(text: &str) -> Option<Numbered> {
    let exact = |digits: &str| {
        let number: u64 = digits.parse().ok()?;
        (number.to_string() == digits).then_some(number)
    };
    match text.split_once('.') {
        Some(("0", minor)) => exact(minor).map(Numbered::Dotted),
        Some(_) => None,
        None => exact(text)
            .filter(|number| *number >= 1)
            .map(Numbered::Whole),
    }
}

/// The contracts Studio speaks, as a sentence part: `0.14 and 1`.
fn spoken() -> String {
    graph_client::Contract::ALL
        .map(|contract| contract.header_value())
        .join(" and ")
}

/// The newest release in [`TESTED`].
pub fn newest_tested() -> &'static str {
    TESTED.last().expect("TESTED names the floor at least")
}

/// What a server that answers contract `served` (the `omnigraph-http-api` header; `None` when it
/// sent none) is to Studio, which speaks every [`graph_client::Contract`].
///
/// A value Studio speaks is not a mismatch and has no row here; this says which side is out of
/// date for the rest, by position: older than the oldest Studio speaks, or between two (an edge
/// build's `0.15`, which no release served), is the server's to upgrade; newer than the newest is
/// Studio's.
pub fn contract_mismatch(served: Option<&str>) -> Mismatch {
    let ours = spoken();
    let newest = graph_client::Contract::ALL
        .last()
        .expect("one contract at least");
    let newest_ours = numbered(newest.header_value());
    let side = match served.and_then(numbered) {
        Some(theirs) if Some(theirs) > newest_ours => Side::ServerNewer,
        Some(_) => Side::ServerOlder,
        None => Side::Unknown,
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
            "Update Studio (Check for Updates). If there is no newer Studio yet, this one \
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
         Omnigraph {FLOOR} to {}. The server may be a newer release, an older build, or not an \
         Omnigraph server. Update Studio (Check for Updates), or ask the server's \
         administrator which release it runs.",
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
            .find(|row| row.feature == feature)
            .is_some_and(|row| served(row.served, &self.release))
    }

    /// Whether `other` serves the same features: another release can serve the same ones.
    pub fn serves_same(&self, other: &Self) -> bool {
        FEATURES
            .iter()
            .all(|row| self.has(row.feature) == other.has(row.feature))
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
            .map(|row| row.feature)
            .filter(|f| features.has(*f))
            .collect()
    }

    /// The six 0.15.0 added, which every later release serves.
    const SINCE_0_15: [ServerFeature; 6] = [
        ServerFeature::RankedReadOutput,
        ServerFeature::DetailedBranchList,
        ServerFeature::AccessClientId,
        ServerFeature::CardMinimumOnEveryWrite,
        ServerFeature::NotAdmittedCode,
        ServerFeature::UniqueOnScalarsOnly,
    ];

    fn since_0_15_and(extra: &[ServerFeature]) -> Vec<ServerFeature> {
        let mut every = SINCE_0_15.to_vec();
        every.extend_from_slice(extra);
        every
    }

    /// Each release serves the features of its own and earlier releases, none later, and the one
    /// rule a release took back (0.17.0's graph discovery) is served by that release alone.
    #[test]
    fn each_release_serves_its_features() {
        let held = ServerFeature::GraphDiscoveryHeldOnly;
        let of = |v: &str| has_all(&ServerFeatures::of(Some(v)));
        assert_eq!(of("0.14.0"), []);
        assert_eq!(of("0.14.3"), []);
        assert_eq!(of("0.15.0"), SINCE_0_15);
        assert_eq!(of("0.15.2"), SINCE_0_15);
        assert_eq!(of("0.16.0"), SINCE_0_15);
        assert_eq!(of("0.17.0"), since_0_15_and(&[held]));
        assert_eq!(of("0.17.1"), SINCE_0_15);
        assert_eq!(of("0.18.0"), SINCE_0_15);
        assert_eq!(of("1.0.0"), SINCE_0_15);
        assert!(ServerFeatures::of(Some("0.15.0")).version_read());
    }

    /// An edge build serves what the release before it does: `0.15.1-edge` came after 0.15.0,
    /// `0.14.1-edge` before it, and a `0.15.0` prerelease is not 0.15.0.
    #[test]
    fn an_edge_build_serves_the_release_before_it() {
        let every = SINCE_0_15.to_vec();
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

    /// Every feature is in the docs' table with its capability name, the release its first span
    /// begins at, and the release a span ends at, so the two cannot drift.
    #[test]
    fn every_feature_is_named_in_the_docs_with_its_capability_and_releases() {
        const DOC: &str = include_str!("../../../docs/deferred-engine-changes.md");
        for row in FEATURES {
            let name = format!("`{:?}`", row.feature);
            let line = DOC
                .lines()
                .find(|line| line.starts_with(&format!("| {name} |")))
                .unwrap_or_else(|| panic!("{name} is not in docs/deferred-engine-changes.md"));
            assert!(
                line.contains(&format!("| `{}` |", row.capability)),
                "{name}'s row does not name capability {}: {line}",
                row.capability
            );
            for span in row.served {
                assert!(
                    line.contains(&format!("`{}`", span.from)),
                    "{name}'s row does not name release {}: {line}",
                    span.from
                );
                if let Some(until) = span.until {
                    assert!(
                        line.contains(&format!("until `{until}`")),
                        "{name}'s row does not say it ends at {until}: {line}"
                    );
                }
            }
        }
        let names: std::collections::HashSet<_> = FEATURES.iter().map(|r| r.feature).collect();
        assert_eq!(names.len(), FEATURES.len(), "a feature is listed twice");
    }

    /// Capability names are dotted, lower case, unique, and name a rule, never a release or a pull
    /// request (omnigraph#1629's naming rule); the legacy set is these names, sorted.
    #[test]
    fn capability_names_are_stable_names_and_the_legacy_set_is_derived_from_them() {
        let mut seen = std::collections::HashSet::new();
        for row in FEATURES {
            let name = row.capability;
            assert!(seen.insert(name), "{name} is named twice");
            let parts: Vec<_> = name.split('.').collect();
            assert!(parts.len() >= 2, "{name} is not dotted");
            assert!(
                parts.iter().all(|p| {
                    !p.is_empty()
                        && p.chars()
                            .all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit())
                        && !p.chars().next().unwrap().is_ascii_digit()
                }),
                "{name}: parts are lower_snake and begin with a letter"
            );
            assert!(
                !name.contains("pr_") && !name.contains("from_") && !name.contains("0_1"),
                "{name} names a release or a PR"
            );
        }
        assert_eq!(legacy_capabilities(Some("0.14.0")), Vec::<&str>::new());
        let at_0_17_0 = legacy_capabilities(Some("0.17.0"));
        assert!(at_0_17_0.windows(2).all(|w| w[0] < w[1]), "sorted");
        assert!(at_0_17_0.contains(&"graphs.discovery.permission_filtered"));
        assert!(
            !legacy_capabilities(Some("0.17.1")).contains(&"graphs.discovery.permission_filtered")
        );
        assert!(legacy_capabilities(Some("0.17.1")).contains(&"schema.unique.scalars_only"));
    }

    /// A span with an end, and a feature served twice, in the table's own arithmetic. The real
    /// case is `GraphDiscoveryHeldOnly` (0.17.0's graph listing, reverted in 0.17.1): no
    /// "first release" could say it.
    #[test]
    fn a_revert_is_a_span_with_an_end() {
        let spans = [Served {
            from: "0.17.0",
            until: Some("0.17.1"),
        }];
        let has = |v: &str| served(&spans, &version(v));
        assert!(!has("0.16.0") && has("0.17.0") && !has("0.17.1") && !has("0.18.0"));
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
        for row in FEATURES {
            let (feature, spans) = (row.feature, row.served);
            assert!(!spans.is_empty(), "{feature:?} has no span");
            let mut at = oldest();
            for span in spans {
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
    /// checks that the live test's rows are these and that CI's range starts at the floor.
    #[test]
    fn the_tested_set_begins_at_the_floor() {
        assert_eq!(TESTED[0], FLOOR);
        assert!(TESTED.windows(2).all(|w| version(w[0]) < version(w[1])));
    }

    fn features(version: &str) -> ServerFeatures {
        ServerFeatures::of(Some(version))
    }

    /// Which side is out of date comes from the numbers; each text names both versions and says
    /// what to do.
    #[test]
    fn an_unreleased_build_is_no_release_and_names_the_contract_no_release_speaks() {
        for build in UNRELEASED {
            assert!(!TESTED.contains(&build.version), "{}", build.version);
            assert!(
                graph_client::Contract::ALL.contains(&build.contract),
                "{}",
                build.version
            );
            // A release serves contract 0.14, so a build speaking another is not one of them.
            assert_ne!(build.contract, graph_client::Contract::V0_14);
            // Taken for newer than any release tested: Studio works from the contract and the
            // table, and says it is untested.
            assert_eq!(
                ServerFeatures::of(Some(build.version)).standing(),
                Standing::NewerThanTested
            );
        }
    }

    #[test]
    fn a_contract_mismatch_says_which_side_is_out_of_date() {
        let older = contract_mismatch(Some("0.13"));
        assert_eq!(older.side, Side::ServerOlder);
        assert!(older.headline.contains("0.13") && older.headline.contains("0.14"));
        assert!(older.remedy.contains("upgrade it to Omnigraph 0.14.0"));
        // The edge builds' 0.15 and 0.16 were served by no release, and are before contract 1.
        let edge = contract_mismatch(Some("0.15"));
        assert_eq!(edge.side, Side::ServerOlder);
        assert_eq!(contract_mismatch(Some("0.9")).side, Side::ServerOlder);
        let newer = contract_mismatch(Some("2"));
        assert_eq!(newer.side, Side::ServerNewer);
        assert!(newer.headline.contains("contract 2") && newer.headline.contains(newest_tested()));
        assert!(newer.headline.contains("0.14 and 1"), "{}", newer.headline);
        assert!(newer.remedy.starts_with("Update Studio"));
        assert_eq!(contract_mismatch(Some("17")).side, Side::ServerNewer);
        // A contract is exact: no other spelling of one is read as a number.
        for alias in [
            "1.0", "01", "v1", " 1", "1,1", "0.014", "0.14.0", "+1", "2.0",
        ] {
            assert_eq!(
                contract_mismatch(Some(alias)).side,
                Side::Unknown,
                "{alias:?}"
            );
        }
        for odd in [
            None,
            Some(""),
            Some("abc"),
            Some("0"),
            Some("-1"),
            Some("0."),
        ] {
            assert_eq!(contract_mismatch(odd).side, Side::Unknown, "{odd:?}");
        }
    }

    /// A release is tested, newer than any tested, or neither; one that cannot be read says so.
    #[test]
    fn a_release_stands_against_the_tested_set() {
        for tested in TESTED {
            assert_eq!(features(tested).standing(), Standing::Tested, "{tested}");
        }
        assert_eq!(features("0.18.2").standing(), Standing::NewerThanTested);
        assert_eq!(features("1.2.3").standing(), Standing::NewerThanTested);
        assert_eq!(features("0.16.1").standing(), Standing::Untested);
        assert_eq!(features("0.17.0-edge+abc").standing(), Standing::Untested);
        assert_eq!(features("0.17.2-edge+abc").standing(), Standing::Untested);
        assert_eq!(
            features("0.18.2-edge+abc").standing(),
            Standing::NewerThanTested
        );
        assert_eq!(features("unknown").standing(), Standing::Unreadable);
        assert_eq!(
            features("0.18.1").standing_text(),
            "Omnigraph 0.18.1 · tested"
        );
        assert!(
            features("0.18.2")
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
