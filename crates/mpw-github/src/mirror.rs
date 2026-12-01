//! The GitHub mirror of volatile task state (`MPW-WP05`, `docs/design/tasks-and-board.md`).
//!
//! Durable project files (spec, rules, templates, the op log) live under `.mindplace/` in the
//! project repository. The volatile state of [`mpw_core::ClaimStore`] (status, claim owner,
//! lease, heartbeat) is mirrored to the GitHub issue of each task, and the state of the pull
//! request of each task is pulled back onto its card. The sync is two-way but limited:
//!
//! * **Out:** per task, one status label (`mpw-status:<status>`), the assignee for the claim
//!   owner (when a GitHub login is configured for them), and one living comment that is
//!   edited in place. Only labels with the `mpw-status:` prefix and the assignee the mirror
//!   itself set are ever touched; other labels and assignees belong to people.
//! * **In:** PR state, check runs and reviews, stored under `.mindplace/runtime/`. They
//!   are data for the task card. They never change claim state: the mirror only gets a
//!   shared reference to the [`ClaimStore`].
//! * **Local wins:** claims are decided locally and atomically. When GitHub differs from what
//!   was pushed, the difference is reported as [`Drift`] and overwritten.
//! * **Text from GitHub is data.** It is cleaned by [`crate::sanitize`], stored as fields and
//!   never parsed for commands. Comments are found by their marker only when the
//!   authenticated account wrote them, so another user cannot plant a comment for the mirror
//!   to edit.
//! * **Limits:** a rate limit is remembered (`blocked_until_ms`) so later calls do not touch
//!   the API until it has passed. An auth error or network failure ends the pass at once.
//!   Failures of one issue (deleted, rejected) are reported and the pass goes on.
//! * **Cheap by default:** nothing is sent for a task whose pushed state is unchanged, and
//!   heartbeat-only changes are throttled to one write per [`MirrorConfig::heartbeat_interval_ms`].
//!   With [`MirrorConfig::verify_remote`] each task is read back to detect drift.
//!
//! The dispatch id (the fencing token) is never mirrored; only the fence number is.

use crate::api::{CheckRun, GithubApi, OpenState, PullRequest, Review};
use crate::error::{GithubError, GithubResult};
use crate::sanitize::{code_span, is_valid_login};
use mpw_core::claims::{Clock, Dispatch, SystemClock, TaskEvent, TaskState};
use mpw_core::lanes::{TaskNode, TaskStatus};
use mpw_core::{ClaimStore, MpwError, Result, SqliteStore};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Prefix of the labels the mirror owns.
pub const STATUS_LABEL_PREFIX: &str = "mpw-status:";
/// The task attr that links a task to its GitHub issue number.
pub const ISSUE_ATTR: &str = "github_issue";
/// First line of the living comment, up to the task key.
const MARKER_PREFIX: &str = "<!-- mpw-mirror:v1 task=";

const MIRROR_FILE: &str = ".mindplace/runtime/github-mirror.sqlite3";
const SCHEMA_VERSION: i32 = 1;
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
const BLOCKED_UNTIL_KEY: &str = "blocked_until_ms";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS task_mirror (
    task                TEXT PRIMARY KEY,
    issue               INTEGER NOT NULL,
    comment_id          INTEGER,
    pushed_structural   TEXT,
    pushed_body_digest  TEXT,
    pushed_at_ms        INTEGER,
    pushed_label        TEXT,
    pushed_assignee     TEXT,
    issue_state         TEXT,
    issue_checked_at_ms INTEGER
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS pr_link (
    task TEXT PRIMARY KEY,
    pr   INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS pr_status (
    task          TEXT PRIMARY KEY,
    pr            INTEGER NOT NULL,
    pull_json     TEXT NOT NULL,
    checks_json   TEXT NOT NULL,
    reviews_json  TEXT NOT NULL,
    fetched_at_ms INTEGER NOT NULL
) WITHOUT ROWID;
";

/// How the mirror behaves.
#[derive(Clone, Debug)]
pub struct MirrorConfig {
    /// Claim owner (as given to `ClaimStore::claim`) to GitHub login. Owners without an entry
    /// are named in the comment but not assigned.
    pub assignees: BTreeMap<String, String>,
    /// Shortest time between two writes that only change the lease and heartbeat lines.
    pub heartbeat_interval_ms: i64,
    /// Read every mirrored issue back to detect drift, even when nothing changed locally.
    pub verify_remote: bool,
    /// How many recent transitions the comment lists.
    pub max_events: usize,
}

impl Default for MirrorConfig {
    fn default() -> Self {
        Self {
            assignees: BTreeMap::new(),
            heartbeat_interval_ms: 5 * 60 * 1000,
            verify_remote: false,
            max_events: 8,
        }
    }
}

/// How a pass ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SyncOutcome {
    /// Every task was dealt with (some may have failed on their own; see `failed`).
    Complete,
    /// GitHub asked us to wait; nothing is sent before `retry_at_ms`.
    RateLimited { retry_at_ms: i64 },
    /// The credentials were refused. Fix the token before syncing again.
    AuthFailed { message: String },
    /// The network or GitHub is down. Try again later.
    Unavailable { message: String },
}

/// What happened to the living comment of a task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommentWrite {
    None,
    Created,
    Updated,
    /// An earlier comment of ours was found by its marker and is used from now on.
    Adopted,
}

