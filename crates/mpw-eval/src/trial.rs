//! One trial: one task, one condition, one replicate. Also the oracle check that proves a task
//! is usable at all.

use crate::agent_error::{self, ApiError};
use crate::config::{Condition, Experiment};
use crate::contracts::Contracts;
use crate::proc::{self, expand, git, placeholders, Env, Exit, Job, Vars};
use crate::taskset::{Split, Task, TaskSet, Validation};
use crate::tests_out;
use crate::worktree::Worktree;
use mpw_core::ledger::{self, Usage};
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const RESULT_SCHEMA: u32 = 1;

/// The instruction every condition receives. Only the context files that the condition places
/// in the worktree differ between conditions.
const INSTRUCTION: &str = "\
You are working in a checkout of a repository, at the state just before the change below was
made. Implement the change in the working tree. Do not commit. Tests that you cannot see will
decide whether the change is correct, so follow the conventions already in the repository.

# Assignment
";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The owner's tests passed.
    Passed,
    /// The agent finished and the owner's tests failed.
    Failed,
    /// The agent hit the time limit; the tests still ran on whatever it left.
    AgentTimeout,
    /// The harness could not run the trial, or the model provider refused the agent (usage
    /// limit, rate limit, server error, credentials). It says nothing about the agent and is
    /// retried.
    SetupError,
}

