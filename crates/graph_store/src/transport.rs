//! How Studio reaches each server: one HTTP client that sends every request through the way for
//! its origin (spec 053, Transport). Every request Studio makes goes through it, so no request can
//! leave its origin's rules out:
//!
//! - **This machine** ([`address::is_loopback`]) is reached directly, never through a proxy: a
//!   proxy would carry a request, and its token, off the machine it never leaves otherwise.
//! - **A server whose settings name a certificate authority**
//!   (`servers."<address>".certificate_authority`) is reached trusting it beside the system's
//!   roots. The authority belongs to the origin: two settings that name different ones for one
//!   origin are refused, as is an `https://` proxy, which would be trusted by that authority too.
//!   The file is read again when it changes, off the main thread, so a repaired or rotated file
//!   takes effect on the next request.
//! - **Every other origin** goes through the system's roots and proxy settings.
//!
//! No request follows a redirect: a redirect is answered to its caller, and any next request goes
//! through here again, by its own origin.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use futures::FutureExt as _;
use futures::future::BoxFuture;
use http_client::http::{self, HeaderValue};
use http_client::{AsyncBody, HttpClient, RedirectPolicy, Response, Url};

/// The largest certificate authority file Studio reads.
const AUTHORITY_MAX_BYTES: u64 = 1024 * 1024;

/// The proxy variables whose `https://` value would make TLS to the proxy trust a server's
/// authority. macOS's own proxy settings name only `http://` proxies.
const PROXY_VARIABLES: &[&str] = &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"];

/// One origin's way in: its client, or why it cannot be reached, which every request to it then
/// says rather than reaching it some other way.
#[derive(Clone)]
enum Way {
    Client(Arc<dyn HttpClient>),
    Refused(String),
}

/// What the file of an authority was when its way was made: a change makes it again.
type Stamp = Option<(SystemTime, u64)>;

/// An origin whose settings name a certificate authority.
enum Authority {
    /// One file, and the way made from it as it last was, if one was made yet.
    File {
        path: PathBuf,
        made: Option<(Stamp, Way)>,
    },
    /// Settings name different files for the origin.
    Conflicting(String),
}

struct Ways {
    /// Through the system's proxy settings.
    system: Arc<dyn HttpClient>,
    /// To this machine: never through a proxy.
    direct: Arc<dyn HttpClient>,
    user_agent: String,
    /// By origin (`scheme://host[:port]`), the origins whose settings name an authority.
    by_origin: RwLock<HashMap<String, Authority>>,
}

/// Studio's one HTTP client, routing each request by its origin.
pub struct Transport(Arc<Ways>);

/// What a request is sent through, or what is made first.
enum Route {
    Way(Way),
    Make { origin: String, path: PathBuf },
}

impl Transport {
    /// `system` reaches other computers through the system's proxy settings; `direct` reaches
    /// this machine without a proxy.
    pub fn new(system: Arc<dyn HttpClient>, direct: Arc<dyn HttpClient>, user_agent: &str) -> Self {
        Self(Arc::new(Ways {
            system,
            direct,
            user_agent: user_agent.to_owned(),
            by_origin: RwLock::default(),
        }))
    }

    /// Studio's transport: reqwest clients with `user_agent`.
    pub fn with_user_agent(user_agent: &str) -> anyhow::Result<Self> {
        let system = reqwest_client::ReqwestClient::user_agent(user_agent)?;
        let direct = build(user_agent, &[], true)?;
        Ok(Self::new(Arc::new(system), direct, user_agent))
    }

