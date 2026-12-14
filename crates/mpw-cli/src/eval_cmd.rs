//! `mpw eval`: the evaluation harness (MPW-WP17).
//!
//! Only `run` starts an agent, and only when `--execute` names the experiment, so a stray
//! command or a pasted line cannot spend model quota. `learn` is the hook `run` calls to distil
//! lessons; it calls a model too, and refuses to without `--model`.

use crate::args::{usage, Args};
use crate::render::{line, output};
use mpw_core::llm::{CliProvider, HeadlessCliLlmClient};
use mpw_core::{MpwError, Result};
use mpw_eval::config::{self, Experiment};
use mpw_eval::contract_gaps;
use mpw_eval::contracts::{self, Contracts};
use mpw_eval::learning::{self, LearnRequest};
use mpw_eval::report::{self, Inputs};
use mpw_eval::run::{self, Filter};
use mpw_eval::taskset::{self, Split, Task, TaskSet};
use mpw_eval::trial::{self, Context};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const HELP: &str = "\
USAGE: mpw eval <COMMAND> --dir <data directory> [--json]

  init --repo <path> [--name <name>]    write experiment.json to fill in (model and effort
                                        stay empty on purpose: they are locked per run)
  build [--limit <n>]                   read the repository's merged PRs into taskset.json
  validate [--work <dir>]               replay each task without an agent: the owner's tests
                                        must fail on the parent commit and pass on the merge
  plan [--condition A,B] [--task <id,..>] [--replicate 1,2]
                                        list every trial, what is done and what is blocked
  run --execute <experiment name> [--max-trials <n>] [--condition ..] [--task ..]
      [--replicate ..] [--work <dir>]   START THE AGENT and spend quota; resumable
  report [--baseline A]                 rebuild report.md and summary.json from the raw data
  freeze                                freeze the interface contracts in contracts/<task>.md
  check-contracts                       list names the hidden tests use that a contract leaves out
                                        (one per task, written by the owner); afterwards a
                                        changed, added or missing contract stops the run

HOOKS of a learning condition (no --dir; `run` calls them from experiment.json):

  reset --baseline <mpw project> --project <dir>
                                        make <dir> a fresh copy of the project with no lesson
  learn --project <dir> --trial <raw/trial> --task <task> --model <id>
        [--provider claude|codex|agy] [--promoter-tier planner]
                                        CALLS A MODEL: distil lessons from a finished train
                                        trial; they become rules in <dir> only with
                                        --promoter-tier planner (held-out trials are refused)

Everything except `run` and `learn` is local and free. Conditions whose experiment entry
names a `requires` work package are listed as blocked and never run.";

pub fn run(items: &[String]) -> Result<String> {
    let Some((command, rest)) = items.split_first() else {
        return Ok(HELP.to_owned());
    };
    if matches!(command.as_str(), "help" | "--help" | "-h") {
        return Ok(HELP.to_owned());
    }
    let mut args = Args::parse(rest)?;
    if args.help {
        return Ok(HELP.to_owned());
    }
    match command.as_str() {
        "reset" => return reset(&mut args),
        "learn" => return learn(&mut args),
        _ => {}
    }
    let dir = PathBuf::from(args.require("dir")?);
    match command.as_str() {
        "init" => init(&mut args, &dir),
        "build" => build(&mut args, &dir),
        "validate" => validate(&mut args, &dir),
        "plan" => plan(&mut args, &dir),
        "run" => execute(&mut args, &dir),
        "report" => make_report(&mut args, &dir),
        "freeze" => freeze(&mut args, &dir),
        "check-contracts" => check_contracts(&mut args, &dir),
        other => Err(usage(format!(
            "unknown eval command '{other}'; run `mpw eval --help`"
        ))),
    }
}

fn list(value: Option<String>) -> Vec<String> {
    value
        .map(|text| {
            text.split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn filter(args: &mut Args) -> Result<Filter> {
    let replicates = list(args.take("replicate"))
        .iter()
        .map(|text| {
            text.parse()
                .map_err(|_| usage("--replicate takes whole numbers, for example 1,2"))
        })
        .collect::<Result<Vec<u32>>>()?;
    Ok(Filter {
        conditions: list(args.take("condition")),
        tasks: list(args.take("task")),
        replicates,
    })
}

fn work_dir(args: &mut Args, experiment: &Experiment) -> PathBuf {
    args.take("work").map_or_else(
        || std::env::temp_dir().join(format!("mpw-eval-work-{}", experiment.name)),
        PathBuf::from,
    )
}

fn mpw_binary() -> String {
    std::env::current_exe()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "mpw".to_owned())
}

fn context<'a>(
    experiment: &'a Experiment,
    data: &'a Path,
    work: &'a Path,
    contracts: Option<&'a Contracts>,
) -> Context<'a> {
    Context {
        experiment,
        data,
        work,
        mpw: mpw_binary(),
        contracts,
    }
}