/// A task that was written to GitHub.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskWrite {
    pub task: String,
    pub issue: u64,
    pub labels: bool,
    pub assignees: bool,
    pub comment: CommentWrite,
}

/// A task that could not be mirrored, with the reason.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskFailure {
    pub task: String,
    pub issue: u64,
    /// A [`GithubError::code`].
    pub code: &'static str,
    pub message: String,
}

/// A difference between GitHub and what the mirror last pushed. Local state wins.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Drift {
    pub task: String,
    pub issue: u64,
    /// `labels`, `assignees` or `comment`.
    pub field: &'static str,
    pub observed: String,
    pub expected: String,
}

/// The result of pushing task state to GitHub.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncReport {
    pub outcome: SyncOutcome,
    pub written: Vec<TaskWrite>,
    /// Tasks whose pushed state already matched.
    pub unchanged: Vec<String>,
    /// Tasks with only a heartbeat change, held back by the throttle.
    pub throttled: Vec<String>,
    pub failed: Vec<TaskFailure>,
    /// Tasks not attempted because the pass stopped early.
    pub deferred: Vec<String>,
    pub drift: Vec<Drift>,
}

impl SyncReport {
    fn new() -> Self {
        Self {
            outcome: SyncOutcome::Complete,
            written: Vec::new(),
            unchanged: Vec::new(),
            throttled: Vec::new(),
            failed: Vec::new(),
            deferred: Vec::new(),
            drift: Vec::new(),
        }
    }
}

/// The result of pulling pull-request state from GitHub.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullReport {
    pub outcome: SyncOutcome,
    /// Tasks whose PR status was stored.
    pub updated: Vec<String>,
    pub failed: Vec<TaskFailure>,
    pub deferred: Vec<String>,
}

/// One full cycle: pull first, so the comment shows fresh PR state, then push.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CycleReport {
    pub pull: PullReport,
    /// `None` when the pull did not complete: the push would hit the same wall.
    pub push: Option<SyncReport>,
}

/// Roll-up of the check runs of a commit. Only `Success` counts as passed: skipped and
/// neutral runs are never reported as a pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChecksRollup {
    None,
    Pending,
    Failure,
    /// Everything finished and nothing failed, but some runs were skipped or neutral.
    Skipped,
    Success,
}

impl ChecksRollup {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Failure => "failure",
            Self::Skipped => "skipped",
            Self::Success => "success",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChecksSummary {
    pub rollup: ChecksRollup,
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
    pub skipped: usize,
}

/// Roll-up of the reviews of a PR against its current head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReviewRollup {
    None,
    /// Approved, but only on an older commit; a new commit voids earlier reviews.
    ApprovedStale,
    /// Approved on the current head.
    Approved,
    ChangesRequested,
}

impl ReviewRollup {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ApprovedStale => "approved_stale",
            Self::Approved => "approved",
            Self::ChangesRequested => "changes_requested",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReviewSummary {
    pub rollup: ReviewRollup,
    pub approved_at_head: Vec<String>,
    pub approved_stale: Vec<String>,
    pub changes_requested: Vec<String>,
}

/// Rolls check runs up. Failure beats pending; an unknown conclusion counts as failure.
pub fn summarize_checks(runs: &[CheckRun]) -> ChecksSummary {
    let (mut passed, mut failed, mut pending, mut skipped) = (0, 0, 0, 0);
    for run in runs {
        if run.status != "completed" {
            pending += 1;
            continue;
        }
        match run.conclusion.as_deref() {
            Some("success") => passed += 1,
            Some("skipped" | "neutral") => skipped += 1,
            _ => failed += 1,
        }
    }
    let rollup = if runs.is_empty() {
        ChecksRollup::None
    } else if failed > 0 {
        ChecksRollup::Failure
    } else if pending > 0 {
        ChecksRollup::Pending
    } else if skipped > 0 {
        ChecksRollup::Skipped
    } else {
        ChecksRollup::Success
    };
    ChecksSummary {
        rollup,
        total: runs.len(),
        passed,
        failed,
        pending,
        skipped,
    }
}

/// Rolls reviews up. Each reviewer counts once, by their latest approval, change request or
/// dismissal (comments change nothing, as on GitHub). Approvals only count as `Approved` on
/// `head_sha`.
pub fn summarize_reviews(reviews: &[Review], head_sha: &str) -> ReviewSummary {
    let mut stance: BTreeMap<&str, &Review> = BTreeMap::new();
    for review in reviews {
        if matches!(
            review.state.as_str(),
            "approved" | "changes_requested" | "dismissed"
        ) {
            stance.insert(review.author.as_str(), review);
        }
    }
    let (mut approved_at_head, mut approved_stale, mut changes_requested) =
        (Vec::new(), Vec::new(), Vec::new());
    for (author, review) in stance {
        match review.state.as_str() {
            "approved" if review.commit_sha == head_sha => approved_at_head.push(author.to_owned()),
            "approved" => approved_stale.push(author.to_owned()),
            "changes_requested" => changes_requested.push(author.to_owned()),
            _ => {}
        }
    }
    let rollup = if !changes_requested.is_empty() {
        ReviewRollup::ChangesRequested
    } else if !approved_at_head.is_empty() {
        ReviewRollup::Approved
    } else if !approved_stale.is_empty() {
        ReviewRollup::ApprovedStale
    } else {
        ReviewRollup::None
    };
    ReviewSummary {
        rollup,
        approved_at_head,
        approved_stale,
        changes_requested,
    }
}

/// What GitHub last told us about the pull request of a task.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrCard {
    pub pull: PullRequest,
    pub checks: Vec<CheckRun>,
    pub reviews: Vec<Review>,
    pub fetched_at_ms: i64,
}