    /// Takes the authorities `servers` name, by each server's address. An origin keeps the way
    /// made for it while its file stays the same one; settings that no longer name an authority
    /// for it give it back to the system's client.
    pub fn set_authorities<'a>(&self, servers: impl IntoIterator<Item = (&'a str, &'a Path)>) {
        let mut wanted: HashMap<String, BTreeSet<PathBuf>> = HashMap::new();
        for (address, path) in servers {
            if let Some(origin) = origin_of(address) {
                wanted.entry(origin).or_default().insert(path.to_owned());
            }
        }
        let mut by_origin = self.0.write();
        by_origin.retain(|origin, authority| match (authority, wanted.get(origin)) {
            (Authority::File { path, .. }, Some(paths)) => paths.len() == 1 && paths.contains(path),
            _ => false,
        });
        for (origin, paths) in wanted {
            if by_origin.contains_key(&origin) {
                continue;
            }
            let mut paths = paths.into_iter();
            let authority = match (paths.next(), paths.next()) {
                (Some(path), None) => Authority::File { path, made: None },
                (Some(one), Some(other)) => Authority::Conflicting(format!(
                    "Studio's settings name two certificate authorities for {origin}, {} and {}; \
                     a server's origin trusts one",
                    one.display(),
                    other.display()
                )),
                (None, _) => continue,
            };
            by_origin.insert(origin, authority);
        }
    }

    /// The route to the origin of `uri`.
    fn route(&self, uri: &http::Uri) -> Route {
        let text = uri.to_string();
        let Some(origin) = origin_of(&text) else {
            return Route::Way(Way::Client(self.0.system.clone()));
        };
        let by_origin = self.0.read();
        match by_origin.get(&origin) {
            None => {
                let local = Url::parse(&text).is_ok_and(|url| address::is_loopback(&url));
                Route::Way(Way::Client(if local {
                    self.0.direct.clone()
                } else {
                    self.0.system.clone()
                }))
            }
            Some(Authority::Conflicting(why)) => Route::Way(Way::Refused(why.clone())),
            Some(Authority::File { path, made }) => match made {
                Some((stamp, way)) if *stamp == stamp_of(path) => Route::Way(way.clone()),
                _ => Route::Make {
                    origin,
                    path: path.clone(),
                },
            },
        }
    }
}

