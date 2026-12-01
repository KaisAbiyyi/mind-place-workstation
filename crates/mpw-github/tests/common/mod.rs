//! Shared test support: a manual clock, a project fixture, and an in-memory GitHub that
//! behaves like one repository ("the test repo"), with failure injection and the actions a
//! human could take on GitHub.

#![allow(dead_code)]

use mpw_core::claims::Clock;
use mpw_core::op_log;
use mpw_core::record::CnfRecord;
use mpw_core::{ClaimStore, SqliteStore};
use mpw_github::{
    CheckRun, Comment, GithubApi, GithubError, Issue, Mirror, MirrorConfig, OpenState, PullRequest,
    Review,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tempfile::TempDir;

pub const START: i64 = 1_800_000_000_000;
pub const TTL: i64 = 60_000;
pub const BOT: &str = "mpw-bot";

// ------------------------------------------------------------------- clock

#[derive(Clone)]
pub struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    pub fn new() -> Self {
        Self(Arc::new(AtomicI64::new(START)))
    }

    pub fn advance(&self, millis: i64) {
        self.0.fetch_add(millis, Ordering::SeqCst);
    }

    pub fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now()
    }
}

// ----------------------------------------------------------------- project

fn evidence() -> Value {
    json!([{
        "src": format!("src:v1:{}", "a".repeat(64)),
        "msg": 0,
        "span": [0, 10],
        "sha": format!("b3:{}", "b".repeat(64)),
    }])
}

pub fn record(value: Value) -> CnfRecord {
    serde_json::from_value(value).expect("valid record")
}

pub fn key(name: &str) -> String {
    format!("mpw/task/{name}")
}

pub fn task(name: &str, status: &str, issue: Option<u64>) -> CnfRecord {
    let mut attrs = json!({ "status": status });
    if let Some(issue) = issue {
        attrs["github_issue"] = json!(issue);
    }
    record(json!({
        "op": "upsert", "key": key(name), "kind": "task", "title": key(name),
        "summary": format!("Summary of {name}"), "attrs": attrs,
        "evidence": evidence(), "base_rev": 0,
    }))
}

pub fn depends(from: &str, on: &str) -> CnfRecord {
    record(json!({
        "op": "link", "from": key(from), "rel": "depends_on", "to": key(on),
        "evidence": evidence(),
    }))
}

pub fn patch_attrs(name: &str, base_rev: i64, attrs: Value) -> CnfRecord {
    record(json!({
        "op": "patch", "key": key(name), "attrs": attrs,
        "evidence": evidence(), "base_rev": base_rev,
    }))
}

pub fn append(root: &Path, session: u32, records: &[CnfRecord]) {
    let ulid = format!("01ARZ3NDEKTSV4RRFFQ69G5F{session:02}");
    op_log::append_records(root, &ulid, records).expect("append");
}

/// `a` (issue 11) is ready, `b` (issue 12) waits for `a`, `free` has no issue.
pub struct Project {
    pub dir: TempDir,
    pub clock: ManualClock,
    pub index: SqliteStore,
    pub claims: ClaimStore,
    pub mirror: Mirror,
}

impl Project {
    pub fn new(config: MirrorConfig) -> Self {
        Self::build(config, 11, Some(12))
    }

    /// Like [`Project::new`] with chosen issue numbers; `None` leaves `b` unlinked.
    pub fn build(config: MirrorConfig, a_issue: u64, b_issue: Option<u64>) -> Self {
        let dir = TempDir::new().unwrap();
        append(
            dir.path(),
            1,
            &[
                task("a", "ready", Some(a_issue)),
                task("b", "blocked", b_issue),
                task("free", "ready", None),
            ],
        );
        append(dir.path(), 1, &[depends("b", "a")]);
        let clock = ManualClock::new();
        let mut index = SqliteStore::open_in_memory().unwrap();
        index.rebuild(dir.path()).unwrap();
        let claims = ClaimStore::open_with_clock(
            &ClaimStore::project_claims_path(dir.path()),
            Box::new(clock.clone()),
        )
        .unwrap();
        let mirror = Mirror::open_with_clock(
            &Mirror::project_mirror_path(dir.path()),
            config,
            Box::new(clock.clone()),
        )
        .unwrap();
        Self {
            dir,
            clock,
            index,
            claims,
            mirror,
        }
    }

