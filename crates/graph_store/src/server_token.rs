//! A server's token that the person gave Studio (spec 053, Credentials, rule 3): asked for when a
//! server refuses a request and offers no sign-in, and kept in Studio's own keychain item, one
//! per server origin. Studio never reads a token from a variable, a file, a helper or the
//! Omnigraph CLI's store, and never runs the CLI.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use futures::FutureExt as _;
use futures::future::BoxFuture;

use crate::sign_in::Keychain;
use crate::token::{NoToken, Token, TokenSource};

/// The service of the keychain item that keeps a server's token.
pub const SERVICE: &str = "dev.omnigraph.studio.server-token";

/// The keychain key of the token kept for the server at `origin` (its URL in canonical form).
/// GPUI keys an item by one string, its account the item's user: the service and the origin
/// make the key, and the origin is the account.
pub fn key(origin: &str) -> String {
    format!("{SERVICE}:{origin}")
}

/// What Studio says when it asks for a server's token.
pub fn asks(origin: &str) -> String {
    format!(
        "{origin} needs a token. Ask its operator for one, or run `omnigraph credentials export \
         --target NAME | pbcopy` where the CLI has it."
    )
}

/// What Studio says when the server refused the token it kept.
pub const REFUSED: &str = "The server refused the saved token.";

/// The token kept for one server. The connection holds it back until the server's 401 says it
/// offers no sign-in (rule 2 before rule 3), and asks it on each connect after that.
pub(crate) struct KeptToken {
    pub(crate) keychain: Arc<dyn Keychain>,
    pub(crate) origin: String,
}

impl TokenSource for KeptToken {
    fn token(&self, _: Arc<AtomicBool>) -> BoxFuture<'static, Result<Token, NoToken>> {
        let read = self.keychain.read(key(&self.origin));
        let origin = self.origin.clone();
        async move {
            match read.await {
                Ok(Some((_, secret))) => String::from_utf8(secret)
                    .ok()
                    .filter(|token| !token.trim().is_empty())
                    .map(|token| Token::typed(token.trim().to_owned()))
                    .ok_or_else(|| NoToken::lasting(asks(&origin))),
                Ok(None) => Err(NoToken::lasting(asks(&origin))),
                Err(error) => Err(NoToken::passing(format!(
                    "Studio could not read the token it keeps for {origin}: {error}"
                ))),
            }
        }
        .boxed()
    }

    fn waits_for_server_sign_in(&self) -> bool {
        true
    }
}

/// Keeps `token` for the server at `origin`.
pub(crate) fn keep(
    keychain: &dyn Keychain,
    origin: &str,
    token: &str,
) -> BoxFuture<'static, Result<(), String>> {
    keychain.write(key(origin), origin.to_owned(), token.as_bytes().to_vec())
}