impl Ways {
    fn read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, Authority>> {
        self.by_origin
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, Authority>> {
        self.by_origin
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Makes the way to `origin` from the authority in `path` as it is now, and keeps it while
    /// the settings still name that file. Runs in the request's future, off the main thread.
    fn make(&self, origin: &str, path: &Path) -> Way {
        let stamp = stamp_of(path);
        let local = Url::parse(origin).is_ok_and(|url| address::is_loopback(&url));
        let way = match self.client_trusting(path, local) {
            Ok(client) => Way::Client(client),
            Err(why) => Way::Refused(format!(
                "Studio could not use the certificate authority {} set for {origin}: {why}",
                path.display()
            )),
        };
        if let Some(Authority::File { path: kept, made }) = self.write().get_mut(origin)
            && kept == path
        {
            *made = Some((stamp, way.clone()));
        }
        way
    }

    /// A client that trusts the certificates in the PEM file at `path` beside the system's roots;
    /// to this machine without a proxy, else refused under an `https://` proxy.
    fn client_trusting(&self, path: &Path, local: bool) -> Result<Arc<dyn HttpClient>, String> {
        let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
        if !metadata.is_file() {
            return Err("it is not a file".to_owned());
        }
        if metadata.len() > AUTHORITY_MAX_BYTES {
            return Err(format!(
                "it is larger than {} KiB",
                AUTHORITY_MAX_BYTES / 1024
            ));
        }
        if !local && let Some(variable) = https_proxy(|name| std::env::var(name).ok()) {
            return Err(format!(
                "{variable} names an https:// proxy, which the authority would vouch for too"
            ));
        }
        let pem = std::fs::read(path).map_err(|error| error.to_string())?;
        let certificates =
            reqwest::Certificate::from_pem_bundle(&pem).map_err(|error| error.to_string())?;
        if certificates.is_empty() {
            return Err("it holds no certificate".to_owned());
        }
        build(&self.user_agent, &certificates, local).map_err(|error| error.to_string())
    }
}

/// A reqwest client with `user_agent`, trusting `certificates` beside the system's roots, and
/// without a proxy when `direct`.
fn build(
    user_agent: &str,
    certificates: &[reqwest::Certificate],
    direct: bool,
) -> anyhow::Result<Arc<dyn HttpClient>> {
    let mut headers = http::HeaderMap::new();
    headers.insert(http::header::USER_AGENT, HeaderValue::from_str(user_agent)?);
    let mut builder = reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(Duration::from_secs(10))
        .default_headers(headers);
    if direct {
        builder = builder.no_proxy();
    }
    for certificate in certificates {
        builder = builder.add_root_certificate(certificate.clone());
    }
    Ok(Arc::new(reqwest_client::ReqwestClient::from(
        builder.build()?,
    )))
}

/// The proxy variable that names an `https://` proxy, if one does, read through `variable`.
fn https_proxy(variable: impl Fn(&str) -> Option<String>) -> Option<&'static str> {
    PROXY_VARIABLES.iter().copied().find(|name| {
        variable(name).is_some_and(|value| {
            value
                .trim()
                .get(..8)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
        })
    })
}

/// The file at `path` as it is now: when it last changed and its length, or none.
fn stamp_of(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// The origin of `address`, as requests to it carry it: `scheme://host[:port]`.
fn origin_of(address: &str) -> Option<String> {
    let url = Url::parse(address.trim()).ok()?;
    let origin = url.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

impl HttpClient for Transport {
    fn user_agent(&self) -> Option<&HeaderValue> {
        self.0.system.user_agent()
    }

    fn proxy(&self) -> Option<&Url> {
        self.0.system.proxy()
    }

    fn send(
        &self,
        mut request: http::Request<AsyncBody>,
    ) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        request.extensions_mut().insert(RedirectPolicy::NoFollow);
        match self.route(request.uri()) {
            Route::Way(Way::Client(client)) => client.send(request),
            Route::Way(Way::Refused(why)) => async move { Err(anyhow::anyhow!(why)) }.boxed(),
            Route::Make { origin, path } => {
                let ways = self.0.clone();
                async move {
                    match ways.make(&origin, &path) {
                        Way::Client(client) => client.send(request).await,
                        Way::Refused(why) => Err(anyhow::anyhow!(why)),
                    }
                }
                .boxed()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use http_client::FakeHttpClient;

    use super::*;

    /// A transport whose system and direct clients answer with their names, and record the
    /// redirect policy each request reached them with.
    fn transport() -> (Transport, Arc<Mutex<Vec<Option<RedirectPolicy>>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answering = |name: &'static str| {
            let seen = seen.clone();
            FakeHttpClient::create(move |request| {
                seen.lock()
                    .unwrap()
                    .push(request.extensions().get::<RedirectPolicy>().cloned());
                async move {
                    Ok(Response::builder()
                        .status(200)
                        .body(AsyncBody::from(name))
                        .unwrap())
                }
            })
        };
        (
            Transport::new(answering("system"), answering("direct"), "studio-test"),
            seen,
        )
    }

    fn get(transport: &Transport, url: &str) -> anyhow::Result<String> {
        let request = http::Request::get(url).body(AsyncBody::empty()).unwrap();
        smol::block_on(async {
            let mut response = transport.send(request).await?;
            let mut body = String::new();
            futures::AsyncReadExt::read_to_string(response.body_mut(), &mut body).await?;
            Ok(body)
        })
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omnigraph-studio-transport-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_ca() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test-ca.pem")
    }

    /// This machine is reached directly, every other computer through the system's settings, and
    /// no request follows a redirect, whatever its caller asked.
    #[test]
    fn this_machine_is_reached_directly_and_nothing_follows_a_redirect() {
        let (transport, seen) = transport();
        for local in [
            "http://localhost:8080/x",
            "http://127.0.0.1:8787/x",
            "http://[::1]:1/x",
            "http://0.0.0.0:8080/x",
            "http://[::]:8080/x",
        ] {
            assert_eq!(get(&transport, local).unwrap(), "direct", "{local}");
        }
        for remote in ["https://graphs.example/x", "http://127.example.com/x"] {
            assert_eq!(get(&transport, remote).unwrap(), "system", "{remote}");
        }
        let mut following = http::Request::get("https://graphs.example/x")
            .body(AsyncBody::empty())
            .unwrap();
        following.extensions_mut().insert(RedirectPolicy::FollowAll);
        smol::block_on(transport.send(following)).unwrap();
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .all(|policy| matches!(policy, Some(RedirectPolicy::NoFollow)))
        );
    }

    /// A server with no authority set goes through the system's client; one whose authority
    /// cannot be used is never reached without it, and says why. Settings that no longer name
    /// it give the origin back.
    #[test]
    fn an_origin_goes_through_its_own_authority_or_not_at_all() {
        let (transport, _) = transport();
        assert_eq!(
            get(&transport, "https://graphs.example/healthz").unwrap(),
            "system"
        );

        let missing = scratch("missing").join("no-such-ca.pem");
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
            "system"
        );
        assert_eq!(
            get(&transport, "https://graphs.example:8443/healthz").unwrap(),
            "system"
        );

        transport.set_authorities(std::iter::empty());
        assert_eq!(
            get(&transport, "https://graphs.example/healthz").unwrap(),
            "system"
        );
    }

    /// An authority that reads is the origin's own client, and only that origin's.
    #[test]
    fn a_readable_authority_gets_its_origin_a_client_of_its_own() {
        let (transport, _) = transport();
        let file = test_ca();
        transport.set_authorities([("https://graphs.example:8443", file.as_path())]);
        let made = |url: &str| match transport.route(&url.parse().unwrap()) {
            Route::Make { origin, path } => transport.0.make(&origin, &path),
            Route::Way(way) => way,
        };
        let system = transport.0.system.clone();
        assert!(matches!(
            made("https://graphs.example:8443/healthz"),
            Way::Client(client) if !Arc::ptr_eq(&client, &system)
        ));
        // Made once: the next request takes the same way.
        assert!(matches!(
            transport.route(&"https://graphs.example:8443/x".parse().unwrap()),
            Route::Way(Way::Client(_))
        ));
        assert!(matches!(
            made("https://graphs.example/healthz"),
            Way::Client(client) if Arc::ptr_eq(&client, &system)
        ));
    }

    /// A file that holds no certificate is refused, not taken as "trust nothing more"; once a
    /// certificate is written to the same path, the next request uses it.
    #[test]
    fn an_authority_is_read_again_when_its_file_changes() {
        let (transport, _) = transport();
        let file = scratch("repaired").join("ca.pem");
        std::fs::write(&file, "not a certificate\n").unwrap();
        transport.set_authorities([("https://graphs.example", file.as_path())]);
        let refused = get(&transport, "https://graphs.example/").unwrap_err();
        assert!(refused.to_string().contains("no certificate"), "{refused}");

        std::fs::copy(test_ca(), &file).unwrap();
        assert!(matches!(
            transport.route(&"https://graphs.example/".parse().unwrap()),
            Route::Make { .. }
        ));
    }

    /// Two settings of one origin that name different authorities are refused; naming the same
    /// file twice is one authority.
    #[test]
    fn one_origin_trusts_one_authority() {
        let (transport, _) = transport();
        let other = scratch("conflict").join("other.pem");
        std::fs::copy(test_ca(), &other).unwrap();
        let ca = test_ca();
        transport.set_authorities([
            ("https://graphs.example/a", ca.as_path()),
            ("https://graphs.example/b", other.as_path()),
        ]);
        let refused = get(&transport, "https://graphs.example/a/graphs").unwrap_err();
        assert!(
            refused.to_string().contains("two certificate authorities"),
            "{refused}"
        );

        transport.set_authorities([
            ("https://graphs.example/a", ca.as_path()),
            ("https://graphs.example/b", ca.as_path()),
        ]);
        assert!(matches!(
            transport.route(&"https://graphs.example/b/x".parse().unwrap()),
            Route::Make { .. }
        ));
    }

    /// Only an `https://` proxy is one the authority would vouch for.
    #[test]
    fn an_https_proxy_is_named_by_its_variable() {
        let set = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        assert_eq!(https_proxy(set(&[])), None);
        assert_eq!(
            https_proxy(set(&[("HTTPS_PROXY", "http://proxy.example:3128")])),
            None
        );
        assert_eq!(
            https_proxy(set(&[("all_proxy", " HTTPS://proxy.example:443")])),
            Some("all_proxy")
        );
    }
}
