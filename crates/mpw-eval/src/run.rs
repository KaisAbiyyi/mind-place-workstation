//! The run: which trials exist, in which order, and how they are recorded.
//!
//! Results are appended to `results.jsonl` one line per finished trial, so a run can stop at
//! any point and continue later without repeating or losing a trial.

use crate::config::{Condition, Experiment};
use crate::contracts::Contracts;
use crate::proc::{self, Job};
use crate::taskset::{Split, Task, TaskSet};
use crate::trial::{
    self, blocked_reason, environment, now_secs, run_hooks, run_trial, Context, TrialKey,
    TrialResult,
};
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const RESULTS: &str = "results.jsonl";
pub const META: &str = "meta.json";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CliVersion {
    pub command: String,
    pub output: String,
}

/// What was locked when the run began.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Meta {
    pub schema: u32,
    pub experiment: String,
    pub lock_hash: String,
    pub model: String,
    pub effort: String,
    pub repo_head: String,
    pub cli_versions: Vec<CliVersion>,
    /// Combined hash of the frozen interface contracts, when the experiment uses them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contracts_sha256: Option<String>,
    pub started_at: i64,
}

impl Meta {
    pub fn load(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join(META);
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|err| MpwError::Unavailable(format!("read {}: {err}", path.display())))?;
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| MpwError::InvalidInput(format!("{}: {err}", path.display())))
    }

    fn save(&self, dir: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)
            .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
        std::fs::write(dir.join(META), text + "\n")
            .map_err(|err| MpwError::Unavailable(format!("write {META}: {err}")))
    }
}

/// Runs the version commands and returns what they printed.
pub fn record_versions(experiment: &Experiment) -> Result<Vec<CliVersion>> {
    let env = environment(experiment);
    let scratch = scratch_dir()?;
    let mut versions = Vec::new();
    for (index, argv) in experiment.cli_versions.iter().enumerate() {
        let outcome = proc::run(&Job {
            argv,
            cwd: &experiment.repo,
            env: &env,
            limit: Duration::from_secs(60),
            log: &scratch.join(format!("version-{index}")),
            stdin: None,
        })?;
        if !outcome.exit.success() {
            return Err(MpwError::Unavailable(format!(
                "version command '{}' exited with {:?}",
                argv.join(" "),
                outcome.exit
            )));
        }
        let output = std::fs::read_to_string(&outcome.stdout).unwrap_or_default();
        versions.push(CliVersion {
            command: argv.join(" "),
            output: output.trim().to_owned(),
        });
    }
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(versions)
}

fn scratch_dir() -> Result<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("mpw-eval-{}-{}", std::process::id(), now_secs()));
    std::fs::create_dir_all(&dir)
        .map_err(|err| MpwError::Unavailable(format!("create {}: {err}", dir.display())))?;
    Ok(dir)
}

/// Refuses a setup that differs from the one `meta.json` recorded. It runs no command, so a
/// caller can ask before it starts anything.
pub fn check_setup(
    experiment: &Experiment,
    dir: &Path,
    contracts: Option<&Contracts>,
) -> Result<()> {
    match Meta::load(dir)? {
        Some(recorded) => same_setup(&recorded, experiment, contracts),
        None => Ok(()),
    }
}

fn same_setup(
    recorded: &Meta,
    experiment: &Experiment,
    contracts: Option<&Contracts>,
) -> Result<()> {
    if recorded.lock_hash != experiment.lock_hash() {
        return Err(MpwError::InvalidInput(format!(
            "this run started with model '{}' and effort '{}' and a different locked setup; \
             start a new data directory instead of changing it midway",
            recorded.model, recorded.effort
        )));
    }
    if recorded.contracts_sha256 != contracts.map(Contracts::hash) {
        return Err(MpwError::InvalidInput(
            "the interface contracts differ from the ones this run started with; start a new \
             data directory instead of changing them midway"
                .into(),
        ));
    }
    Ok(())
}

