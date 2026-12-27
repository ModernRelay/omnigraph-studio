//! Studio with the Omnigraph CLI that sends spec 053's links (`protocols.studio` 2): the
//! operator file the CLI writes, the links `omnigraph studio` prints, a real server that asks
//! for a token, and the one-time move with an operator file the CLI wrote.
//!
//! Each test runs the CLI `OMNIGRAPH_JOINT_CLI` names, and the server test also the
//! `omnigraph-server` `OMNIGRAPH_JOINT_SERVER` names. With either unset, a test says so and passes
//! without checking anything: `cargo test` stays offline. `script/joint-test` builds Studio,
//! takes both from an Omnigraph build, and runs them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::TestAppContext;
use graph_client::Unauthorized;
use graph_store::graph_list::{Address, At, Entry, GraphList, Origin};
use graph_store::operator_file::{self, OperatorFile, Read};
use graph_store::sign_in::MemoryKeychain;
use graph_store::{ClusterIdentity, Connection, ConnectionRegistry, ConnectionState};
use studio_workspace::Workspace;

use crate::deep_link::{self, DeepLink};

/// The CLI under test, or `None` with the reason said.
fn cli(test: &str) -> Option<PathBuf> {
    match std::env::var_os("OMNIGRAPH_JOINT_CLI") {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            eprintln!(
                "{test}: skipped, set OMNIGRAPH_JOINT_CLI to an `omnigraph` of protocols.studio 2 \
                 (script/joint-test does)"
            );
            None
        }
    }
}

