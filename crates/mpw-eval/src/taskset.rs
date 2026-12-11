//! The replay task set: merged pull requests of the owner's repository.
//!
//! One task is one merged PR. The agent starts from the parent commit with the PR's own tests
//! held back, is given the PR's description as the assignment, and the tests the PR added or
//! changed decide whether it succeeded.

use crate::config::{Experiment, OracleRule};
use crate::proc::{expand, git, Vars};
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

pub const SCHEMA: u32 = 1;
pub const FILE: &str = "taskset.json";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    /// Lessons may be learned from these tasks.
    Train,
    /// Only measured, never learned from.
    HeldOut,
}

impl Split {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Train => "train",
            Self::HeldOut => "held_out",
        }
    }
}

/// Result of replaying the task without an agent: the owner's tests must fail on the parent
/// commit and pass on the merge commit, or they decide nothing.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Validation {
    pub fails_before: bool,
    pub passes_after: bool,
}

impl Validation {
    pub const fn valid(self) -> bool {
        self.fails_before && self.passes_after
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Task {
    pub id: String,
    pub pr: u64,
    pub merge_sha: String,
    pub base_sha: String,
    pub title: String,
    /// The assignment given to the agent: the PR title and description.
    pub statement: String,
    pub committed_at: i64,
    /// Position in the chronological order of the set, from 1.
    pub order: usize,
    pub split: Split,
    /// Test files the PR added or changed (they exist at the merge commit).
    pub test_files: Vec<String>,
    /// Test files the PR deleted.
    pub removed_tests: Vec<String>,
    pub source_files: Vec<String>,
    pub oracle: Vec<Vec<String>>,
    /// MPW task the compiled conditions use; falls back to the experiment's.
    #[serde(default)]
    pub mpw_task: Option<String>,
    #[serde(default)]
    pub validation: Option<Validation>,
    /// Hidden tests that fail on the parent commit and pass on the merge commit, as
    /// `<oracle index>:<test name>`. Found by `validate`; the partial score counts these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Excluded {
    pub pr: u64,
    pub merge_sha: String,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TaskSet {
    pub schema: u32,
    pub repo_head: String,
    pub branch: String,
    pub seed: String,
    pub held_out_percent: u32,
    pub tasks: Vec<Task>,
    pub excluded: Vec<Excluded>,
}

impl TaskSet {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path).map_err(|err| {
            MpwError::InvalidInput(format!("cannot read {}: {err}", path.display()))
        })?;
        let set: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|err| MpwError::InvalidInput(format!("{}: {err}", path.display())))?;
        if set.schema != SCHEMA {
            return Err(MpwError::InvalidInput(format!(
                "task set schema {} is not {SCHEMA}",
                set.schema
            )));
        }
        Ok(set)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)
            .map_err(|err| MpwError::Unavailable(format!("create {}: {err}", dir.display())))?;
        let text = serde_json::to_string_pretty(self)
            .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
        std::fs::write(dir.join(FILE), text + "\n")
            .map_err(|err| MpwError::Unavailable(format!("write {FILE}: {err}")))
    }

    /// Tasks that may be run: not disproved by validation (an unvalidated task is allowed).
    pub fn runnable(&self) -> impl Iterator<Item = &Task> {
        self.tasks
            .iter()
            .filter(|task| task.validation.is_none_or(Validation::valid))
    }
}

struct Commit {
    sha: String,
    parent: Option<String>,
    committed_at: i64,
    subject: String,
    body: String,
}

fn read_commits(repo: &Path, branch: &str) -> Result<Vec<Commit>> {
    let log = git(
        repo,
        &[
            "log",
            "--first-parent",
            "--reverse",
            "--format=%H%x1f%P%x1f%ct%x1f%s%x1f%b%x1e",
            branch,
        ],
    )?;
    Ok(log
        .split('\x1e')
        .filter_map(|record| {
            let record = record.trim_start_matches('\n');
            let mut fields = record.splitn(5, '\x1f');
            let sha = fields.next()?.trim().to_owned();
            if sha.is_empty() {
                return None;
            }
            let parent = fields.next()?.split_whitespace().next().map(str::to_owned);
            Some(Commit {
                sha,
                parent,
                committed_at: fields.next()?.trim().parse().ok()?,
                subject: fields.next()?.to_owned(),
                body: fields.next().unwrap_or_default().trim().to_owned(),
            })
        })
        .collect())
}