impl PrCard {
    pub fn checks_summary(&self) -> ChecksSummary {
        summarize_checks(&self.checks)
    }

    pub fn review_summary(&self) -> ReviewSummary {
        summarize_reviews(&self.reviews, &self.pull.head_sha)
    }

    /// `merged`, `closed`, `draft` or `open`.
    pub fn lifecycle(&self) -> &'static str {
        if self.pull.merged {
            "merged"
        } else if self.pull.state == OpenState::Closed {
            "closed"
        } else if self.pull.draft {
            "draft"
        } else {
            "open"
        }
    }
}

/// The mirror's view of one task, for its card.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MirrorCard {
    pub task: String,
    /// The issue the task was last pushed to; `None` before the first push.
    pub issue: Option<u64>,
    /// As of the last time the issue was read.
    pub issue_state: Option<OpenState>,
    pub last_pushed_at_ms: Option<i64>,
    pub pr: Option<PrCard>,
}

/// The local mirror database of one project root.
pub struct Mirror {
    conn: Connection,
    clock: Box<dyn Clock>,
    config: MirrorConfig,
}

fn db_error(err: rusqlite::Error) -> MpwError {
    MpwError::Unavailable(format!("mirror sqlite: {err}"))
}

#[derive(Default)]
struct Stored {
    issue: u64,
    comment_id: Option<u64>,
    structural: Option<String>,
    body_digest: Option<String>,
    pushed_at_ms: Option<i64>,
    label: Option<String>,
    assignee: Option<String>,
}

/// What GitHub should show for one task.
struct Desired {
    label: String,
    assignee: Option<String>,
    body: String,
    /// Digest of everything but the lease and heartbeat lines.
    structural: String,
    body_digest: String,
}

/// A task with a GitHub issue.
struct Linked {
    node: TaskNode,
    issue: u64,
}

/// How a pass stops early.
enum Stop {
    Rate(i64),
    Auth(String),
    Down(String),
}

impl Mirror {
    /// Opens (creating when needed) a mirror database.
    pub fn open(path: &Path, config: MirrorConfig) -> Result<Self> {
        Self::open_with_clock(path, config, Box::new(SystemClock))
    }

