//! Studio's server-facing code against a real Omnigraph server (spec 053).
//!
//! The rest of the workspace is tested against fakes. This test starts `script/dev-server` (the
//! same script a person runs, so its CLI use is part of what is proved) with the release under
//! test and drives `graph_client` and `graph_store::ServerFeatures` over HTTP. It is ignored by
//! default; CI runs it per release (`.github/workflows/compat.yml`), a person with
//! `OMNIGRAPH_BIN`, `OMNIGRAPH_SERVER_BIN` and `STUDIO_COMPAT_EXPECT` (the release's version,
//! for example `0.18.0`) set runs it with `--ignored`.
//!
//! Each release has one row in [`ROWS`]: what that release's `/healthz` says and which features
//! Studio takes it to serve. A server that answers differently from its row is a finding: either
//! the row, or Studio's feature table, is wrong for it.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use graph_client::api::{BranchCreateRequest, BranchMergeRequest, ChangeRequest, QueryRequest};
use graph_client::{Contract, FeedAt, GraphClient, MergePreview, WriteOutcome};
use graph_store::{ServerFeature, ServerFeatures};

/// What a release is expected to answer. The features Studio takes it to serve are not repeated
/// here: they are `graph_store::FEATURES`, the one table, and are proved below only where the
/// server's own answer shows them (`DetailedBranchList`: `details` present exactly when
/// served). The rest of the table is Studio's claim, not verified by this test.
struct Row {
    version: &'static str,
    /// The contract the release's server answers in, and the CLI the script runs reports.
    contract: Contract,
    /// `internal_schema_version` of `/healthz`: the highest storage format the server writes.
    storage: i32,
}

use ServerFeature::*;

/// Every published release from the floor, including the managed conformance
/// release named by `MANAGED_PIN` in the compatibility workflow.
/// `script/check-compat-docs.py` checks these rows against `graph_store::TESTED`.
const ROWS: &[Row] = &[
    Row {
        version: "0.14.0",
        contract: Contract::V0_14,
        storage: 16,
    },
    Row {
        version: "0.15.0",
        contract: Contract::V0_14,
        storage: 16,
    },
    Row {
        version: "0.16.0",
        contract: Contract::V0_14,
        storage: 17,
    },
    Row {
        version: "0.17.0",
        contract: Contract::V0_14,
        storage: 18,
    },
    Row {
        version: "0.17.1",
        contract: Contract::V0_14,
        storage: 18,
    },
    Row {
        version: "0.18.0",
        contract: Contract::V0_14,
        storage: 20,
    },
    Row {
        version: "0.18.1",
        contract: Contract::V0_14,
        storage: 20,
    },
];

/// Builds that speak a contract no release does yet, which Studio has been run against from the
/// engine's source tree (`graph_store::compat::UNRELEASED`, spec 065). Not releases, so not
/// `graph_store::TESTED`, and CI does not run them: a person with that tree's binaries does.
const UNRELEASED: &[Row] = &[Row {
    version: "0.19.0",
    contract: Contract::V1,
    storage: 20,
}];

const TOKEN: &str = "dev-token";

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

/// `script/dev-server`, stopped when dropped.
struct DevServer {
    child: Child,
    data: PathBuf,
    base: String,
}

impl DevServer {
    fn start(port: u16) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let data = std::env::temp_dir().join(format!("studio-compat-{}", std::process::id()));
        std::fs::remove_dir_all(&data).ok();
        let bind = format!("127.0.0.1:{port}");
        let child = Command::new(root.join("script/dev-server"))
            .env("STUDIO_DEV_DATA", &data)
            .env("STUDIO_DEV_BIND", &bind)
            .stdin(Stdio::null())
            .spawn()
            .expect("script/dev-server starts");
        Self {
            child,
            data,
            base: format!("http://{bind}"),
        }
    }
}

