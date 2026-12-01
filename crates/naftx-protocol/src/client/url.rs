//! Daemon URL validation: tokens may only travel encrypted or over loopback.

use std::net::IpAddr;

use super::{ClientError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BaseUrl {
    url: String,
    loopback: bool,
}

impl BaseUrl {
    pub(super) fn parse(input: &str) -> Result<Self> {
        let invalid = || ClientError::InvalidUrl(input.to_owned());
        let url = input.trim().trim_end_matches('/');
        let (scheme, rest) = url.split_once("://").ok_or_else(invalid)?;
        let authority = rest.split('/').next().unwrap_or_default();
        // `user@host` would make the apparent host differ from the real one.
        if authority.contains('@') || url.contains(['?', '#', '\\']) {
            return Err(invalid());
        }
        let host = match authority.strip_prefix('[') {
            Some(v6) => v6.split_once(']').ok_or_else(invalid)?.0,
            None => authority.split(':').next().unwrap_or_default(),
        };
        if host.is_empty() {
            return Err(invalid());
        }
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        match scheme {
            "https" => {}
            "http" if loopback => {}
            "http" => return Err(ClientError::InsecureUrl(input.to_owned())),
            _ => return Err(invalid()),
        }
        Ok(Self {
            url: url.to_owned(),
            loopback,
        })
    }

    pub(super) fn as_str(&self) -> &str {
        &self.url
    }

    pub(super) fn is_loopback(&self) -> bool {
        self.loopback
    }

    pub(super) fn websocket(&self, path: &str) -> String {
        // `parse` admits only `http` and `https`, giving `ws` and `wss`.
        format!("ws{}{path}", self.url.trim_start_matches("http"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_https_and_loopback_http() {
        for url in [
            "http://127.0.0.1:4747",
            "http://localhost:4747/",
            "http://[::1]:4747",
            "https://box.tailnet.example",
        ] {
            assert!(BaseUrl::parse(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn rejects_cleartext_to_remote_hosts() {
        for url in [
            "http://192.168.1.5:4747",
            "http://example.com",
            "http://127.0.0.1.example.com",
        ] {
            assert!(
                matches!(BaseUrl::parse(url), Err(ClientError::InsecureUrl(_))),
                "{url}"
            );
        }
        for url in [
            "http://127.0.0.1@example.com",
            "ftp://localhost",
            "localhost",
        ] {
            assert!(BaseUrl::parse(url).is_err(), "{url}");
        }
    }

    #[test]
    fn derives_websocket_urls() {
        let https = BaseUrl::parse("https://host/base").unwrap();
        assert_eq!(https.websocket("/api/events"), "wss://host/base/api/events");
        let http = BaseUrl::parse("http://127.0.0.1:1").unwrap();
        assert_eq!(http.websocket("/e"), "ws://127.0.0.1:1/e");
    }
}