    /// Like [`Mirror::open`] with a caller-supplied clock.
    pub fn open_with_clock(
        path: &Path,
        config: MirrorConfig,
        clock: Box<dyn Clock>,
    ) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|err| MpwError::Unavailable(format!("{parent:?}: {err}")))?;
        }
        let conn = Connection::open(path).map_err(db_error)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(db_error)?;
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_error)?;
        if version != 0 && version != SCHEMA_VERSION {
            return Err(MpwError::ContractViolation(format!(
                "mirror schema version {version} is not {SCHEMA_VERSION}"
            )));
        }
        conn.execute_batch(SCHEMA).map_err(db_error)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(db_error)?;
        Ok(Self {
            conn,
            clock,
            config,
        })
    }

    /// Opens the mirror database of a project root: `.mindplace/runtime/github-mirror.sqlite3`.
    pub fn open_project(root: &Path, config: MirrorConfig) -> Result<Self> {
        Self::open(&Self::project_mirror_path(root), config)
    }

    pub fn project_mirror_path(root: &Path) -> PathBuf {
        root.join(MIRROR_FILE)
    }

    // ------------------------------------------------------------ pull requests

    /// Links the pull request of a task. Its status arrives with the next pull.
    pub fn link_pr(&mut self, task: &str, pr: u64) -> Result<()> {
        if pr == 0 {
            return Err(MpwError::InvalidInput(
                "pull request number must be positive".into(),
            ));
        }
        let old: Option<i64> = self
            .conn
            .query_row("SELECT pr FROM pr_link WHERE task = ?1", [task], |row| {
                row.get(0)
            })
            .optional()
            .map_err(db_error)?;
        if old != Some(pr as i64) {
            self.conn
                .execute("DELETE FROM pr_status WHERE task = ?1", [task])
                .map_err(db_error)?;
        }
        self.conn
            .execute(
                "INSERT INTO pr_link (task, pr) VALUES (?1, ?2)
                 ON CONFLICT(task) DO UPDATE SET pr = excluded.pr",
                params![task, pr as i64],
            )
            .map_err(db_error)?;
        Ok(())
    }

    /// Forgets the pull request of a task and its stored status.
    pub fn unlink_pr(&mut self, task: &str) -> Result<()> {
        for table in ["pr_link", "pr_status"] {
            self.conn
                .execute(&format!("DELETE FROM {table} WHERE task = ?1"), [task])
                .map_err(db_error)?;
        }
        Ok(())
    }

    /// Pulls PR, check and review status of every linked task. Read-only toward GitHub.
    pub fn pull_pr_status(&mut self, api: &dyn GithubApi) -> Result<PullReport> {
        let now = self.clock.now_ms();
        let links = self.pr_links()?;
        let mut report = PullReport {
            outcome: SyncOutcome::Complete,
            updated: Vec::new(),
            failed: Vec::new(),
            deferred: Vec::new(),
        };
        if let Some(retry_at_ms) = self.blocked_until(now)? {
            report.outcome = SyncOutcome::RateLimited { retry_at_ms };
            report.deferred = links.into_iter().map(|(task, _)| task).collect();
            return Ok(report);
        }
        for (index, (task, pr)) in links.iter().enumerate() {
            match fetch_pr(api, *pr) {
                Ok((pull, checks, reviews)) => {
                    self.store_pr(task, &pull, &checks, &reviews, now)?;
                    report.updated.push(task.clone());
                }
                Err(err) => match stop_for(&err) {
                    Some(stop) => {
                        report.outcome = self.apply_stop(stop, now)?;
                        report.deferred = links[index..].iter().map(|(t, _)| t.clone()).collect();
                        return Ok(report);
                    }
                    None => report.failed.push(failure(task, *pr, &err)),
                },
            }
        }
        Ok(report)
    }

    fn pr_links(&self) -> Result<Vec<(String, u64)>> {
        let mut statement = self
            .conn
            .prepare("SELECT task, pr FROM pr_link ORDER BY task")
            .map_err(db_error)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))
            .map_err(db_error)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(db_error)
    }

    fn store_pr(
        &self,
        task: &str,
        pull: &PullRequest,
        checks: &[CheckRun],
        reviews: &[Review],
        now: i64,
    ) -> Result<()> {
        let json = |value: Result<String>| value;
        let pull_json = json(to_json(pull))?;
        let checks_json = json(to_json(&checks))?;
        let reviews_json = json(to_json(&reviews))?;
        self.conn
            .execute(
                "INSERT INTO pr_status (task, pr, pull_json, checks_json, reviews_json, fetched_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(task) DO UPDATE SET pr = excluded.pr, pull_json = excluded.pull_json,
                     checks_json = excluded.checks_json, reviews_json = excluded.reviews_json,
                     fetched_at_ms = excluded.fetched_at_ms",
                params![task, pull.number as i64, pull_json, checks_json, reviews_json, now],
            )
            .map_err(db_error)?;
        Ok(())
    }

    fn load_pr(&self, task: &str) -> Result<Option<PrCard>> {
        let row: Option<(String, String, String, i64)> = self
            .conn
            .query_row(
                "SELECT pull_json, checks_json, reviews_json, fetched_at_ms
                 FROM pr_status WHERE task = ?1",
                [task],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(db_error)?;
        row.map(|(pull, checks, reviews, fetched_at_ms)| {
            Ok(PrCard {
                pull: from_json(&pull)?,
                checks: from_json(&checks)?,
                reviews: from_json(&reviews)?,
                fetched_at_ms,
            })
        })
        .transpose()
    }

    // ------------------------------------------------------------ cards

    /// The mirror's view of a task, or `None` when it was never pushed and has no PR.
    pub fn task_card(&self, task: &str) -> Result<Option<MirrorCard>> {
        let row: Option<(i64, Option<String>, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT issue, issue_state, pushed_at_ms FROM task_mirror WHERE task = ?1",
                [task],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(db_error)?;
        let pr = self.load_pr(task)?;
        if row.is_none() && pr.is_none() {
            return Ok(None);
        }
        let (issue, state, pushed) = match row {
            Some((issue, state, pushed)) => (Some(issue as u64), state, pushed),
            None => (None, None, None),
        };
        Ok(Some(MirrorCard {
            task: task.to_owned(),
            issue,
            issue_state: state.as_deref().and_then(OpenState::parse),
            last_pushed_at_ms: pushed,
            pr,
        }))
    }

    /// Until when GitHub asked us to wait, when that is still in the future.
    pub fn blocked_until_ms(&self) -> Result<Option<i64>> {
        self.blocked_until(self.clock.now_ms())
    }

    fn blocked_until(&self, now: i64) -> Result<Option<i64>> {
        let value: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [BLOCKED_UNTIL_KEY],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        Ok(value
            .and_then(|text| text.parse::<i64>().ok())
            .filter(|until| *until > now))
    }

    fn apply_stop(&self, stop: Stop, now: i64) -> Result<SyncOutcome> {
        Ok(match stop {
            Stop::Rate(retry_after_ms) => {
                let retry_at_ms = now.saturating_add(retry_after_ms);
                self.conn
                    .execute(
                        "INSERT INTO meta (key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        params![BLOCKED_UNTIL_KEY, retry_at_ms.to_string()],
                    )
                    .map_err(db_error)?;
                SyncOutcome::RateLimited { retry_at_ms }
            }
            Stop::Auth(message) => SyncOutcome::AuthFailed { message },
            Stop::Down(message) => SyncOutcome::Unavailable { message },
        })
    }

    // ------------------------------------------------------------ push

    /// Pulls PR status, then pushes task state. See [`CycleReport`].
    pub fn run(
        &mut self,
        index: &SqliteStore,
        claims: &ClaimStore,
        api: &dyn GithubApi,
    ) -> Result<CycleReport> {
        let pull = self.pull_pr_status(api)?;
        let push = if pull.outcome == SyncOutcome::Complete {
            Some(self.sync(index, claims, api)?)
        } else {
            None
        };
        Ok(CycleReport { pull, push })
    }

    /// Pushes the state of every task that has a `github_issue` attr. Rebuild the index and
    /// run `ClaimStore::expire_leases` first so the state is current.
    pub fn sync(
        &mut self,
        index: &SqliteStore,
        claims: &ClaimStore,
        api: &dyn GithubApi,
    ) -> Result<SyncReport> {
        let now = self.clock.now_ms();
        let linked = linked_tasks(index, claims)?;
        let mut report = SyncReport::new();
        if let Some(retry_at_ms) = self.blocked_until(now)? {
            report.outcome = SyncOutcome::RateLimited { retry_at_ms };
            report.deferred = linked.iter().map(|l| l.node.key.clone()).collect();
            return Ok(report);
        }
        let mut login: Option<String> = None;
        for (position, item) in linked.iter().enumerate() {
            let task = item.node.key.as_str();
            let mut stored = self.load_stored(task)?;
            if stored.issue != item.issue {
                // The task moved to another issue: nothing pushed so far applies.
                self.conn
                    .execute("DELETE FROM task_mirror WHERE task = ?1", [task])
                    .map_err(db_error)?;
                stored = Stored {
                    issue: item.issue,
                    ..Stored::default()
                };
            }
            let desired = self.desired(claims, &item.node, now)?;
            let structural_changed = stored.structural.as_deref() != Some(&desired.structural);
            let body_changed = stored.body_digest.as_deref() != Some(&desired.body_digest);
            if !self.config.verify_remote && !structural_changed && !body_changed {
                report.unchanged.push(task.to_owned());
                continue;
            }
            if !self.config.verify_remote
                && !structural_changed
                && stored.comment_id.is_some()
                && stored
                    .pushed_at_ms
                    .is_some_and(|at| now.saturating_sub(at) < self.config.heartbeat_interval_ms)
            {
                report.throttled.push(task.to_owned());
                continue;
            }
            match push_task(
                api,
                &mut login,
                task,
                item.issue,
                &desired,
                &stored,
                self.config.verify_remote,
            ) {
                Ok(pushed) => {
                    self.save_pushed(task, item.issue, &desired, &pushed, now)?;
                    report.drift.extend(pushed.drift);
                    if pushed.write.labels
                        || pushed.write.assignees
                        || pushed.write.comment != CommentWrite::None
                    {
                        report.written.push(pushed.write);
                    } else {
                        report.unchanged.push(task.to_owned());
                    }
                }
                Err(err) => match stop_for(&err) {
                    Some(stop) => {
                        report.outcome = self.apply_stop(stop, now)?;
                        report.deferred = linked[position..]
                            .iter()
                            .map(|l| l.node.key.clone())
                            .collect();
                        return Ok(report);
                    }
                    None => report.failed.push(failure(task, item.issue, &err)),
                },
            }
        }
        Ok(report)
    }

    fn load_stored(&self, task: &str) -> Result<Stored> {
        let stored = self
            .conn
            .query_row(
                "SELECT issue, comment_id, pushed_structural, pushed_body_digest, pushed_at_ms,
                        pushed_label, pushed_assignee
                 FROM task_mirror WHERE task = ?1",
                [task],
                |row| {
                    Ok(Stored {
                        issue: row.get::<_, i64>(0)? as u64,
                        comment_id: row.get::<_, Option<i64>>(1)?.map(|id| id as u64),
                        structural: row.get(2)?,
                        body_digest: row.get(3)?,
                        pushed_at_ms: row.get(4)?,
                        label: row.get(5)?,
                        assignee: row.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)?;
        Ok(stored.unwrap_or_default())
    }

    fn save_pushed(
        &self,
        task: &str,
        issue: u64,
        desired: &Desired,
        pushed: &Pushed,
        now: i64,
    ) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO task_mirror
                     (task, issue, comment_id, pushed_structural, pushed_body_digest, pushed_at_ms,
                      pushed_label, pushed_assignee, issue_state, issue_checked_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?6)
                 ON CONFLICT(task) DO UPDATE SET
                     issue = excluded.issue, comment_id = excluded.comment_id,
                     pushed_structural = excluded.pushed_structural,
                     pushed_body_digest = excluded.pushed_body_digest,
                     pushed_at_ms = excluded.pushed_at_ms, pushed_label = excluded.pushed_label,
                     pushed_assignee = excluded.pushed_assignee,
                     issue_state = excluded.issue_state,
                     issue_checked_at_ms = excluded.issue_checked_at_ms",
                params![
                    task,
                    issue as i64,
                    pushed.comment_id as i64,
                    desired.structural,
                    desired.body_digest,
                    now,
                    desired.label,
                    desired.assignee,
                    pushed.issue_state.as_str(),
                ],
            )
            .map_err(db_error)?;
        Ok(())
    }

    /// What GitHub should show for `node`, from the local claim state.
    fn desired(&self, claims: &ClaimStore, node: &TaskNode, now: i64) -> Result<Desired> {
        let state = claims.state(&node.key)?;
        let dispatch = match state.as_ref().and_then(|s| s.dispatch.as_ref()) {
            Some(id) => claims.dispatch(id)?,
            None => None,
        };
        let mut events = claims.events(&node.key)?;
        let skip = events.len().saturating_sub(self.config.max_events);
        events.drain(..skip);
        let pr = self.load_pr(&node.key)?;
        Ok(render(
            node,
            state.as_ref(),
            dispatch.as_ref(),
            &events,
            pr.as_ref(),
            &self.config,
            now,
        ))
    }
}

/// Tasks with a valid `github_issue` attr, by key.
fn linked_tasks(index: &SqliteStore, claims: &ClaimStore) -> Result<Vec<Linked>> {
    let (tasks, _ignored) = claims.board_tasks(index)?;
    let mut linked = Vec::new();
    for node in tasks {
        let issue = index
            .node(&node.key)?
            .and_then(|stored| stored.attrs.get(ISSUE_ATTR).and_then(|v| v.as_u64()))
            .filter(|issue| *issue > 0);
        if let Some(issue) = issue {
            linked.push(Linked { node, issue });
        }
    }
    linked.sort_by(|a, b| a.node.key.cmp(&b.node.key));
    Ok(linked)
}

fn to_json<T: serde::Serialize + ?Sized>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|err| MpwError::ContractViolation(err.to_string()))
}

