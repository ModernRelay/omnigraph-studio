//! What an address says about where a request goes: the one rule for "this machine", and for
//! which addresses Studio sends anything to.

use url::{Host, Url};

/// Whether `host` names this machine: `localhost`, `127.0.0.0/8`, `[::1]`, or the unspecified
/// `0.0.0.0` and `[::]` a server prints when it listens on every address, which a request
/// reaches only on this machine.
pub fn is_loopback_host<S: AsRef<str>>(host: &Host<S>) -> bool {
    match host {
        Host::Domain(name) => name.as_ref().eq_ignore_ascii_case("localhost"),
        Host::Ipv4(ip) => ip.is_loopback() || ip.is_unspecified(),
        Host::Ipv6(ip) => ip.is_loopback() || ip.is_unspecified(),
    }
}

/// Whether `url` names this machine, by its host ([`is_loopback_host`]).
pub fn is_loopback(url: &Url) -> bool {
    url.host().is_some_and(|host| is_loopback_host(&host))
}

/// Whether Studio sends anything to `url`: HTTPS, or HTTP to this machine, with a host and no
/// user name, password or fragment.
pub fn is_sendable(url: &Url) -> bool {
    (url.scheme() == "https" || (url.scheme() == "http" && is_loopback(url)))
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    /// This machine by its host; a name that only begins like a loopback address is another
    /// host.
    #[test]
    fn loopback_is_decided_by_the_host() {
        for text in [
            "http://127.0.0.1:8787",
            "http://127.1.2.3",
            "http://LOCALHOST:80",
            "http://[::1]:8080/",
            "http://0.0.0.0:8080",
            "http://[::]:8080",
        ] {
            assert!(is_loopback(&url(text)), "{text}");
        }
        for text in [
            "https://graph.example.com",
            "http://127.example.com",
            "http://localhost.example.com",
            "http://[::ffff:203.0.113.7]",
            "file:///tmp",
        ] {
            assert!(!is_loopback(&url(text)), "{text}");
        }
    }

    /// Plain HTTP only to this machine, and never a credential or fragment in the address.
    #[test]
    fn only_https_or_loopback_http_is_sendable() {
        for text in [
            "https://a.example",
            "http://127.0.0.1:1",
            "http://localhost/x",
        ] {
            assert!(is_sendable(&url(text)), "{text}");
        }
        for text in [
            "http://a.example",
            "https://user@a.example",
            "https://:secret@a.example",
            "https://a.example/#x",
            "ftp://a.example",
        ] {
            assert!(!is_sendable(&url(text)), "{text}");
        }
    }
}