/// The CLI with its own operator home, `home`; never the person's.
fn og(cli: &Path, home: &Path, args: &[&str], input: Option<&str>) -> std::process::Output {
    let mut command = Command::new(cli);
    command
        .args(args)
        .env("OMNIGRAPH_HOME", home)
        .env("NO_COLOR", "1")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("the CLI runs");
    if let Some(input) = input {
        use std::io::Write as _;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

/// An operator home holding the server target `local` at `endpoint` (default graph
/// `knowledge`), added by the CLI, and, by hand, the profile `work` and the managed target
/// `prod` of it, as the CLI's own documentation writes them.
fn operator_home(cli: &Path, endpoint: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let target = format!(
        r#"{{"kind":"server","endpoint":"{endpoint}","auth":{{"provider":"anonymous"}},"default_graph":"knowledge"}}"#
    );
    let added = og(cli, home.path(), &["target", "add", "local"], Some(&target));
    assert!(
        added.status.success(),
        "target add: {}",
        String::from_utf8_lossy(&added.stderr)
    );
    let path = home.path().join("config.yaml");
    let written = std::fs::read_to_string(&path).unwrap();
    let managed = written
        .replace(
            "profiles: {}\n",
            "profiles:\n  work:\n    api: HTTPS://Control.Acme.Example:443/v1/\n    \
             organization_id: org_1\n    auth: {provider: omnigraph}\n",
        )
        .replace(
            "targets:\n",
            "targets:\n  prod:\n    kind: managed\n    profile: work\n    cluster_id: cl-1\n    \
             cluster_incarnation: inc-1\n    endpoint: https://cl-1.data.acme.example\n",
        );
    assert_ne!(
        managed, written,
        "the CLI's file has the shape this test edits"
    );
    std::fs::write(&path, managed).unwrap();
    home
}

fn cluster() -> ClusterIdentity {
    ClusterIdentity {
        route: "https://control.acme.example/v1".into(),
        organization: "org_1".into(),
        cluster_id: "cl-1".into(),
        incarnation: "inc-1".into(),
    }
}

/// Check 1: the operator file the CLI wrote is offered by Studio's source at the right
/// addresses; a field the reader does not know still reads; `version: 2` is said in Studio, and
/// the CLI refuses it too.
#[test]
fn the_clis_operator_file_is_offered_at_its_addresses() {
    let Some(cli) = cli("the_clis_operator_file_is_offered_at_its_addresses") else {
        return;
    };
    let home = operator_home(&cli, "http://127.0.0.1:18787/");
    let path = home.path().join("config.yaml");
    let operator = OperatorFile {
        read: operator_file::read(&path),
        path: Some(path.clone()),
    };
    let servers = operator.servers();
    assert_eq!(servers.len(), 1, "{servers:?}");
    assert_eq!(servers[0].name, "local");
    assert_eq!(servers[0].endpoint, "http://127.0.0.1:18787");
    assert_eq!(servers[0].default_graph.as_deref(), Some("knowledge"));
    let managed = operator.managed();
    assert_eq!(managed.len(), 1, "{managed:?}");
    assert_eq!(managed[0].cluster, cluster());
    assert_eq!(
        managed[0].endpoint.as_deref(),
        Some("https://cl-1.data.acme.example")
    );
    // Each offered graph's address.
    assert_eq!(
        operator.at("local").map(|at| Address::new(at, "knowledge")),
        Address::server("http://127.0.0.1:18787", "knowledge")
    );
    assert_eq!(operator.at("prod"), Some(At::Cluster(cluster())));

    // A field the reader does not know: read, and listed as ignored.
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace(
            "    default_graph: knowledge\n",
            "    default_graph: knowledge\n    region: eu-west\n",
        ),
    )
    .unwrap();
    match operator_file::read(&path) {
        Read::Read { unknown_fields, .. } => {
            assert_eq!(unknown_fields, ["targets.local.region"])
        }
        other => panic!("an unknown field is not read past: {other:?}"),
    }

    // Version 2: Studio says why it offers nothing, and the CLI refuses the file.
    std::fs::write(&path, text.replace("version: 1", "version: 2")).unwrap();
    let read = operator_file::read(&path);
    assert_eq!(read, Read::Refused { found: 2 });
    assert_eq!(
        read.says().unwrap(),
        "This operator file is version 2; this Studio reads version 1. Update Studio to add its \
         targets."
    );
    let refused = og(&cli, home.path(), &["target", "list", "--json"], None);
    assert!(!refused.status.success(), "the CLI refuses version 2");
    let said = String::from_utf8_lossy(&refused.stderr).to_string()
        + &String::from_utf8_lossy(&refused.stdout);
    assert!(said.contains("version 2"), "{said}");
    eprintln!("the CLI's refusal: {}", said.trim());
}

/// The link `omnigraph studio --target NAME --graph ID --json` prints, whether or not a
/// desktop handler opened it.
fn studio_link(cli: &Path, home: &Path, target: &str, graph: &str) -> String {
    let ran = og(
        cli,
        home,
        &["studio", "--target", target, "--graph", graph, "--json"],
        None,
    );
    let report: serde_json::Value = serde_json::from_slice(&ran.stdout).unwrap_or_else(|_| {
        panic!(
            "studio --json: {}{}",
            String::from_utf8_lossy(&ran.stdout),
            String::from_utf8_lossy(&ran.stderr)
        )
    });
    report["link"]
        .as_str()
        .unwrap_or_else(|| panic!("no link: {report}"))
        .to_owned()
}

/// Check 2, as links: what `omnigraph studio` prints for the server target and the managed
/// target parses to the graph's address, in canonical form.
#[test]
fn the_clis_links_parse_to_the_targets_addresses() {
    let Some(cli) = cli("the_clis_links_parse_to_the_targets_addresses") else {
        return;
    };
    let home = operator_home(&cli, "http://127.0.0.1:18787/");
    let server = studio_link(&cli, home.path(), "local", "knowledge");
    eprintln!("server target's link: {server}");
    assert_eq!(
        deep_link::parse(&server),
        Ok(DeepLink::Graph(deep_link::Target {
            address: Address::server("http://127.0.0.1:18787", "knowledge").unwrap(),
            branch: None,
        }))
    );
    let managed = studio_link(&cli, home.path(), "prod", "notes");
    eprintln!("managed target's link: {managed}");
    assert_eq!(
        deep_link::parse(&managed),
        Ok(DeepLink::Graph(deep_link::Target {
            address: Address::new(At::Cluster(cluster()), "notes"),
            branch: None,
        }))
    );
}

/// Studio over `list` and the operator file at `path`, holding no control plane but those the
/// file's profiles name, its servers answering health checks.
fn studio(
    list: GraphList,
    path: &Path,
    cx: &mut TestAppContext,
) -> gpui::Entity<ConnectionRegistry> {
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
        editor::init(cx);
    });
    let http = http_client::FakeHttpClient::create(|_| async {
        Ok(http_client::Response::builder()
            .status(200)
            .header(
                graph_client::CONTRACT_HEADER,
                graph_client::Contract::V0_14.header_value(),
            )
            .body(http_client::AsyncBody::from(
                r#"{"status":"ok","version":"0.18.0","internal_schema_version":20}"#,
            ))
            .unwrap())
    });
    let operator = OperatorFile {
        read: operator_file::read(path),
        path: Some(path.to_owned()),
    };
    cx.update(|cx| {
        ConnectionRegistry::init_with_for_tests(
            http,
            Arc::new(MemoryKeychain::default()),
            list,
            operator,
            cx,
        )
    })
}