fn from_json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text)
        .map_err(|err| MpwError::ContractViolation(format!("stored mirror state: {err}")))
}

fn failure(task: &str, issue: u64, err: &GithubError) -> TaskFailure {
    TaskFailure {
        task: task.to_owned(),
        issue,
        code: err.code(),
        message: err.to_string(),
    }
}

/// Errors that end a pass, as opposed to ones that only concern one issue.
fn stop_for(err: &GithubError) -> Option<Stop> {
    match err {
        GithubError::RateLimited { retry_after_ms } => Some(Stop::Rate(*retry_after_ms)),
        GithubError::Auth { .. } => Some(Stop::Auth(err.to_string())),
        GithubError::Unavailable(_) => Some(Stop::Down(err.to_string())),
        _ => None,
    }
}

fn fetch_pr(
    api: &dyn GithubApi,
    pr: u64,
) -> GithubResult<(PullRequest, Vec<CheckRun>, Vec<Review>)> {
    let pull = api.pull_request(pr)?;
    let checks = api.check_runs(&pull.head_sha)?;
    let reviews = api.reviews(pr)?;
    Ok((pull, checks, reviews))
}

/// The comment id, what was done to the comment, and drift as `(observed, expected)`.
type CommentOutcome = (u64, CommentWrite, Option<(String, String)>);