    pub fn rebuild(&mut self) {
        self.index.rebuild(self.dir.path()).unwrap();
    }

    pub fn reopen_mirror(&mut self, config: MirrorConfig) {
        self.mirror = Mirror::open_with_clock(
            &Mirror::project_mirror_path(self.dir.path()),
            config,
            Box::new(self.clock.clone()),
        )
        .unwrap();
    }

    pub fn claim(&mut self, name: &str, owner: &str) -> mpw_core::claims::Claim {
        self.claims
            .claim(&self.index, &key(name), owner, TTL)
            .expect("claim")
    }

    pub fn sync(&mut self, api: &FakeGithub) -> mpw_github::SyncReport {
        self.mirror
            .sync(&self.index, &self.claims, api)
            .expect("sync")
    }
}

pub fn config_with(owner: &str, login: &str) -> MirrorConfig {
    let mut config = MirrorConfig::default();
    config.assignees.insert(owner.to_owned(), login.to_owned());
    config
}

// ------------------------------------------------------------------- fake

struct FakeIssue {
    state: OpenState,
    labels: Vec<String>,
    assignees: Vec<String>,
    is_pr: bool,
}

struct FakeComment {
    id: u64,
    issue: u64,
    author: String,
    body: String,
}

#[derive(Default)]
struct State {
    login: String,
    issues: BTreeMap<u64, FakeIssue>,
    comments: Vec<FakeComment>,
    next_comment: u64,
    pulls: BTreeMap<u64, PullRequest>,
    checks: BTreeMap<String, Vec<CheckRun>>,
    reviews: BTreeMap<u64, Vec<Review>>,
    failures: BTreeMap<&'static str, GithubError>,
    calls: Vec<String>,
}

/// An in-memory repository. Every API call is recorded by name in [`FakeGithub::calls`].
pub struct FakeGithub {
    state: RefCell<State>,
}

impl FakeGithub {
    pub fn new() -> Self {
        Self {
            state: RefCell::new(State {
                login: BOT.to_owned(),
                next_comment: 1_000,
                ..State::default()
            }),
        }
    }

    /// A repository the mirror runs as `login`.
    pub fn with_login(login: &str) -> Self {
        let fake = Self::new();
        fake.state.borrow_mut().login = login.to_owned();
        fake
    }

    pub fn with_issues(numbers: &[u64]) -> Self {
        let fake = Self::new();
        for number in numbers {
            fake.add_issue(*number);
        }
        fake
    }

    fn enter(&self, name: &'static str, detail: String) -> Result<(), GithubError> {
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(format!("{name} {detail}").trim().to_owned());
        match state.failures.get(name) {
            Some(err) => Err(err.clone()),
            None => Ok(()),
        }
    }

    // ---- setup and inspection

    pub fn add_issue(&self, number: u64) {
        self.state.borrow_mut().issues.insert(
            number,
            FakeIssue {
                state: OpenState::Open,
                labels: Vec::new(),
                assignees: Vec::new(),
                is_pr: false,
            },
        );
    }

    pub fn add_pull_request_as_issue(&self, number: u64) {
        self.add_issue(number);
        self.state
            .borrow_mut()
            .issues
            .get_mut(&number)
            .unwrap()
            .is_pr = true;
    }

    pub fn fail(&self, call: &'static str, err: GithubError) {
        self.state.borrow_mut().failures.insert(call, err);
    }

    pub fn heal(&self, call: &'static str) {
        self.state.borrow_mut().failures.remove(call);
    }

    pub fn calls(&self) -> Vec<String> {
        self.state.borrow().calls.clone()
    }

    pub fn clear_calls(&self) {
        self.state.borrow_mut().calls.clear();
    }

    pub fn count(&self, name: &str) -> usize {
        self.state
            .borrow()
            .calls
            .iter()
            .filter(|call| call.split(' ').next() == Some(name))
            .count()
    }

    pub fn labels(&self, issue: u64) -> Vec<String> {
        let mut labels = self.state.borrow().issues[&issue].labels.clone();
        labels.sort();
        labels
    }

