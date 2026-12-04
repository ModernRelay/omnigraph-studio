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

/// Why Studio asks for the token of the server at `origin`: one sentence, said once, where the
/// token question is.
pub fn asks(origin: &str) -> String {
    format!("{} needs a token.", crate::graph_list::server_name(origin))
}

/// Why Studio asks again after the token it kept was refused.
pub const REFUSED: &str = "The server refused the token Studio keeps for it.";

/// Why Studio asks again for a graph moved to `origin` from another address: a token is kept
/// per address, and none is kept for the new one.
pub fn readdressed(origin: &str) -> String {
    format!(
        "This graph moved to {}, and Studio keeps a token for each address, so it asks for this \
         one's.",
        crate::graph_list::server_name(origin)
    )
}

/// Where a token for the server at `origin` comes from: the command that hands Studio the
/// Omnigraph CLI's token for it when the operator file names the server (`target`), else its
/// operator. A token goes into Studio by standard input or the token field, never in a link or
/// an argument.
pub fn hint(origin: &str, target: Option<&str>) -> String {
    match target {
        Some(target) => format!(
            "Run `omnigraph credentials export --target {target} | omnigraph-studio token set \
             {origin}`, or ask its operator for a token."
        ),
        None => "Ask its operator for a token.".to_owned(),
    }
}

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

/// What `omnigraph-studio token …` was asked to do: hand Studio a server's token from another
/// program, or forget it (spec 053, Credentials). The token comes on standard input only: never
/// in an argument or a link, where the shell's history, the process list or a page would see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenCommand {
    /// `token set <server-url>`: keep the token read from standard input for the server.
    Set { origin: String },
    /// `token forget <server-url>`: delete the token Studio keeps for the server.
    Forget { origin: String },
}

/// How the command is used, said when it is used otherwise.
pub const TOKEN_USAGE: &str = "Usage: omnigraph-studio token set <server-url> < token\n       \
                               omnigraph-studio token forget <server-url>";

/// The command `args` (after `token`) ask for, its server's address in canonical form; or what
/// is wrong with them.
pub fn parse_token_command(args: &[String]) -> Result<TokenCommand, String> {
    let [verb, url] = args else {
        return Err(TOKEN_USAGE.to_owned());
    };
    let origin = crate::graph_list::canonical(url)
        .ok_or_else(|| format!("{url} is not a server address Studio can use."))?;
    match verb.as_str() {
        "set" => Ok(TokenCommand::Set { origin }),
        "forget" => Ok(TokenCommand::Forget { origin }),
        _ => Err(TOKEN_USAGE.to_owned()),
    }
}

/// The token in what standard input gave: one trailing line end taken off, as `echo` and the
/// CLI's export end it; refused when standard input is a terminal (a token typed there would
/// show) or when nothing is left.
pub fn token_from_input(input: &[u8], terminal: bool) -> Result<String, String> {
    if terminal {
        return Err(
            "Pipe the token in, for example `omnigraph credentials export --target NAME \
                    | omnigraph-studio token set <server-url>`: Studio does not read a token \
                    typed at a terminal."
                .to_owned(),
        );
    }
    let text = std::str::from_utf8(input).map_err(|_| "The token is not text.".to_owned())?;
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if text.trim().is_empty() {
        return Err("Standard input held no token.".to_owned());
    }
    Ok(text.to_owned())
}

/// Runs `command` against `keychain`, with the token `input` gave for `set`: what to print, which
/// never holds the token, or why it failed. It writes the same keychain item the token question
/// writes, so Studio, running or not, uses the token for that server next.
pub async fn run_token_command(
    command: &TokenCommand,
    input: impl FnOnce() -> Result<String, String>,
    keychain: &dyn Keychain,
) -> Result<String, String> {
    match command {
        TokenCommand::Set { origin } => {
            let token = input()?;
            keep(keychain, origin, token.trim())
                .await
                .map_err(|error| format!("The keychain did not keep the token: {error}"))?;
            Ok(format!("Studio keeps a token for {origin}."))
        }
        TokenCommand::Forget { origin } => {
            match crate::sign_in::forgotten(keychain, key(origin)).await {
                crate::sign_in::Kept::Left(refused) => Err(format!(
                    "The keychain kept the token for {origin}: {refused}"
                )),
                _ => Ok(format!("Studio keeps no token for {origin}.")),
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The hint names the exact command when the operator file names the server, and only its
    /// operator otherwise: never a placeholder to fill in.
    #[test]
    fn the_hint_names_the_command_for_this_server_only_with_a_target() {
        assert_eq!(
            hint("http://127.0.0.1:8787", Some("local")),
            "Run `omnigraph credentials export --target local | omnigraph-studio token set \
             http://127.0.0.1:8787`, or ask its operator for a token."
        );
        assert_eq!(
            hint("http://127.0.0.1:8787", None),
            "Ask its operator for a token."
        );
        assert_eq!(
            asks("http://127.0.0.1:8787"),
            "127.0.0.1:8787 needs a token."
        );
    }

    /// `token set` keeps what standard input gave, one line end taken off, in the item the token
    /// question writes for the server's canonical address, and says so without the token;
    /// `forget` deletes it. A terminal, an empty input and a malformed address are refused.
    #[test]
    fn the_token_command_round_trips_through_the_keychain() {
        use crate::sign_in::MemoryKeychain;
        let keychain = MemoryKeychain::default();
        let set = parse_token_command(&["set".into(), "HTTP://LocalHost:8787/".into()]).unwrap();
        assert_eq!(
            set,
            TokenCommand::Set {
                origin: "http://localhost:8787".into()
            }
        );
        let said = futures::executor::block_on(run_token_command(
            &set,
            || token_from_input(b"secret-token\n", false),
            &keychain,
        ))
        .unwrap();
        assert_eq!(said, "Studio keeps a token for http://localhost:8787.");
        assert!(!said.contains("secret-token"));
        let kept = futures::executor::block_on(keychain.read(key("http://localhost:8787")))
            .unwrap()
            .unwrap();
        assert_eq!(kept.0, "http://localhost:8787");
        assert_eq!(kept.1, b"secret-token");

        let forget =
            parse_token_command(&["forget".into(), "http://localhost:8787".into()]).unwrap();
        let said =
            futures::executor::block_on(run_token_command(&forget, || unreachable!(), &keychain))
                .unwrap();
        assert_eq!(said, "Studio keeps no token for http://localhost:8787.");
        assert!(
            futures::executor::block_on(keychain.read(key("http://localhost:8787")))
                .unwrap()
                .is_none()
        );

        assert!(
            token_from_input(b"secret", true)
                .unwrap_err()
                .starts_with("Pipe the token in")
        );
        assert_eq!(
            token_from_input(b"\n", false).unwrap_err(),
            "Standard input held no token."
        );
        assert_eq!(
            token_from_input(b"", false).unwrap_err(),
            "Standard input held no token."
        );
        assert_eq!(token_from_input(b"a\r\n", false).unwrap(), "a");
        assert_eq!(
            token_from_input(b"a\n\n", false).unwrap(),
            "a\n",
            "one line end only"
        );
        assert!(parse_token_command(&["set".into()]).is_err());
        assert!(parse_token_command(&["show".into(), "http://a.test".into()]).is_err());
        assert!(parse_token_command(&["set".into(), "not a url".into()]).is_err());
    }
}
