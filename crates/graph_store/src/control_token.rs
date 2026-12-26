//! A managed cluster's data token from its control plane (spec 021, The data token): the first
//! credential of a cluster address, asked for while Studio holds a sign-in to the control plane
//! (spec 053, Credentials, rule 1).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use control_client::{ControlClient, ControlError, DataCredential, Envelope};
use futures::FutureExt as _;
use futures::future::BoxFuture;
use http_client::HttpClient;

use crate::sign_in::OAuthSource;
use crate::token::{Lease, NoToken, Token, TokenSource};

/// How long before a data token ends the next is asked for (spec 021, Limits).
const RENEW_LEAD: Duration = Duration::from_secs(60);
/// After a cluster refused a data token, the next is asked for no sooner than this after the
/// last (spec 021, Limits).
const REFUSED_PAUSE: Duration = Duration::from_secs(60);

/// What a control plane shares with its clusters' token sources: where it is, and the sign-in it
/// holds now, which a sign-in, a sign-out or a launch's kept item changes for all of them.
#[derive(Clone)]
pub struct PlaneHandle {
    pub(crate) route: String,
    pub(crate) http: Arc<dyn HttpClient>,
    pub(crate) held: Arc<Mutex<Option<OAuthSource>>>,
}

impl PlaneHandle {
    pub(crate) fn new(route: String, http: Arc<dyn HttpClient>) -> Self {
        Self {
            route,
            http,
            held: Arc::default(),
        }
    }

    pub(crate) fn hold(&self, source: Option<OAuthSource>) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = source;
    }

    fn held(&self) -> Option<OAuthSource> {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// A managed cluster's data token from Studio's sign-in to its control plane.
pub(crate) struct ControlTokenSource {
    /// The organization the cluster is in, which each request names.
    organization: String,
    /// The control plane that gives its token.
    plane: PlaneHandle,
    cluster_id: String,
    /// The incarnation of the cluster Studio opened: a token the control plane says is for
    /// another, the cluster made again under its id, is dropped.
    incarnation: String,
    /// The cluster's data endpoint: a token for any other is dropped.
    endpoint: String,
    /// When a data token was last asked for.
    asked: Mutex<Option<SystemTime>>,
    /// The cluster refused the last token given.
    refused: AtomicBool,
}

impl ControlTokenSource {
    /// The source of the cluster `cluster_id` in `organization`: only the control plane gives
    /// its token.
    pub(crate) fn of_plane(
        organization: String,
        plane: PlaneHandle,
        cluster_id: String,
        incarnation: String,
        endpoint: String,
    ) -> Self {
        Self {
            organization,
            plane,
            cluster_id,
            incarnation,
            endpoint,
            asked: Mutex::new(None),
            refused: AtomicBool::new(false),
        }
    }

    /// A refusal of the previous account's token does not delay the new account's first ask.
    pub(crate) fn forget_refusal(&self) {
        self.refused.store(false, Ordering::SeqCst);
    }
}

impl TokenSource for ControlTokenSource {
    fn token(&self, _: Arc<AtomicBool>) -> BoxFuture<'static, Result<Token, NoToken>> {
        let Some(source) = self.plane.held() else {
            return futures::future::ready(Err(no_sign_in())).boxed();
        };
        let now = SystemTime::now();
        {
            let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
            let refused = self.refused.swap(false, Ordering::SeqCst);
            if refused
                && asked
                    .is_some_and(|at| now.duration_since(at).unwrap_or_default() < REFUSED_PAUSE)
            {
                return futures::future::ready(Err(failed(ControlError::Unavailable {
                    status: None,
                    why: "the cluster refused the control plane's token a moment ago; Studio \
                          asks again in a minute"
                        .to_owned(),
                })))
                .boxed();
            }
            *asked = Some(now);
        }
        let plane = self.plane.clone();
        let organization = Some(self.organization.clone());
        let cluster_id = self.cluster_id.clone();
        let incarnation = self.incarnation.clone();
        let endpoint = self.endpoint.clone();
        async move {
            let organization = organization.as_deref();
            let token = access(&source).await?;
            let mut answer = issue(&plane, &token, organization, &cluster_id, &endpoint).await;
            // One silent refresh of the control plane's own token (spec 021, Errors); a 401 to
            // the refreshed one is the sign-in refused, not its age.
            if matches!(answer, Err(ControlError::Unauthenticated(_))) {
                source.note_refused(token.secret());
                let token = access(&source).await?;
                answer = match issue(&plane, &token, organization, &cluster_id, &endpoint).await {
                    Err(ControlError::Unauthenticated(problem)) => {
                        Err(ControlError::SignInRefused(problem))
                    }
                    answer => answer,
                };
            }
            let answer = answer.map_err(failed)?;
            if let Some(answered) = &answer.meta.cluster_id
                && *answered != cluster_id
            {
                return Err(NoToken {
                    why: "The control plane gave a data token for a different cluster".to_owned(),
                    ..failed(ControlError::Unreadable(
                        "a data token for a different cluster".to_owned(),
                    ))
                });
            }
            // The answer names the incarnation its token is for. Another one is the cluster made
            // again under its id: not the one opened, so its token is dropped, as one for
            // another endpoint is.
            if let Some(answered) = &answer.meta.incarnation
                && *answered != incarnation
            {
                return Err(another_incarnation());
            }
            leased(answer.data)
        }
        .boxed()
    }

    fn organization(&self) -> Option<String> {
        Some(self.organization.clone())
    }

    /// It holds no data token, so a refusal drops nothing: it only puts off the next ask. A
    /// connection tells it only of a refusal of the token it holds now.
    fn note_refused(&self, _refused: &str) {
        self.refused.store(true, Ordering::SeqCst);
    }
}

