//! Errors of the GitHub mirror, split by what the caller should do about them.

use mpw_core::MpwError;
use thiserror::Error;

/// A failed GitHub call.
///
/// Messages come from GitHub and are cleaned with [`crate::sanitize::clean_text`] before they
/// are stored here. They never contain the token.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum GithubError {
    /// The token is missing, expired, revoked or lacks permission (401, or 403 that is not
    /// a rate limit). Retrying with the same token cannot help.
    #[error("github rejected the credentials ({status}): {message}")]
    Auth { status: u16, message: String },

    /// A primary or secondary rate limit. Do not call again before `retry_after_ms` passed.
    #[error("github rate limit: retry in {retry_after_ms} ms")]
    RateLimited { retry_after_ms: i64 },

    /// The issue, pull request, comment or repository does not exist (404).
    #[error("github object not found: {0}")]
    NotFound(String),

    /// GitHub refused the request itself (422 and other 4xx).
    #[error("github rejected the request ({status}): {message}")]
    Rejected { status: u16, message: String },

    /// Network failure, timeout or a 5xx answer. Worth trying again later.
    #[error("github unavailable: {0}")]
    Unavailable(String),

    /// The answer was not what the API contract promises, or the client is misconfigured.
    #[error("github protocol error: {0}")]
    Protocol(String),
}

impl GithubError {
    /// Stable machine-readable code, in the style of [`MpwError::code`].
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Auth { .. } => "MPW_GITHUB_AUTH",
            Self::RateLimited { .. } => "MPW_GITHUB_RATE_LIMITED",
            Self::NotFound(_) => "MPW_GITHUB_NOT_FOUND",
            Self::Rejected { .. } => "MPW_GITHUB_REJECTED",
            Self::Unavailable(_) => "MPW_GITHUB_UNAVAILABLE",
            Self::Protocol(_) => "MPW_GITHUB_PROTOCOL",
        }
    }
}

impl From<GithubError> for MpwError {
    fn from(err: GithubError) -> Self {
        MpwError::Unavailable(format!("{}: {err}", err.code()))
    }
}

pub type GithubResult<T> = std::result::Result<T, GithubError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable() {
        let cases = [
            (
                GithubError::Auth {
                    status: 401,
                    message: String::new(),
                },
                "MPW_GITHUB_AUTH",
            ),
            (
                GithubError::RateLimited { retry_after_ms: 1 },
                "MPW_GITHUB_RATE_LIMITED",
            ),
            (GithubError::NotFound(String::new()), "MPW_GITHUB_NOT_FOUND"),
            (
                GithubError::Rejected {
                    status: 422,
                    message: String::new(),
                },
                "MPW_GITHUB_REJECTED",
            ),
            (
                GithubError::Unavailable(String::new()),
                "MPW_GITHUB_UNAVAILABLE",
            ),
            (GithubError::Protocol(String::new()), "MPW_GITHUB_PROTOCOL"),
        ];
        for (err, code) in cases {
            assert_eq!(err.code(), code);
        }
    }

    #[test]
    fn converts_to_core_error_keeping_the_code() {
        let err: MpwError = GithubError::RateLimited { retry_after_ms: 5 }.into();
        assert_eq!(err.code(), "MPW_UNAVAILABLE");
        assert!(err.to_string().contains("MPW_GITHUB_RATE_LIMITED"));
    }
}