impl Status {
    pub const fn counts(self) -> bool {
        !matches!(self, Self::SetupError)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OracleRun {
    pub argv: Vec<String>,
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
}

impl OracleRun {
    pub fn passed(&self) -> bool {
        self.exit == Some(0) && !self.timed_out
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TrialResult {
    pub schema: u32,
    pub trial: String,
    pub task: String,
    pub condition: String,
    pub replicate: u32,
    pub split: Split,
    pub order: usize,
    pub status: Status,
    pub passed: bool,
    pub model: String,
    pub effort: String,
    pub prompt_sha256: String,
    /// Hash of the frozen interface contract that went into the prompt, when the experiment
    /// uses contracts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_sha256: Option<String>,
    /// Hash of the files the condition added to or changed in the worktree before the agent
    /// started.
    pub context_sha256: String,
    pub agent_exit: Option<i32>,
    pub duration_ms: u64,
    pub usage: Option<Usage>,
    /// Input, cache read, cache write and output tokens added together.
    pub total_tokens: Option<u64>,
    pub oracle: Vec<OracleRun>,
    pub change: String,
    pub note: Option<String>,
    /// Set when the provider refused the agent; the trial is then a `SetupError`. Tokens spent
    /// before the refusal stay in `usage` and `total_tokens`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_error: Option<ApiError>,
    /// Of the task's target tests (`Task::targets`), how many passed. Absent when the task
    /// has no targets or the trial never reached the oracle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets_passed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets_total: Option<u32>,
    pub finished_at: i64,
}

impl TrialResult {
    /// Share of the target tests that passed, from 0 to 1.
    pub fn partial_score(&self) -> Option<f64> {
        match (self.targets_passed, self.targets_total) {
            (Some(passed), Some(total)) if total > 0 => Some(f64::from(passed) / f64::from(total)),
            _ => None,
        }
    }

    pub fn key(&self) -> TrialKey {
        TrialKey {
            task: self.task.clone(),
            condition: self.condition.clone(),
            replicate: self.replicate,
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct TrialKey {
    pub task: String,
    pub condition: String,
    pub replicate: u32,
}

impl TrialKey {
    pub fn id(&self) -> String {
        format!("{}.{}.r{}", self.task, self.condition, self.replicate)
    }
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

fn sha_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn total_tokens(usage: &Usage) -> Option<u64> {
    let sum = |tokens: ledger::Tokens| {
        tokens
            .input_tokens
            .saturating_add(tokens.cached_tokens)
            .saturating_add(tokens.cache_creation_tokens)
            .saturating_add(tokens.output_tokens)
    };
    if !usage.by_model.is_empty() {
        return Some(
            usage
                .by_model
                .values()
                .copied()
                .fold(0u64, |acc, tokens| acc.saturating_add(sum(tokens))),
        );
    }
    usage.tokens.map(sum)
}

/// Names that must not leak into a nested agent session.
fn scrub_names() -> Vec<String> {
    let credentials = [
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN_FILE",
        "CLAUDE_CODE_OAUTH_TOKEN_FD",
        "CLAUDE_CODE_API_KEY",
        "CLAUDE_CODE_API_KEY_FD",
        "CLAUDE_CODE_AUTH_TOKEN",
        "CLAUDE_CODE_CONFIG_DIR",
    ];
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok())
        .filter(|name| {
            name == "CLAUDECODE"
                || (name.starts_with("CLAUDE_CODE_") && !credentials.contains(&name.as_str()))
        })
        .collect();
    names.extend(["CODEX_APP_TOOLS_PIPE_PATH", "GITHUB_TOKEN", "GH_TOKEN"].map(str::to_owned));
    names
}

pub fn environment(experiment: &Experiment) -> Env {
    let mut env = experiment.env();
    env.remove.extend(scrub_names());
    env
}

/// Everything a trial needs that does not change from trial to trial.
pub struct Context<'a> {
    pub experiment: &'a Experiment,
    /// Data directory: `raw/` is written below it.
    pub data: &'a Path,
    /// Where the throwaway worktrees go.
    pub work: &'a Path,
    /// Path of the `mpw` binary, for `{mpw}`.
    pub mpw: String,
    /// Frozen interface contracts, when the experiment uses them: each task's contract is
    /// appended to its prompt, and a task without one does not run.
    pub contracts: Option<&'a Contracts>,
}

impl Context<'_> {
    fn base_vars(&self, task: &Task, condition: &str) -> Vars {
        let mut vars: Vars = Vars::new();
        vars.insert("task_id", task.id.clone());
        vars.insert("mpw", self.mpw.clone());
        vars.insert("model", self.experiment.model.clone());
        vars.insert("effort", self.experiment.effort.clone());
        vars.insert("condition", condition.to_owned());
        if let Some(project) = &self.experiment.mpw_project {
            vars.insert("project", project.to_string_lossy().into_owned());
        }
        if let Some(key) = task.mpw_task.as_ref().or(self.experiment.mpw_task.as_ref()) {
            vars.insert("mpw_task", key.clone());
        }
        vars
    }

    fn timeout(&self, seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    pub fn raw_dir(&self, key: &TrialKey) -> PathBuf {
        self.data.join("raw").join(key.id())
    }

    /// The MPW project a learning condition keeps for one replicate: its own copy, so lessons
    /// reach neither another condition nor another replicate.
    pub fn learning_project(&self, key: &TrialKey) -> PathBuf {
        self.data
            .join("projects")
            .join(format!("{}.r{}", key.condition, key.replicate))
    }

    /// The placeholders that name one trial. Paths are absolute because commands run in other
    /// directories.
    fn trial_vars(&self, vars: &mut Vars, key: &TrialKey) {
        vars.insert("replicate", key.replicate.to_string());
        vars.insert("trial_dir", absolute(&self.raw_dir(key)));
        vars.insert("learning_project", absolute(&self.learning_project(key)));
    }
}

fn absolute(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn add_note(result: &mut TrialResult, note: String) {
    result.note = Some(match result.note.take() {
        Some(earlier) => format!("{earlier}; {note}"),
        None => note,
    });
}

/// Why a condition cannot run for this task, or `None` when it can. A blocked trial is not
/// recorded: it is not a result, it is a gap the report lists.
pub fn blocked_reason(
    context: &Context,
    task: &Task,
    name: &str,
    condition: &Condition,
) -> Option<String> {
    if let Some(requires) = &condition.requires {
        return Some(format!("waiting for {requires}"));
    }
    if context
        .contracts
        .is_some_and(|contracts| contracts.get(&task.id).is_none())
    {
        return Some("no frozen interface contract for this task".into());
    }
    let mut vars = context.base_vars(task, name);
    for key in [
        "worktree",
        "task_file",
        "prompt_file",
        "result_dir",
        "replicate",
        "trial_dir",
        "learning_project",
    ] {
        vars.insert(key, String::new());
    }
    let commands = condition
        .prepare
        .iter()
        .chain(&condition.reset)
        .chain(&condition.learn);
    for command in commands {
        for needed in placeholders(command) {
            if !vars.contains_key(needed.as_str()) {
                return Some(format!("needs '{needed}' in the experiment file"));
            }
        }
    }
    None
}

/// Runs the hooks of a learning condition. They act on an MPW project, not on a worktree.
pub fn run_hooks(
    context: &Context,
    task: &Task,
    key: &TrialKey,
    hooks: &[Vec<String>],
    label: &str,
) -> Result<()> {
    let name = &key.condition;
    let mut vars = context.base_vars(task, name);
    context.trial_vars(&mut vars, key);
    let result_dir = context.data.join("raw").join(format!("hooks-{name}"));
    vars.insert("result_dir", absolute(&result_dir));
    let cwd = context
        .experiment
        .mpw_project
        .clone()
        .unwrap_or_else(|| context.experiment.repo.clone());
    let env = environment(context.experiment);
    for (index, template) in hooks.iter().enumerate() {
        let argv = expand(template, &vars)?;
        let log = result_dir.join(format!("{label}-{}.r{}-{index}", task.id, key.replicate));
        let outcome = proc::run(&Job {
            argv: &argv,
            cwd: &cwd,
            env: &env,
            limit: context.timeout(context.experiment.agent_timeout_secs),
            log: &log,
            stdin: None,
        })?;
        if !outcome.exit.success() {
            return Err(MpwError::Unavailable(format!(
                "{label} hook for condition {name} exited with {:?}: {} (see {}); run the same \
                 command again to retry it",
                outcome.exit,
                argv.join(" "),
                outcome.stderr.display()
            )));
        }
    }
    Ok(())
}

/// Runs every oracle command of `task` in `dir`. All must succeed.
pub fn run_oracle(
    experiment: &Experiment,
    task: &Task,
    dir: &Path,
    log_dir: &Path,
    label: &str,
) -> Result<Vec<OracleRun>> {
    let env = environment(experiment);
    let mut runs = Vec::new();
    for (index, argv) in task.oracle.iter().enumerate() {
        let outcome = proc::run(&Job {
            argv,
            cwd: dir,
            env: &env,
            limit: Duration::from_secs(experiment.oracle_timeout_secs),
            log: &log_dir.join(format!("{label}-{index}")),
            stdin: None,
        })?;
        runs.push(OracleRun {
            argv: argv.clone(),
            exit: outcome.exit.code(),
            timed_out: outcome.exit == Exit::TimedOut,
            duration_ms: outcome.elapsed.as_millis() as u64,
        });
    }
    Ok(runs)
}

/// Fills the partial score from the oracle logs in `raw`. Nothing when the task has no targets.
pub fn score(result: &mut TrialResult, task: &Task, raw: &Path) {
    if task.targets.is_empty() {
        return;
    }
    let runs = tests_out::read_runs(raw, "oracle", task.oracle.len());
    result.targets_passed = Some(tests_out::passed_targets(&task.targets, &runs));
    result.targets_total = Some(task.targets.len() as u32);
}

/// The first oracle run whose log shows the linker could not open its output file, which
/// happens when another process still has it open.
fn locked_output(raw: &Path, label: &str, count: usize) -> Option<usize> {
    (0..count).find(|index| {
        ["err", "out"].iter().any(|ext| {
            std::fs::read_to_string(raw.join(format!("{label}-{index}.{ext}")))
                .is_ok_and(|text| text.contains("LNK1104"))
        })
    })
}

fn all_passed(runs: &[OracleRun]) -> bool {
    !runs.is_empty() && runs.iter().all(OracleRun::passed)
}

/// Hash of the files that differ from the checked-out commit, and of the paths removed from it.
fn fingerprint(dir: &Path, removed: &[String]) -> Result<String> {
    let listing = git(
        dir,
        &[
            "ls-files",
            "--modified",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    let paths: BTreeSet<&str> = listing
        .split('\0')
        .filter(|path| !path.is_empty())
        .collect();
    let mut hasher = Sha256::new();
    for path in paths {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        if let Ok(bytes) = std::fs::read(dir.join(path)) {
            hasher.update(Sha256::digest(&bytes));
        }
    }
    // Git does not list these: the removal, and whatever `prepare` wrote in their place.
    for path in removed {
        hasher.update(b"removed\0");
        hasher.update(path.as_bytes());
        hasher.update([0]);
        if let Ok(bytes) = std::fs::read(dir.join(path)) {
            hasher.update(Sha256::digest(&bytes));
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn write(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| MpwError::Unavailable(format!("create {}: {err}", parent.display())))?;
    }
    std::fs::write(path, text)
        .map_err(|err| MpwError::Unavailable(format!("write {}: {err}", path.display())))
}

/// A retried trial writes its raw data to the same place as the attempt before it. That earlier
/// attempt (an API error, an interrupted run) is evidence, so it is moved aside to
/// `raw/<trial>.attempt-<n>` instead of being overwritten.
fn keep_earlier_attempt(raw: &Path) -> Result<()> {
    if !raw.exists() {
        return Ok(());
    }
    let name = raw
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let aside = (1..)
        .map(|n| raw.with_file_name(format!("{name}.attempt-{n}")))
        .find(|path| !path.exists())
        .ok_or_else(|| MpwError::ContractViolation("no free attempt name".into()))?;
    std::fs::rename(raw, &aside).map_err(|err| {
        MpwError::Unavailable(format!(
            "move earlier attempt {} aside: {err}",
            raw.display()
        ))
    })
}

/// Heading of the contract section. The contract names what the owner's tests call; it says
/// nothing about how to build it.
const CONTRACT_HEADING: &str = "\
# Interface contract

The hidden tests use these names exactly. Make them exist with these names; everything else is
up to you.
";

pub fn prompt_for(task: &Task, contract: Option<&str>) -> String {
    let mut prompt = format!("{INSTRUCTION}\n{}\n", task.statement.trim());
    if let Some(contract) = contract {
        prompt.push_str(&format!("\n{CONTRACT_HEADING}\n{}\n", contract.trim()));
    }
    prompt
}

/// Runs one trial end to end. Failures of the harness itself become a `SetupError` result
/// instead of an error, so one broken trial does not stop the run.
pub fn run_trial(
    context: &Context,
    task: &Task,
    name: &str,
    condition: &Condition,
    replicate: u32,
) -> TrialResult {
    let key = TrialKey {
        task: task.id.clone(),
        condition: name.to_owned(),
        replicate,
    };
    let contract = context
        .contracts
        .and_then(|contracts| contracts.get(&task.id));
    let prompt = prompt_for(task, contract);
    let mut result = TrialResult {
        schema: RESULT_SCHEMA,
        trial: key.id(),
        task: task.id.clone(),
        condition: name.to_owned(),
        replicate,
        split: task.split,
        order: task.order,
        status: Status::SetupError,
        passed: false,
        model: context.experiment.model.clone(),
        effort: context.experiment.effort.clone(),
        prompt_sha256: sha_hex(prompt.as_bytes()),
        contract_sha256: context
            .contracts
            .and_then(|contracts| contracts.sha256(&task.id))
            .map(str::to_owned),
        context_sha256: String::new(),
        agent_exit: None,
        duration_ms: 0,
        usage: None,
        total_tokens: None,
        oracle: Vec::new(),
        change: String::new(),
        note: None,
        api_error: None,
        targets_passed: None,
        targets_total: None,
        finished_at: 0,
    };
    if let Err(err) = trial_body(context, task, name, condition, &key, &prompt, &mut result) {
        result.status = Status::SetupError;
        result.passed = false;
        add_note(&mut result, err.to_string());
    }
    result.finished_at = now_secs();
    result
}

fn trial_body(
    context: &Context,
    task: &Task,
    name: &str,
    condition: &Condition,
    key: &TrialKey,
    prompt: &str,
    result: &mut TrialResult,
) -> Result<()> {
    let experiment = context.experiment;
    let raw = context.raw_dir(key);
    keep_earlier_attempt(&raw)?;
    let worktree = Worktree::add_fresh(&experiment.repo, &task.base_sha, context.work, &key.id())?;
    let env = environment(experiment);

    let prompt_file = raw.join("prompt.md");
    write(&prompt_file, prompt)?;
    let task_file = raw.join("task.md");
    write(&task_file, &task.statement)?;

    let mut vars = context.base_vars(task, name);
    context.trial_vars(&mut vars, key);
    vars.insert("worktree", worktree.dir().to_string_lossy().into_owned());
    vars.insert("task_file", absolute(&task_file));
    vars.insert("prompt_file", absolute(&prompt_file));
    vars.insert("result_dir", absolute(&raw));

    // Before `prepare`, so what it compiles replaces the repository's rules.
    let removed = if condition.strip_static_rules {
        worktree.strip_static_rules()?
    } else {
        Vec::new()
    };
    for (index, template) in condition.prepare.iter().enumerate() {
        let argv = expand(template, &vars)?;
        let outcome = proc::run(&Job {
            argv: &argv,
            cwd: worktree.dir(),
            env: &env,
            limit: context.timeout(experiment.oracle_timeout_secs),
            log: &raw.join(format!("prepare-{index}")),
            stdin: None,
        })?;
        if !outcome.exit.success() {
            return Err(MpwError::Unavailable(format!(
                "prepare step {index} for condition {name} exited with {:?}: {}",
                outcome.exit,
                argv.join(" ")
            )));
        }
    }
    result.context_sha256 = fingerprint(worktree.dir(), &removed)?;
    let start = worktree.mark_start(removed)?;

    let agent = expand(&experiment.agent, &vars)?;
    let outcome = proc::run(&Job {
        argv: &agent,
        cwd: worktree.dir(),
        env: &env,
        limit: context.timeout(experiment.agent_timeout_secs),
        log: &raw.join("agent"),
        stdin: Some(&prompt_file),
    })?;
    result.duration_ms = outcome.elapsed.as_millis() as u64;
    result.agent_exit = outcome.exit.code();
    let usage = File::open(&outcome.stdout)
        .map(|file| ledger::parse(experiment.provider, file))
        .map_err(|err| MpwError::Unavailable(format!("read agent output: {err}")))?;
    result.total_tokens = total_tokens(&usage);
    result.usage = Some(usage);
    // Whatever the agent left running from its checkout (a test binary, a daemon) would lock
    // files the oracle rebuilds. It is stopped and noted.
    let stopped = crate::stray::stop_under(worktree.dir());
    if !stopped.is_empty() {
        let ids: Vec<String> = stopped.iter().map(u32::to_string).collect();
        add_note(
            result,
            format!(
                "stopped {} process(es) the agent left running in its checkout: {}",
                stopped.len(),
                ids.join(", ")
            ),
        );
    }
    let since = worktree.since(&start)?;
    result.change = worktree.change_summary(&since);
    if let Ok(patch) = worktree.change_patch(&since) {
        write(&raw.join("change.patch"), &patch)?;
    }

    // The provider refused the agent: nothing was measured, so the oracle is not run and the
    // trial is retried later. A timeout is the agent's own and is judged as usual.
    let printed = std::fs::read_to_string(&outcome.stdout).unwrap_or_default();
    if let Some(error) = agent_error::detect(&printed) {
        result.status = Status::SetupError;
        result.passed = false;
        add_note(result, error.describe());
        result.api_error = Some(error);
        return Ok(());
    }

    worktree.restore(&since)?;
    let present: Vec<String> = task.test_files.clone();
    worktree.apply_tests(&task.merge_sha, &present, &task.removed_tests)?;
    let runs = run_oracle(experiment, task, worktree.dir(), &raw, "oracle")?;
    let passed = all_passed(&runs);
    score(result, task, &raw);
    // A build output the oracle could not overwrite is the machine's fault, not the agent's.
    if !passed {
        if let Some(index) = locked_output(&raw, "oracle", runs.len()) {
            result.oracle = runs;
            result.status = Status::SetupError;
            add_note(
                result,
                format!(
                    "oracle {index} could not write its build output (LNK1104: file in use); \
                     the agent's change is kept in change.patch"
                ),
            );
            return Ok(());
        }
    }
    result.oracle = runs;
    result.passed = passed;
    result.status = if passed {
        Status::Passed
    } else if outcome.exit == Exit::TimedOut {
        Status::AgentTimeout
    } else {
        Status::Failed
    };
    Ok(())
}

/// The task's target tests, from the per-test results `validate` logged in `logs`
/// (`before-<n>.out` on the parent commit, `after-<n>.out` on the merge commit).
pub fn targets_from_logs(task: &Task, logs: &Path) -> Vec<String> {
    let before = tests_out::read_runs(logs, "before", task.oracle.len());
    let after = tests_out::read_runs(logs, "after", task.oracle.len());
    tests_out::targets(&before, &after)
}

/// Replays each task without an agent: the owner's tests must fail on the parent commit and
/// pass on the merge commit. Progress goes to `log`, one line per task.
pub fn validate(
    experiment: &Experiment,
    set: &mut TaskSet,
    data: &Path,
    work: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<()> {
    for task in &mut set.tasks {
        let logs = data.join("raw").join(format!("validate-{}", task.id));
        let check = |sha: &str, label: &str| -> Result<bool> {
            let name = format!("validate-{}-{label}", task.id);
            let tree = Worktree::add_fresh(&experiment.repo, sha, work, &name)?;
            tree.apply_tests(&task.merge_sha, &task.test_files, &task.removed_tests)?;
            let runs = run_oracle(
                experiment,
                task,
                tree.dir(),
                &data.join("raw").join(format!("validate-{}", task.id)),
                label,
            )?;
            Ok(all_passed(&runs))
        };
        let fails_before = !check(&task.base_sha, "before")?;
        let passes_after = check(&task.merge_sha, "after")?;
        task.validation = Some(Validation {
            fails_before,
            passes_after,
        });
        task.targets = targets_from_logs(task, &logs);
        log(&format!(
            "{}: fails before = {fails_before}, passes after = {passes_after}",
            task.id
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mpw_core::ledger::Tokens;

    #[test]
    fn total_tokens_adds_every_kind_and_is_none_without_usage() {
        let usage = Usage {
            tokens: Some(Tokens {
                input_tokens: 10,
                cached_tokens: 200,
                cache_creation_tokens: 30,
                output_tokens: 4,
            }),
            ..Usage::default()
        };
        assert_eq!(total_tokens(&usage), Some(244));
        assert_eq!(total_tokens(&Usage::default()), None);

        let with_by_model = Usage {
            tokens: Some(Tokens {
                input_tokens: 1,
                cached_tokens: 2,
                cache_creation_tokens: 3,
                output_tokens: 4,
            }),
            by_model: std::collections::BTreeMap::from([(
                "claude-haiku-5-5".into(),
                Tokens {
                    input_tokens: 100,
                    cached_tokens: 200,
                    cache_creation_tokens: 30,
                    output_tokens: 40,
                },
            )]),
            ..Usage::default()
        };
        assert_eq!(total_tokens(&with_by_model), Some(370));
    }

    #[test]
    fn trial_ids_are_stable() {
        let key = TrialKey {
            task: "pr-7".into(),
            condition: "C".into(),
            replicate: 3,
        };
        assert_eq!(key.id(), "pr-7.C.r3");
    }
}
