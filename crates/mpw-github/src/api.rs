//! The slice of the GitHub REST API the mirror needs, as a trait.
//!
//! [`crate::http::HttpGithub`] is the real client. Tests use an in-memory implementation, so
//! the mirror logic is exercised without a network. Titles, names and logins read from GitHub
//! are already cleaned by the implementation (see [`crate::sanitize`]); comment bodies are
//! only compared, never shown.

use crate::error::GithubResult;
use serde::{Deserialize, Serialize};

/// Open or closed, for issues and pull requests.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenState {
    Open,
    Closed,
}

impl OpenState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "open" => Some(Self::Open),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Issue {
    pub number: u64,
    pub state: OpenState,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    /// GitHub lists pull requests as issues too; the mirror only mirrors real issues.
    pub is_pull_request: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Comment {
    pub id: u64,
    /// Login of the author.
    pub author: String,
    pub body: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PullRequest {
    pub number: u64,
    pub state: OpenState,
    pub merged: bool,
    pub draft: bool,
    pub head_sha: String,
    pub title: String,
    pub author: String,
}

/// One check run on a commit. `status` is `queued`, `in_progress` or `completed`;
/// `conclusion` is set once completed (`success`, `failure`, `skipped`, ...). Both are
/// lowercase.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CheckRun {
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
}

/// One review. `state` is lowercase: `approved`, `changes_requested`, `commented`,
/// `dismissed` or `pending`. `commit_sha` is the commit it was left on.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Review {
    pub author: String,
    pub state: String,
    pub commit_sha: String,
}

/// GitHub operations on one repository.
pub trait GithubApi {
    /// Login of the account the credentials belong to.
    fn authenticated_login(&self) -> GithubResult<String>;

    fn issue(&self, number: u64) -> GithubResult<Issue>;
    /// Adds labels; GitHub creates labels the repository does not have yet.
    fn add_labels(&self, issue: u64, labels: &[String]) -> GithubResult<()>;
    /// Removes one label. A label the issue does not carry is not an error.
    fn remove_label(&self, issue: u64, label: &str) -> GithubResult<()>;
    fn add_assignees(&self, issue: u64, logins: &[String]) -> GithubResult<()>;
    fn remove_assignees(&self, issue: u64, logins: &[String]) -> GithubResult<()>;

    /// All comments of an issue, oldest first.
    fn comments(&self, issue: u64) -> GithubResult<Vec<Comment>>;
    fn create_comment(&self, issue: u64, body: &str) -> GithubResult<Comment>;
    /// Edits one of our comments. `NotFound` when it was deleted.
    fn update_comment(&self, comment: u64, body: &str) -> GithubResult<()>;

    fn pull_request(&self, number: u64) -> GithubResult<PullRequest>;
    fn check_runs(&self, sha: &str) -> GithubResult<Vec<CheckRun>>;
    fn reviews(&self, pull_request: u64) -> GithubResult<Vec<Review>>;
}
