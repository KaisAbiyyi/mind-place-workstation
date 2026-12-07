//! The one way the adapters talk to the network.
//!
//! * `https://` always; `http://` only for a loopback host (a local test server or a
//!   self-hosted server on the same machine).
//! * No redirects are followed, so a secret in the path or a header never moves to another
//!   host.
//! * Every error text is scrubbed of the secrets of the adapter that made the request, and of
//!   control characters, before it leaves this module.

use mpw_core::{MpwError, Result};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BODY_BYTES: u64 = 64 * 1024;
const MAX_ERROR_CHARS: usize = 160;

/// A value that must not be printed: a token, or a topic that works as a password.
#[derive(Clone, Eq, PartialEq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// An answer: its status and the start of its body.
pub struct Reply {
    pub status: u16,
    pub body: String,
}

pub struct Http {
    agent: ureq::Agent,
    base: String,
    secrets: Vec<String>,
}

impl std::fmt::Debug for Http {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Http")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

/// Checks a base URL; returns whether it is a loopback host.
pub fn check_base_url(base: &str) -> Result<bool> {
    let bad = |why: &str| MpwError::InvalidInput(format!("server URL {why}"));
    let (scheme, rest) = base.split_once("://").ok_or_else(|| bad("has no scheme"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains(char::is_whitespace) {
        return Err(bad("has no usable host, or carries credentials"));
    }
    let host = match authority.strip_prefix('[') {
        Some(stripped) => {
            let end = stripped
                .find(']')
                .ok_or_else(|| bad("has a bad IPv6 host"))?;
            &authority[..end + 2]
        }
        None => authority.split(':').next().unwrap_or_default(),
    };
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    match scheme {
        "https" => Ok(loopback),
        "http" if loopback => Ok(true),
        "http" => Err(bad("must be https unless the host is loopback")),
        _ => Err(bad("must be http or https")),
    }
}

impl Http {
    /// `secrets` are scrubbed from every error text.
    pub fn new(base: &str, secrets: &[&str]) -> Result<Self> {
        let loopback = check_base_url(base)?;
        let mut config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_global(Some(TIMEOUT));
        if loopback {
            // A local server must not be reached through a proxy from the environment.
            config = config.proxy(None);
        }
        Ok(Self {
            agent: config.build().into(),
            base: base.trim_end_matches('/').to_owned(),
            secrets: secrets
                .iter()
                .filter(|secret| !secret.is_empty())
                .map(|secret| (*secret).to_owned())
                .collect(),
        })
    }

    /// Removes secrets and control characters, and bounds the length.
    pub fn scrub(&self, text: &str) -> String {
        let mut clean = text.to_owned();
        for secret in &self.secrets {
            clean = clean.replace(secret.as_str(), "<redacted>");
        }
        let clean: String = clean
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.chars().count() > MAX_ERROR_CHARS {
            clean.chars().take(MAX_ERROR_CHARS - 1).collect::<String>() + "…"
        } else {
            clean
        }
    }

    /// POSTs `body` to `path` below the base URL.
    pub fn post(
        &self,
        path: &str,
        content_type: &str,
        headers: &[(&str, String)],
        body: &str,
    ) -> Result<Reply> {
        let url = format!("{}{path}", self.base);
        let mut request = self
            .agent
            .post(&url)
            .header(
                "User-Agent",
                concat!("mpw-notify/", env!("CARGO_PKG_VERSION")),
            )
            .header("Content-Type", content_type);
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }
        let mut response = request.send(body).map_err(|err| {
            MpwError::Unavailable(format!("network error: {}", self.scrub(&err.to_string())))
        })?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_string()
            .unwrap_or_default();
        Ok(Reply { status, body: text })
    }

    /// The error for an unexpected status. A rate limit or a server error is worth retrying
    /// (`Unavailable`); anything else is not (`ContractViolation`).
    pub fn status_error(&self, who: &str, status: u16, detail: &str) -> MpwError {
        let detail = self.scrub(detail);
        let text = if detail.is_empty() {
            format!("{who} answered {status}")
        } else {
            format!("{who} answered {status}: {detail}")
        };
        if status == 429 || status >= 500 {
            MpwError::Unavailable(text)
        } else {
            MpwError::ContractViolation(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_loopback_http_is_accepted() {
        assert!(!check_base_url("https://ntfy.sh").unwrap());
        assert!(check_base_url("http://127.0.0.1:8080").unwrap());
        assert!(check_base_url("http://localhost").unwrap());
        assert!(check_base_url("http://[::1]:80").unwrap());
        for bad in [
            "http://ntfy.example.com",
            "ftp://127.0.0.1",
            "ntfy.sh",
            "https://user:pw@ntfy.sh",
            "https://",
            "https://a b",
        ] {
            assert!(check_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn errors_are_scrubbed_of_secrets_and_control_characters() {
        let http = Http::new("https://example.com", &["tok-123", "secret-topic"]).unwrap();
        let text = http
            .scrub("POST https://example.com/bottok-123/send\n failed \u{1b}[0m for secret-topic");
        assert!(
            !text.contains("tok-123") && !text.contains("secret-topic"),
            "{text}"
        );
        assert!(!text.contains('\u{1b}') && !text.contains('\n'));
        assert!(http.scrub(&"x".repeat(1000)).chars().count() <= MAX_ERROR_CHARS);
        assert_eq!(
            format!("{:?}", Secret::new("hunter2")),
            "Secret(<redacted>)"
        );
    }

    #[test]
    fn rate_limits_and_server_errors_are_retried_and_the_rest_are_not() {
        let http = Http::new("https://example.com", &[]).unwrap();
        for status in [429, 500, 503] {
            assert_eq!(http.status_error("x", status, "").code(), "MPW_UNAVAILABLE");
        }
        for status in [400, 401, 403, 404] {
            assert_eq!(
                http.status_error("x", status, "").code(),
                "MPW_CONTRACT_VIOLATION"
            );
        }
    }
}