impl Drop for DevServer {
    fn drop(&mut self) {
        // SIGTERM through `kill`, so the script's trap stops the server and releases its lock.
        Command::new("kill")
            .arg(self.child.id().to_string())
            .status()
            .ok();
        self.child.wait().ok();
        std::fs::remove_dir_all(&self.data).ok();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
#[ignore = "needs: OMNIGRAPH_BIN, OMNIGRAPH_SERVER_BIN and STUDIO_COMPAT_EXPECT; CI runs it per release"]
fn studio_reads_and_writes_a_real_server() {
    let expect = env("STUDIO_COMPAT_EXPECT");
    let row = ROWS
        .iter()
        .chain(UNRELEASED)
        .find(|row| row.version == expect)
        .unwrap_or_else(|| panic!("ROWS has no row for {expect}; add one"));
    let mut server = DevServer::start(free_port());
    let http: Arc<dyn http_client::HttpClient> =
        Arc::new(reqwest_client::ReqwestClient::user_agent("studio-compat").unwrap());
    let client = GraphClient::new(&server.base, Some(TOKEN.into()), http).unwrap();

    smol::block_on(async {
        // The script seeds two graphs before it serves: wait for the server, not for a fixed time.
        let started = Instant::now();
        let health = loop {
            if let Ok(Some(status)) = server.child.try_wait() {
                panic!("script/dev-server ended early: {status}");
            }
            match client.health().await {
                Ok(health) => break health,
                Err(error) if started.elapsed() > Duration::from_secs(180) => {
                    panic!("no health answer in 180 s: {error}")
                }
                Err(_) => smol::Timer::after(Duration::from_millis(500)).await,
            };
        };

        // S1, profile: what the server says of itself, and what Studio makes of it.
        assert_eq!(
            health.contract.as_deref(),
            Some(row.contract.header_value()),
            "contract header"
        );
        assert_eq!(health.contract(), Some(row.contract));
        assert_eq!(health.health.status, "ok");
        assert_eq!(health.health.version, row.version);
        assert_eq!(health.health.internal_schema_version, Some(row.storage));
        let features = ServerFeatures::of(Some(&health.health.version));
        assert!(features.version_read());

        // S2, reads: every route Studio's views read, decoded by the real types.
        let graphs = client.graphs().await.expect("GET /graphs");
        let mut ids: Vec<_> = graphs.graphs.iter().map(|g| g.graph_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["knowledge", "notes"]);
        // A static token is refused discovery on some releases and admitted on others (0.17.0
        // lists graphs the credential holds a permission on; 0.17.1 lists them all again), so
        // this records that the answer reads when there is one, and pins no rule.
        if let Ok(found) = client.discover_graphs().await {
            assert!(
                found
                    .graphs
                    .iter()
                    .all(|g| ids.contains(&g.graph_id.as_str()))
            );
        }
        // A server answers health before its graphs have opened (503 `graph_unavailable`, which a
        // read may retry): the first protected read waits for them.
        let schema = loop {
            match client.schema("knowledge").await {
                Err(graph_client::ReadError::Refused(refused))
                    if refused.status == 503 && started.elapsed() < Duration::from_secs(180) =>
                {
                    smol::Timer::after(Duration::from_millis(500)).await;
                }
                other => break other.expect("schema"),
            }
        };
        assert!(!schema.schema_source.is_empty());
        let snapshot = client
            .snapshot("knowledge", "main")
            .await
            .expect("snapshot");
        assert!(!snapshot.datasets.is_empty());
        let count = client
            .query(
                "knowledge",
                &QueryRequest {
                    query: "query n() { match { $p: Person } return { count($p) as n } }".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("POST /query");
        assert_eq!(count.row_count, 1);
        let access = client
            .access("knowledge", Some("main"), None)
            .await
            .expect("access");
        assert!(!access.actions.is_empty());
        let branches = client.branches("knowledge").await.expect("branches");
        assert!(branches.branches.contains(&"main".to_string()));
        // The one feature the server's answer shows both ways: `details` are sent exactly where
        // the table says the release serves them (a floor server ignores the parameter).
        let detailed = client
            .branches_detailed("knowledge")
            .await
            .expect("detailed");
        assert_eq!(
            detailed.details.is_some(),
            features.has(DetailedBranchList),
            "DetailedBranchList on {}",
            row.version
        );
        client.stored_queries("knowledge").await.expect("queries");
        client
            .commit_page("knowledge", "main", 5, None)
            .await
            .expect("history");

        // S3, writes: a branch, a mutation on it, and the branch gone. A write is judged by the
        // contract header and its body, never resent.
        let branch = "compat/probe";
        match client
            .create_branch(
                "knowledge",
                &BranchCreateRequest {
                    name: branch.into(),
                    from: Some("main".into()),
                    from_commit: None,
                },
            )
            .await
        {
            WriteOutcome::Committed(_) => {}
            other => panic!("create_branch: {other:?}"),
        }
        match client
            .mutate(
                "knowledge",
                &ChangeRequest {
                    query:
                        "query add() { insert Company { slug: \"compat-probe\", name: \"Probe\" } }"
                            .into(),
                    branch: Some(branch.into()),
                    ..Default::default()
                },
                None,
            )
            .await
        {
            WriteOutcome::Committed(out) => assert!(out.commit.is_some()),
            other => panic!("mutate: {other:?}"),
        }
        // The key read Studio makes before it inserts a keyed row finds the row by its meta-field,
        // under the alias it asked for, on every contract.
        let key = client
            .query(
                "knowledge",
                &QueryRequest {
                    query: "query k() { match { $c: Company { slug: \"compat-probe\" } } return { $c.@id as id } limit 1 }".into(),
                    branch: Some(branch.into()),
                    ..Default::default()
                },
            )
            .await
            .expect("the key read");
        assert_eq!(key.rows[0]["id"], "compat-probe");
        // What an insert of a key a row holds does is what Studio's read before it is for: a
        // server of contract 1 refuses it (nothing written), the floor's replaces the row.
        let again = client
            .mutate(
                "knowledge",
                &ChangeRequest {
                    query:
                        "query add() { insert Company { slug: \"compat-probe\", name: \"Other\" } }"
                            .into(),
                    branch: Some(branch.into()),
                    ..Default::default()
                },
                None,
            )
            .await;
        match (row.contract, &again) {
            (Contract::V1, WriteOutcome::Refused(_)) => {}
            (Contract::V1, other) => panic!("an insert of a held key on contract 1: {other:?}"),
            (Contract::V0_14, _) => {}
        }
        // The reads a review makes of the branch and a merge of it, and the merge itself: every
        // route's query string and body is one the contract accepts (it refuses a stray field).
        let history = client
            .commit_page("knowledge", branch, 50, None)
            .await
            .expect("history of the branch");
        let (newest, oldest) = (
            history.commits.first().expect("a commit"),
            history.commits.last().expect("a commit"),
        );
        client
            .commit("knowledge", &newest.graph_commit_id)
            .await
            .expect("GET a commit");
        client
            .commit_changes("knowledge", &newest.graph_commit_id, None, 20)
            .await
            .expect("a commit's changes");
        client
            .diff(
                "knowledge",
                &oldest.graph_commit_id,
                &newest.graph_commit_id,
                None,
                20,
            )
            .await
            .expect("a diff");
        client
            .merge_base("knowledge", branch, "main")
            .await
            .expect("merge-base");
        match client
            .merge_preview("knowledge", branch, "main")
            .await
            .expect("a merge preview")
        {
            MergePreview::Merges(_) => {}
            MergePreview::Conflicts(conflicts) => panic!("conflicts: {conflicts:?}"),
        }
        client
            .changes("knowledge", "main", FeedAt::Start("now"), &[], 10)
            .await
            .expect("the change feed");
        match client
            .merge(
                "knowledge",
                &BranchMergeRequest {
                    source: branch.into(),
                    target: Some("main".into()),
                    delete_branch: false,
                    dry_run: false,
                },
            )
            .await
        {
            WriteOutcome::Committed(_) => {}
            other => panic!("merge: {other:?}"),
        }
        match client.delete_branch("knowledge", branch).await {
            WriteOutcome::Committed(_) => {}
            other => panic!("delete_branch: {other:?}"),
        }
    });
}

/// Every row names a release the feature table can place, so a typo in a row fails offline.
#[test]
fn every_row_is_a_release_studio_reads() {
    for row in ROWS.iter().chain(UNRELEASED) {
        assert!(
            ServerFeatures::of(Some(row.version)).version_read(),
            "{}",
            row.version
        );
    }
}