/// `(#38)` at the end of a squash-merge subject, or `Merge pull request #38 from ...`.
pub fn pr_number(subject: &str) -> Option<u64> {
    let subject = subject.trim();
    if let Some(rest) = subject.strip_prefix("Merge pull request #") {
        return rest
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|digits| digits.parse().ok());
    }
    let inner = subject.strip_suffix(')')?;
    let (_, number) = inner.rsplit_once("(#")?;
    number.parse().ok()
}

fn strip_pr_suffix(subject: &str) -> String {
    let subject = subject.trim();
    match subject.rsplit_once(" (#") {
        Some((head, tail)) if tail.ends_with(')') && pr_number(subject).is_some() => {
            head.to_owned()
        }
        _ => subject.to_owned(),
    }
}

/// Subject plus description, with the attribution trailers removed.
fn statement(subject: &str, body: &str) -> String {
    let body: Vec<&str> = body
        .lines()
        .filter(|line| {
            let lower = line.trim().to_ascii_lowercase();
            !lower.starts_with("co-authored-by:") && !lower.starts_with("signed-off-by:")
        })
        .collect();
    let body = body.join("\n");
    let body = body.trim();
    let title = strip_pr_suffix(subject);
    if body.is_empty() {
        title
    } else {
        format!("{title}\n\n{body}")
    }
}

/// True for a file whose only purpose is to test. A test inside a source file cannot be held
/// back from the agent, so it does not count.
pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let in_test_dir = lower
        .split('/')
        .rev()
        .skip(1)
        .any(|part| matches!(part, "tests" | "test" | "__tests__" | "fixtures"));
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    in_test_dir
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with("_test.rs")
        || name.ends_with("_test.go")
        || name.ends_with("_test.py")
        || name.starts_with("test_")
}

fn is_source_path(path: &str) -> bool {
    const CODE: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "mjs", "py", "go", "java", "kt", "c", "cc", "cpp", "h",
        "hpp", "cs", "rb", "php", "swift", "css", "html", "toml", "json", "sh",
    ];
    !is_test_path(path)
        && path
            .rsplit_once('.')
            .is_some_and(|(_, extension)| CODE.contains(&extension.to_ascii_lowercase().as_str()))
}

/// The package name in `<dir>/Cargo.toml` at `sha`, if there is one.
fn cargo_package(repo: &Path, sha: &str, dir: &str) -> Option<String> {
    let path = if dir.is_empty() {
        "Cargo.toml".to_owned()
    } else {
        format!("{dir}/Cargo.toml")
    };
    let text = git(repo, &["show", &format!("{sha}:{path}")]).ok()?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package {
            if let Some(value) = line.strip_prefix("name") {
                let value = value.trim_start().strip_prefix('=')?.trim();
                return Some(value.trim_matches('"').to_owned());
            }
        }
    }
    None
}

fn has_file(repo: &Path, sha: &str, path: &str) -> bool {
    git(repo, &["cat-file", "-e", &format!("{sha}:{path}")]).is_ok()
}

/// Command that runs `path`, from the experiment's own rules first and then the built-in ones
/// for Rust integration tests and Node projects.
pub fn oracle_for(
    repo: &Path,
    sha: &str,
    path: &str,
    rules: &[OracleRule],
) -> Result<Option<Vec<String>>> {
    for rule in rules {
        if path.starts_with(&rule.prefix) {
            let vars: Vars = [("file", path.to_owned())].into_iter().collect();
            return expand(&rule.argv, &vars).map(Some);
        }
    }
    let parts: Vec<&str> = path.split('/').collect();
    // <crate dir>/tests/<name>.rs: one integration-test target per file.
    if let Some(position) = parts.iter().position(|part| *part == "tests") {
        if position + 2 == parts.len() && path.ends_with(".rs") {
            let dir = parts[..position].join("/");
            let name = parts[position + 1].trim_end_matches(".rs");
            if let Some(package) = cargo_package(repo, sha, &dir) {
                return Ok(Some(
                    ["cargo", "test", "-p", &package, "--test", name, "--locked"]
                        .map(str::to_owned)
                        .to_vec(),
                ));
            }
        }
    }
    // <dir>/test(s)/...: the nearest package.json decides.
    if let Some(position) = parts
        .iter()
        .position(|part| matches!(*part, "test" | "tests" | "__tests__"))
    {
        let dir = parts[..position].join("/");
        let manifest = if dir.is_empty() {
            "package.json".to_owned()
        } else {
            format!("{dir}/package.json")
        };
        if has_file(repo, sha, &manifest) {
            let prefix = if dir.is_empty() { "." } else { dir.as_str() };
            return Ok(Some(
                ["npm", "--prefix", prefix, "test"]
                    .map(str::to_owned)
                    .to_vec(),
            ));
        }
    }
    Ok(None)
}