fn reset(args: &mut Args) -> Result<String> {
    let baseline = PathBuf::from(args.require("baseline")?);
    let project = PathBuf::from(args.require("project")?);
    let json = args.json;
    args.positionals([])?;
    learning::reset(&baseline, &project)?;
    output(
        json,
        vec![format!(
            "{} is a fresh copy of {}, with no lesson",
            project.display(),
            baseline.display()
        )],
        json!({ "project": project, "baseline": baseline }),
    )
}

/// The distiller reads what an agent wrote, so it gets no settings of this machine and no
/// tool that changes anything or reaches the network.
const DISTILLER_ARGS: &[&str] = &[
    "--setting-sources",
    "project,local",
    "--strict-mcp-config",
    "--disable-slash-commands",
    "--disallowedTools",
    "Bash",
    "PowerShell",
    "Edit",
    "Write",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
    "Agent",
    "Task",
];

fn learn(args: &mut Args) -> Result<String> {
    let project = PathBuf::from(args.require("project")?);
    let trial_dir = PathBuf::from(args.require("trial")?);
    let task = args.require("task")?;
    let model = args.require("model")?;
    let provider = match args.take("provider") {
        None => CliProvider::Claude,
        Some(name) => {
            CliProvider::parse(&name).ok_or_else(|| usage(format!("unknown provider '{name}'")))?
        }
    };
    let promote = match args.take("promoter-tier").as_deref() {
        None => false,
        Some("planner") => true,
        Some(other) => {
            return Err(usage(format!(
                "--promoter-tier takes only 'planner', got '{other}': only a planner-class \
                 authority turns a lesson into a rule"
            )))
        }
    };
    let json = args.json;
    args.positionals([])?;
    let client = HeadlessCliLlmClient::new(provider)
        .with_working_dir(&trial_dir)
        .with_claude_args(DISTILLER_ARGS);
    let lessons = learning::learn(
        &client,
        &LearnRequest {
            project: &project,
            trial_dir: &trial_dir,
            task: &task,
            model: &model,
            promote,
        },
    )?;
    output(
        json,
        vec![format!(
            "distilled {} lesson candidate(s) from {}, {} added as rules; wrote {}",
            lessons.candidates.len(),
            line(&lessons.trial),
            lessons.promoted.len(),
            trial_dir.join(learning::LESSONS).display()
        )],
        serde_json::to_value(&lessons)
            .map_err(|err| MpwError::ContractViolation(err.to_string()))?,
    )
}

fn init(args: &mut Args, dir: &Path) -> Result<String> {
    let repo = PathBuf::from(args.require("repo")?);
    let name = args.take("name").unwrap_or_else(|| "pilot".to_owned());
    let json = args.json;
    args.positionals([])?;
    if dir.join(config::FILE).exists() {
        return Err(usage(format!(
            "{} already exists; edit it instead",
            dir.join(config::FILE).display()
        )));
    }
    let repo = repo.canonicalize().map_err(|err| {
        usage(format!(
            "--repo {} is not a directory: {err}",
            repo.display()
        ))
    })?;
    Experiment::template(&name, &repo).save(dir)?;
    let path = dir.join(config::FILE);
    output(
        json,
        vec![
            format!("wrote {}", path.display()),
            "Set model and effort, check the agent command, then run `mpw eval build`.".into(),
        ],
        json!({ "experiment": path }),
    )
}

fn build(args: &mut Args, dir: &Path) -> Result<String> {
    let limit = args.take_number("limit")?.map(|n| n as usize);
    let json = args.json;
    args.positionals([])?;
    let experiment = Experiment::load(dir)?;
    let set = taskset::build(&experiment, limit)?;
    set.save(dir)?;
    let count = |split| set.tasks.iter().filter(|task| task.split == split).count();
    let mut text = vec![format!(
        "{} tasks ({} train, {} held-out) from {}, {} PRs excluded; wrote {}",
        set.tasks.len(),
        count(Split::Train),
        count(Split::HeldOut),
        experiment.repo.display(),
        set.excluded.len(),
        dir.join(taskset::FILE).display()
    )];
    for excluded in &set.excluded {
        text.push(format!("  excluded #{}: {}", excluded.pr, excluded.reason));
    }
    if limit.is_none() && set.tasks.len() < 10 {
        text.push(format!(
            "note: the pilot calls for about 10 tasks and this repository gives {}",
            set.tasks.len()
        ));
    }
    output(json, text, serde_json::to_value(&set).unwrap_or_default())
}

