//! Telling an agent that could not work apart from an agent that worked and got it wrong.
//!
//! When the model provider refuses a request (usage limit, rate limit, server error, bad
//! credentials) the agent stops early and its exit says nothing about its ability. Such a trial
//! is a harness failure (`setup_error`): it is kept out of the statistics and retried later.
//!
//! Only structured fields the CLI writes itself are read, never the agent's own prose, so a
//! task that is *about* rate limits cannot be mistaken for one that hit a rate limit:
//!
//! - Claude Code (`-p --output-format json`, also each line of `stream-json`): a result object
//!   with `is_error: true` and `api_error_status`, `api_error` or `terminal_reason: "api_error"`.
//! - Codex (`exec --json`): an event of type `error` or `turn.failed` whose message names a
//!   usage limit, a rate limit, a server error or an authentication failure.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorKind {
    /// The subscription or account quota is used up until a reset time.
    UsageLimit,
    /// A short-term rate limit (HTTP 429 that is not a usage limit).
    RateLimit,
    /// The provider failed (HTTP 5xx, overloaded).
    Server,
    /// The credentials were refused (HTTP 401/403, not logged in).
    Auth,
    /// The CLI flagged an API error of another kind.
    Other,
}

impl ApiErrorKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::UsageLimit => "usage limit",
            Self::RateLimit => "rate limit",
            Self::Server => "provider server error",
            Self::Auth => "authentication",
            Self::Other => "API error",
        }
    }

    /// Whether every following trial would hit the same wall, so the run should stop.
    pub const fn stops_run(self) -> bool {
        matches!(self, Self::UsageLimit | Self::Auth)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ApiError {
    pub kind: ApiErrorKind,
    /// HTTP status, when the CLI reported one.
    pub status: Option<u16>,
    /// What the CLI said, trimmed.
    pub detail: String,
    /// When the limit resets, as the CLI wrote it (for example `9:10pm (Asia/Jakarta)`).
    pub resets: Option<String>,
}

impl ApiError {
    /// One line for the trial note and the run log.
    pub fn describe(&self) -> String {
        let mut text = format!("agent stopped on a {}", self.kind.label());
        if let Some(status) = self.status {
            text.push_str(&format!(" (HTTP {status})"));
        }
        if !self.detail.is_empty() {
            text.push_str(&format!(": {}", self.detail));
        }
        if let Some(resets) = &self.resets {
            if !self.detail.contains(resets.as_str()) {
                text.push_str(&format!("; resets {resets}"));
            }
        }
        text
    }
}

const MAX_DETAIL: usize = 300;

/// Looks for an API error in what the agent printed on standard output.
pub fn detect(stdout: &str) -> Option<ApiError> {
    if let Ok(value) = serde_json::from_str::<Value>(stdout.trim()) {
        if let Some(found) = from_value(&value) {
            return Some(found);
        }
    }
    // JSON lines (stream-json, codex --json): the last error wins, it is the one that ended
    // the session.
    stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find_map(|value| from_value(&value))
}

fn from_value(value: &Value) -> Option<ApiError> {
    match value {
        Value::Array(items) => items.iter().rev().find_map(from_value),
        Value::Object(_) => claude(value).or_else(|| codex(value)),
        _ => None,
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn claude(value: &Value) -> Option<ApiError> {
    if value.get("is_error").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let status = value
        .get("api_error_status")
        .and_then(Value::as_u64)
        .and_then(|code| u16::try_from(code).ok());
    let code = text(value, "api_error");
    let error_type = text(value, "api_error_type");
    let flagged = status.is_some()
        || code.is_some()
        || error_type.is_some()
        || text(value, "terminal_reason") == Some("api_error");
    if !flagged {
        // An error of the agent itself (turn limit, refused tool): an ordinary failure.
        return None;
    }
    let message = text(value, "result").unwrap_or_default();
    let summary = [code, error_type, Some(message)]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let kind = if code == Some("usage_limit_reached") || mentions_usage_limit(message) {
        ApiErrorKind::UsageLimit
    } else {
        classify(
            status,
            &format!("{} {}", error_type.unwrap_or_default(), message),
        )
        .unwrap_or(ApiErrorKind::Other)
    };
    Some(ApiError {
        kind,
        status,
        detail: clip(&summary),
        resets: resets(message).or_else(|| reset_field(value)),
    })
}

fn codex(value: &Value) -> Option<ApiError> {
    let message = match text(value, "type")? {
        "error" => text(value, "message").or_else(|| text(value, "error")),
        "turn.failed" => value
            .get("error")
            .and_then(|error| text(error, "message").or_else(|| error.as_str())),
        _ => None,
    }?;
    let status = http_status(message);
    let kind = if mentions_usage_limit(message) {
        ApiErrorKind::UsageLimit
    } else {
        classify(status, message)?
    };
    Some(ApiError {
        kind,
        status,
        detail: clip(message),
        resets: resets(message).or_else(|| reset_field(value)),
    })
}

fn mentions_usage_limit(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("usage limit")
        || lower.contains("usage_limit")
        || (lower.contains("hit your") && lower.contains("limit"))
}

fn classify(status: Option<u16>, message: &str) -> Option<ApiErrorKind> {
    let lower = message.to_ascii_lowercase();
    match status {
        Some(429) => return Some(ApiErrorKind::RateLimit),
        Some(401 | 403) => return Some(ApiErrorKind::Auth),
        Some(500..=599) => return Some(ApiErrorKind::Server),
        _ => {}
    }
    if lower.contains("rate limit") || lower.contains("rate_limit") {
        Some(ApiErrorKind::RateLimit)
    } else if lower.contains("overloaded")
        || lower.contains("internal server error")
        || lower.contains("api_error")
        || lower.contains("service unavailable")
    {
        Some(ApiErrorKind::Server)
    } else if lower.contains("authentication")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("not logged in")
        || lower.contains("permission_error")
    {
        Some(ApiErrorKind::Auth)
    } else {
        None
    }
}

/// The first three-digit number in 400..=599 that stands on its own, read as an HTTP status.
fn http_status(message: &str) -> Option<u16> {
    message
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| part.len() == 3)
        .filter_map(|part| part.parse::<u16>().ok())
        .find(|code| (400..=599).contains(code))
}

/// `... resets 9:10pm (Asia/Jakarta)` → `9:10pm (Asia/Jakarta)`.
fn resets(message: &str) -> Option<String> {
    let lower = message.to_ascii_lowercase();
    let at = lower
        .find("resets at ")
        .map(|i| i + "resets at ".len())
        .or_else(|| lower.find("resets ").map(|i| i + "resets ".len()))
        .or_else(|| {
            lower
                .find("try again at ")
                .map(|i| i + "try again at ".len())
        })?;
    let rest = message.get(at..)?;
    let found = rest[..end_of_time(rest)].trim();
    (!found.is_empty()).then(|| found.to_owned())
}

/// Where the reset time ends: at a line break, a `·`, or the full stop of its sentence. The
/// dots of `a.m.` and `p.m.` are part of the time.
fn end_of_time(text: &str) -> usize {
    for (i, c) in text.char_indices() {
        match c {
            '\n' | '·' => return i,
            '.' => {
                let after = &text[i + 1..];
                if !after.is_empty() && !after.starts_with(char::is_whitespace) {
                    continue;
                }
                let through = text[..=i].to_ascii_lowercase();
                if !through.ends_with("a.m.") && !through.ends_with("p.m.") {
                    return i;
                }
                // `p.m.` also ends the sentence when a new one follows ("Please …"); a time
                // zone in capitals does not start one.
                let mut next = after.trim_start().chars();
                if next.next().is_some_and(char::is_uppercase)
                    && next.next().is_some_and(char::is_lowercase)
                {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    text.len()
}

fn reset_field(value: &Value) -> Option<String> {
    ["resets_at", "reset_at", "retry_after"]
        .iter()
        .find_map(|key| match value.get(*key)? {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
}

fn clip(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= MAX_DETAIL {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(MAX_DETAIL).collect();
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape Claude Code wrote in the first pilot (trimmed).
    const CLAUDE_USAGE_LIMIT: &str = r#"{"type":"result","subtype":"success","is_error":true,
        "terminal_reason":"api_error","api_error_status":429,"api_error_type":"rate_limit_error",
        "api_error":"usage_limit_reached","num_turns":26,
        "result":"You've hit your 5-hour limit · resets 9:10pm (Asia/Jakarta)",
        "usage":{"input_tokens":48,"output_tokens":56573}}"#;

    #[test]
    fn a_claude_usage_limit_is_found_with_its_reset_time() {
        let found = detect(CLAUDE_USAGE_LIMIT).unwrap();
        assert_eq!(found.kind, ApiErrorKind::UsageLimit);
        assert_eq!(found.status, Some(429));
        assert_eq!(found.resets.as_deref(), Some("9:10pm (Asia/Jakarta)"));
        assert!(found.kind.stops_run());
        let line = found.describe();
        assert!(line.contains("usage limit (HTTP 429)"), "{line}");
        assert!(line.contains("usage_limit_reached"), "{line}");
    }

    #[test]
    fn claude_rate_limit_server_and_auth_errors_are_classified() {
        let make = |status: u16, kind: &str| {
            format!(
                r#"{{"type":"result","is_error":true,"api_error_status":{status},
                "api_error_type":"{kind}","result":"API Error"}}"#
            )
        };
        let kind = |text: String| detect(&text).unwrap().kind;
        assert_eq!(kind(make(429, "rate_limit_error")), ApiErrorKind::RateLimit);
        assert_eq!(kind(make(529, "overloaded_error")), ApiErrorKind::Server);
        assert_eq!(kind(make(500, "api_error")), ApiErrorKind::Server);
        assert_eq!(kind(make(401, "authentication_error")), ApiErrorKind::Auth);
        assert!(!ApiErrorKind::RateLimit.stops_run());
        assert!(ApiErrorKind::Auth.stops_run());
    }

    #[test]
    fn an_ordinary_finish_or_agent_error_is_not_an_api_error() {
        // A clean finish whose prose talks about rate limits.
        let clean = r#"{"type":"result","is_error":false,"terminal_reason":"completed",
            "result":"Added a 429 rate limit handler; usage limit tests pass."}"#;
        assert_eq!(detect(clean), None);
        // The agent ran out of turns: its own failure, not the provider's.
        let turns = r#"{"type":"result","subtype":"error_max_turns","is_error":true,
            "terminal_reason":"max_turns","result":""}"#;
        assert_eq!(detect(turns), None);
        assert_eq!(detect(""), None);
        assert_eq!(detect("plain text, rate limit 429"), None);
    }

    #[test]
    fn a_reset_time_keeps_the_dots_of_am_and_pm() {
        for (message, expected) in [
            ("limit · resets 3:05 p.m.", "3:05 p.m."),
            (
                "limit · resets 3:05 p.m. (Asia/Jakarta). Upgrade to continue.",
                "3:05 p.m. (Asia/Jakarta)",
            ),
            ("Try again at 9 a.m. PST.", "9 a.m. PST"),
            ("Try again at 9 a.m. Please wait.", "9 a.m."),
            ("Try again at 3:05 PM. Thanks.", "3:05 PM"),
            ("resets at 9am\nmore", "9am"),
        ] {
            assert_eq!(resets(message).as_deref(), Some(expected), "{message}");
        }
    }

    #[test]
    fn stream_json_and_codex_events_are_read_line_by_line() {
        let stream = format!(
            "{}\n{}\n",
            r#"{"type":"assistant","message":{"content":"working on the rate limit"}}"#,
            CLAUDE_USAGE_LIMIT.replace('\n', " ")
        );
        assert_eq!(detect(&stream).unwrap().kind, ApiErrorKind::UsageLimit);

        let codex = concat!(
            r#"{"type":"thread.started","thread_id":"t"}"#,
            "\n",
            r#"{"type":"error","message":"You've hit your usage limit. Try again at 3:05 PM."}"#,
            "\n",
            r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit. Try again at 3:05 PM."}}"#,
        );
        let found = detect(codex).unwrap();
        assert_eq!(found.kind, ApiErrorKind::UsageLimit);
        assert_eq!(found.resets.as_deref(), Some("3:05 PM"));

        let server = r#"{"type":"turn.failed","error":{"message":"unexpected status 503 Service Unavailable"}}"#;
        let found = detect(server).unwrap();
        assert_eq!(
            (found.kind, found.status),
            (ApiErrorKind::Server, Some(503))
        );

        // A codex error that names none of these is left to the oracle.
        assert_eq!(
            detect(r#"{"type":"error","message":"patch did not apply"}"#),
            None
        );
    }
}