/// Confirms a run continues under the setting it started with, and records it on the first run.
pub fn lock(
    experiment: &Experiment,
    set: &TaskSet,
    dir: &Path,
    contracts: Option<&Contracts>,
) -> Result<Meta> {
    let versions = record_versions(experiment)?;
    let wanted = Meta {
        schema: 1,
        experiment: experiment.name.clone(),
        lock_hash: experiment.lock_hash(),
        model: experiment.model.clone(),
        effort: experiment.effort.clone(),
        repo_head: set.repo_head.clone(),
        cli_versions: versions,
        contracts_sha256: contracts.map(Contracts::hash),
        started_at: now_secs(),
    };
    let Some(recorded) = Meta::load(dir)? else {
        wanted.save(dir)?;
        return Ok(wanted);
    };
    same_setup(&recorded, experiment, contracts)?;
    if recorded.cli_versions != wanted.cli_versions {
        return Err(MpwError::InvalidInput(format!(
            "the agent CLI changed since the run started (was {:?}, now {:?}); results from \
             two versions must not be mixed",
            recorded.cli_versions, wanted.cli_versions
        )));
    }
    Ok(recorded)
}

pub fn read_results(dir: &Path) -> Result<Vec<TrialResult>> {
    let path = dir.join(RESULTS);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|err| MpwError::Unavailable(format!("read {}: {err}", path.display())))?;
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            serde_json::from_str(line).map_err(|err| {
                MpwError::InvalidInput(format!("{} line {}: {err}", path.display(), index + 1))
            })
        })
        .collect()
}

/// Fills the partial score of results that have none, from the logs kept in `dir/raw`: the
/// task's targets come from `taskset.json`, or from the logs `validate` left when an older
/// task set has none. Results written before partial scoring existed get one this way; nothing
/// is written back.
pub fn fill_scores(dir: &Path, set: &TaskSet, results: &mut [TrialResult]) {
    let raw = dir.join("raw");
    for result in results.iter_mut() {
        if result.targets_total.is_some() || !result.status.counts() || result.oracle.is_empty() {
            continue;
        }
        let Some(task) = set.tasks.iter().find(|task| task.id == result.task) else {
            continue;
        };
        let mut task = task.clone();
        if task.targets.is_empty() {
            task.targets =
                trial::targets_from_logs(&task, &raw.join(format!("validate-{}", task.id)));
        }
        trial::score(result, &task, &raw.join(result.key().id()));
    }
}

fn append_result(dir: &Path, result: &TrialResult) -> Result<()> {
    let line = serde_json::to_string(result)
        .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(RESULTS))
        .map_err(|err| MpwError::Unavailable(format!("open {RESULTS}: {err}")))?;
    writeln!(file, "{line}")
        .and_then(|()| file.sync_data())
        .map_err(|err| MpwError::Unavailable(format!("write {RESULTS}: {err}")))
}

/// Keys that already have a result the harness counts. A setup error is retried.
pub fn finished(results: &[TrialResult]) -> BTreeSet<TrialKey> {
    results
        .iter()
        .filter(|result| result.status.counts())
        .map(TrialResult::key)
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub conditions: Vec<String>,
    pub tasks: Vec<String>,
    pub replicates: Vec<u32>,
}

