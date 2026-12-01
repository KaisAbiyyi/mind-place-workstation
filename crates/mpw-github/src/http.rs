//! The GitHub REST client ([`HttpGithub`]).
//!
//! * **Credentials:** the token is sent as a bearer header and nowhere else. [`Token`] hides
//!   its value from `Debug`. Plain `http://` is refused unless the host is loopback, so the
//!   token never crosses a network unencrypted, and redirects are not followed, so it never
//!   goes to another host.
//! * **Rate limits and auth errors** are classified by [`classify`] into
//!   [`GithubError::RateLimited`] (with how long to wait) and [`GithubError::Auth`].
//!   Neither is retried here; the mirror decides what to do.
//! * **Untrusted text:** every title, name and login read from GitHub passes through
//!   [`crate::sanitize`].

use crate::api::{CheckRun, Comment, GithubApi, Issue, OpenState, PullRequest, Review};
use crate::error::{GithubError, GithubResult};
use crate::sanitize::{
    clean_login, clean_text, is_valid_login, MAX_CHECK_NAME_CHARS, MAX_MESSAGE_CHARS,
    MAX_TITLE_CHARS,
};
use mpw_core::claims::{Clock, SystemClock};
use serde_json::{json, Value};
use std::time::Duration;

/// Public GitHub API.
pub const DEFAULT_BASE_URL: &str = "https://api.github.com";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
const PER_PAGE: usize = 100;
/// A list longer than this many pages is cut off rather than fetched without end.
const MAX_PAGES: usize = 20;
const MIN_RATE_WAIT_MS: i64 = 1_000;
const MAX_RATE_WAIT_MS: i64 = 60 * 60 * 1_000;
const DEFAULT_RATE_WAIT_MS: i64 = 60_000;

/// A GitHub token. Its value is only readable inside this crate and never printed.
#[derive(Clone)]
pub struct Token(String);

impl Token {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Reads the first non-empty of `GITHUB_TOKEN` and `GH_TOKEN`.
    pub fn from_env() -> Option<Self> {
        ["GITHUB_TOKEN", "GH_TOKEN"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok())
            .map(|value| value.trim().to_owned())
            .find(|value| !value.is_empty())
            .map(Self)
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// `owner/name` of a repository.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepoRef {
    pub owner: String,
    pub name: String,
}

impl RepoRef {
    /// Parses `owner/name`. Only characters GitHub allows are accepted, so the value is safe
    /// inside a URL path.
    pub fn parse(value: &str) -> GithubResult<Self> {
        let invalid = || GithubError::Protocol(format!("`{value}` is not an owner/name pair"));
        let (owner, name) = value.split_once('/').ok_or_else(invalid)?;
        let part_ok = |part: &str| {
            !part.is_empty()
                && part.len() <= 100
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        if part_ok(owner) && part_ok(name) {
            Ok(Self {
                owner: owner.to_owned(),
                name: name.to_owned(),
            })
        } else {
            Err(invalid())
        }
    }
}

impl std::fmt::Display for RepoRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// The GitHub client for one repository.
pub struct HttpGithub {
    agent: ureq::Agent,
    base: String,
    repo: RepoRef,
    token: Token,
    clock: Box<dyn Clock>,
}

impl std::fmt::Debug for HttpGithub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpGithub")
            .field("base", &self.base)
            .field("repo", &self.repo)
            .finish_non_exhaustive()
    }
}

impl HttpGithub {
    /// A client for `repo` on github.com.
    pub fn new(repo: RepoRef, token: Token) -> GithubResult<Self> {
        Self::with_base_url(repo, token, DEFAULT_BASE_URL)
    }

    /// A client for GitHub Enterprise Server or a local test server.
    ///
    /// `base_url` must be `https://`, or `http://` on a loopback host.
    pub fn with_base_url(repo: RepoRef, token: Token, base_url: &str) -> GithubResult<Self> {
        let loopback = check_base_url(base_url)?;
        let mut config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_global(Some(REQUEST_TIMEOUT));
        if loopback {
            // A loopback server must not be sent through a proxy picked up from the environment.
            config = config.proxy(None);
        }
        Ok(Self {
            agent: config.build().into(),
            base: base_url.trim_end_matches('/').to_owned(),
            repo,
            token,
            clock: Box::new(SystemClock),
        })
    }

    pub fn repo(&self) -> &RepoRef {
        &self.repo
    }

    fn repo_path(&self, rest: &str) -> String {
        format!("/repos/{}/{}{rest}", self.repo.owner, self.repo.name)
    }