fn hash_split(seed: &str, merge_sha: &str) -> u64 {
    let digest = Sha256::digest(format!("{seed}:{merge_sha}").as_bytes());
    u64::from_be_bytes(
        digest[..8]
            .try_into()
            .expect("a SHA-256 digest has 32 bytes"),
    )
}

/// Deterministic split. It depends only on the seed and the merge commit, never on how a task
/// went, and both sides are guaranteed to be non-empty once there are two tasks.
fn assign_split(tasks: &mut [Task], seed: &str, held_out_percent: u32) {
    let hashes: Vec<u64> = tasks
        .iter()
        .map(|task| hash_split(seed, &task.merge_sha))
        .collect();
    for (task, hash) in tasks.iter_mut().zip(&hashes) {
        task.split = if hash % 100 < u64::from(held_out_percent) {
            Split::HeldOut
        } else {
            Split::Train
        };
    }
    if tasks.len() < 2 {
        return;
    }
    let count = |tasks: &[Task], split| tasks.iter().filter(|task| task.split == split).count();
    if count(tasks, Split::HeldOut) == 0 {
        let pick = (0..tasks.len())
            .max_by_key(|index| hashes[*index])
            .unwrap_or(0);
        tasks[pick].split = Split::HeldOut;
    } else if count(tasks, Split::Train) == 0 {
        let pick = (0..tasks.len())
            .min_by_key(|index| hashes[*index])
            .unwrap_or(0);
        tasks[pick].split = Split::Train;
    }
}