impl Filter {
    fn allows(&self, key: &TrialKey) -> bool {
        (self.conditions.is_empty() || self.conditions.contains(&key.condition))
            && (self.tasks.is_empty() || self.tasks.contains(&key.task))
            && (self.replicates.is_empty() || self.replicates.contains(&key.replicate))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Planned {
    pub key: TrialKey,
    pub split: Split,
    pub order: usize,
    pub blocked: Option<String>,
    pub done: bool,
}

/// Every trial of the experiment, in the order they run: replicate by replicate, train tasks
/// before held-out ones, tasks oldest first. The condition order rotates from task to task so
/// no condition always goes first (and always meets a fresh rate limit or a warm cache).
pub fn plan(
    context: &Context,
    set: &TaskSet,
    done: &BTreeSet<TrialKey>,
    filter: &Filter,
) -> Vec<Planned> {
    let experiment = context.experiment;
    let names: Vec<&String> = experiment.conditions.keys().collect();
    let mut planned = Vec::new();
    for replicate in 1..=experiment.replicates {
        for split in [Split::Train, Split::HeldOut] {
            let mut tasks: Vec<&Task> = set.runnable().filter(|task| task.split == split).collect();
            tasks.sort_by_key(|task| task.order);
            for task in tasks {
                for offset in 0..names.len() {
                    let name = names[(task.order + replicate as usize + offset) % names.len()];
                    let key = TrialKey {
                        task: task.id.clone(),
                        condition: name.clone(),
                        replicate,
                    };
                    if !filter.allows(&key) {
                        continue;
                    }
                    planned.push(Planned {
                        blocked: blocked_reason(context, task, name, &experiment.conditions[name]),
                        done: done.contains(&key),
                        split,
                        order: task.order,
                        key,
                    });
                }
            }
        }
    }
    planned
}

/// Trials planned per condition, and why a condition cannot run (when it cannot).
pub fn gaps(
    context: &Context,
    set: &TaskSet,
) -> (BTreeMap<String, String>, BTreeMap<String, usize>) {
    let mut blocked = BTreeMap::new();
    let mut planned_per: BTreeMap<String, usize> = BTreeMap::new();
    for item in plan(context, set, &BTreeSet::new(), &Filter::default()) {
        *planned_per.entry(item.key.condition.clone()).or_default() += 1;
        if let Some(reason) = item.blocked {
            blocked.entry(item.key.condition).or_insert(reason);
        }
    }
    (blocked, planned_per)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    pub ran: usize,
    pub passed: usize,
    pub skipped_done: usize,
    pub blocked: usize,
    pub setup_errors: usize,
    /// Why the run stopped before the plan was done (a usage limit, refused credentials), with
    /// the reset time when the provider gave one.
    pub stopped: Option<String>,
    /// The run stopped early because its cancel flag was set.
    pub cancelled: bool,
}

const CANCELLED: &str =
    "cancelled: the trial in progress finished; run the same command again to resume";

/// Runs the planned trials that are neither done nor blocked, up to `max_trials`.
pub fn execute(
    context: &Context,
    set: &TaskSet,
    filter: &Filter,
    max_trials: Option<usize>,
    progress: &mut dyn FnMut(&str),
) -> Result<Summary> {
    execute_cancellable(
        context,
        set,
        filter,
        max_trials,
        &AtomicBool::new(false),
        progress,
    )
}

/// As [`execute`], but stops before the next step that calls a model once `cancel` is set: the
/// next trial, or a learn step. A trial that is already running finishes first, so the data
/// stays whole; a later run resumes from what is recorded, and runs a learn step that was left
/// out.
pub fn execute_cancellable(
    context: &Context,
    set: &TaskSet,
    filter: &Filter,
    max_trials: Option<usize>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&str),
) -> Result<Summary> {
    let experiment = context.experiment;
    let results = read_results(context.data)?;
    let done = finished(&results);
    let planned = plan(context, set, &done, filter);
    let mut summary = Summary::default();
    // A learning condition starts each replicate from scratch, but only when nothing of that
    // replicate has run yet: a resumed run must keep what it learned before it stopped.
    let mut reset: BTreeSet<(String, u32)> = done
        .iter()
        .map(|key| (key.condition.clone(), key.replicate))
        .collect();
    for item in &planned {
        if item.done {
            summary.skipped_done += 1;
            if let Some(task) = unlearned(context, set, item) {
                if cancel.load(Ordering::SeqCst) {
                    stop_cancelled(&mut summary);
                    break;
                }
                relearn(context, task, &item.key, progress)?;
            }
            continue;
        }
        if item.blocked.is_some() {
            summary.blocked += 1;
            continue;
        }
        if max_trials.is_some_and(|max| summary.ran >= max) {
            break;
        }
        if cancel.load(Ordering::SeqCst) {
            stop_cancelled(&mut summary);
            break;
        }
        let task = set
            .tasks
            .iter()
            .find(|task| task.id == item.key.task)
            .ok_or_else(|| MpwError::ContractViolation("planned task is not in the set".into()))?;
        let name = &item.key.condition;
        let condition = &experiment.conditions[name];
        let marker = (name.clone(), item.key.replicate);
        if !reset.contains(&marker) {
            run_hooks(context, task, &item.key, &condition.reset, "reset")?;
            reset.insert(marker);
        }
        progress(&format!("running {}", item.key.id()));
        let result = run_trial(context, task, name, condition, item.key.replicate);
        append_result(context.data, &result)?;
        summary.ran += 1;
        if result.passed {
            summary.passed += 1;
        }
        if !result.status.counts() {
            summary.setup_errors += 1;
            progress(&format!(
                "{} could not run: {}",
                item.key.id(),
                result.note.as_deref().unwrap_or("unknown error")
            ));
            // Every later trial would meet the same wall and spend nothing useful: stop, say
            // when to come back, and leave the rest for the next run.
            if let Some(error) = result.api_error.as_ref().filter(|e| e.kind.stops_run()) {
                let when = error
                    .resets
                    .as_deref()
                    .map_or_else(String::new, |at| format!("; resets {at}"));
                let reason = format!(
                    "stopped after {}: {}{when}. Run the same command again after the reset to \
                     continue; {} is retried.",
                    item.key.id(),
                    error.kind.label(),
                    item.key.id()
                );
                progress(&reason);
                summary.stopped = Some(reason);
                break;
            }
            continue;
        }
        progress(&format!("{} -> {:?}", item.key.id(), result.status));
        if task.split == Split::Train && !condition.learn.is_empty() {
            // Cancelled while the trial ran: its learn step waits for the next run.
            if cancel.load(Ordering::SeqCst) {
                stop_cancelled(&mut summary);
                break;
            }
            learn(context, task, &item.key, condition)?;
        }
    }
    Ok(summary)
}

fn stop_cancelled(summary: &mut Summary) {
    summary.cancelled = true;
    summary.stopped = Some(CANCELLED.to_owned());
}

/// Present in a trial's raw directory once its learn step finished.
const LEARNED: &str = "learned";

/// Runs the learn hooks of one trial and remembers that they finished.
fn learn(context: &Context, task: &Task, key: &TrialKey, condition: &Condition) -> Result<()> {
    run_hooks(context, task, key, &condition.learn, "learn")?;
    let raw = context.raw_dir(key);
    std::fs::create_dir_all(&raw)
        .and_then(|()| std::fs::write(raw.join(LEARNED), ""))
        .map_err(|err| MpwError::Unavailable(format!("write {LEARNED} marker: {err}")))
}

/// The task of a finished train trial whose learn step has not finished. A trial is recorded
/// before its learn step runs, so a learn step that failed (a usage limit, a crash) or was
/// cancelled would be lost when the run resumes.
fn unlearned<'a>(context: &Context, set: &'a TaskSet, item: &Planned) -> Option<&'a Task> {
    if item.split != Split::Train || item.blocked.is_some() {
        return None;
    }
    let condition = &context.experiment.conditions[&item.key.condition];
    let raw = context.raw_dir(&item.key);
    if condition.learn.is_empty() || !raw.is_dir() || raw.join(LEARNED).exists() {
        return None;
    }
    set.tasks.iter().find(|task| task.id == item.key.task)
}

