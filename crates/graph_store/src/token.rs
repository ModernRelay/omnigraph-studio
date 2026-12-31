//! A connection's token, kept in memory only, and where it comes from each time it is asked
//! ([`TokenSource`]): a cluster's control plane (spec 021), a sign-in (spec 016), or the token the
//! person gave Studio for a server, kept in Studio's keychain (spec 053, Credentials).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use control_client::ControlError;
use futures::future::BoxFuture;

/// A token, kept in memory only: its `Debug` never shows it.
#[derive(Clone)]
pub struct Token {
    secret: String,
    lease: Option<Lease>,
}

/// How long a short-lived token stands, and whose it is: an OAuth access token's (spec 016). The
/// connection asks for the next before it ends, and the next one of the same holder, from the
/// same source, replaces it quietly, unless a 401 stands or it answers a Refresh, as nothing read
/// with it needs reading again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub expires_at: std::time::SystemTime,
    /// When the next is asked for: a minute before it ends, or halfway through a token that
    /// lives two minutes or less.
    pub renew_at: std::time::SystemTime,
    /// The account the token was issued to.
    pub holder: String,
}

/// A renewal that failed for a reason that may pass is asked again halfway to the end of the
/// token held, while that is this far away or more.
const RENEWAL_RETRY_MIN: Duration = Duration::from_secs(5);

/// When a renewal the source could not answer is asked again, the token held still living until
/// `expires_at`: halfway to its end, and at its end once that is nearer than twice
/// [`RENEWAL_RETRY_MIN`] (spec 016, Refresh). The one rule for the sign-in that keeps the token
/// and for the connection that holds it, so a service that does not answer is asked a bounded
/// number of times before the token ends, and the end is said, never passed in silence.
pub(crate) fn renewal_retry(now: SystemTime, expires_at: SystemTime) -> SystemTime {
    let left = expires_at.duration_since(now).unwrap_or_default();
    if left / 2 >= RENEWAL_RETRY_MIN {
        now + left / 2
    } else {
        expires_at
    }
}

impl Token {
    /// A token the person gave Studio, or one a source gave with no lease: it stands until the
    /// server refuses it.
    pub(crate) fn typed(token: String) -> Self {
        Self {
            secret: token,
            lease: None,
        }
    }

    /// A token that stands until `lease` ends.
    pub(crate) fn leased(token: String, lease: Lease) -> Self {
        Self {
            secret: token,
            lease: Some(lease),
        }
    }

    pub(crate) fn lease(&self) -> Option<&Lease> {
        self.lease.as_ref()
    }

    pub(crate) fn into_string(self) -> String {
        self.secret
    }

    /// The token itself, to name it in a refusal ([`TokenSource::note_refused`]).
    pub(crate) fn secret(&self) -> &str {
        &self.secret
    }

    #[cfg(test)]
    pub(crate) fn new(token: &str) -> Self {
        Self::typed(token.to_owned())
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(…)")
    }
}

/// Why a token source gave no token, in words the person reads ([`NoToken::why`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoToken {
    pub why: String,
    /// The source could not answer now: the keychain could not be read, or a sign-in's or
    /// control plane's service did not answer. A token it gave before still stands
    /// (`Connection` keeps it while it lives). Otherwise the source answered that it has no
    /// token to give: none is configured, the target changed, the sign-in ended.
    pub passing: bool,
    /// A cluster's: why its control plane gave no data token, as the error that says it and
    /// who can end it ([`ControlError::remedy`]). Every way a control plane gives none carries
    /// one, so a page never guesses at the reason.
    pub refusal: Option<ControlError>,
}

impl NoToken {
    /// The source answered that it has no token.
    pub fn lasting(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            passing: false,
            refusal: None,
        }
    }

    /// The source could not answer now.
    pub fn passing(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            passing: true,
            refusal: None,
        }
    }
}

impl From<NoToken> for String {
    fn from(no: NoToken) -> Self {
        no.why
    }
}

/// Where a connection's token comes from each time it is asked (`Connection`): on each connect,
/// once more after a 401 that refused its token, on Refresh, and before a token with a lease ends
/// ([`Lease`]). A failure says why, and whether it may pass. `hurry` is raised while a window
/// waits for the token.
pub trait TokenSource: Send + Sync + 'static {
    fn token(&self, hurry: Arc<AtomicBool>) -> BoxFuture<'static, Result<Token, NoToken>>;

    /// Whether the connection holds this back until the server's 401 says it offers no
    /// sign-in of its own (spec 053, Credentials): a token the person gave Studio, or a control
    /// plane's data token while the plane holds no sign-in. Asked again at each 401, so the
    /// answer may change.
    fn waits_for_server_sign_in(&self) -> bool {
        false
    }

    /// The organization a sign-in to the server must be in: a managed cluster's.
    fn organization(&self) -> Option<String> {
        None
    }

    /// The server refused `refused`, a token this source gave (a 401 that refused it, not one
    /// that found none), said before the source is asked again: a source that keeps a token it
    /// can renew renews it rather than giving the same one back. The refusal names its token, so
    /// one answered late, to a token replaced since, drops nothing the source holds now.
    fn note_refused(&self, _refused: &str) {}
}