fn no_sign_in() -> NoToken {
    failed(ControlError::Unauthenticated(None))
}

/// Why the control plane gave no data token, as the error that says it and who can end it
/// ([`ControlError::remedy`]): every way this source gives none carries one, so a page never
/// guesses at the reason.
fn failed(error: ControlError) -> NoToken {
    NoToken {
        why: format!("The control plane gave no data token: {error}"),
        passing: error.is_passing(),
        refusal: Some(error),
    }
}

/// What a cluster made again under its id says (the 021 amendment): its control plane's token
/// is for the new one, and a graph listed under the old one is another cluster's.
pub const REMADE: &str = "The control plane's token is for a newer cluster with this id: the one \
                          opened here was deleted and made again. Open it again from its \
                          organization's clusters";

fn another_incarnation() -> NoToken {
    NoToken {
        why: REMADE.to_owned(),
        ..failed(ControlError::NotFound(None))
    }
}

/// The control plane's access token from its sign-in. When it has none, the sign-in's own reason
/// as a control-plane error: its service did not answer (try again), or the sign-in ended or was
/// refused (sign in).
async fn access(source: &OAuthSource) -> Result<Token, NoToken> {
    source
        .token(Arc::new(AtomicBool::new(false)))
        .await
        .map_err(|no| {
            let mut failure = failed(if no.passing {
                ControlError::Unavailable {
                    status: None,
                    why: no.why.clone(),
                }
            } else {
                ControlError::Unauthenticated(None)
            });
            failure.why = no.why;
            failure
        })
}

/// One `POST /v1/clusters/{id}/tokens`, with the control plane's access token. Never retried
/// here: a lost answer is asked for again only by the next read that needs a token.
async fn issue(
    plane: &PlaneHandle,
    access: &Token,
    organization: Option<&str>,
    cluster_id: &str,
    endpoint: &str,
) -> Result<Envelope<DataCredential>, ControlError> {
    let mut client =
        ControlClient::new(plane.http.clone(), &plane.route, access.secret().to_owned())?;
    if let Some(organization) = organization {
        client = client.in_organization(organization);
    }
    client.data_token(cluster_id, endpoint).await
}

/// The data token as one the connection renews a minute before it ends.
fn leased(credential: DataCredential) -> Result<Token, NoToken> {
    let expires_at = chrono::DateTime::parse_from_rfc3339(&credential.expires_at)
        .map(SystemTime::from)
        .map_err(|_| NoToken {
            why: "The control plane gave a data token that does not say when it ends".to_owned(),
            ..failed(ControlError::Unreadable(
                "a data token that does not say when it ends".to_owned(),
            ))
        })?;
    let now = SystemTime::now();
    let lives = expires_at.duration_since(now).unwrap_or_default();
    let renew_at = (expires_at - RENEW_LEAD.min(lives / 2)).max(now + Duration::from_secs(1));
    Ok(Token::leased(
        credential.token,
        Lease {
            expires_at,
            renew_at,
            holder: credential.actor,
        },
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures::AsyncReadExt as _;
    use http_client::http::Response;
    use http_client::{AsyncBody, FakeHttpClient};
    use serde_json::json;

    use super::*;

    fn control(asked: Arc<Mutex<Vec<String>>>, endpoint: &'static str) -> Arc<dyn HttpClient> {
        FakeHttpClient::create(move |request| {
            let asked = asked.clone();
            async move {
                let url = request.uri().to_string();
                let mut body = String::new();
                request.into_body().read_to_string(&mut body).await?;
                asked.lock().unwrap().push(format!("{url} {body}"));
                let expires = (chrono::Utc::now() + chrono::Duration::seconds(900)).to_rfc3339();
                Ok(Response::builder().status(200).body(AsyncBody::from(
                    json!({"data": {
                        "version": 2, "token": "data-token", "endpoint": endpoint,
                        "expires_at": expires, "kid": "k", "actor": "user_1",
                    }, "meta": {
                        "provenance": "service_db", "assurance": "observed", "stale": false,
                        "observed_at": "2026-11-05T00:00:00Z",
                    }})
                    .to_string(),
                ))?)
            }
        })
    }

    #[test]
    fn without_a_sign_in_the_control_plane_gives_no_token_and_is_not_asked() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let plane = PlaneHandle::new(
            "https://control.test".into(),
            control(asked.clone(), "https://acme.test"),
        );
        let source = ControlTokenSource::of_plane(
            "org_1".into(),
            plane,
            "01C".into(),
            "01I".into(),
            "https://acme.test".into(),
        );
        let refused = smol::block_on(source.token(Arc::default())).unwrap_err();
        assert!(refused.why.contains("Sign in"), "{}", refused.why);
        assert!(asked.lock().unwrap().is_empty());
        assert_eq!(source.organization().as_deref(), Some("org_1"));
    }

    #[test]
    fn a_data_token_is_leased_until_a_minute_before_it_ends() {
        let expires = (chrono::Utc::now() + chrono::Duration::seconds(900)).to_rfc3339();
        let token = leased(DataCredential {
            version: 2,
            token: "t".into(),
            endpoint: "https://acme.test".into(),
            expires_at: expires,
            kid: "k".into(),
            actor: "user_1".into(),
        })
        .unwrap();
        let lease = token.lease().unwrap().clone();
        assert_eq!(lease.holder, "user_1");
        let lead = lease.expires_at.duration_since(lease.renew_at).unwrap();
        assert_eq!(lead, RENEW_LEAD);
        assert!(
            leased(DataCredential {
                version: 2,
                token: "t".into(),
                endpoint: "https://acme.test".into(),
                expires_at: "tomorrow".into(),
                kid: "k".into(),
                actor: "user_1".into(),
            })
            .is_err()
        );
    }
}
