use std::sync::{Arc, Mutex};

use gpui::TestAppContext;
use http_client::{AsyncBody, FakeHttpClient, Response};

use super::*;
use crate::connection::ConnectionState;
use crate::sign_in::MemoryKeychain;
use graph_client::Unauthorized;

const SERVER: &str = "https://graphs.test";
const RIGHT: &str = "right-token";

/// The `Authorization` of each request a server was sent, in order.
type Sent = Arc<Mutex<Vec<Option<String>>>>;

/// A server that admits only `Bearer right-token`, offers no sign-in (its challenge names no
/// `resource_metadata`), and lists no graph; and each `Authorization` it was sent, in order.
fn token_server() -> (Arc<dyn HttpClient>, Sent) {
    let sent: Sent = Arc::default();
    let log = sent.clone();
    let http = FakeHttpClient::create(move |request| {
        let path = request.uri().path().to_owned();
        let authorization = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        log.lock().unwrap().push(authorization.clone());
        async move {
            let response = Response::builder().header(graph_client::CONTRACT_HEADER, "0.14");
            let response = if path.ends_with("/healthz") {
                response.status(200).body(AsyncBody::from(
                    r#"{"status":"ok","version":"0.17.1","internal_schema_version":18}"#,
                ))
            } else if authorization.as_deref() == Some(&format!("Bearer {RIGHT}")) {
                response
                    .status(200)
                    .body(AsyncBody::from(r#"{"graphs":[]}"#))
            } else {
                // A bare challenge to a request with no token; a refusal of the one sent.
                let challenge = match authorization {
                    Some(_) => r#"Bearer error="invalid_token""#,
                    None => "Bearer",
                };
                response
                    .status(401)
                    .header("www-authenticate", challenge)
                    .body(AsyncBody::from(
                        r#"{"error":"unauthorized","code":"unauthorized"}"#,
                    ))
            };
            Ok(response.unwrap())
        }
    });
    (http, sent)
}

/// Where a test's operator file is said to be: an absolute path on every system, which the
/// reader requires.
fn operator_path() -> std::path::PathBuf {
    std::env::temp_dir()
        .join("omnigraph-home")
        .join("config.yaml")
}

fn registry_with(
    http: Arc<dyn HttpClient>,
    keychain: Arc<MemoryKeychain>,
    list: GraphList,
    operator: OperatorFile,
    cx: &mut TestAppContext,
) -> Entity<ConnectionRegistry> {
    cx.update(|cx| ConnectionRegistry::init_with_for_tests(http, keychain, list, operator, cx))
}

fn state(connection: &Entity<Connection>, cx: &mut TestAppContext) -> ConnectionState {
    connection.read_with(cx, |connection, _| connection.state.clone())
}

/// A server that refuses Studio and offers no sign-in is asked for a token (rule 3): with none
/// kept, Studio sends the server no token and asks, naming the server; a token given is kept in
/// Studio's own keychain item for the origin; one the server refuses is asked for again; and a
/// start with the token kept connects with it, without asking.
#[gpui::test]
async fn a_server_that_offers_no_sign_in_asks_for_a_token_and_keeps_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (http, sent) = token_server();
    let keychain = Arc::new(MemoryKeychain::default());
    let registry = registry_with(
        http.clone(),
        keychain.clone(),
        GraphList::new(),
        OperatorFile::default(),
        cx,
    );
    let connection = registry
        .update(cx, |registry, cx| {
            registry.server_connection("https://Graphs.test/", cx)
        })
        .unwrap();
    connection.update(cx, |connection, cx| connection.connect(cx));
    cx.run_until_parked();
    assert_eq!(state(&connection, cx), ConnectionState::Unauthorized);
    connection.read_with(cx, |connection, _| {
        assert!(connection.asks_token());
        assert_eq!(
            connection.token_unread.as_deref(),
            Some(server_token::asks(SERVER).as_str())
        );
    });
    assert!(
        sent.lock().unwrap().iter().all(Option::is_none),
        "no token was sent"
    );

    // A wrong token is kept, sent, refused, and asked for again.
    registry
        .update(cx, |registry, cx| {
            registry.keep_token(&connection, "wrong".into(), cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();
    assert_eq!(state(&connection, cx), ConnectionState::Unauthorized);
    connection.read_with(cx, |connection, _| {
        assert!(connection.asks_token(), "asked again");
        assert_eq!(connection.refusal, Some(Unauthorized::TokenRefused));
    });

    // The right one connects, and is what the keychain keeps for the origin.
    registry
        .update(cx, |registry, cx| {
            registry.keep_token(&connection, format!(" {RIGHT} "), cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();
    assert_eq!(state(&connection, cx), ConnectionState::Ready);
    let kept = keychain.items.lock().unwrap()[&server_token::key(SERVER)].clone();
    assert_eq!(kept, (SERVER.to_owned(), RIGHT.as_bytes().to_vec()));

    // The next start reads it from the keychain: once the server says it offers no sign-in.
    let again = registry_with(
        http,
        keychain,
        GraphList::new(),
        OperatorFile::default(),
        cx,
    );
    let connection = again
        .update(cx, |registry, cx| registry.server_connection(SERVER, cx))
        .unwrap();
    sent.lock().unwrap().clear();
    connection.update(cx, |connection, cx| connection.connect(cx));
    cx.run_until_parked();
    assert_eq!(state(&connection, cx), ConnectionState::Ready);
    assert!(
        sent.lock()
            .unwrap()
            .contains(&Some(format!("Bearer {RIGHT}"))),
        "{:?}",
        sent.lock().unwrap()
    );
}

/// One connection per server origin, however its URL is spelled, and graphs added on it join the
/// list by address, from where the connection came: a target of the operator file, or by hand.
/// The development server adds nothing. Removing a graph takes it out of the list.
#[gpui::test]
fn graphs_are_added_by_address_from_their_source(cx: &mut TestAppContext) {
    let (http, _) = token_server();
    let operator = OperatorFile::parse(
        operator_path(),
        "version: 1\ntargets:\n  local:\n    kind: server\n    endpoint: http://127.0.0.1:8787/\n    \
         auth: {provider: anonymous}\n    default_graph: knowledge\n",
    );
    let registry = registry_with(
        http,
        Arc::new(MemoryKeychain::default()),
        GraphList::new(),
        operator,
        cx,
    );
    let (local, again, other) = registry.update(cx, |registry, cx| {
        (
            registry
                .server_connection("http://127.0.0.1:8787", cx)
                .unwrap(),
            registry
                .server_connection("HTTP://127.0.0.1:8787/", cx)
                .unwrap(),
            registry
                .server_connection("https://other.test", cx)
                .unwrap(),
        )
    });
    assert_eq!(local, again, "one per origin");
    local.read_with(cx, |local, _| {
        assert!(local.server.known_graphs.contains(&"knowledge".to_owned()));
        assert_eq!(local.server.name, "127.0.0.1:8787");
    });
    let (from_file, by_hand) = registry.update(cx, |registry, cx| {
        (
            registry.add_graph(&local, "knowledge", cx),
            registry.add_graph(&other, "crm", cx),
        )
    });
    registry.read_with(cx, |registry, _| {
        assert_eq!(
            registry.entry(&from_file).unwrap().origin,
            Origin::Config {
                key: "local".into(),
                file: operator_path(),
            }
        );
        assert_eq!(registry.entry(&by_hand).unwrap().origin, Origin::Manual);
        assert_eq!(registry.entries().len(), 2);
        assert!(registry.offers_server("http://127.0.0.1:8787"));
        assert!(!registry.offers_server("https://unknown.test"));
    });
    let environment = registry.update(cx, |registry, cx| {
        registry.add_server_for_tests("environment", "http://dev.test", None, cx)
    });
    registry.update(cx, |registry, cx| {
        registry.add_graph(&environment, "dev", cx);
        assert_eq!(
            registry.entries().len(),
            2,
            "the development server adds nothing"
        );
        assert!(registry.remove_entry(&by_hand, cx).is_some());
        assert!(!registry.lists(&by_hand));
    });
}

/// The control planes Studio holds are derived: the default one, each profile's `api` in the
/// operator file, and each one a graph in the list is under, each once whatever its spelling; one
/// no longer named is let go.
#[gpui::test]
fn control_planes_follow_the_setting_the_operator_file_and_the_list(cx: &mut TestAppContext) {
    let (http, _) = token_server();
    let cluster = ClusterIdentity {
        route: "https://Listed.example/".into(),
        organization: "org_2".into(),
        cluster_id: "cl-2".into(),
        incarnation: "inc-2".into(),
    };
    let managed = Address::new(At::cluster(&cluster).unwrap(), "notes");
    let mut list = GraphList::new();
    let mut entry = Entry::new(managed.clone(), Origin::ControlPlane);
    entry.endpoint = Some("https://cl-2.data.example".into());
    list.add(entry);
    let operator = OperatorFile::parse(
        operator_path(),
        "version: 1\nprofiles:\n  work:\n    api: HTTPS://Control.Acme.Example:443/v1/\n    \
         organization_id: org_1\n    auth: {provider: omnigraph}\n",
    );
    let registry = registry_with(
        http,
        Arc::new(MemoryKeychain::default()),
        list,
        operator,
        cx,
    );
    registry.update(cx, |registry, cx| {
        registry.hold_cloud_for_tests("https://platform.omnigraph.dev/", cx);
    });
    let routes = |cx: &mut TestAppContext| {
        registry.read_with(cx, |registry, cx| {
            registry
                .control_planes
                .iter()
                .map(|plane| plane.read(cx).route.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        routes(cx),
        [
            "https://control.acme.example/v1",
            "https://listed.example",
            "https://platform.omnigraph.dev",
        ]
    );
    registry.read_with(cx, |registry, cx| {
        assert!(
            registry
                .plane_at("https://control.acme.example/v1/", cx)
                .is_some()
        );
        assert!(
            registry
                .plane_at("https://platform.omnigraph.dev", cx)
                .unwrap()
                .read(cx)
                .is_default()
        );
    });
    registry.update(cx, |registry, cx| {
        registry.remove_entry(&managed, cx);
    });
    assert_eq!(
        routes(cx),
        [
            "https://control.acme.example/v1",
            "https://platform.omnigraph.dev"
        ]
    );
    registry.update(cx, |registry, cx| {
        registry.add_control_plane("https://self-hosted.example", cx);
    });
    assert!(routes(cx).contains(&"https://self-hosted.example".to_owned()));
}

/// A graph from the operator file is marked when its target moves, and nothing changes until the
/// person chooses: Keep clears the mark until the file changes again; Update moves the entry to
/// the new address and answers both, for what Studio saved to move with it.
#[gpui::test]
fn a_moved_target_marks_its_graph_until_the_person_chooses(cx: &mut TestAppContext) {
    let (http, _) = token_server();
    let file = operator_path();
    let at = |port: u16| {
        OperatorFile::parse(
            file.clone(),
            &format!(
                "version: 1\ntargets:\n  local:\n    kind: server\n    endpoint: \
                 http://127.0.0.1:{port}\n    auth: {{provider: anonymous}}\n"
            ),
        )
    };
    let before = Address::server("http://127.0.0.1:8787", "knowledge").unwrap();
    let mut list = GraphList::new();
    list.add(Entry::new(
        before.clone(),
        Origin::Config {
            key: "local".into(),
            file: file.clone(),
        },
    ));
    let registry = registry_with(
        http,
        Arc::new(MemoryKeychain::default()),
        list,
        at(8787),
        cx,
    );
    let drift = |cx: &mut TestAppContext| {
        registry.read_with(cx, |registry, cx| registry.drift(&before, cx))
    };
    assert_eq!(drift(cx), None);
    registry.update(cx, |registry, cx| {
        registry.set_operator_for_tests(at(9797), cx)
    });
    let after = Address::server("http://127.0.0.1:9797", "knowledge").unwrap();
    assert_eq!(drift(cx), Some(Drift::Moved(after.clone())));
    registry.update(cx, |registry, cx| registry.keep_entry(&before, cx));
    assert_eq!(drift(cx), None, "kept");
    assert!(registry.read_with(cx, |registry, _| registry.lists(&before)));
    registry.update(cx, |registry, cx| {
        registry.set_operator_for_tests(at(7777), cx)
    });
    let latest = Address::server("http://127.0.0.1:7777", "knowledge").unwrap();
    assert_eq!(
        drift(cx),
        Some(Drift::Moved(latest.clone())),
        "changed again"
    );
    let moved = registry.update(cx, |registry, cx| registry.update_entry(&before, cx));
    assert_eq!(moved, Some((before.clone(), latest.clone())));
    registry.read_with(cx, |registry, cx| {
        assert!(!registry.lists(&before));
        assert!(registry.lists(&latest));
        assert_eq!(registry.drift(&latest, cx), None);
    });
    // The target gone: Keep or Remove.
    registry.update(cx, |registry, cx| {
        registry.set_operator_for_tests(
            OperatorFile::parse(file.clone(), "version: 1\ntargets: {}\n"),
            cx,
        )
    });
    assert_eq!(
        registry.read_with(cx, |registry, cx| registry.drift(&latest, cx)),
        Some(Drift::Gone)
    );
}

/// What answers at an address added by hand: an Omnigraph server, by the contract header its
/// `/healthz` carries, else a control plane by its own word, its protected-resource metadata
/// naming that address. Any other site, or one whose metadata names another resource, is
/// neither.
#[gpui::test]
async fn an_address_is_a_server_or_a_control_plane(cx: &mut TestAppContext) {
    let http = FakeHttpClient::create(|request| {
        let host = request.uri().host().unwrap_or_default().to_owned();
        let path = request.uri().path().to_owned();
        async move {
            let response = Response::builder();
            let metadata = |resource: &str| {
                format!(
                    r#"{{"resource":"{resource}","authorization_servers":["https://auth.example"]}}"#
                )
            };
            Ok(
                if path == "/.well-known/oauth-protected-resource" && host == "control.example" {
                    response
                        .status(200)
                        .body(AsyncBody::from(metadata("https://control.example")))
                        .unwrap()
                } else if path == "/.well-known/oauth-protected-resource" && host == "other.example"
                {
                    response
                        .status(200)
                        .body(AsyncBody::from(metadata("https://elsewhere.example")))
                        .unwrap()
                } else if host == "graphs.test" {
                    response
                        .status(200)
                        .header(graph_client::CONTRACT_HEADER, "0.14")
                        .body(AsyncBody::from(
                            r#"{"status":"ok","version":"0.17.1","internal_schema_version":18}"#,
                        ))
                        .unwrap()
                } else {
                    response
                        .status(404)
                        .body(AsyncBody::from("not found"))
                        .unwrap()
                },
            )
        }
    });
    let registry = registry_with(
        http,
        Arc::new(MemoryKeychain::default()),
        GraphList::new(),
        OperatorFile::default(),
        cx,
    );
    let probe = |url: &str, cx: &mut TestAppContext| {
        let url = url.to_owned();
        registry.read_with(cx, |registry, cx| registry.probe_address(&url, cx))
    };
    assert_eq!(
        probe("https://Graphs.test/", cx).await,
        Ok(Found::Server("https://graphs.test".into()))
    );
    assert_eq!(
        probe("https://control.example", cx).await,
        Ok(Found::ControlPlane("https://control.example".into()))
    );
    assert!(probe("http://nothing.test", cx).await.is_err());
    assert!(probe("https://website.example", cx).await.is_err());
    assert!(probe("https://other.example", cx).await.is_err());
}

/// The token question's hint names the CLI command for a server an operator-file target names
/// with a credential, with that target and the server's address, and only its operator for any
/// other: an anonymous target has nothing to export.
#[gpui::test]
fn the_token_command_names_the_target_that_holds_a_credential(cx: &mut TestAppContext) {
    let file = std::env::temp_dir()
        .join("omnigraph-home")
        .join("config.yaml");
    let operator = OperatorFile::parse(
        file,
        "version: 1\ntargets:\n  local:\n    kind: server\n    endpoint: \
         http://127.0.0.1:8787\n    auth: {provider: anonymous}\n  prod:\n    kind: server\n    \
         endpoint: https://graphs.example\n    auth: {provider: token, source: {env: T}}\n",
    );
    let registry = cx.update(|cx| {
        ConnectionRegistry::init_with_for_tests(
            FakeHttpClient::with_404_response(),
            Arc::new(MemoryKeychain::default()),
            GraphList::new(),
            operator,
            cx,
        )
    });
    registry.read_with(cx, |registry, _| {
        // An anonymous target has no credential to export: no command, rather than one that
        // fails. A target with one is named, where the CLI can write into a pipe.
        assert_eq!(registry.token_command("http://127.0.0.1:8787"), None);
        assert_eq!(
            registry.token_command("https://graphs.example").as_deref(),
            cfg!(unix).then_some(
                "omnigraph credentials export --target prod | omnigraph-studio token set \
                 https://graphs.example"
            )
        );
        assert_eq!(registry.token_command("http://127.0.0.1:9797"), None);
    });
}

/// A cluster of the list is called what its control plane calls it, and its organization too,
/// wherever Studio names it: before, it took the name of a graph on it ("spike"), and a toast
/// that read the control plane called the same cluster by its own name. The names are kept in
/// the list for the next start.
#[gpui::test]
fn a_cluster_is_named_as_its_control_plane_names_it(cx: &mut TestAppContext) {
    const CLOUD: &str = "https://platform.omnigraph.dev";
    let cluster = ClusterIdentity {
        route: CLOUD.into(),
        organization: "org_1".into(),
        cluster_id: "01C".into(),
        incarnation: "01I".into(),
    };
    let address = Address::new(At::Cluster(cluster.clone()), "spike");
    let mut entry = Entry::new(address.clone(), Origin::ControlPlane);
    entry.endpoint = Some("https://01c.graphs.test".into());
    let mut list = GraphList::new();
    list.add(entry);
    let registry = registry_with(
        FakeHttpClient::with_404_response(),
        Arc::new(MemoryKeychain::default()),
        list,
        OperatorFile::default(),
        cx,
    );
    let plane = registry.update(cx, |registry, cx| registry.hold_cloud_for_tests(CLOUD, cx));
    let connection = registry
        .update(cx, |registry, cx| registry.connection_for(&address, cx))
        .unwrap();
    assert_eq!(
        connection.read_with(cx, |connection, _| connection.server.name.clone()),
        "spike",
        "until the control plane answers, the graph's id"
    );
    let listed: control_client::Envelope<control_client::ClusterList> =
        serde_json::from_value(serde_json::json!({
            "data": {"clusters": [{
                "cluster_id": "01C", "name": "modernrelay-og-cluster", "incarnation": "01I",
                "canonical_root": "s3://b/c",
                "binding": {"mode": "github", "repository": "a/g", "ref": "main"},
                "state": "ready", "cell": {"namespace": "ns", "cluster": "cell"},
                "created_by": "u", "created_at": "2026-11-01T00:00:00Z",
                "data_endpoint": "https://01c.graphs.test",
                "mcp_url": "https://01c.graphs.test/mcp",
            }]},
            "meta": {"provenance": "service_db", "assurance": "observed", "stale": false,
                     "observed_at": "2026-11-05T00:00:00Z"},
        }))
        .unwrap();
    plane.update(cx, |plane, cx| {
        plane.signed_in_for_test(
            vec![control_client::OrganizationSummary {
                organization_id: "org_1".into(),
                name: Some("ModernRelay".into()),
            }],
            vec![("org_1".into(), Listing::Listed(listed))],
            cx,
        )
    });
    cx.run_until_parked();
    assert_eq!(
        connection.read_with(cx, |connection, _| connection.server.name.clone()),
        "modernrelay-og-cluster"
    );
    registry.read_with(cx, |registry, cx| {
        let entry = registry.entry(&address).unwrap();
        assert_eq!(
            entry.cluster_name.as_deref(),
            Some("modernrelay-og-cluster")
        );
        assert_eq!(entry.organization_name.as_deref(), Some("ModernRelay"));
        assert_eq!(registry.organization_name(&cluster, cx), "ModernRelay");
    });
}

/// A token handed to Studio by `omnigraph-studio token set` while Studio runs is taken up when
/// Studio asks the keychain again (a window becoming active): the server that asked for one
/// connects with it, nothing typed.
#[gpui::test]
async fn a_token_set_from_another_program_is_taken_up(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (http, _sent) = token_server();
    let keychain = Arc::new(MemoryKeychain::default());
    let registry = registry_with(
        http,
        keychain.clone(),
        GraphList::new(),
        OperatorFile::default(),
        cx,
    );
    let connection = registry
        .update(cx, |registry, cx| registry.server_connection(SERVER, cx))
        .unwrap();
    connection.update(cx, |connection, cx| connection.connect(cx));
    cx.run_until_parked();
    assert!(connection.read_with(cx, |connection, _| connection.asks_token()));

    // What `omnigraph-studio token set https://graphs.test` does, from another process.
    let set = server_token::parse_token_command(&["set".into(), SERVER.into()]).unwrap();
    server_token::run_token_command(
        &set,
        || server_token::token_from_input(format!("{RIGHT}\n").as_bytes(), false),
        keychain.as_ref(),
    )
    .await
    .unwrap();
    registry.update(cx, |registry, cx| registry.ask_kept_tokens_again(cx));
    cx.run_until_parked();
    assert_eq!(state(&connection, cx), ConnectionState::Ready);
}