fn load(dir: &Path) -> Result<(Experiment, TaskSet)> {
    Ok((Experiment::load(dir)?, TaskSet::load(dir)?))
}

fn validate(args: &mut Args, dir: &Path) -> Result<String> {
    let (experiment, mut set) = load(dir)?;
    let work = work_dir(args, &experiment);
    let json = args.json;
    args.positionals([])?;
    let mut text = Vec::new();
    trial::validate(&experiment, &mut set, dir, &work, &mut |message| {
        text.push(line(message));
    })?;
    set.save(dir)?;
    let invalid: Vec<&str> = set
        .tasks
        .iter()
        .filter(|task| task.validation.is_some_and(|v| !v.valid()))
        .map(|task| task.id.as_str())
        .collect();
    text.push(if invalid.is_empty() {
        "all tasks are usable".to_owned()
    } else {
        format!("not usable (dropped from runs): {}", invalid.join(", "))
    });
    output(json, text, json!({ "invalid": invalid }))
}

fn plan(args: &mut Args, dir: &Path) -> Result<String> {
    let (experiment, set) = load(dir)?;
    let filter = filter(args)?;
    let work = work_dir(args, &experiment);
    let json = args.json;
    args.positionals([])?;
    let contracts = contracts::load(dir)?;
    let ctx = context(&experiment, dir, &work, contracts.as_ref());
    let done = run::finished(&run::read_results(dir)?);
    let planned = run::plan(&ctx, &set, &done, &filter);
    let mut rows: BTreeMap<String, [usize; 3]> = BTreeMap::new();
    let mut reasons: BTreeMap<String, String> = BTreeMap::new();
    for item in &planned {
        let row = rows.entry(item.key.condition.clone()).or_default();
        if item.done {
            row[0] += 1;
        } else if let Some(reason) = &item.blocked {
            row[2] += 1;
            reasons
                .entry(item.key.condition.clone())
                .or_insert_with(|| reason.clone());
        } else {
            row[1] += 1;
        }
    }
    let mut text = vec![format!(
        "{} trials over {} tasks and {} replicates; model {}, effort {}",
        planned.len(),
        set.runnable().count(),
        experiment.replicates,
        experiment.model,
        experiment.effort
    )];
    text.push(contracts.as_ref().map_or_else(
        || "interface contracts: none (prompts carry the PR text only)".to_owned(),
        |frozen| {
            format!(
                "interface contracts: {} frozen (hash {})",
                frozen.texts.len(),
                frozen.hash()
            )
        },
    ));
    for (condition, [done, todo, blocked]) in &rows {
        let note = reasons
            .get(condition)
            .map_or_else(String::new, |reason| format!(" ({reason})"));
        text.push(format!(
            "  {condition}: {done} done, {todo} to run, {blocked} blocked{note}"
        ));
    }
    let value = json!({
        "trials": planned.iter().map(|item| json!({
            "trial": item.key.id(),
            "split": item.split.as_str(),
            "done": item.done,
            "blocked": item.blocked,
        })).collect::<Vec<_>>(),
    });
    output(json, text, value)
}

