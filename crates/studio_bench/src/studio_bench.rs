//! What Studio's benchmarks share: the bootstrap a view needs, and a recorded server behind a
//! session. Everything after the server's answers is Studio's production path: `graph_client`,
//! the `GraphSession` and the views over it.
//!
//! The benchmarks themselves are in `benches/` (`cargo bench -p studio_bench`); how to run and
//! read them is in `docs/drawing.md`.
//!
//! Layer 6 (`docs/architecture.md`): it depends on the views it measures.

use std::sync::Arc;

use futures::FutureExt as _;
use gpui::{App, AppContext as _, Entity};
use graph_store::{Connection, GraphSession, ServerEntry, ServerSource};
use http_client::{AsyncBody, HttpClient, Response};
use serde_json::{Value, json};

/// The bootstrap a window of Studio's views needs, in `studio::init`'s order: Zed's settings
/// store, then Studio's bundled themes and fonts, then the editor. Studio's own settings file
/// is not read, so every setting is its default, as on a fresh install.
pub fn init(cx: &mut App) {
    studio_theme::init_settings_store(cx);
    studio_theme::init_themes(cx);
    editor::init(cx);
}

/// A session on graph `knowledge` of a server that answers `schema`, every read with `rows`
/// (each `{"n": {…}}`) at commit `c1`, and its branch list with `main` and `fix`.
pub fn session(schema: &str, rows: Value, cx: &mut App) -> Entity<GraphSession> {
    let server = ServerEntry {
        name: "bench".into(),
        url: "http://127.0.0.1:8787".into(),
        source: ServerSource::Environment,
        cluster: None,
        known_graphs: Vec::new(),
    };
    let http = Arc::new(RecordedServer {
        schema: schema.into(),
        rows,
    });
    let connection = cx.new(|_| {
        Connection::new(server, Some("bench".into()), http).expect("a session on the bench server")
    });
    cx.new(|cx| GraphSession::new(connection, "knowledge".into(), "main".into(), cx))
}

/// The benchmark's one seam: an Omnigraph server, as recorded answers in memory. It answers
/// what `type_table`'s tests' fake server answers a session that only reads.
struct RecordedServer {
    schema: Arc<str>,
    rows: Value,
}

impl HttpClient for RecordedServer {
    fn user_agent(&self) -> Option<&http_client::http::HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&url::Url> {
        None
    }

    fn send(
        &self,
        request: http_client::Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let path = request.uri().path().to_owned();
        let body = if path.ends_with("/schema") {
            json!({ "schema_source": &*self.schema })
        } else if path.ends_with("/query") {
            json!({
                "query_name": "q",
                "target": {"branch": "main", "snapshot": null},
                "row_count": self.rows.as_array().map_or(0, Vec::len),
                "columns": ["n"],
                "rows": self.rows,
                "graph_commit_id": "c1",
            })
        } else {
            json!({ "branches": ["main", "fix"] })
        };
        let response = Response::builder()
            .status(200)
            .header(
                graph_client::CONTRACT_HEADER,
                graph_client::Contract::V0_14.header_value(),
            )
            .body(AsyncBody::from(body.to_string()))
            .map_err(anyhow::Error::from);
        async move { response }.boxed()
    }
}