/// What was done to GitHub for one task.
struct Pushed {
    write: TaskWrite,
    drift: Vec<Drift>,
    comment_id: u64,
    issue_state: OpenState,
}

/// Brings one issue in line with `desired`. Labels, then assignees, then the comment, so the
/// comment id (the only thing that cannot be recomputed) is known last.
fn push_task(
    api: &dyn GithubApi,
    login: &mut Option<String>,
    task: &str,
    issue_number: u64,
    desired: &Desired,
    stored: &Stored,
    verify: bool,
) -> GithubResult<Pushed> {
    let issue = api.issue(issue_number)?;
    if issue.is_pull_request {
        return Err(GithubError::Rejected {
            status: 422,
            message: format!("#{issue_number} is a pull request, not an issue"),
        });
    }
    let mut drift = Vec::new();
    let mut write = TaskWrite {
        task: task.to_owned(),
        issue: issue_number,
        labels: false,
        assignees: false,
        comment: CommentWrite::None,
    };

    // Labels: only the `mpw-status:` ones are ours.
    let ours: Vec<&String> = issue
        .labels
        .iter()
        .filter(|label| label.starts_with(STATUS_LABEL_PREFIX))
        .collect();
    if verify {
        if let Some(pushed) = &stored.label {
            if ours.len() != 1 || ours[0] != pushed {
                drift.push(Drift {
                    task: task.to_owned(),
                    issue: issue_number,
                    field: "labels",
                    observed: join(ours.iter().map(|l| l.as_str())),
                    expected: pushed.clone(),
                });
            }
        }
    }
    // Add the new label before removing stale ones, so an interrupted pass never leaves the
    // issue without a status label.
    if !ours.iter().any(|label| **label == desired.label) {
        api.add_labels(issue_number, std::slice::from_ref(&desired.label))?;
        write.labels = true;
    }
    for label in ours.iter().filter(|label| **label != &desired.label) {
        api.remove_label(issue_number, label)?;
        write.labels = true;
    }

    // Assignee: only the one the mirror set earlier is ours.
    if let Some(previous) = stored
        .assignee
        .as_ref()
        .filter(|p| Some(*p) != desired.assignee.as_ref())
    {
        if issue.assignees.contains(previous) {
            api.remove_assignees(issue_number, std::slice::from_ref(previous))?;
            write.assignees = true;
        }
    }
    if let Some(wanted) = &desired.assignee {
        if !issue.assignees.contains(wanted) {
            if verify && stored.assignee.as_ref() == Some(wanted) {
                drift.push(Drift {
                    task: task.to_owned(),
                    issue: issue_number,
                    field: "assignees",
                    observed: join(issue.assignees.iter().map(String::as_str)),
                    expected: wanted.clone(),
                });
            }
            api.add_assignees(issue_number, std::slice::from_ref(wanted))?;
            write.assignees = true;
        }
    }

    // Comment.
    let body_changed = stored.body_digest.as_deref() != Some(&desired.body_digest);
    let (comment_id, comment_write, comment_drift) = if verify {
        verify_comment(api, login, issue_number, desired, stored)?
    } else if body_changed || stored.comment_id.is_none() {
        write_comment(api, login, issue_number, desired, stored.comment_id)?
    } else {
        (
            stored.comment_id.unwrap_or_default(),
            CommentWrite::None,
            None,
        )
    };
    write.comment = comment_write;
    if let Some((observed, expected)) = comment_drift {
        drift.push(Drift {
            task: task.to_owned(),
            issue: issue_number,
            field: "comment",
            observed,
            expected,
        });
    }
    Ok(Pushed {
        write,
        drift,
        comment_id,
        issue_state: issue.state,
    })
}

fn join<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let joined = items.collect::<Vec<_>>().join(", ");
    if joined.is_empty() {
        "(none)".to_owned()
    } else {
        joined
    }
}

