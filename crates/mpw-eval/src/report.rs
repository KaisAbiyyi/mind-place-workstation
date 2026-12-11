//! The pilot report, rebuilt from the raw data. Given the same `results.jsonl` the output is
//! byte for byte the same: no clock, no randomness beyond a fixed bootstrap seed.

use crate::config::Experiment;
use crate::run::Meta;
use crate::stats::{self, CurvePoint, Interval, McNemar, Wilcoxon};
use crate::taskset::{Split, Task, TaskSet};
use crate::trial::{Status, TrialKey, TrialResult};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write;

const BOOTSTRAP_SEED: u64 = 0x4D50_5745_5641_4C31;
const BOOTSTRAP_RESAMPLES: usize = 10_000;
const LEVEL: f64 = 0.95;
pub const REPORT: &str = "report.md";
pub const SUMMARY: &str = "summary.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    All,
    Train,
    HeldOut,
}

impl Scope {
    const fn label(self) -> &'static str {
        match self {
            Self::All => "all tasks",
            Self::Train => "train",
            Self::HeldOut => "held-out",
        }
    }

    fn includes(self, split: Split) -> bool {
        match self {
            Self::All => true,
            Self::Train => split == Split::Train,
            Self::HeldOut => split == Split::HeldOut,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Coverage {
    pub condition: String,
    pub description: String,
    pub blocked: Option<String>,
    pub planned: usize,
    pub trials: usize,
    pub passed: usize,
    pub failed: usize,
    pub timed_out: usize,
    pub setup_errors: usize,
    /// Tokens the agent spent in trials that did not count (a provider refusal mid-task still
    /// costs quota). Kept apart so the statistics stay clean and the spend stays visible.
    pub setup_error_tokens: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Metrics {
    pub condition: String,
    pub scope: Scope,
    pub trials: usize,
    pub pass_rate: Option<f64>,
    pub median_tokens: Option<f64>,
    pub median_duration_s: Option<f64>,
    pub median_cost_usd: Option<f64>,
    /// Mean share of the target tests that passed, over the trials that have one.
    pub mean_partial_score: Option<f64>,
    /// How many trials have a partial score.
    pub scored: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Paired {
    pub n: usize,
    pub median_baseline: Option<f64>,
    pub median_other: Option<f64>,
    pub wilcoxon: Wilcoxon,
    pub difference: Option<Interval>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Comparison {
    pub baseline: String,
    pub condition: String,
    pub scope: Scope,
    pub tasks: usize,
    pub mcnemar: McNemar,
    pub pass_rate_difference: Option<Interval>,
    pub tokens: Paired,
    pub duration_s: Paired,
    pub partial_score: Paired,
}

#[derive(Clone, Debug, Serialize)]
pub struct CurveRow {
    pub order: usize,
    pub task: String,
    pub split: Split,
    pub points: BTreeMap<String, CurvePoint>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub experiment: String,
    pub model: String,
    pub effort: String,
    pub cli_versions: Vec<(String, String)>,
    pub repo_head: String,
    pub seed: String,
    pub results_sha256: String,
    pub baseline: String,
    pub replicates: u32,
    pub train_tasks: usize,
    pub held_out_tasks: usize,
    pub excluded_tasks: usize,
    pub invalid_tasks: Vec<String>,
    pub coverage: Vec<Coverage>,
    pub metrics: Vec<Metrics>,
    pub comparisons: Vec<Comparison>,
    pub curve: Vec<CurveRow>,
}

#[derive(Default)]
struct Cell {
    trials: usize,
    passed: usize,
    tokens: Vec<f64>,
    durations: Vec<f64>,
    scores: Vec<f64>,
}

impl Cell {
    fn rate(&self) -> f64 {
        self.passed as f64 / self.trials as f64
    }

    /// The task counts as solved when more than half of the replicates passed.
    fn majority(&self) -> bool {
        self.passed * 2 > self.trials
    }
}

/// The last result of each trial that counts (a retried setup error never reaches here).
fn latest(results: &[TrialResult]) -> BTreeMap<TrialKey, &TrialResult> {
    let mut map = BTreeMap::new();
    for result in results.iter().filter(|result| result.status.counts()) {
        map.insert(result.key(), result);
    }
    map
}

fn cells<'a>(
    results: &BTreeMap<TrialKey, &'a TrialResult>,
) -> BTreeMap<(String, String), (Cell, Vec<&'a TrialResult>)> {
    let mut map: BTreeMap<(String, String), (Cell, Vec<&TrialResult>)> = BTreeMap::new();
    for result in results.values() {
        let entry = map
            .entry((result.task.clone(), result.condition.clone()))
            .or_default();
        entry.0.trials += 1;
        entry.0.passed += usize::from(result.passed);
        if let Some(tokens) = result.total_tokens {
            entry.0.tokens.push(tokens as f64);
        }
        entry.0.durations.push(result.duration_ms as f64 / 1000.0);
        if let Some(score) = result.partial_score() {
            entry.0.scores.push(score);
        }
        entry.1.push(result);
    }
    map
}

fn paired(
    tasks: &[&Task],
    cells: &BTreeMap<(String, String), (Cell, Vec<&TrialResult>)>,
    baseline: &str,
    other: &str,
    pick: impl Fn(&Cell) -> &Vec<f64>,
    seed: u64,
) -> Paired {
    let (mut base_values, mut other_values, mut differences) = (vec![], vec![], vec![]);
    for task in tasks {
        let (Some(a), Some(b)) = (
            cells.get(&(task.id.clone(), baseline.to_owned())),
            cells.get(&(task.id.clone(), other.to_owned())),
        ) else {
            continue;
        };
        let (Some(a), Some(b)) = (stats::median(pick(&a.0)), stats::median(pick(&b.0))) else {
            continue;
        };
        base_values.push(a);
        other_values.push(b);
        differences.push(b - a);
    }
    Paired {
        n: differences.len(),
        median_baseline: stats::median(&base_values),
        median_other: stats::median(&other_values),
        wilcoxon: stats::wilcoxon_signed_rank(&differences),
        difference: stats::bootstrap_mean(&differences, BOOTSTRAP_RESAMPLES, seed, LEVEL),
    }
}

/// Everything the report is built from.
pub struct Inputs<'a> {
    pub experiment: &'a Experiment,
    pub set: &'a TaskSet,
    pub meta: Option<&'a Meta>,
    pub results: &'a [TrialResult],
    /// The raw bytes of `results.jsonl`, hashed into the report.
    pub results_bytes: &'a [u8],
    /// Why a condition cannot run, by condition.
    pub blocked: &'a BTreeMap<String, String>,
    /// How many trials each condition has in the plan.
    pub planned: &'a BTreeMap<String, usize>,
    /// The condition everything else is compared with.
    pub baseline: &'a str,
}

pub fn build(inputs: &Inputs) -> Report {
    let Inputs {
        experiment,
        set,
        meta,
        results,
        results_bytes,
        blocked,
        planned,
        baseline,
    } = *inputs;
    let latest = latest(results);
    let cells = cells(&latest);
    let runnable: Vec<&Task> = set.runnable().collect();
    let names: Vec<&String> = experiment.conditions.keys().collect();

    let coverage = names
        .iter()
        .map(|name| {
            let own: Vec<&&TrialResult> = latest
                .values()
                .filter(|result| &result.condition == *name)
                .collect();
            let count = |status: Status| own.iter().filter(|r| r.status == status).count();
            Coverage {
                condition: (*name).clone(),
                description: experiment.conditions[*name].description.clone(),
                blocked: blocked.get(*name).cloned(),
                planned: planned.get(*name).copied().unwrap_or(0),
                trials: own.len(),
                passed: count(Status::Passed),
                failed: count(Status::Failed),
                timed_out: count(Status::AgentTimeout),
                setup_errors: results
                    .iter()
                    .filter(|r| &r.condition == *name && r.status == Status::SetupError)
                    .count(),
                setup_error_tokens: results
                    .iter()
                    .filter(|r| &r.condition == *name && r.status == Status::SetupError)
                    .filter_map(|r| r.total_tokens)
                    .sum(),
            }
        })
        .collect();

    let mut metrics = Vec::new();
    for name in &names {
        for scope in [Scope::All, Scope::Train, Scope::HeldOut] {
            let own: Vec<&&TrialResult> = latest
                .values()
                .filter(|r| &r.condition == *name && scope.includes(r.split))
                .collect();
            let collect = |value: &dyn Fn(&TrialResult) -> Option<f64>| -> Vec<f64> {
                own.iter().filter_map(|r| value(r)).collect()
            };
            metrics.push(Metrics {
                condition: (*name).clone(),
                scope,
                trials: own.len(),
                pass_rate: (!own.is_empty())
                    .then(|| own.iter().filter(|r| r.passed).count() as f64 / own.len() as f64),
                median_tokens: stats::median(&collect(&|r| r.total_tokens.map(|t| t as f64))),
                median_duration_s: stats::median(&collect(&|r| {
                    Some(r.duration_ms as f64 / 1000.0)
                })),
                median_cost_usd: stats::median(&collect(&|r| {
                    r.usage.as_ref().and_then(|u| u.reported_cost_usd)
                })),
                mean_partial_score: stats::mean(&collect(&TrialResult::partial_score)),
                scored: collect(&TrialResult::partial_score).len(),
            });
        }
    }

    let mut comparisons = Vec::new();
    for (index, other) in names
        .iter()
        .filter(|name| name.as_str() != baseline)
        .enumerate()
    {
        for scope in [Scope::All, Scope::HeldOut] {
            let tasks: Vec<&Task> = runnable
                .iter()
                .copied()
                .filter(|task| scope.includes(task.split))
                .filter(|task| {
                    cells.contains_key(&(task.id.clone(), baseline.to_owned()))
                        && cells.contains_key(&(task.id.clone(), (*other).clone()))
                })
                .collect();
            let (mut only_baseline, mut only_other) = (0, 0);
            let mut rate_differences = Vec::new();
            for task in &tasks {
                let a = &cells[&(task.id.clone(), baseline.to_owned())].0;
                let b = &cells[&(task.id.clone(), (*other).clone())].0;
                match (a.majority(), b.majority()) {
                    (true, false) => only_baseline += 1,
                    (false, true) => only_other += 1,
                    _ => {}
                }
                rate_differences.push(b.rate() - a.rate());
            }
            let seed = BOOTSTRAP_SEED.wrapping_add(index as u64 * 16 + scope as u64);
            comparisons.push(Comparison {
                baseline: baseline.to_owned(),
                condition: (*other).clone(),
                scope,
                tasks: tasks.len(),
                mcnemar: stats::mcnemar(only_baseline, only_other),
                pass_rate_difference: stats::bootstrap_mean(
                    &rate_differences,
                    BOOTSTRAP_RESAMPLES,
                    seed,
                    LEVEL,
                ),
                tokens: paired(&tasks, &cells, baseline, other, |c| &c.tokens, seed ^ 1),
                duration_s: paired(&tasks, &cells, baseline, other, |c| &c.durations, seed ^ 2),
                partial_score: paired(&tasks, &cells, baseline, other, |c| &c.scores, seed ^ 3),
            });
        }
    }

    let mut by_condition: BTreeMap<&str, Vec<(usize, bool)>> = BTreeMap::new();
    for result in latest.values() {
        by_condition
            .entry(result.condition.as_str())
            .or_default()
            .push((result.order, result.passed));
    }
    let curves: BTreeMap<&str, BTreeMap<usize, CurvePoint>> = by_condition
        .iter()
        .map(|(name, observations)| {
            let points = stats::learning_curve(observations)
                .into_iter()
                .map(|point| (point.position, point))
                .collect();
            (*name, points)
        })
        .collect();
    let curve = runnable
        .iter()
        .map(|task| CurveRow {
            order: task.order,
            task: task.id.clone(),
            split: task.split,
            points: curves
                .iter()
                .filter_map(|(name, points)| {
                    points
                        .get(&task.order)
                        .map(|p| ((*name).to_owned(), p.clone()))
                })
                .collect(),
        })
        .collect();

    Report {
        experiment: experiment.name.clone(),
        model: experiment.model.clone(),
        effort: experiment.effort.clone(),
        cli_versions: meta
            .map(|meta| {
                meta.cli_versions
                    .iter()
                    .map(|v| (v.command.clone(), v.output.clone()))
                    .collect()
            })
            .unwrap_or_default(),
        repo_head: set.repo_head.clone(),
        seed: set.seed.clone(),
        results_sha256: format!("{:x}", Sha256::digest(results_bytes)),
        baseline: baseline.to_owned(),
        replicates: experiment.replicates,
        train_tasks: runnable.iter().filter(|t| t.split == Split::Train).count(),
        held_out_tasks: runnable
            .iter()
            .filter(|t| t.split == Split::HeldOut)
            .count(),
        excluded_tasks: set.excluded.len(),
        invalid_tasks: set
            .tasks
            .iter()
            .filter(|task| task.validation.is_some_and(|v| !v.valid()))
            .map(|task| task.id.clone())
            .collect(),
        coverage,
        metrics,
        comparisons,
        curve,
    }
}

fn number(value: Option<f64>, digits: usize) -> String {
    value.map_or_else(|| "–".to_owned(), |value| format!("{value:.digits$}"))
}

fn interval(value: &Option<Interval>, digits: usize) -> String {
    value.as_ref().map_or_else(
        || "–".to_owned(),
        |i| {
            format!(
                "{:.digits$} [{:.digits$}, {:.digits$}]",
                i.mean, i.low, i.high
            )
        },
    )
}

/// The smallest two-sided p a Wilcoxon test on `n` untied pairs can reach.
fn smallest_wilcoxon_p(n: usize) -> f64 {
    if n == 0 {
        1.0
    } else if n > 40 {
        0.0
    } else {
        (2.0 / 2.0_f64.powi(n as i32)).min(1.0)
    }
}

pub fn render(report: &Report) -> String {
    let mut out = String::new();
    let w = &mut out;
    let _ = writeln!(w, "# Evaluation report · {}\n", report.experiment);
    let _ = writeln!(
        w,
        "Generated by `mpw eval report` from the raw data in this directory. The same data \
         always gives the same report.\n"
    );
    let _ = writeln!(w, "## Setup\n");
    let _ = writeln!(w, "| | |\n| --- | --- |");
    let _ = writeln!(w, "| Model (locked) | `{}` |", report.model);
    let _ = writeln!(w, "| Effort (locked) | `{}` |", report.effort);
    for (command, output) in &report.cli_versions {
        let _ = writeln!(w, "| `{command}` | `{output}` |");
    }
    let _ = writeln!(w, "| Source repository head | `{}` |", report.repo_head);
    let _ = writeln!(w, "| Replicates per cell | {} |", report.replicates);
    let _ = writeln!(w, "| Split seed | `{}` |", report.seed);
    let _ = writeln!(
        w,
        "| Tasks | {} train, {} held-out ({} PRs excluded as unusable) |",
        report.train_tasks, report.held_out_tasks, report.excluded_tasks
    );
    let _ = writeln!(w, "| Baseline condition | {} |", report.baseline);
    let _ = writeln!(
        w,
        "| `results.jsonl` SHA-256 | `{}` |",
        report.results_sha256
    );
    if !report.invalid_tasks.is_empty() {
        let _ = writeln!(
            w,
            "\nTasks dropped because the owner's tests did not fail before and pass after the \
             change: {}.",
            report.invalid_tasks.join(", ")
        );
    }

    let _ = writeln!(w, "\n## Coverage\n");
    let _ = writeln!(
        w,
        "| Condition | Status | Trials done / planned | Passed | Failed | Timed out | Setup errors |\n\
         | --- | --- | --- | --- | --- | --- | --- |"
    );
    for row in &report.coverage {
        let status = row
            .blocked
            .as_deref()
            .map_or_else(|| "ran".to_owned(), |reason| format!("blocked: {reason}"));
        let _ = writeln!(
            w,
            "| {} | {} | {} / {} | {} | {} | {} | {} |",
            row.condition,
            status,
            row.trials,
            row.planned,
            row.passed,
            row.failed,
            row.timed_out,
            row.setup_errors
        );
    }
    for row in &report.coverage {
        let _ = writeln!(w, "\n- **{}**: {}", row.condition, row.description);
    }
    let lost: Vec<String> = report
        .coverage
        .iter()
        .filter(|row| row.setup_error_tokens > 0)
        .map(|row| format!("{} {}", row.condition, row.setup_error_tokens))
        .collect();
    if !lost.is_empty() {
        let _ = writeln!(
            w,
            "\nTokens spent in setup errors (not in the statistics): {}.",
            lost.join(", ")
        );
    }

    let _ = writeln!(w, "\n## Per condition\n");
    let _ = writeln!(
        w,
        "Pass rate is first-attempt: each trial is one attempt, judged by the owner's tests. \
         Tokens count input, cache read, cache write and output. The partial score is the \
         share of the task's target tests (those that fail before the PR and pass after it) \
         that passed, averaged over the trials that have one.\n"
    );
    let _ = writeln!(
        w,
        "| Condition | Scope | Trials | Pass rate | Mean partial score (trials) | Median tokens | Median duration (s) | Median cost (USD) |\n\
         | --- | --- | --- | --- | --- | --- | --- | --- |"
    );
    for row in &report.metrics {
        let _ = writeln!(
            w,
            "| {} | {} | {} | {} | {} ({}) | {} | {} | {} |",
            row.condition,
            row.scope.label(),
            row.trials,
            number(row.pass_rate, 3),
            number(row.mean_partial_score, 3),
            row.scored,
            number(row.median_tokens, 0),
            number(row.median_duration_s, 1),
            number(row.median_cost_usd, 4)
        );
    }

    let _ = writeln!(w, "\n## Paired comparison with {}\n", report.baseline);
    if report.comparisons.iter().all(|c| c.tasks == 0) {
        let _ = writeln!(
            w,
            "No task has results for both a condition and the baseline yet."
        );
    } else {
        let _ = writeln!(
            w,
            "A task counts as solved when more than half of its replicates passed (McNemar). \
             Differences are condition minus baseline; brackets are 95% bootstrap intervals \
             ({BOOTSTRAP_RESAMPLES} resamples over tasks).\n"
        );
        let _ = writeln!(
            w,
            "| Condition | Scope | Tasks | McNemar only-{b} / only-other | McNemar p | Pass-rate difference | \
             Tokens: median {b} → other | Wilcoxon p (tokens) | Token difference | \
             Duration: median {b} → other (s) | Wilcoxon p (duration) |\n\
             | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
            b = report.baseline
        );
        for row in &report.comparisons {
            let _ = writeln!(
                w,
                "| {} | {} | {} | {} / {} | {:.4} | {} | {} → {} | {:.4} | {} | {} → {} | {:.4} |",
                row.condition,
                row.scope.label(),
                row.tasks,
                row.mcnemar.only_first,
                row.mcnemar.only_second,
                row.mcnemar.p_value,
                interval(&row.pass_rate_difference, 3),
                number(row.tokens.median_baseline, 0),
                number(row.tokens.median_other, 0),
                row.tokens.wilcoxon.p_value,
                interval(&row.tokens.difference, 0),
                number(row.duration_s.median_baseline, 1),
                number(row.duration_s.median_other, 1),
                row.duration_s.wilcoxon.p_value
            );
        }
        let _ = writeln!(
            w,
            "\nPartial score per task (median over replicates), paired:\n\n\
             | Condition | Scope | Tasks | Median {b} → other | Wilcoxon p | Mean difference |\n\
             | --- | --- | --- | --- | --- | --- |",
            b = report.baseline
        );
        for row in &report.comparisons {
            let _ = writeln!(
                w,
                "| {} | {} | {} | {} → {} | {:.4} | {} |",
                row.condition,
                row.scope.label(),
                row.partial_score.n,
                number(row.partial_score.median_baseline, 3),
                number(row.partial_score.median_other, 3),
                row.partial_score.wilcoxon.p_value,
                interval(&row.partial_score.difference, 3)
            );
        }
        let most = report
            .comparisons
            .iter()
            .map(|c| c.tokens.n)
            .max()
            .unwrap_or(0);
        let _ = writeln!(
            w,
            "\nWith {most} paired tasks the smallest p a Wilcoxon test can give is {:.4}.",
            smallest_wilcoxon_p(most)
        );
    }

    let _ = writeln!(w, "\n## Learning curve\n");
    let _ = writeln!(
        w,
        "Tasks in the order the PRs were merged. Each cell is the share of trials that passed \
         at that task, with the running share up to and including it in brackets. Lessons are \
         only ever learned from train tasks.\n"
    );
    let conditions: Vec<&String> = report
        .coverage
        .iter()
        .filter(|row| row.trials > 0)
        .map(|row| &row.condition)
        .collect();
    if conditions.is_empty() {
        let _ = writeln!(w, "No trials have run yet.");
    } else {
        let _ = write!(w, "| # | Task | Split |");
        for name in &conditions {
            let _ = write!(w, " {name} |");
        }
        let _ = write!(w, "\n| --- | --- | --- |");
        for _ in &conditions {
            let _ = write!(w, " --- |");
        }
        let _ = writeln!(w);
        for row in &report.curve {
            let _ = write!(
                w,
                "| {} | {} | {} |",
                row.order,
                row.task,
                row.split.as_str()
            );
            for name in &conditions {
                match row.points.get(*name) {
                    Some(point) => {
                        let _ = write!(w, " {:.2} ({:.2}) |", point.rate, point.cumulative);
                    }
                    None => {
                        let _ = write!(w, " – |");
                    }
                }
            }
            let _ = writeln!(w);
        }
    }

    let _ = writeln!(w, "\n## How to read this\n");
    let _ = writeln!(
        w,
        "- This is a pilot. With so few tasks the intervals are wide and a p-value near 0.05 \
         settles nothing; the point is to prove the method runs end to end and to size the \
         full experiment.\n\
         - Conditions marked blocked have no results. Nothing here says how they would have \
         done.\n\
         - Failed and timed-out trials stay in the token and duration figures: a condition that \
         is cheap because it gives up early should not look better.\n\
         - Reproduce with `mpw eval report --dir <this directory>`; the raw agent output of every \
         trial is under `raw/`."
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::taskset::SCHEMA;
    use mpw_core::ledger::{Tokens, Usage};

    fn experiment() -> Experiment {
        let mut experiment = Experiment::template("demo", std::path::Path::new("/r"));
        experiment.model = "m".into();
        experiment.effort = "e".into();
        experiment
            .conditions
            .retain(|name, _| name == "A" || name == "B");
        experiment
    }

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

    fn result(
        task: &Task,
        condition: &str,
        replicate: u32,
        passed: bool,
        tokens: u64,
    ) -> TrialResult {
        TrialResult {
            schema: 1,
            trial: format!("{}.{condition}.r{replicate}", task.id),
            task: task.id.clone(),
            condition: condition.into(),
            replicate,
            split: task.split,
            order: task.order,
            status: if passed {
                Status::Passed
            } else {
                Status::Failed
            },
            passed,
            model: "m".into(),
            effort: "e".into(),
            prompt_sha256: String::new(),
            contract_sha256: None,
            context_sha256: String::new(),
            agent_exit: Some(0),
            duration_ms: 1000 * tokens / 100,
            usage: Some(Usage {
                tokens: Some(Tokens {
                    input_tokens: tokens,
                    ..Tokens::default()
                }),
                ..Usage::default()
            }),
            total_tokens: Some(tokens),
            oracle: vec![],
            change: String::new(),
            note: None,
            api_error: None,
            targets_passed: None,
            targets_total: None,
            finished_at: 0,
        }
    }

    fn fixture() -> (Experiment, TaskSet, Vec<TrialResult>) {
        let experiment = experiment();
        let tasks: Vec<Task> = (1..=8)
            .map(|n| {
                task(
                    n,
                    if n % 4 == 0 {
                        Split::HeldOut
                    } else {
                        Split::Train
                    },
                )
            })
            .collect();
        let mut results = Vec::new();
        for task in &tasks {
            for replicate in 1..=3 {
                // A solves the first half; B also solves the rest and uses fewer tokens.
                results.push(result(
                    task,
                    "A",
                    replicate,
                    task.order <= 4,
                    1000 + task.order as u64 * 10,
                ));
                results.push(result(
                    task,
                    "B",
                    replicate,
                    true,
                    800 + task.order as u64 * 10,
                ));
            }
        }
        let set = TaskSet {
            schema: SCHEMA,
            repo_head: "head".into(),
            branch: "main".into(),
            seed: "s".into(),
            held_out_percent: 30,
            tasks,
            excluded: vec![],
        };
        (experiment, set, results)
    }

    fn report_of(experiment: &Experiment, set: &TaskSet, results: &[TrialResult]) -> Report {
        build(&Inputs {
            experiment,
            set,
            meta: None,
            results,
            results_bytes: b"bytes",
            blocked: &BTreeMap::new(),
            planned: &BTreeMap::from([("A".to_owned(), 24), ("B".to_owned(), 24)]),
            baseline: "A",
        })
    }

    #[test]
    fn compares_conditions_pairwise_against_the_baseline() {
        let (experiment, set, results) = fixture();
        let report = report_of(&experiment, &set, &results);
        let all = report
            .comparisons
            .iter()
            .find(|c| c.scope == Scope::All)
            .unwrap();
        assert_eq!((all.condition.as_str(), all.tasks), ("B", 8));
        // B solves four tasks A does not and loses none.
        assert_eq!((all.mcnemar.only_first, all.mcnemar.only_second), (0, 4));
        assert!((all.mcnemar.p_value - 0.125).abs() < 1e-12);
        let rate = all.pass_rate_difference.as_ref().unwrap();
        assert!((rate.mean - 0.5).abs() < 1e-12);
        assert_eq!(all.tokens.n, 8);
        assert!(all.tokens.difference.as_ref().unwrap().mean < 0.0);
        let held = report
            .comparisons
            .iter()
            .find(|c| c.scope == Scope::HeldOut)
            .unwrap();
        assert_eq!(held.tasks, 2);
    }

    #[test]
    fn per_condition_metrics_split_train_and_held_out() {
        let (experiment, set, results) = fixture();
        let report = report_of(&experiment, &set, &results);
        let metric = |condition: &str, scope| {
            report
                .metrics
                .iter()
                .find(|m| m.condition == condition && m.scope == scope)
                .unwrap()
        };
        assert_eq!(metric("A", Scope::All).trials, 24);
        assert_eq!(metric("A", Scope::HeldOut).trials, 6);
        assert_eq!(metric("B", Scope::All).pass_rate, Some(1.0));
        assert!((metric("A", Scope::All).pass_rate.unwrap() - 0.5).abs() < 1e-12);
    }

    #[test]
    fn the_partial_score_is_averaged_and_compared_per_task() {
        let (experiment, set, mut results) = fixture();
        // Without targets nothing is scored.
        let before = report_of(&experiment, &set, &results);
        assert_eq!(before.metrics[0].scored, 0);
        assert_eq!(before.metrics[0].mean_partial_score, None);
        for result in &mut results {
            result.targets_total = Some(4);
            result.targets_passed = Some(if result.condition == "A" { 1 } else { 3 });
        }
        let report = report_of(&experiment, &set, &results);
        let all_a = report
            .metrics
            .iter()
            .find(|m| m.condition == "A" && m.scope == Scope::All)
            .unwrap();
        assert_eq!((all_a.scored, all_a.mean_partial_score), (24, Some(0.25)));
        let compared = report
            .comparisons
            .iter()
            .find(|c| c.condition == "B" && c.scope == Scope::All)
            .unwrap();
        assert_eq!(compared.partial_score.median_baseline, Some(0.25));
        assert_eq!(compared.partial_score.median_other, Some(0.75));
        assert!(render(&report).contains("| A | all tasks | 24 | "));
        assert!(render(&report).contains("0.250 → 0.750"));
    }

    #[test]
    fn setup_errors_are_counted_but_never_enter_the_statistics() {
        let (experiment, set, mut results) = fixture();
        let task = &set.tasks[0];
        let mut broken = result(task, "A", 1, false, 777);
        broken.status = Status::SetupError;
        results.push(broken);
        let report = report_of(&experiment, &set, &results);
        let coverage = report.coverage.iter().find(|c| c.condition == "A").unwrap();
        assert_eq!((coverage.trials, coverage.setup_errors), (24, 1));
        // The tokens are not in the statistics, but the spend is still reported.
        assert_eq!(coverage.setup_error_tokens, 777);
        assert!(render(&report)
            .contains("Tokens spent in setup errors (not in the statistics): A 777."));
    }

    #[test]
    fn a_retried_trial_replaces_its_setup_error() {
        let (experiment, set, mut results) = fixture();
        let task = set.tasks[0].clone();
        results.retain(|r| !(r.task == task.id && r.condition == "A" && r.replicate == 1));
        let mut broken = result(&task, "A", 1, false, 1);
        broken.status = Status::SetupError;
        results.push(broken);
        results.push(result(&task, "A", 1, true, 1000));
        let report = report_of(&experiment, &set, &results);
        let coverage = report.coverage.iter().find(|c| c.condition == "A").unwrap();
        assert_eq!(coverage.trials, 24);
    }

    #[test]
    fn markdown_is_deterministic_and_lists_blocked_conditions() {
        let (experiment, set, results) = fixture();
        let blocked = BTreeMap::from([("C".to_owned(), "waiting for MPW-WPX".to_owned())]);
        let build_text = || {
            render(&build(&Inputs {
                experiment: &experiment,
                set: &set,
                meta: None,
                results: &results,
                results_bytes: b"bytes",
                blocked: &blocked,
                planned: &BTreeMap::new(),
                baseline: "A",
            }))
        };
        let text = build_text();
        assert_eq!(text, build_text());
        assert!(text.contains("# Evaluation report · demo"));
        assert!(text.contains("## Learning curve"));
        assert!(text.contains("| 1 | pr-1 | train |"));
        assert!(text.contains("smallest p a Wilcoxon test can give is 0.0078"));
        assert!(!text.contains("NaN"));
    }

    #[test]
    fn an_empty_run_still_renders() {
        let (experiment, set, _) = fixture();
        let text = render(&report_of(&experiment, &set, &[]));
        assert!(text.contains("No task has results for both"));
        assert!(text.contains("No trials have run yet."));
    }
}