/// Runs a learn step left unfinished, in plan order, before any later trial.
fn relearn(
    context: &Context,
    task: &Task,
    key: &TrialKey,
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    progress(&format!(
        "running the unfinished learn step of {}",
        key.id()
    ));
    let condition = &context.experiment.conditions[&key.condition];
    learn(context, task, key, condition)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Experiment;
    use crate::taskset::{Task, TaskSet};

    fn task(order: usize, split: Split) -> Task {
        Task {
            id: format!("pr-{order}"),
            pr: order as u64,
            merge_sha: format!("{order:040x}"),
            base_sha: "b".into(),
            title: "t".into(),
            statement: "s".into(),
            committed_at: order as i64,
            order,
            split,
            test_files: vec![],
            removed_tests: vec![],
            source_files: vec![],
            oracle: vec![],
            mpw_task: None,
            validation: None,
            targets: Vec::new(),
        }
    }

    fn fixture() -> (Experiment, TaskSet) {
        let mut experiment = Experiment::template("t", Path::new("/r"));
        experiment.model = "m".into();
        experiment.effort = "e".into();
        experiment.replicates = 2;
        experiment.mpw_project = Some("/p".into());
        experiment.mpw_task = Some("proj/kind/slug".into());
        for condition in experiment.conditions.values_mut() {
            condition.requires = None;
        }
        let set = TaskSet {
            schema: 1,
            repo_head: "h".into(),
            branch: "main".into(),
            seed: "s".into(),
            held_out_percent: 30,
            tasks: vec![
                task(3, Split::HeldOut),
                task(1, Split::Train),
                task(2, Split::Train),
            ],
            excluded: vec![],
        };
        (experiment, set)
    }

    fn context<'a>(experiment: &'a Experiment, dir: &'a Path) -> Context<'a> {
        Context {
            experiment,
            data: dir,
            work: dir,
            mpw: "mpw".into(),
            contracts: None,
        }
    }

    #[test]
    fn plan_covers_every_cell_with_train_before_held_out() {
        let (experiment, set) = fixture();
        let dir = Path::new("/d");
        let planned = plan(
            &context(&experiment, dir),
            &set,
            &BTreeSet::new(),
            &Filter::default(),
        );
        assert_eq!(planned.len(), 2 * 3 * 4);
        let first_replicate: Vec<&Planned> =
            planned.iter().filter(|p| p.key.replicate == 1).collect();
        let first_held_out = first_replicate
            .iter()
            .position(|p| p.split == Split::HeldOut)
            .unwrap();
        assert!(first_replicate[..first_held_out]
            .iter()
            .all(|p| p.split == Split::Train));
        let train_orders: Vec<usize> = first_replicate[..first_held_out]
            .iter()
            .map(|p| p.order)
            .collect();
        assert!(train_orders.windows(2).all(|pair| pair[0] <= pair[1]));
        let keys: BTreeSet<_> = planned.iter().map(|p| p.key.clone()).collect();
        assert_eq!(keys.len(), planned.len());
    }

    #[test]
    fn the_first_condition_rotates_between_tasks() {
        let (experiment, set) = fixture();
        let planned = plan(
            &context(&experiment, Path::new("/d")),
            &set,
            &BTreeSet::new(),
            &Filter {
                replicates: vec![1],
                ..Filter::default()
            },
        );
        let firsts: BTreeSet<&str> = planned
            .chunks(4)
            .map(|chunk| chunk[0].key.condition.as_str())
            .collect();
        assert!(firsts.len() > 1, "{firsts:?}");
    }

    #[test]
    fn filters_done_and_blocked_are_reported_separately() {
        let (mut experiment, set) = fixture();
        experiment.conditions.get_mut("C").unwrap().requires = Some("MPW-WPX".into());
        experiment.mpw_project = None;
        let done = BTreeSet::from([TrialKey {
            task: "pr-1".into(),
            condition: "A".into(),
            replicate: 1,
        }]);
        let dir = Path::new("/d");
        let planned = plan(
            &context(&experiment, dir),
            &set,
            &done,
            &Filter {
                replicates: vec![1],
                tasks: vec!["pr-1".into()],
                ..Filter::default()
            },
        );
        let by = |condition: &str| {
            planned
                .iter()
                .find(|p| p.key.condition == condition)
                .unwrap()
        };
        assert!(by("A").done);
        assert_eq!(by("A").blocked, None);
        assert_eq!(
            by("B").blocked.as_deref(),
            Some("needs 'project' in the experiment file")
        );
        assert_eq!(by("C").blocked.as_deref(), Some("waiting for MPW-WPX"));
    }
}