fn marker(task: &str) -> String {
    let key: String = task
        .chars()
        .map(|c| if c == '>' || c.is_control() { '_' } else { c })
        .collect();
    format!("{MARKER_PREFIX}{key} -->")
}

/// The login the credentials belong to, asked once per pass.
fn me(api: &dyn GithubApi, cache: &mut Option<String>) -> GithubResult<String> {
    if cache.is_none() {
        *cache = Some(api.authenticated_login()?);
    }
    Ok(cache.clone().unwrap_or_default())
}

/// Our comment among `comments`: written by us and opening with the marker of `task`.
fn find_ours(comments: &[crate::api::Comment], me: &str, task: &str) -> Option<u64> {
    let marker = marker(task);
    comments
        .iter()
        .find(|c| c.author == me && c.body.starts_with(&marker))
        .map(|c| c.id)
}

/// Writes the comment without reading the issue's comments first, unless the stored comment
/// is gone.
fn write_comment(
    api: &dyn GithubApi,
    login: &mut Option<String>,
    issue: u64,
    desired: &Desired,
    known: Option<u64>,
) -> GithubResult<CommentOutcome> {
    if let Some(id) = known {
        match api.update_comment(id, &desired.body) {
            Ok(()) => return Ok((id, CommentWrite::Updated, None)),
            Err(GithubError::NotFound(_)) => {}
            Err(other) => return Err(other),
        }
    }
    let task = task_of(&desired.body);
    let comments = api.comments(issue)?;
    let who = me(api, login)?;
    if let Some(id) = find_ours(&comments, &who, &task) {
        api.update_comment(id, &desired.body)?;
        return Ok((id, CommentWrite::Adopted, None));
    }
    let created = api.create_comment(issue, &desired.body)?;
    Ok((created.id, CommentWrite::Created, None))
}

/// Reads the comments back: repairs a missing or edited comment and reports it as drift.
fn verify_comment(
    api: &dyn GithubApi,
    login: &mut Option<String>,
    issue: u64,
    desired: &Desired,
    stored: &Stored,
) -> GithubResult<CommentOutcome> {
    let task = task_of(&desired.body);
    let comments = api.comments(issue)?;
    let who = me(api, login)?;
    let mine = stored
        .comment_id
        .and_then(|id| comments.iter().find(|c| c.id == id && c.author == who))
        .map(|c| c.id)
        .or_else(|| find_ours(&comments, &who, &task));
    match mine {
        Some(id) => {
            let current = comments
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.body.as_str());
            if current == Some(desired.body.as_str()) {
                let adopted = stored.comment_id != Some(id);
                Ok((
                    id,
                    if adopted {
                        CommentWrite::Adopted
                    } else {
                        CommentWrite::None
                    },
                    None,
                ))
            } else {
                // Edited by someone, or simply out of date. It is drift only when the stored
                // digest says the mirror had pushed this very state.
                let was_current = stored.body_digest.as_deref() == Some(&desired.body_digest);
                api.update_comment(id, &desired.body)?;
                let drift =
                    was_current.then(|| ("edited on GitHub".to_owned(), "mirror text".to_owned()));
                Ok((id, CommentWrite::Updated, drift))
            }
        }
        None => {
            let created = api.create_comment(issue, &desired.body)?;
            let drift = stored
                .comment_id
                .map(|_| ("missing".to_owned(), "mirror comment".to_owned()));
            Ok((created.id, CommentWrite::Created, drift))
        }
    }
}

/// The task key named by the marker line of a rendered body.
fn task_of(body: &str) -> String {
    body.lines()
        .next()
        .and_then(|line| line.strip_prefix(MARKER_PREFIX))
        .and_then(|rest| rest.strip_suffix(" -->"))
        .unwrap_or_default()
        .to_owned()
}

// ---------------------------------------------------------------- rendering