    pub fn assignees(&self, issue: u64) -> Vec<String> {
        let mut logins = self.state.borrow().issues[&issue].assignees.clone();
        logins.sort();
        logins
    }

    pub fn comments_of(&self, issue: u64) -> Vec<(u64, String, String)> {
        self.state
            .borrow()
            .comments
            .iter()
            .filter(|c| c.issue == issue)
            .map(|c| (c.id, c.author.clone(), c.body.clone()))
            .collect()
    }

    /// Bodies of the comments the mirror wrote on an issue.
    pub fn mirror_bodies(&self, issue: u64) -> Vec<String> {
        let me = self.state.borrow().login.clone();
        self.comments_of(issue)
            .into_iter()
            .filter(|(_, author, _)| *author == me)
            .map(|(_, _, body)| body)
            .collect()
    }

    pub fn set_pull(&self, pull: PullRequest, checks: Vec<CheckRun>, reviews: Vec<Review>) {
        let mut state = self.state.borrow_mut();
        state.checks.insert(pull.head_sha.clone(), checks);
        state.reviews.insert(pull.number, reviews);
        state.pulls.insert(pull.number, pull);
    }

    // ---- what a human can do on GitHub

    pub fn human_close_issue(&self, issue: u64) {
        self.state
            .borrow_mut()
            .issues
            .get_mut(&issue)
            .unwrap()
            .state = OpenState::Closed;
    }

    pub fn human_add_label(&self, issue: u64, label: &str) {
        self.state
            .borrow_mut()
            .issues
            .get_mut(&issue)
            .unwrap()
            .labels
            .push(label.to_owned());
    }

    pub fn human_remove_label(&self, issue: u64, label: &str) {
        self.state
            .borrow_mut()
            .issues
            .get_mut(&issue)
            .unwrap()
            .labels
            .retain(|l| l != label);
    }

    pub fn human_assign(&self, issue: u64, login: &str) {
        self.state
            .borrow_mut()
            .issues
            .get_mut(&issue)
            .unwrap()
            .assignees
            .push(login.to_owned());
    }

    pub fn human_unassign(&self, issue: u64, login: &str) {
        self.state
            .borrow_mut()
            .issues
            .get_mut(&issue)
            .unwrap()
            .assignees
            .retain(|l| l != login);
    }

    pub fn human_comment(&self, issue: u64, author: &str, body: &str) -> u64 {
        let mut state = self.state.borrow_mut();
        state.next_comment += 1;
        let id = state.next_comment;
        state.comments.push(FakeComment {
            id,
            issue,
            author: author.to_owned(),
            body: body.to_owned(),
        });
        id
    }

    pub fn human_edit_comment(&self, id: u64, body: &str) {
        let mut state = self.state.borrow_mut();
        state.comments.iter_mut().find(|c| c.id == id).unwrap().body = body.to_owned();
    }

    pub fn human_delete_comment(&self, id: u64) {
        self.state.borrow_mut().comments.retain(|c| c.id != id);
    }
}

fn not_found(what: &str) -> GithubError {
    GithubError::NotFound(format!("{what} not found"))
}

impl GithubApi for FakeGithub {
    fn authenticated_login(&self) -> Result<String, GithubError> {
        self.enter("authenticated_login", String::new())?;
        Ok(self.state.borrow().login.clone())
    }

    fn issue(&self, number: u64) -> Result<Issue, GithubError> {
        self.enter("issue", number.to_string())?;
        let state = self.state.borrow();
        let issue = state
            .issues
            .get(&number)
            .ok_or_else(|| not_found("issue"))?;
        Ok(Issue {
            number,
            state: issue.state,
            labels: issue.labels.clone(),
            assignees: issue.assignees.clone(),
            is_pull_request: issue.is_pr,
        })
    }

    fn add_labels(&self, issue: u64, labels: &[String]) -> Result<(), GithubError> {
        self.enter("add_labels", format!("{issue} {}", labels.join(",")))?;
        let mut state = self.state.borrow_mut();
        let target = state
            .issues
            .get_mut(&issue)
            .ok_or_else(|| not_found("issue"))?;
        for label in labels {
            if !target.labels.contains(label) {
                target.labels.push(label.clone());
            }
        }
        Ok(())
    }