fn execute(args: &mut Args, dir: &Path) -> Result<String> {
    let confirm = args.require("execute")?;
    let max_trials = args.take_number("max-trials")?.map(|n| n as usize);
    let filter = filter(args)?;
    let (experiment, set) = load(dir)?;
    let work = work_dir(args, &experiment);
    let json = args.json;
    args.positionals([])?;
    if confirm != experiment.name {
        return Err(usage(format!(
            "this starts the agent and spends model quota; pass --execute {} to confirm",
            experiment.name
        )));
    }
    let contracts = contracts::load(dir)?;
    let meta = run::lock(&experiment, &set, dir, contracts.as_ref())?;
    let ctx = context(&experiment, dir, &work, contracts.as_ref());
    let mut text = vec![format!(
        "locked: model {}, effort {}, {}",
        meta.model,
        meta.effort,
        meta.cli_versions
            .iter()
            .map(|v| v.output.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    )];
    let summary = run::execute(&ctx, &set, &filter, max_trials, &mut |message| {
        eprintln!("{}", line(message));
    })?;
    text.push(format!(
        "ran {} trials ({} passed), {} already done, {} blocked, {} could not run",
        summary.ran, summary.passed, summary.skipped_done, summary.blocked, summary.setup_errors
    ));
    if let Some(reason) = &summary.stopped {
        text.push(reason.clone());
    }
    output(
        json,
        text,
        json!({
            "ran": summary.ran,
            "passed": summary.passed,
            "skipped_done": summary.skipped_done,
            "blocked": summary.blocked,
            "setup_errors": summary.setup_errors,
            "stopped": summary.stopped,
        }),
    )
}

fn freeze(args: &mut Args, dir: &Path) -> Result<String> {
    let json = args.json;
    args.positionals([])?;
    let set = TaskSet::load(dir)?;
    let lock = contracts::freeze(dir, &set)?;
    let hash = lock.hash();
    let mut text = vec![format!(
        "froze {} interface contracts in {} (hash {hash})",
        lock.files.len(),
        dir.join(contracts::LOCK).display()
    )];
    text.extend(
        lock.files
            .iter()
            .map(|(task, sha)| format!("  {task}: {sha}")),
    );
    output(json, text, json!({ "hash": hash, "files": lock.files }))
}

fn check_contracts(args: &mut Args, dir: &Path) -> Result<String> {
    let json = args.json;
    args.positionals([])?;
    let (experiment, set) = load(dir)?;
    let texts = contracts::read_drafts(dir)?;
    let tasks: Vec<&Task> = set.runnable().collect();
    let gaps = contract_gaps::check(&experiment.repo, &tasks, &texts)?;
    let without: Vec<&str> = tasks
        .iter()
        .filter(|task| !texts.contains_key(&task.id))
        .map(|task| task.id.as_str())
        .collect();
    let mut text = Vec::new();
    for gap in &gaps {
        if gap.missing.is_empty() {
            text.push(format!("{}: complete", gap.task));
        } else {
            text.push(format!(
                "{}: {} name(s) the hidden tests use are not in the contract: {}",
                gap.task,
                gap.missing.len(),
                gap.missing.join(", ")
            ));
        }
    }
    if !without.is_empty() {
        text.push(format!("no contract: {}", without.join(", ")));
    }
    text.push(
        "names are found by a heuristic; review each before adding it to a contract".to_owned(),
    );
    output(
        json,
        text,
        json!({ "gaps": gaps, "without_contract": without }),
    )
}

fn make_report(args: &mut Args, dir: &Path) -> Result<String> {
    let (experiment, set) = load(dir)?;
    let work = work_dir(args, &experiment);
    let baseline = args
        .take("baseline")
        .or_else(|| experiment.conditions.keys().next().cloned())
        .unwrap_or_default();
    let json = args.json;
    args.positionals([])?;
    if !experiment.conditions.contains_key(&baseline) {
        return Err(usage(format!("--baseline {baseline} is not a condition")));
    }
    let mut results = run::read_results(dir)?;
    run::fill_scores(dir, &set, &mut results);
    let bytes = std::fs::read(dir.join(run::RESULTS)).unwrap_or_default();
    let contracts = contracts::load(dir)?;
    let ctx = context(&experiment, dir, &work, contracts.as_ref());
    let (blocked, planned) = run::gaps(&ctx, &set);
    let meta = run::Meta::load(dir)?;
    let report = report::build(&Inputs {
        experiment: &experiment,
        set: &set,
        meta: meta.as_ref(),
        results: &results,
        results_bytes: &bytes,
        blocked: &blocked,
        planned: &planned,
        baseline: &baseline,
    });
    let text = report::render(&report);
    let write = |name: &str, content: String| {
        std::fs::write(dir.join(name), content)
            .map_err(|err| MpwError::Unavailable(format!("write {name}: {err}")))
    };
    write(report::REPORT, text)?;
    write(
        report::SUMMARY,
        serde_json::to_string_pretty(&report)
            .map_err(|err| MpwError::ContractViolation(err.to_string()))?
            + "\n",
    )?;
    output(
        json,
        vec![format!(
            "wrote {} and {} from {} trials",
            dir.join(report::REPORT).display(),
            dir.join(report::SUMMARY).display(),
            results.len()
        )],
        json!({ "report": dir.join(report::REPORT), "summary": dir.join(report::SUMMARY) }),
    )
}
