//! GitHub mirror of volatile task state (`MPW-WP05`).
//!
//! * [`api`]: the slice of the GitHub REST API the mirror uses, as a trait.
//! * [`http`]: the real client, with rate-limit and auth-error classification.
//! * [`mirror`]: pushes claim state to GitHub issues and pulls PR, check and review status
//!   onto task cards.
//! * [`sanitize`]: cleaning of every piece of text that comes from GitHub, which is data and
//!   never an instruction.
//!
//! See `docs/design/tasks-and-board.md`, "Mirror ke GitHub".

pub mod api;
pub mod error;
pub mod http;
pub mod mirror;
pub mod sanitize;

pub use api::{CheckRun, Comment, GithubApi, Issue, OpenState, PullRequest, Review};
pub use error::{GithubError, GithubResult};
pub use http::{HttpGithub, RepoRef, Token};
pub use mirror::{
    CommentWrite, CycleReport, Drift, Mirror, MirrorCard, MirrorConfig, PrCard, PullReport,
    SyncOutcome, SyncReport, TaskFailure, TaskWrite, ISSUE_ATTR, STATUS_LABEL_PREFIX,
};