    fn headers<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        request
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header(
                "User-Agent",
                concat!("mpw-github/", env!("CARGO_PKG_VERSION")),
            )
            .header("Authorization", &format!("Bearer {}", self.token.expose()))
    }

    /// Sends one request. Only a 2xx answer is `Ok`; its body is parsed as JSON (an empty
    /// body is `Value::Null`).
    fn call(&self, method: &str, path: &str, body: Option<Value>) -> GithubResult<Value> {
        let url = format!("{}{path}", self.base);
        let payload = body.map(|value| value.to_string());
        let sent = match (method, &payload) {
            ("GET", None) => self.headers(self.agent.get(&url)).call(),
            ("DELETE", None) => self.headers(self.agent.delete(&url)).call(),
            ("DELETE", Some(text)) => self
                .headers(self.agent.delete(&url).force_send_body())
                .header("Content-Type", "application/json")
                .send(text.as_str()),
            ("POST", Some(text)) => self
                .headers(self.agent.post(&url))
                .header("Content-Type", "application/json")
                .send(text.as_str()),
            ("PATCH", Some(text)) => self
                .headers(self.agent.patch(&url))
                .header("Content-Type", "application/json")
                .send(text.as_str()),
            _ => {
                return Err(GithubError::Protocol(format!(
                    "unsupported request {method} {path}"
                )))
            }
        };
        let mut response = sent.map_err(|err| {
            GithubError::Unavailable(clean_text(&err.to_string(), MAX_MESSAGE_CHARS))
        })?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        };
        let retry_after = header("retry-after");
        let remaining = header("x-ratelimit-remaining");
        let reset = header("x-ratelimit-reset");
        let text = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_string()
            .map_err(|err| {
                GithubError::Unavailable(clean_text(&err.to_string(), MAX_MESSAGE_CHARS))
            })?;
        let parsed: Value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::Null)
        };
        if (200..300).contains(&status) {
            return Ok(parsed);
        }
        let message = parsed
            .get("message")
            .and_then(Value::as_str)
            .map(|message| clean_text(message, MAX_MESSAGE_CHARS))
            .unwrap_or_default();
        Err(classify(
            status,
            &Headers {
                retry_after: retry_after.as_deref(),
                remaining: remaining.as_deref(),
                reset: reset.as_deref(),
            },
            &message,
            self.clock.now_ms(),
        ))
    }

    /// Fetches every page of a list endpoint. `extract` pulls the array out of one page.
    fn paged(
        &self,
        path: &str,
        extract: impl Fn(&Value) -> GithubResult<Vec<Value>>,
    ) -> GithubResult<Vec<Value>> {
        let separator = if path.contains('?') { '&' } else { '?' };
        let mut all = Vec::new();
        for page in 1..=MAX_PAGES {
            let page_path = format!("{path}{separator}per_page={PER_PAGE}&page={page}");
            let items = extract(&self.call("GET", &page_path, None)?)?;
            let full = items.len() >= PER_PAGE;
            all.extend(items);
            if !full {
                break;
            }
        }
        Ok(all)
    }
}

/// The rate-limit headers of a response.
struct Headers<'a> {
    retry_after: Option<&'a str>,
    remaining: Option<&'a str>,
    reset: Option<&'a str>,
}

