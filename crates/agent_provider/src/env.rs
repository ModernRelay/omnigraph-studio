//! The environment an agent's program runs with: built from a list, never inherited (review of
//! PR #232, finding 1). Studio's own environment holds what is Studio's alone: its server's
//! token (`OMNIGRAPH_STUDIO_TOKEN`), a password manager's session, a cloud's keys. A child
//! given all of it could read them, and an agent runs commands. So a child gets only the
//! variables a program needs to run as the person in their locale ([`BASE`]), and the ones its
//! own provider names in its row ([`crate::ProviderInfo::env`]): its configuration folder and
//! its own credential, never another provider's. The login shell Studio asks for the PATH is a
//! child too, and gets [`BASE`] alone.
//!
//! A name is passed when it is listed; none is passed because it is absent from a list of
//! secrets. What a list may hold is checked ([`refused`]): no `OMNIGRAPH` variable, and no
//! name that reads as a secret unless it is the provider's own credential, by a test over the
//! table. Windows compares names without case, as its environment does.

use std::collections::BTreeMap;
use std::ffi::OsString;

/// What every agent's program, and the login shell, may read: who the person is and where
/// their home is, their language, temporary folder and time zone, their certificates and proxy,
/// and on Windows what its programs need to start at all.
pub(crate) const BASE: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LANGUAGE",
    // The locale's categories, each by name (review of PR #232, round 2): a family pattern
    // would also pass `LC_SERVICE_TOKEN`.
    "LC_ALL",
    "LC_CTYPE",
    "LC_COLLATE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_ADDRESS",
    "LC_IDENTIFICATION",
    "LC_MEASUREMENT",
    "LC_NAME",
    "LC_PAPER",
    "LC_TELEPHONE",
    "TERM",
    "TMPDIR",
    "TZ",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    // Windows.
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "USERPROFILE",
    "USERNAME",
    "USERDOMAIN",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "COMMONPROGRAMFILES",
    "TEMP",
    "TMP",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
];

/// Words that mark a name as a secret's. A list may name such a variable only as a provider's
/// own credential.
const SECRET_WORDS: &[&str] = &[
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "CREDENTIAL",
    "API_KEY",
    "APIKEY",
    "PRIVATE",
    "COOKIE",
    "SESSION",
    "AUTH",
];

/// Whether `name` reads as a secret's.
pub(crate) fn secret_like(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_WORDS.iter().any(|word| upper.contains(word)) || upper.ends_with("_KEY")
}

/// Why `name` may not be on a list, or `None`: Studio's own variables never reach an agent,
/// and a secret's only when it is the provider's own credential.
pub(crate) fn refused(name: &str, credential: bool) -> Option<&'static str> {
    if name.to_ascii_uppercase().starts_with("OMNIGRAPH") {
        Some("Studio's own variables never reach an agent")
    } else if secret_like(name) && !credential {
        Some("a secret reaches only the provider it belongs to")
    } else {
        None
    }
}

fn same(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Whether a variable named `name` passes for a program whose provider names `own`.
fn passes(name: &str, own: &[&str]) -> bool {
    if refused(name, true).is_some() {
        // Belt and braces: no row may name one (a test checks), and none passes if one did.
        return false;
    }
    BASE.iter().chain(own).any(|listed| same(listed, name))
}

/// The environment a program whose provider names `own` starts with, from `parent` (Studio's
/// own): only the variables listed, with their values as they are. PATH is not among them: the
/// caller sets the PATH it found ([`crate::process::command`]).
pub(crate) fn built(
    own: &[&str],
    parent: impl IntoIterator<Item = (OsString, OsString)>,
) -> BTreeMap<OsString, OsString> {
    parent
        .into_iter()
        .filter(|(name, _)| name.to_str().is_some_and(|name| passes(name, own)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PROVIDERS;

    fn parent(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
            .collect()
    }

    /// Every list is a list of what may pass: no `OMNIGRAPH` variable on any, and a secret's
    /// name only as the provider's own credential.
    #[test]
    fn no_list_names_studios_variables_or_another_providers_secret() {
        for name in BASE {
            assert_eq!(refused(name, false), None, "{name} on the base list");
        }
        for provider in PROVIDERS {
            for name in provider.env {
                let credential = provider.credentials.contains(name);
                assert_eq!(
                    refused(name, credential),
                    None,
                    "{name} on {}",
                    provider.label
                );
            }
            for name in provider.credentials {
                assert!(
                    provider.env.contains(name),
                    "{name} is named but not passed"
                );
            }
            for other in PROVIDERS.iter().filter(|other| other.id != provider.id) {
                for name in other.credentials {
                    assert!(
                        !provider.env.contains(name),
                        "{}'s credential {name} reaches {}",
                        other.label,
                        provider.label
                    );
                }
            }
        }
    }

    /// Finding 1: Studio's token, a password manager's, a cloud's keys and another provider's
    /// credential are in Studio's environment; none is in the one built for a child.
    #[test]
    fn a_child_gets_only_what_is_listed() {
        let studio = parent(&[
            ("HOME", "/home/a"),
            ("LANG", "en_GB.UTF-8"),
            ("LC_TIME", "en_GB.UTF-8"),
            ("LC_", "not a locale"),
            ("LC_SERVICE_TOKEN", "sentinel-locale-shaped"),
            ("LC_MYAPP", "not a locale category"),
            ("PATH", "/usr/bin"),
            ("OMNIGRAPH_STUDIO_TOKEN", "sentinel-studio"),
            ("OMNIGRAPH_STUDIO_SERVER", "https://graph.example"),
            ("OP_CONNECT_TOKEN", "sentinel-op"),
            ("GITHUB_TOKEN", "sentinel-gh"),
            ("AWS_SECRET_ACCESS_KEY", "sentinel-aws"),
            ("ANTHROPIC_API_KEY", "sentinel-anthropic"),
            ("OPENAI_API_KEY", "sentinel-openai"),
            ("SOMETHING_ELSE", "x"),
        ]);
        let claude = crate::ProviderId::ClaudeCode.info().env;
        let given = built(claude, studio.clone());
        let names: Vec<&str> = given.keys().filter_map(|name| name.to_str()).collect();
        assert_eq!(
            names,
            ["ANTHROPIC_API_KEY", "HOME", "LANG", "LC_TIME"],
            "PATH is the caller's to set"
        );

        let codex = crate::ProviderId::Codex.info().env;
        let given = built(codex, studio.clone());
        let names: Vec<&str> = given.keys().filter_map(|name| name.to_str()).collect();
        assert_eq!(names, ["HOME", "LANG", "LC_TIME", "OPENAI_API_KEY"]);

        let shell = built_for_shell(studio);
        assert!(
            shell
                .keys()
                .all(|name| !secret_like(name.to_str().unwrap()))
        );
    }

    fn built_for_shell(parent: Vec<(OsString, OsString)>) -> BTreeMap<OsString, OsString> {
        built(&[], parent)
    }
}
