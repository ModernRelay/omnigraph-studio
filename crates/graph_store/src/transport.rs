//! How Studio reaches each server: one HTTP client that sends every request through the client
//! for its origin (spec 053, Transport). A server whose settings name a certificate authority
//! (`servers."<address>".certificate_authority`) is reached trusting it beside the system's roots;
//! every other origin through the system's roots alone. Every request Studio makes goes through
//! it, so no request to a server can leave its authority out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::BoxFuture;
use http_client::http::{self, HeaderValue};
use http_client::{AsyncBody, HttpClient, Response, Url};

/// One origin's way in: its client, or why the authority its settings name could not be used,
/// which every request to it then says rather than reaching it without that authority.
#[derive(Clone)]
enum Way {
    Client(Arc<dyn HttpClient>),
    Refused(String),
}

/// Studio's one HTTP client, routing each request by its origin.
pub struct Transport {
    default: Arc<dyn HttpClient>,
    user_agent: String,
    /// By origin (`scheme://host[:port]`), the origins whose settings name an authority.
    by_origin: RwLock<HashMap<String, (PathBuf, Way)>>,
}

impl Transport {
    pub fn new(default: Arc<dyn HttpClient>, user_agent: &str) -> Self {
        Self {
            default,
            user_agent: user_agent.to_owned(),
            by_origin: RwLock::default(),
        }
    }

    /// Takes the authorities `servers` name, by each server's address: a client is built for an
    /// origin whose authority is new or changed, and dropped for one that names none now.
    pub fn set_authorities<'a>(&self, servers: impl IntoIterator<Item = (&'a str, &'a Path)>) {
        let wanted: HashMap<String, PathBuf> = servers
            .into_iter()
            .filter_map(|(address, path)| Some((origin_of(address)?, path.to_owned())))
            .collect();
        let mut by_origin = self
            .by_origin
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        by_origin.retain(|origin, (path, _)| wanted.get(origin) == Some(path));
        for (origin, path) in wanted {
            if by_origin.contains_key(&origin) {
                continue;
            }
            let way = match self.client_trusting(&path) {
                Ok(client) => Way::Client(client),
                Err(why) => Way::Refused(format!(
                    "Studio could not use the certificate authority {} set for {origin}: {why}",
                    path.display()
                )),
            };
            by_origin.insert(origin, (path, way));
        }
    }

    /// A client that trusts the certificates in the PEM file at `path` beside the system's roots.
    fn client_trusting(&self, path: &Path) -> Result<Arc<dyn HttpClient>, String> {
        let pem = std::fs::read(path).map_err(|error| error.to_string())?;
        let certificates =
            reqwest::Certificate::from_pem_bundle(&pem).map_err(|error| error.to_string())?;
        if certificates.is_empty() {
            return Err("it holds no certificate".to_owned());
        }
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::USER_AGENT,
            HeaderValue::from_str(&self.user_agent).map_err(|error| error.to_string())?,
        );
        let mut builder = reqwest::Client::builder()
            .use_rustls_tls()
            .connect_timeout(Duration::from_secs(10))
            .default_headers(headers);
        for certificate in certificates {
            builder = builder.add_root_certificate(certificate);
        }
        let client = builder.build().map_err(|error| error.to_string())?;
        Ok(Arc::new(reqwest_client::ReqwestClient::from(client)))
    }

    /// The way to the origin of `uri`.
    fn way(&self, uri: &http::Uri) -> Way {
        let by_origin = self
            .by_origin
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        origin_of(&uri.to_string())
            .and_then(|origin| by_origin.get(&origin).map(|(_, way)| way.clone()))
            .unwrap_or_else(|| Way::Client(self.default.clone()))
    }
}

/// The origin of `address`, as requests to it carry it: `scheme://host[:port]`.
fn origin_of(address: &str) -> Option<String> {
    let url = Url::parse(address.trim()).ok()?;
    let origin = url.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

impl HttpClient for Transport {
    fn user_agent(&self) -> Option<&HeaderValue> {
        self.default.user_agent()
    }

    fn proxy(&self) -> Option<&Url> {
        self.default.proxy()
    }

    fn send(
        &self,
        request: http::Request<AsyncBody>,
    ) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        match self.way(request.uri()) {
            Way::Client(client) => client.send(request),
            Way::Refused(why) => async move { Err(anyhow::anyhow!(why)) }.boxed(),
        }
    }
}

#[cfg(test)]
mod tests {
    use http_client::FakeHttpClient;

    use super::*;

    fn transport() -> Transport {
        Transport::new(
            FakeHttpClient::create(|_| async {
                Ok(Response::builder()
                    .status(200)
                    .body(AsyncBody::from("default"))
                    .unwrap())
            }),
            "studio-test",
        )
    }

    fn get(transport: &Transport, url: &str) -> anyhow::Result<u16> {
        let request = http::Request::get(url).body(AsyncBody::empty()).unwrap();
        smol::block_on(transport.send(request)).map(|response| response.status().as_u16())
    }

    /// A server with no authority set goes through the default client; one whose authority
    /// cannot be used is never reached without it, and says why. Settings that no longer name
    /// it give the origin back to the default client.
    #[test]
    fn an_origin_goes_through_its_own_authority_or_not_at_all() {
        let transport = transport();
        assert_eq!(
            get(&transport, "https://graphs.example/healthz").unwrap(),
            200
        );

        let missing = std::env::temp_dir().join("omnigraph-studio-no-such-ca.pem");
        transport.set_authorities([("https://graphs.example/", missing.as_path())]);
        let refused = get(&transport, "https://graphs.example/healthz").unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("could not use the certificate authority"),
            "{refused}"
        );
        // Another origin, and another port of the same host, are not it.
        assert_eq!(
            get(&transport, "https://other.example/healthz").unwrap(),
            200
        );
        assert_eq!(
            get(&transport, "https://graphs.example:8443/healthz").unwrap(),
            200
        );

        transport.set_authorities(std::iter::empty());
        assert_eq!(
            get(&transport, "https://graphs.example/healthz").unwrap(),
            200
        );
    }

    /// An authority that reads is the origin's own client, and only that origin's.
    #[test]
    fn a_readable_authority_gets_its_origin_a_client_of_its_own() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test-ca.pem");
        let transport = transport();
        transport.set_authorities([("https://graphs.example:8443", file.as_path())]);
        let way = |url: &str| transport.way(&url.parse().unwrap());
        assert!(matches!(
            way("https://graphs.example:8443/healthz"),
            Way::Client(client) if !Arc::ptr_eq(&client, &transport.default)
        ));
        assert!(matches!(
            way("https://graphs.example/healthz"),
            Way::Client(client) if Arc::ptr_eq(&client, &transport.default)
        ));
    }

    /// A file that holds no certificate is refused, not taken as "trust nothing more".
    #[test]
    fn a_file_without_a_certificate_is_refused() {
        let file = std::env::temp_dir().join("omnigraph-studio-empty-ca.pem");
        std::fs::write(&file, "not a certificate\n").unwrap();
        let transport = transport();
        transport.set_authorities([("https://graphs.example", file.as_path())]);
        let refused = get(&transport, "https://graphs.example/").unwrap_err();
        assert!(refused.to_string().contains("no certificate"), "{refused}");
    }
}