/// Checks a base URL. Returns whether it points at a loopback host.
fn check_base_url(base_url: &str) -> GithubResult<bool> {
    let bad = |why: &str| GithubError::Protocol(format!("base url {why}"));
    let (scheme, rest) = base_url
        .split_once("://")
        .ok_or_else(|| bad("has no scheme"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains(char::is_whitespace) {
        return Err(bad("has no usable host, or carries credentials"));
    }
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped
            .find(']')
            .ok_or_else(|| bad("has a bad IPv6 host"))?;
        &authority[..end + 2]
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    match scheme {
        "https" => Ok(loopback),
        "http" if loopback => Ok(true),
        "http" => Err(bad("must be https unless the host is loopback")),
        _ => Err(bad("must be http or https")),
    }
}

/// Turns an error answer into a [`GithubError`].
fn classify(status: u16, headers: &Headers<'_>, message: &str, now_ms: i64) -> GithubError {
    let shown = if message.is_empty() {
        format!("status {status}")
    } else {
        message.to_owned()
    };
    match status {
        401 => GithubError::Auth {
            status,
            message: shown,
        },
        403 | 429 => match rate_limit_wait(status, headers, message, now_ms) {
            Some(retry_after_ms) => GithubError::RateLimited { retry_after_ms },
            None if status == 403 => GithubError::Auth {
                status,
                message: shown,
            },
            None => GithubError::Rejected {
                status,
                message: shown,
            },
        },
        404 => GithubError::NotFound(shown),
        300..=399 => GithubError::Protocol(format!(
            "unexpected redirect ({status}); the repository may have moved"
        )),
        400..=499 => GithubError::Rejected {
            status,
            message: shown,
        },
        _ => GithubError::Unavailable(format!("{status}: {shown}")),
    }
}

/// How long to wait when an answer is a rate limit, or `None` when it is not one.
///
/// Primary limit: `x-ratelimit-remaining: 0` with the reset time in `x-ratelimit-reset`
/// (epoch seconds). Secondary limit: a `retry-after` header (seconds). A 403 whose message
/// names a rate limit, or any 429, with neither header, waits one minute. The wait is kept
/// between one second and one hour, so a bad header neither makes the caller spin nor stall
/// it for good.
fn rate_limit_wait(status: u16, headers: &Headers<'_>, message: &str, now_ms: i64) -> Option<i64> {
    let wait = if let Some(seconds) = headers
        .retry_after
        .and_then(|value| value.trim().parse::<i64>().ok())
    {
        seconds.saturating_mul(1_000)
    } else if headers.remaining.map(str::trim) == Some("0") {
        headers
            .reset
            .and_then(|value| value.trim().parse::<i64>().ok())
            .map_or(DEFAULT_RATE_WAIT_MS, |reset| {
                reset.saturating_mul(1_000).saturating_sub(now_ms)
            })
    } else if status == 429 || message.to_ascii_lowercase().contains("rate limit") {
        DEFAULT_RATE_WAIT_MS
    } else {
        return None;
    };
    Some(wait.clamp(MIN_RATE_WAIT_MS, MAX_RATE_WAIT_MS))
}

/// Percent-encodes one URL path segment.
fn encode_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn protocol(what: &str) -> GithubError {
    GithubError::Protocol(format!("unexpected answer: {what}"))
}

fn str_field<'a>(value: &'a Value, name: &str) -> GithubResult<&'a str> {
    value
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| protocol(&format!("`{name}` is missing")))
}

fn u64_field(value: &Value, name: &str) -> GithubResult<u64> {
    value
        .get(name)
        .and_then(Value::as_u64)
        .ok_or_else(|| protocol(&format!("`{name}` is missing")))
}

fn open_state(value: &Value) -> GithubResult<OpenState> {
    OpenState::parse(str_field(value, "state")?).ok_or_else(|| protocol("unknown `state`"))
}

fn login_of(value: &Value, name: &str) -> GithubResult<String> {
    let login = value
        .get(name)
        .and_then(|user| user.get("login"))
        .and_then(Value::as_str)
        .ok_or_else(|| protocol(&format!("`{name}.login` is missing")))?;
    Ok(clean_login(login))
}

fn as_array(value: &Value) -> GithubResult<Vec<Value>> {
    value
        .as_array()
        .cloned()
        .ok_or_else(|| protocol("expected a list"))
}

fn comment_from(value: &Value) -> GithubResult<Comment> {
    Ok(Comment {
        id: u64_field(value, "id")?,
        author: login_of(value, "user")?,
        body: value
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    })
}

/// A commit id as it may appear in a URL.
fn check_sha(sha: &str) -> GithubResult<()> {
    if (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(GithubError::Protocol(format!("`{sha}` is not a commit id")))
    }
}

impl GithubApi for HttpGithub {
    fn authenticated_login(&self) -> GithubResult<String> {
        let user = self.call("GET", "/user", None)?;
        let login = str_field(&user, "login")?;
        // Fail closed: this value decides which comments are ours, so it must be a real
        // login and never a stand-in shared with other accounts.
        if is_valid_login(login) {
            Ok(login.to_owned())
        } else {
            Err(protocol(
                "`login` of the authenticated user is not a valid login",
            ))
        }
    }