fn sha_hex(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0x1f]);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `YYYY-MM-DDTHH:MM:SSZ`.
fn format_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// Renders the label, assignee and comment of one task.
fn render(
    node: &TaskNode,
    state: Option<&TaskState>,
    dispatch: Option<&Dispatch>,
    events: &[TaskEvent],
    pr: Option<&PrCard>,
    config: &MirrorConfig,
    now: i64,
) -> Desired {
    let status = node.status;
    let label = format!("{STATUS_LABEL_PREFIX}{}", status.as_str());
    let holds = matches!(
        status,
        TaskStatus::Claimed | TaskStatus::InProgress | TaskStatus::Review
    );
    let assignee = dispatch
        .filter(|_| holds)
        .and_then(|d| config.assignees.get(&d.owner))
        .filter(|login| is_valid_login(login))
        .cloned();

    // (label, value, volatile): volatile rows change with every heartbeat.
    let mut rows: Vec<(&str, String, bool)> = vec![
        ("Task", code_span(&node.key, 200), false),
        ("Status", code_span(status.as_str(), 40), false),
    ];
    if let Some(d) = dispatch {
        rows.push(("Owner", code_span(&d.owner, 120), false));
        rows.push(("Fence", d.fence.to_string(), false));
        rows.push((
            "Pinned ruleset",
            code_span(&d.ruleset_hash.chars().take(12).collect::<String>(), 12),
            false,
        ));
    }
    if let Some(expires) = state
        .filter(|s| matches!(s.status, TaskStatus::Claimed | TaskStatus::InProgress))
        .and_then(|s| s.lease_expires_at_ms)
    {
        let note = if now >= expires {
            " (expired, awaiting reclaim)"
        } else {
            ""
        };
        rows.push((
            "Lease until",
            format!("{}{note}", format_utc(expires)),
            true,
        ));
    }
    if let Some(d) = dispatch.filter(|d| d.ended_at_ms.is_none()) {
        rows.push(("Last heartbeat", format_utc(d.heartbeat_at_ms), true));
    }
    if let Some(card) = pr {
        let checks = card.checks_summary();
        let reviews = card.review_summary();
        rows.push((
            "Pull request",
            format!(
                "#{} · {} · checks: {} ({}/{} passed) · review: {}",
                card.pull.number,
                card.lifecycle(),
                checks.rollup.as_str(),
                checks.passed,
                checks.total,
                reviews.rollup.as_str()
            ),
            false,
        ));
    }

    let mut history = String::new();
    for event in events {
        let note = event
            .note
            .as_deref()
            .map(|n| format!(" — {}", code_span(n, 200)))
            .unwrap_or_default();
        history.push_str(&format!(
            "- {} `{}` {} → {} by {}{note}\n",
            format_utc(event.at_ms),
            event.transition.as_str(),
            event.from.as_str(),
            event.to.as_str(),
            code_span(&event.actor, 120),
        ));
    }

    let compose = |with_volatile: bool| {
        let mut text = format!("{}\n", marker(&node.key));
        text.push_str(
            "**MPW status mirror.** The local claim state is authoritative; edits to this comment are overwritten.\n\n",
        );
        text.push_str("| Field | Value |\n| --- | --- |\n");
        for (name, value, volatile) in &rows {
            if with_volatile || !volatile {
                text.push_str(&format!("| {name} | {value} |\n"));
            }
        }
        if !history.is_empty() {
            text.push_str("\nRecent transitions:\n");
            text.push_str(&history);
        }
        text
    };
    let body = compose(true);
    let stable = compose(false);
    let assignee_text = assignee.clone().unwrap_or_default();
    Desired {
        structural: sha_hex(&[&label, &assignee_text, &stable]),
        body_digest: sha_hex(&[&label, &assignee_text, &body]),
        label,
        assignee,
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, status: &str, conclusion: Option<&str>) -> CheckRun {
        CheckRun {
            name: name.into(),
            status: status.into(),
            conclusion: conclusion.map(Into::into),
        }
    }

    fn review(author: &str, state: &str, sha: &str) -> Review {
        Review {
            author: author.into(),
            state: state.into(),
            commit_sha: sha.into(),
        }
    }

    #[test]
    fn utc_formatting_matches_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_800_000_000_000), "2027-01-15T08:00:00Z");
        assert_eq!(
            format_utc(951_782_400_000 + 86_399_000),
            "2000-02-29T23:59:59Z"
        );
        assert_eq!(format_utc(-1_000), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn checks_roll_up_conservatively() {
        use ChecksRollup::*;
        let done = |c| run("a", "completed", Some(c));
        assert_eq!(summarize_checks(&[]).rollup, None);
        assert_eq!(
            summarize_checks(&[done("success"), done("success")]).rollup,
            Success
        );
        assert_eq!(
            summarize_checks(&[done("success"), done("skipped")]).rollup,
            Skipped
        );
        assert_eq!(
            summarize_checks(&[done("success"), run("b", "in_progress", Option::None)]).rollup,
            Pending
        );
        assert_eq!(
            summarize_checks(&[run("b", "queued", Option::None), done("failure")]).rollup,
            Failure
        );
        assert_eq!(summarize_checks(&[done("cancelled")]).rollup, Failure);
        assert_eq!(summarize_checks(&[done("something_new")]).rollup, Failure);
    }

    #[test]
    fn a_skipped_run_is_never_a_pass() {
        let summary = summarize_checks(&[run("native", "completed", Some("skipped"))]);
        assert_ne!(summary.rollup, ChecksRollup::Success);
        assert_eq!((summary.passed, summary.skipped), (0, 1));
    }

    #[test]
    fn approvals_only_count_on_the_current_head() {
        let reviews = [
            review("ann", "approved", "old"),
            review("bob", "approved", "new"),
        ];
        let summary = summarize_reviews(&reviews, "new");
        assert_eq!(summary.rollup, ReviewRollup::Approved);
        assert_eq!(summary.approved_at_head, ["bob"]);
        assert_eq!(summary.approved_stale, ["ann"]);
        assert_eq!(
            summarize_reviews(&reviews[..1], "new").rollup,
            ReviewRollup::ApprovedStale
        );
    }

    #[test]
    fn latest_stance_wins_and_comments_change_nothing() {
        let reviews = [
            review("ann", "changes_requested", "a"),
            review("ann", "approved", "a"),
            review("ann", "commented", "a"),
            review("bob", "approved", "a"),
            review("bob", "dismissed", "a"),
            review("cat", "changes_requested", "a"),
        ];
        let summary = summarize_reviews(&reviews, "a");
        assert_eq!(summary.approved_at_head, ["ann"]);
        assert_eq!(summary.changes_requested, ["cat"]);
        assert_eq!(summary.rollup, ReviewRollup::ChangesRequested);
    }

    #[test]
    fn marker_round_trips_the_task_key() {
        let key = "mpw/task/github-mirror";
        let body = format!("{}\nrest", marker(key));
        assert_eq!(task_of(&body), key);
    }
}