/// Reads the merged PRs of `experiment.repo` and builds the task set. `limit` keeps the most
/// recent tasks.
pub fn build(experiment: &Experiment, limit: Option<usize>) -> Result<TaskSet> {
    let repo = experiment.repo.as_path();
    let head = git(repo, &["rev-parse", &experiment.branch])?
        .trim()
        .to_owned();
    let mut tasks = Vec::new();
    let mut excluded = Vec::new();
    for commit in read_commits(repo, &experiment.branch)? {
        let (Some(pr), Some(base)) = (pr_number(&commit.subject), commit.parent.clone()) else {
            continue;
        };
        let reject = |reason: &str| Excluded {
            pr,
            merge_sha: commit.sha.clone(),
            reason: reason.to_owned(),
        };
        let changes = git(
            repo,
            &[
                "diff",
                "--name-status",
                "--no-renames",
                "-z",
                &base,
                &commit.sha,
            ],
        )?;
        let mut test_files = BTreeSet::new();
        let mut removed_tests = BTreeSet::new();
        let mut source_files = BTreeSet::new();
        let mut fields = changes.split('\0').filter(|field| !field.is_empty());
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            match (is_test_path(path), status.starts_with('D')) {
                (true, true) => removed_tests.insert(path.to_owned()),
                (true, false) => test_files.insert(path.to_owned()),
                (false, _) if is_source_path(path) => source_files.insert(path.to_owned()),
                _ => false,
            };
        }
        if test_files.is_empty() {
            excluded.push(reject("no separate test file changed"));
            continue;
        }
        if source_files.is_empty() {
            excluded.push(reject("no source file changed"));
            continue;
        }
        let mut oracle: Vec<Vec<String>> = Vec::new();
        for path in &test_files {
            if let Some(command) = oracle_for(repo, &commit.sha, path, &experiment.oracles)? {
                if !oracle.contains(&command) {
                    oracle.push(command);
                }
            }
        }
        if oracle.is_empty() {
            excluded.push(reject("no oracle command for the changed tests"));
            continue;
        }
        let statement = statement(&commit.subject, &commit.body);
        tasks.push(Task {
            id: format!("pr-{pr}"),
            pr,
            merge_sha: commit.sha.clone(),
            base_sha: base,
            title: strip_pr_suffix(&commit.subject),
            statement,
            committed_at: commit.committed_at,
            order: 0,
            split: Split::Train,
            test_files: test_files.into_iter().collect(),
            removed_tests: removed_tests.into_iter().collect(),
            source_files: source_files.into_iter().collect(),
            oracle,
            mpw_task: None,
            validation: None,
            targets: Vec::new(),
        });
    }
    // `git log --reverse` is already oldest first; keep the most recent `limit`.
    if let Some(limit) = limit {
        let drop = tasks.len().saturating_sub(limit);
        tasks.drain(..drop);
    }
    for (index, task) in tasks.iter_mut().enumerate() {
        task.order = index + 1;
    }
    assign_split(&mut tasks, &experiment.seed, experiment.held_out_percent);
    Ok(TaskSet {
        schema: SCHEMA,
        repo_head: head,
        branch: experiment.branch.clone(),
        seed: experiment.seed.clone(),
        held_out_percent: experiment.held_out_percent,
        tasks,
        excluded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pr_numbers_from_both_merge_styles() {
        assert_eq!(pr_number("MPW-WP13 · Agentic loop (#38)"), Some(38));
        assert_eq!(pr_number("Merge pull request #12 from a/b"), Some(12));
        assert_eq!(pr_number("docs: add MPW design plan"), None);
        assert_eq!(pr_number("Fix (#x)"), None);
        assert_eq!(strip_pr_suffix("Add agy test (#37)"), "Add agy test");
        assert_eq!(strip_pr_suffix("Plain subject"), "Plain subject");
    }

    #[test]
    fn statement_drops_attribution_trailers() {
        let text = statement(
            "Do the thing (#4)",
            "Why and how.\n\nCo-Authored-By: Someone <a@b.c>\nSigned-off-by: X",
        );
        assert_eq!(text, "Do the thing\n\nWhy and how.");
        assert_eq!(statement("Only subject (#5)", ""), "Only subject");
    }

    #[test]
    fn tells_test_files_from_source_files() {
        for path in [
            "crates/a/tests/x.rs",
            "ui/test/home.test.ts",
            "src/foo_test.rs",
            "web/src/a.spec.ts",
            "tests/fixtures/data.json",
        ] {
            assert!(is_test_path(path), "{path}");
            assert!(!is_source_path(path), "{path}");
        }
        assert!(!is_test_path("crates/a/src/lib.rs"));
        assert!(is_source_path("crates/a/src/lib.rs"));
        assert!(!is_source_path("docs/readme.md"));
    }

    fn task(sha: &str) -> Task {
        Task {
            id: format!("pr-{sha}"),
            pr: 1,
            merge_sha: sha.to_owned(),
            base_sha: "b".into(),
            title: "t".into(),
            statement: "s".into(),
            committed_at: 0,
            order: 1,
            split: Split::Train,
            test_files: vec![],
            removed_tests: vec![],
            source_files: vec![],
            oracle: vec![],
            mpw_task: None,
            validation: None,
            targets: Vec::new(),
        }
    }

    #[test]
    fn split_is_deterministic_and_never_leaves_a_side_empty() {
        let shas: Vec<String> = (0..40).map(|n| format!("{n:040x}")).collect();
        let build_split = |seed: &str, percent| {
            let mut tasks: Vec<Task> = shas.iter().map(|sha| task(sha)).collect();
            assign_split(&mut tasks, seed, percent);
            tasks.iter().map(|task| task.split).collect::<Vec<_>>()
        };
        let first = build_split("seed", 30);
        assert_eq!(first, build_split("seed", 30));
        assert_ne!(first, build_split("other", 30));
        let held = first.iter().filter(|s| **s == Split::HeldOut).count();
        assert!((6..=18).contains(&held), "{held} held out of 40");

        for percent in [1, 99] {
            for count in 2..6 {
                let mut tasks: Vec<Task> = shas[..count].iter().map(|sha| task(sha)).collect();
                assign_split(&mut tasks, "s", percent);
                assert!(
                    tasks.iter().any(|t| t.split == Split::Train),
                    "{percent}/{count}"
                );
                assert!(
                    tasks.iter().any(|t| t.split == Split::HeldOut),
                    "{percent}/{count}"
                );
            }
        }
    }

    #[test]
    fn unvalidated_tasks_run_and_disproved_ones_do_not() {
        let mut ok = task("a");
        let mut bad = task("b");
        let mut unknown = task("c");
        ok.validation = Some(Validation {
            fails_before: true,
            passes_after: true,
        });
        bad.validation = Some(Validation {
            fails_before: false,
            passes_after: true,
        });
        unknown.validation = None;
        let set = TaskSet {
            schema: SCHEMA,
            repo_head: String::new(),
            branch: String::new(),
            seed: String::new(),
            held_out_percent: 30,
            tasks: vec![ok, bad, unknown],
            excluded: vec![],
        };
        let ids: Vec<&str> = set.runnable().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["pr-a", "pr-c"]);
    }
}