    fn issue(&self, number: u64) -> GithubResult<Issue> {
        let value = self.call("GET", &self.repo_path(&format!("/issues/{number}")), None)?;
        let names = |field: &str, key: &str| -> Vec<String> {
            value
                .get(field)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.get(key).and_then(Value::as_str))
                        .map(|text| {
                            if key == "login" {
                                clean_login(text)
                            } else {
                                clean_text(text, MAX_CHECK_NAME_CHARS)
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        Ok(Issue {
            number: u64_field(&value, "number")?,
            state: open_state(&value)?,
            labels: names("labels", "name"),
            assignees: names("assignees", "login"),
            is_pull_request: value.get("pull_request").is_some(),
        })
    }

    fn add_labels(&self, issue: u64, labels: &[String]) -> GithubResult<()> {
        if labels.is_empty() {
            return Ok(());
        }
        let path = self.repo_path(&format!("/issues/{issue}/labels"));
        self.call("POST", &path, Some(json!({ "labels": labels })))
            .map(drop)
    }

    fn remove_label(&self, issue: u64, label: &str) -> GithubResult<()> {
        let path = self.repo_path(&format!("/issues/{issue}/labels/{}", encode_segment(label)));
        match self.call("DELETE", &path, None) {
            Err(GithubError::NotFound(message))
                if message
                    .to_ascii_lowercase()
                    .contains("label does not exist") =>
            {
                Ok(())
            }
            other => other.map(drop),
        }
    }

    fn add_assignees(&self, issue: u64, logins: &[String]) -> GithubResult<()> {
        if logins.is_empty() {
            return Ok(());
        }
        let path = self.repo_path(&format!("/issues/{issue}/assignees"));
        self.call("POST", &path, Some(json!({ "assignees": logins })))
            .map(drop)
    }

    fn remove_assignees(&self, issue: u64, logins: &[String]) -> GithubResult<()> {
        if logins.is_empty() {
            return Ok(());
        }
        let path = self.repo_path(&format!("/issues/{issue}/assignees"));
        self.call("DELETE", &path, Some(json!({ "assignees": logins })))
            .map(drop)
    }

    fn comments(&self, issue: u64) -> GithubResult<Vec<Comment>> {
        self.paged(
            &self.repo_path(&format!("/issues/{issue}/comments")),
            as_array,
        )?
        .iter()
        .map(comment_from)
        .collect()
    }

    fn create_comment(&self, issue: u64, body: &str) -> GithubResult<Comment> {
        let path = self.repo_path(&format!("/issues/{issue}/comments"));
        comment_from(&self.call("POST", &path, Some(json!({ "body": body })))?)
    }

    fn update_comment(&self, comment: u64, body: &str) -> GithubResult<()> {
        let path = self.repo_path(&format!("/issues/comments/{comment}"));
        self.call("PATCH", &path, Some(json!({ "body": body })))
            .map(drop)
    }

    fn pull_request(&self, number: u64) -> GithubResult<PullRequest> {
        let value = self.call("GET", &self.repo_path(&format!("/pulls/{number}")), None)?;
        Ok(PullRequest {
            number: u64_field(&value, "number")?,
            state: open_state(&value)?,
            merged: value
                .get("merged")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            draft: value.get("draft").and_then(Value::as_bool).unwrap_or(false),
            head_sha: value
                .get("head")
                .and_then(|head| head.get("sha"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| protocol("`head.sha` is missing"))?,
            title: clean_text(str_field(&value, "title")?, MAX_TITLE_CHARS),
            author: login_of(&value, "user")?,
        })
    }

    fn check_runs(&self, sha: &str) -> GithubResult<Vec<CheckRun>> {
        check_sha(sha)?;
        self.paged(
            &self.repo_path(&format!("/commits/{sha}/check-runs")),
            |page| {
                page.get("check_runs")
                    .and_then(Value::as_array)
                    .cloned()
                    .ok_or_else(|| protocol("`check_runs` is missing"))
            },
        )?
        .iter()
        .map(|run| {
            Ok(CheckRun {
                name: clean_text(str_field(run, "name")?, MAX_CHECK_NAME_CHARS),
                status: str_field(run, "status")?.to_ascii_lowercase(),
                conclusion: run
                    .get("conclusion")
                    .and_then(Value::as_str)
                    .map(str::to_ascii_lowercase),
            })
        })
        .collect()
    }

    fn reviews(&self, pull_request: u64) -> GithubResult<Vec<Review>> {
        self.paged(
            &self.repo_path(&format!("/pulls/{pull_request}/reviews")),
            as_array,
        )?
        .iter()
        .map(|review| {
            Ok(Review {
                // A review by a deleted account has no user.
                author: login_of(review, "user").unwrap_or_else(|_| "ghost".to_owned()),
                state: str_field(review, "state")?.to_ascii_lowercase(),
                commit_sha: review
                    .get("commit_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            })
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers<'a>(
        retry_after: Option<&'a str>,
        remaining: Option<&'a str>,
        reset: Option<&'a str>,
    ) -> Headers<'a> {
        Headers {
            retry_after,
            remaining,
            reset,
        }
    }

    #[test]
    fn token_debug_never_shows_the_value() {
        let token = Token::new("ghp_supersecret");
        assert!(!format!("{token:?}").contains("supersecret"));
    }

    #[test]
    fn repo_ref_accepts_only_url_safe_names() {
        assert!(RepoRef::parse("KaisAbiyyi/mind-place-workstation").is_ok());
        for bad in [
            "", "a", "a/", "/b", "a/b/c", "a/..", "a b/c", "a/b?x=1", "a/b#c",
        ] {
            assert!(RepoRef::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn base_url_refuses_plain_http_off_loopback() {
        assert!(!check_base_url("https://api.github.com").unwrap());
        assert!(check_base_url("http://127.0.0.1:8080").unwrap());
        assert!(check_base_url("http://localhost").unwrap());
        assert!(check_base_url("http://[::1]:9").unwrap());
        for bad in [
            "http://api.github.com",
            "http://127.0.0.1.evil.com",
            "ftp://x",
            "api.github.com",
            "https://user:pw@host",
            "https://",
        ] {
            assert!(check_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn primary_rate_limit_uses_the_reset_time() {
        let wait = rate_limit_wait(
            403,
            &headers(None, Some("0"), Some("1010")),
            "API rate limit exceeded",
            1_000_000,
        );
        assert_eq!(wait, Some(10_000));
    }

    #[test]
    fn secondary_rate_limit_uses_retry_after() {
        let wait = rate_limit_wait(403, &headers(Some("30"), Some("4000"), None), "", 0);
        assert_eq!(wait, Some(30_000));
    }

    #[test]
    fn rate_limit_without_headers_waits_a_minute() {
        let named = rate_limit_wait(
            403,
            &headers(None, None, None),
            "You have exceeded a secondary rate limit",
            0,
        );
        assert_eq!(named, Some(DEFAULT_RATE_WAIT_MS));
        let status_only = rate_limit_wait(429, &headers(None, None, None), "", 0);
        assert_eq!(status_only, Some(DEFAULT_RATE_WAIT_MS));
    }

    #[test]
    fn rate_limit_wait_is_clamped() {
        let past = rate_limit_wait(403, &headers(None, Some("0"), Some("1")), "", 5_000_000);
        assert_eq!(past, Some(MIN_RATE_WAIT_MS));
        let huge = rate_limit_wait(429, &headers(Some("999999999"), None, None), "", 0);
        assert_eq!(huge, Some(MAX_RATE_WAIT_MS));
    }

    #[test]
    fn a_plain_403_is_not_a_rate_limit() {
        assert_eq!(
            rate_limit_wait(
                403,
                &headers(None, Some("4999"), None),
                "Resource not accessible",
                0
            ),
            None
        );
    }

    #[test]
    fn statuses_map_to_the_right_error() {
        let none = headers(None, None, None);
        assert!(matches!(
            classify(401, &none, "Bad credentials", 0),
            GithubError::Auth { .. }
        ));
        assert!(matches!(
            classify(
                403,
                &none,
                "Resource not accessible by personal access token",
                0
            ),
            GithubError::Auth { status: 403, .. }
        ));
        assert!(matches!(
            classify(403, &headers(None, Some("0"), Some("9999999999")), "", 0),
            GithubError::RateLimited { .. }
        ));
        assert!(matches!(
            classify(404, &none, "Not Found", 0),
            GithubError::NotFound(_)
        ));
        assert!(matches!(
            classify(422, &none, "Validation Failed", 0),
            GithubError::Rejected { status: 422, .. }
        ));
        assert!(matches!(
            classify(502, &none, "", 0),
            GithubError::Unavailable(_)
        ));
        assert!(matches!(
            classify(301, &none, "", 0),
            GithubError::Protocol(_)
        ));
    }

    #[test]
    fn path_segments_are_percent_encoded() {
        assert_eq!(
            encode_segment("mpw-status:in_progress"),
            "mpw-status%3Ain_progress"
        );
        assert_eq!(encode_segment("a/b c"), "a%2Fb%20c");
    }

    #[test]
    fn commit_ids_are_checked_before_they_enter_a_path() {
        assert!(check_sha("0123abcDEF456").is_ok());
        for bad in ["", "abc", "../x", "zzzzzzzz", &"a".repeat(65)] {
            assert!(check_sha(bad).is_err(), "{bad}");
        }
    }
}