    fn remove_label(&self, issue: u64, label: &str) -> Result<(), GithubError> {
        self.enter("remove_label", format!("{issue} {label}"))?;
        let mut state = self.state.borrow_mut();
        let target = state
            .issues
            .get_mut(&issue)
            .ok_or_else(|| not_found("issue"))?;
        target.labels.retain(|l| l != label);
        Ok(())
    }

    fn add_assignees(&self, issue: u64, logins: &[String]) -> Result<(), GithubError> {
        self.enter("add_assignees", format!("{issue} {}", logins.join(",")))?;
        let mut state = self.state.borrow_mut();
        let target = state
            .issues
            .get_mut(&issue)
            .ok_or_else(|| not_found("issue"))?;
        for login in logins {
            if !target.assignees.contains(login) {
                target.assignees.push(login.clone());
            }
        }
        Ok(())
    }

    fn remove_assignees(&self, issue: u64, logins: &[String]) -> Result<(), GithubError> {
        self.enter("remove_assignees", format!("{issue} {}", logins.join(",")))?;
        let mut state = self.state.borrow_mut();
        let target = state
            .issues
            .get_mut(&issue)
            .ok_or_else(|| not_found("issue"))?;
        target.assignees.retain(|a| !logins.contains(a));
        Ok(())
    }

    fn comments(&self, issue: u64) -> Result<Vec<Comment>, GithubError> {
        self.enter("comments", issue.to_string())?;
        Ok(self
            .state
            .borrow()
            .comments
            .iter()
            .filter(|c| c.issue == issue)
            .map(|c| Comment {
                id: c.id,
                author: c.author.clone(),
                body: c.body.clone(),
            })
            .collect())
    }

    fn create_comment(&self, issue: u64, body: &str) -> Result<Comment, GithubError> {
        self.enter("create_comment", issue.to_string())?;
        let me = self.state.borrow().login.clone();
        let id = self.human_comment(issue, &me, body);
        Ok(Comment {
            id,
            author: me,
            body: body.to_owned(),
        })
    }

    fn update_comment(&self, comment: u64, body: &str) -> Result<(), GithubError> {
        self.enter("update_comment", comment.to_string())?;
        let mut state = self.state.borrow_mut();
        let target = state
            .comments
            .iter_mut()
            .find(|c| c.id == comment)
            .ok_or_else(|| not_found("comment"))?;
        target.body = body.to_owned();
        Ok(())
    }

    fn pull_request(&self, number: u64) -> Result<PullRequest, GithubError> {
        self.enter("pull_request", number.to_string())?;
        self.state
            .borrow()
            .pulls
            .get(&number)
            .cloned()
            .ok_or_else(|| not_found("pull request"))
    }

    fn check_runs(&self, sha: &str) -> Result<Vec<CheckRun>, GithubError> {
        self.enter("check_runs", sha.to_owned())?;
        Ok(self
            .state
            .borrow()
            .checks
            .get(sha)
            .cloned()
            .unwrap_or_default())
    }

    fn reviews(&self, pull_request: u64) -> Result<Vec<Review>, GithubError> {
        self.enter("reviews", pull_request.to_string())?;
        Ok(self
            .state
            .borrow()
            .reviews
            .get(&pull_request)
            .cloned()
            .unwrap_or_default())
    }
}

// ---------------------------------------------------------------- builders

pub fn pull(number: u64, head_sha: &str) -> PullRequest {
    PullRequest {
        number,
        state: OpenState::Open,
        merged: false,
        draft: false,
        head_sha: head_sha.to_owned(),
        title: format!("Change {number}"),
        author: "implementor".to_owned(),
    }
}

pub fn check(name: &str, status: &str, conclusion: Option<&str>) -> CheckRun {
    CheckRun {
        name: name.to_owned(),
        status: status.to_owned(),
        conclusion: conclusion.map(str::to_owned),
    }
}

pub fn review(author: &str, state: &str, sha: &str) -> Review {
    Review {
        author: author.to_owned(),
        state: state.to_owned(),
        commit_sha: sha.to_owned(),
    }
}