/// Check 2, resolved: a link to a listed graph opens its entry; one to an unlisted graph of a
/// server the operator file offers asks to add it; a server no source offers is refused, and so
/// is a control plane Studio does not hold. A managed graph under a control plane Studio holds
/// (the profile's) and not signed in asks for the sign-in first.
#[gpui::test]
fn the_clis_links_resolve_by_the_rules(cx: &mut TestAppContext) {
    let Some(cli) = cli("the_clis_links_resolve_by_the_rules") else {
        return;
    };
    let home = operator_home(&cli, "http://127.0.0.1:18787/");
    let listed = Address::server("http://127.0.0.1:18787", "knowledge").unwrap();
    let mut list = GraphList::new();
    list.add(Entry::new(listed.clone(), Origin::Manual));
    let registry = studio(list, &home.path().join("config.yaml"), cx);
    let (workspace, cx) = cx.add_window_view(Workspace::new);
    let toast = |cx: &mut gpui::VisualTestContext| {
        workspace.read_with(cx, |workspace, _| {
            workspace
                .toast_messages()
                .last()
                .map(|toast| toast.to_string())
                .unwrap_or_default()
        })
    };

    let link = studio_link(&cli, home.path(), "local", "knowledge");
    cx.cx.update(|cx| crate::open_link(&link, cx));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        let session = workspace
            .session()
            .expect("the listed graph opens")
            .read(cx);
        assert_eq!(session.address, listed);
    });

    let unlisted = studio_link(&cli, home.path(), "local", "notes");
    cx.cx.update(|cx| crate::open_link(&unlisted, cx));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert!(
            workspace
                .active_modal::<studio_workspace::Confirm>()
                .is_some(),
            "a server the operator file offers is asked about"
        );
    });
    cx.dispatch_action(menu::Cancel);
    cx.run_until_parked();
    assert!(
        !registry.read_with(cx, |registry, _| registry
            .lists(&Address::server("http://127.0.0.1:18787", "notes").unwrap())),
        "Cancel adds nothing"
    );

    // The same file elsewhere: its server is no source's here.
    let other = operator_home(&cli, "http://127.0.0.1:19797/");
    let unknown = studio_link(&cli, other.path(), "local", "knowledge");
    cx.cx.update(|cx| crate::open_link(&unknown, cx));
    cx.run_until_parked();
    assert_eq!(
        toast(cx),
        "This link names http://127.0.0.1:19797, which Studio doesn't know. Add it with Add by \
         address if you trust it."
    );

    // A control plane no profile, setting or graph names here.
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(
        elsewhere.path().join("config.yaml"),
        "version: 1\nprofiles:\n  other:\n    api: https://control.other.example\n    \
         organization_id: org_9\n    auth: {provider: omnigraph}\ntargets:\n  theirs:\n    \
         kind: managed\n    profile: other\n    cluster_id: cl-9\n    cluster_incarnation: inc-9\n    \
         endpoint: https://cl-9.data.other.example\n",
    )
    .unwrap();
    let foreign = studio_link(&cli, elsewhere.path(), "theirs", "notes");
    cx.cx.update(|cx| crate::open_link(&foreign, cx));
    cx.run_until_parked();
    assert_eq!(
        toast(cx),
        "This link names the control plane https://control.other.example, which Studio doesn't \
         know. Add it with Add by address if you trust it."
    );

    // The profile's control plane, held and not signed in: its sign-in is asked for first.
    let managed = studio_link(&cli, home.path(), "prod", "notes");
    cx.cx.update(|cx| crate::open_link(&managed, cx));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        assert!(
            command_palette::shows_graphs(workspace, cx),
            "Open a graph shows the control plane, to sign in"
        );
    });
    assert_eq!(
        registry.read_with(cx, |registry, _| registry.entries().len()),
        1
    );
}

/// `script/dev-server` on `port`, with the CLI and server under test: its graphs need the token
/// `dev-token`. Stopped when dropped.
struct DevServer {
    child: std::process::Child,
    data: tempfile::TempDir,
    url: String,
}

impl DevServer {
    fn start(cli: &Path, server: &Path, port: u16) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let data = tempfile::tempdir().unwrap();
        let mut child = Command::new(root.join("script/dev-server"))
            .env("OMNIGRAPH_BIN", cli)
            .env("OMNIGRAPH_SERVER_BIN", server)
            .env("STUDIO_DEV_DATA", data.path().join("data"))
            .env("STUDIO_DEV_BIND", format!("127.0.0.1:{port}"))
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("script/dev-server runs");
        let url = format!("http://127.0.0.1:{port}");
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(180) {
            let ready = Command::new("curl")
                .args(["-fs", "-o", "/dev/null", &format!("{url}/readyz")])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if ready {
                return Self { child, data, url };
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        child.kill().ok();
        child.wait().ok();
        panic!("script/dev-server did not serve {url} within 180 s");
    }
}

impl Drop for DevServer {
    fn drop(&mut self) {
        // The script's EXIT trap stops the server and waits for it.
        Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .ok();
        self.child.wait().ok();
        let _ = &self.data;
    }
}

/// Runs `cx` until `done`, letting the real server's answers in.
fn until(cx: &mut TestAppContext, what: &str, done: impl Fn(&mut TestAppContext) -> bool) {
    for _ in 0..600 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

fn state(connection: &gpui::Entity<Connection>, cx: &mut TestAppContext) -> ConnectionState {
    connection.read_with(cx, |connection, _| connection.state.clone())
}

/// Check 3: a local server that requires a bearer token refuses Studio's connection with a 401
/// and offers no sign-in, so Studio asks for the token; it keeps the token given in its own
/// keychain item and connects; a wrong token is asked for again; the next start connects with the
/// token kept, asking nothing.
#[gpui::test]
fn a_server_that_needs_a_token_is_asked_for_one(cx: &mut TestAppContext) {
    let Some(cli) = cli("a_server_that_needs_a_token_is_asked_for_one") else {
        return;
    };
    let Some(server) = std::env::var_os("OMNIGRAPH_JOINT_SERVER").map(PathBuf::from) else {
        eprintln!(
            "a_server_that_needs_a_token_is_asked_for_one: skipped, set OMNIGRAPH_JOINT_SERVER \
             to its omnigraph-server (script/joint-test does)"
        );
        return;
    };
    cx.executor().allow_parking();
    let port = std::env::var("OMNIGRAPH_JOINT_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(18_797);
    let dev = DevServer::start(&cli, &server, port);
    cx.update(|cx| {
        studio_theme::init_test(cx);
        studio_settings::init_test(cx);
    });
    let http: Arc<dyn http_client::HttpClient> =
        Arc::new(reqwest_client::ReqwestClient::user_agent("Omnigraph-Studio/joint-test").unwrap());
    let keychain = Arc::new(MemoryKeychain::default());
    let start = |cx: &mut TestAppContext| {
        let registry = cx.update(|cx| {
            ConnectionRegistry::init_with_for_tests(
                http.clone(),
                keychain.clone(),
                GraphList::new(),
                OperatorFile::default(),
                cx,
            )
        });
        let connection = registry
            .update(cx, |registry, cx| registry.server_connection(&dev.url, cx))
            .unwrap();
        connection.update(cx, |connection, cx| connection.connect(cx));
        (registry, connection)
    };
    let (registry, connection) = start(cx);
    until(cx, "the server's 401", |cx| {
        state(&connection, cx) == ConnectionState::Unauthorized
    });
    connection.read_with(cx, |connection, _| {
        assert!(connection.asks_token(), "the token question");
        assert!(
            connection
                .token_unread
                .as_ref()
                .is_some_and(|no| no.why.contains("needs a token")),
            "{:?}",
            connection.token_unread
        );
    });
    eprintln!("401 with no sign-in offered: Studio asks for the token");

    let keep = |token: &str, cx: &mut TestAppContext| {
        registry
            .update(cx, |registry, cx| {
                registry.keep_token(&connection, token.into(), cx)
            })
            .detach();
    };
    keep("wrong-token", cx);
    until(cx, "the wrong token refused", |cx| {
        connection.read_with(cx, |connection, _| {
            connection.state == ConnectionState::Unauthorized
                && connection.refusal == Some(Unauthorized::TokenRefused)
        })
    });
    assert!(connection.read_with(cx, |connection, _| connection.asks_token()));
    eprintln!("a wrong token: refused, and asked for again");

    keep("dev-token", cx);
    until(cx, "connected with the token", |cx| {
        state(&connection, cx) == ConnectionState::Ready
    });
    let origin = graph_store::graph_list::canonical(&dev.url).unwrap();
    let kept = keychain.items.lock().unwrap()[&graph_store::server_token::key(&origin)].clone();
    assert_eq!(kept.1, b"dev-token".to_vec());
    eprintln!(
        "the token connects, kept under {}",
        graph_store::server_token::key(&origin)
    );

    // The next start: the kept token, nothing asked.
    let (_again, reconnected) = start(cx);
    until(cx, "reconnected with the kept token", |cx| {
        state(&reconnected, cx) == ConnectionState::Ready
    });
    eprintln!("the next start connects with the kept token");
}

/// Check 4: the one-time move, from an earlier Studio's settings, saved windows, tabs and saved
/// queries, with the operator file the CLI wrote: keys of the server target and the managed
/// target move to their addresses, the first run's server's too, and a key that resolves to
/// nothing stays where it is.
#[test]
fn an_earlier_studios_state_moves_once_with_the_clis_operator_file() {
    let Some(cli) = cli("an_earlier_studios_state_moves_once_with_the_clis_operator_file") else {
        return;
    };
    let home = operator_home(&cli, "https://graphs.example.com/");
    let data = tempfile::tempdir().unwrap();
    let settings_file = data.path().join("settings.json");
    let old = [
        "local@https://graphs.example.com/knowledge",
        "prod@https://cl-1.data.acme.example/notes",
        "local@http://127.0.0.1:8787/scratch",
        "gone@https://gone.example/crm",
    ];
    std::fs::write(
        &settings_file,
        format!(
            "{{\n  // the person's own words\n  \"graphs\": {{\n{}\n  }}\n}}\n",
            old.iter()
                .map(|key| format!("    \"{key}\": {{\"tree_page_size\": 7}}"))
                .collect::<Vec<_>>()
                .join(",\n")
        ),
    )
    .unwrap();
    for key in old {
        let file = studio_workspace::workspace_file(data.path(), key);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{\"panes\": []}").unwrap();
        let queries = studio_settings::queries_dir_in(data.path(), key);
        std::fs::create_dir_all(&queries).unwrap();
        std::fs::write(
            queries.join("q.gq"),
            "query q() { match { $p: Person } return { $p } }",
        )
        .unwrap();
    }
    std::fs::write(
        data.path().join("session.json"),
        serde_json::json!({"windows": [{"graphs": [
            {"target": "local", "url": "https://graphs.example.com", "graph": "knowledge", "branch": "main"},
            {"target": "gone", "url": "https://gone.example", "graph": "crm", "branch": "main"},
        ], "shown": 0}]})
        .to_string(),
    )
    .unwrap();
    let places = crate::graph_move::Places {
        data_dir: data.path().to_owned(),
        settings_file: settings_file.clone(),
        operator_file: Some(home.path().join("config.yaml")),
    };
    let report = crate::graph_move::move_once(&places).expect("the first start moves");
    let server = Address::server("https://graphs.example.com", "knowledge").unwrap();
    let managed = Address::new(At::Cluster(cluster()), "notes");
    let first_run = Address::server("http://127.0.0.1:8787", "scratch").unwrap();
    for (old, new) in [(old[0], &server), (old[1], &managed), (old[2], &first_run)] {
        assert!(
            report.moved.contains(&(old.to_owned(), new.key())),
            "{old}: {:?}",
            report.moved
        );
        assert!(studio_settings::queries_dir_in(data.path(), &new.key()).is_dir());
        assert!(studio_workspace::workspace_file(data.path(), &new.key()).is_file());
    }
    assert_eq!(report.stayed, [old[3].to_owned()]);
    assert!(
        studio_settings::queries_dir_in(data.path(), old[3]).is_dir(),
        "left in place"
    );
    let list = GraphList::load(&data.path().join(graph_store::graph_list::FILE))
        .unwrap()
        .unwrap();
    assert_eq!(list.graphs.len(), 3);
    assert!(matches!(
        list.find(&server).unwrap().origin,
        Origin::Config { ref key, .. } if key == "local"
    ));
    assert_eq!(list.find(&first_run).unwrap().origin, Origin::Manual);
    let settings = std::fs::read_to_string(&settings_file).unwrap();
    assert!(settings.contains("the person's own words"), "{settings}");
    assert!(settings.contains(&server.key()), "{settings}");
    assert!(settings.contains(old[3]), "{settings}");
    let session = std::fs::read_to_string(data.path().join("session.json")).unwrap();
    assert!(session.contains("\"address\""), "{session}");
    assert!(!session.contains("gone.example"), "{session}");
    assert!(
        crate::graph_move::move_once(&places).is_none(),
        "a later start moves nothing"
    );
    eprintln!("moved: {:?}\nstayed: {:?}", report.moved, report.stayed);
}
