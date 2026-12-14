//! The whole harness against a throwaway git repository. The "agent" is `git apply` of a
//! prepared patch and the owner's test is a `git grep`, so no model and no build tool is needed
//! and nothing here costs quota.

use mpw_eval::agent_error::ApiErrorKind;
use mpw_eval::config::{Condition, Experiment, OracleRule};
use mpw_eval::proc::git;
use mpw_eval::report::{self, Inputs, Scope};
use mpw_eval::run::{self, Filter};
use mpw_eval::taskset::{self, Split, TaskSet};
use mpw_eval::trial::{Context, Status};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct Fixture {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    data: PathBuf,
    work: PathBuf,
    patches: PathBuf,
}

fn commit(repo: &Path, subject: &str, files: &[(&str, &str)]) {
    for (path, text) in files {
        let file = repo.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    git(repo, &["add", "--all"]).unwrap();
    git(repo, &["commit", "-q", "-m", subject]).unwrap();
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]).unwrap();
    git(&repo, &["config", "user.name", "Owner"]).unwrap();
    git(&repo, &["config", "user.email", "owner@example.invalid"]).unwrap();
    git(&repo, &["config", "core.autocrlf", "false"]).unwrap();
    commit(
        &repo,
        "init",
        &[
            ("src/a.rs", "todo\n"),
            ("src/b.rs", "todo\n"),
            ("docs/readme.md", "x\n"),
            ("CLAUDE.md", "@AGENTS.md\n"),
            ("AGENTS.md", "static rules\n"),
            (".claude/rules/style.md", "static style rule\n"),
        ],
    );
    commit(
        &repo,
        "Add a (#2)\n\nMake a say SOLVED-a.",
        &[("src/a.rs", "SOLVED-a\n"), ("tests/a.pat", "SOLVED-a\n")],
    );
    commit(
        &repo,
        "Add b (#3)\n\nMake b say SOLVED-b.\n\nCo-Authored-By: Someone <s@example.invalid>",
        &[("src/b.rs", "SOLVED-b\n"), ("tests/b.pat", "SOLVED-b\n")],
    );
    commit(&repo, "Docs only (#4)", &[("docs/readme.md", "y\n")]);
    commit(&repo, "Tests only (#5)", &[("tests/c.pat", "SOLVED-c\n")]);
    commit(&repo, "No pull request here", &[("docs/readme.md", "z\n")]);

    // The patches the pretend agent applies: the source half of each PR, per condition.
    let patches = dir.path().join("patches");
    std::fs::create_dir_all(&patches).unwrap();
    let shas = git(
        &repo,
        &["log", "--first-parent", "--reverse", "--format=%H"],
    )
    .unwrap();
    let shas: Vec<&str> = shas.lines().collect();
    for (name, parent, merge) in [("pr-2", shas[0], shas[1]), ("pr-3", shas[1], shas[2])] {
        let patch = git(&repo, &["diff", parent, merge, "--", "src"]).unwrap();
        std::fs::write(patches.join(format!("A-{name}.patch")), &patch).unwrap();
        std::fs::write(patches.join(format!("B-{name}.patch")), &patch).unwrap();
        std::fs::write(patches.join(format!("L-{name}.patch")), &patch).unwrap();
    }
    // A has no patch for pr-3, so A fails there.
    std::fs::remove_file(patches.join("A-pr-3.patch")).unwrap();
    std::fs::write(
        patches.join("context.patch"),
        "diff --git a/CONTEXT.md b/CONTEXT.md\nnew file mode 100644\n--- /dev/null\n+++ b/CONTEXT.md\n@@ -0,0 +1 @@\n+rules\n",
    )
    .unwrap();

    Fixture {
        data: dir.path().join("data"),
        work: dir.path().join("work"),
        patches,
        repo,
        _dir: dir,
    }
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn experiment(fixture: &Fixture) -> Experiment {
    let mut experiment = Experiment::template("e2e", &fixture.repo);
    experiment.model = "model-x".into();
    experiment.effort = "high".into();
    experiment.replicates = 2;
    let patches = fixture.patches.to_string_lossy().into_owned();
    experiment.agent = argv(&[
        "git",
        "apply",
        &format!("{patches}/{{condition}}-{{task_id}}.patch"),
    ]);
    experiment.cli_versions = vec![argv(&["git", "--version"])];
    experiment.oracles = vec![OracleRule {
        prefix: "tests/".into(),
        argv: argv(&["git", "grep", "-q", "-F", "-f", "{file}", "--", "src"]),
    }];
    let learn = Condition {
        description: "learns".into(),
        learn: vec![argv(&[
            "git",
            "init",
            "-q",
            "{result_dir}/learned-{task_id}",
        ])],
        ..Condition::default()
    };
    experiment.conditions = BTreeMap::from([
        (
            "A".to_owned(),
            Condition {
                description: "static".into(),
                ..Condition::default()
            },
        ),
        (
            "B".to_owned(),
            Condition {
                description: "compiled".into(),
                prepare: vec![argv(&["git", "apply", &format!("{patches}/context.patch")])],
                ..Condition::default()
            },
        ),
        ("L".to_owned(), learn),
        (
            "W".to_owned(),
            Condition {
                description: "waits".into(),
                requires: Some("MPW-WPX".into()),
                ..Condition::default()
            },
        ),
    ]);
    experiment.validate().unwrap();
    experiment
}

fn context<'a>(experiment: &'a Experiment, fixture: &'a Fixture) -> Context<'a> {
    Context {
        experiment,
        data: &fixture.data,
        work: &fixture.work,
        mpw: "mpw".into(),
        contracts: None,
    }
}

fn worktrees(repo: &Path) -> usize {
    git(repo, &["worktree", "list"]).unwrap().lines().count()
}

#[test]
fn builds_validates_runs_resumes_and_reports() {
    let fixture = fixture();
    let experiment = experiment(&fixture);

    // Task set: only the two PRs with both a test and a source change.
    let mut set = taskset::build(&experiment, None).unwrap();
    let ids: Vec<&str> = set.tasks.iter().map(|task| task.id.as_str()).collect();
    assert_eq!(ids, ["pr-2", "pr-3"]);
    let reasons: Vec<(u64, &str)> = set
        .excluded
        .iter()
        .map(|e| (e.pr, e.reason.as_str()))
        .collect();
    assert_eq!(
        reasons,
        [
            (4, "no separate test file changed"),
            (5, "no source file changed")
        ]
    );
    let first = &set.tasks[0];
    assert_eq!(first.statement, "Add a\n\nMake a say SOLVED-a.");
    assert_eq!(first.test_files, ["tests/a.pat"]);
    assert_eq!(first.source_files, ["src/a.rs"]);
    assert_eq!(
        first.oracle,
        [argv(&[
            "git",
            "grep",
            "-q",
            "-F",
            "-f",
            "tests/a.pat",
            "--",
            "src"
        ])]
    );
    assert!(!set.tasks[1].statement.contains("Co-Authored-By"));
    assert_eq!(set.tasks[0].order, 1);
    assert!(set.tasks.iter().any(|t| t.split == Split::Train));
    assert!(set.tasks.iter().any(|t| t.split == Split::HeldOut));
    // The split does not move when the set is rebuilt.
    assert_eq!(taskset::build(&experiment, None).unwrap(), set);
    // `limit` keeps the most recent task.
    let recent = taskset::build(&experiment, Some(1)).unwrap();
    assert_eq!(recent.tasks.len(), 1);
    assert_eq!(
        (recent.tasks[0].id.as_str(), recent.tasks[0].order),
        ("pr-3", 1)
    );

    // Validation proves the tests fail before and pass after.
    let mut progress = Vec::new();
    mpw_eval::trial::validate(
        &experiment,
        &mut set,
        &fixture.data,
        &fixture.work,
        &mut |line| {
            progress.push(line.to_owned());
        },
    )
    .unwrap();
    assert!(
        set.tasks
            .iter()
            .all(|t| t.validation.is_some_and(|v| v.valid())),
        "{progress:?}"
    );
    set.save(&fixture.data).unwrap();
    assert_eq!(TaskSet::load(&fixture.data).unwrap(), set);
    assert_eq!(
        worktrees(&fixture.repo),
        1,
        "validation left a worktree behind"
    );

    // Run.
    let ctx = context(&experiment, &fixture);
    let meta = run::lock(&experiment, &set, &fixture.data, None).unwrap();
    assert_eq!(meta.model, "model-x");
    assert!(meta.cli_versions[0].output.starts_with("git version"));
    let mut log = Vec::new();
    let summary = run::execute(&ctx, &set, &Filter::default(), None, &mut |line| {
        log.push(line.to_owned());
    })
    .unwrap();
    // 2 tasks x 3 runnable conditions x 2 replicates; W is blocked (2 x 2 trials).
    assert_eq!(summary.ran, 12, "{log:?}");
    assert_eq!(summary.blocked, 4);
    assert_eq!(summary.setup_errors, 0, "{log:?}");
    assert_eq!(
        worktrees(&fixture.repo),
        1,
        "a trial left a worktree behind"
    );

    let results = run::read_results(&fixture.data).unwrap();
    assert_eq!(results.len(), 12);
    let outcome = |task: &str, condition: &str| -> Vec<Status> {
        results
            .iter()
            .filter(|r| r.task == task && r.condition == condition)
            .map(|r| r.status)
            .collect()
    };
    assert_eq!(outcome("pr-2", "A"), [Status::Passed, Status::Passed]);
    assert_eq!(outcome("pr-3", "A"), [Status::Failed, Status::Failed]);
    assert_eq!(outcome("pr-3", "B"), [Status::Passed, Status::Passed]);
    assert!(results
        .iter()
        .all(|r| r.model == "model-x" && r.effort == "high"));
    assert!(results.iter().all(|r| r.prompt_sha256.len() == 64));
    // A and B get the same prompt; only B's worktree carries a context file.
    let hash = |task: &str, condition: &str| {
        results
            .iter()
            .find(|r| r.task == task && r.condition == condition)
            .unwrap()
    };
    assert_eq!(
        hash("pr-2", "A").prompt_sha256,
        hash("pr-2", "B").prompt_sha256
    );
    assert_ne!(
        hash("pr-2", "A").context_sha256,
        hash("pr-2", "B").context_sha256
    );
    assert_eq!(
        hash("pr-2", "B").context_sha256,
        hash("pr-3", "B").context_sha256
    );
    assert!(hash("pr-2", "A").change.contains("1 file changed"));
    assert!(fixture.data.join("raw/pr-2.A.r1/prompt.md").exists());
    assert!(fixture.data.join("raw/pr-2.A.r1/agent.out").exists());
    // The whole change is kept, so a result can be checked again later.
    let patch = std::fs::read_to_string(fixture.data.join("raw/pr-2.A.r1/change.patch")).unwrap();
    assert!(patch.starts_with("diff --git"), "{patch}");

    // Only train trials teach; held-out trials never do.
    for task in &set.tasks {
        let learned = fixture
            .data
            .join(format!("raw/hooks-L/learned-{}", task.id))
            .exists();
        assert_eq!(learned, task.split == Split::Train, "{}", task.id);
    }

    // Running again repeats nothing.
    let again = run::execute(&ctx, &set, &Filter::default(), None, &mut |_| {}).unwrap();
    assert_eq!((again.ran, again.skipped_done), (0, 12));

    // The locked setting cannot change midway.
    let mut other = experiment.clone();
    other.effort = "low".into();
    let err = run::lock(&other, &set, &fixture.data, None).unwrap_err();
    assert!(
        err.to_string()
            .contains("model 'model-x' and effort 'high'"),
        "{err}"
    );

    // Report.
    let (blocked, planned) = run::gaps(&ctx, &set);
    assert_eq!(blocked["W"], "waiting for MPW-WPX");
    let bytes = std::fs::read(fixture.data.join(run::RESULTS)).unwrap();
    let build = || {
        report::build(&Inputs {
            experiment: &experiment,
            set: &set,
            meta: Some(&meta),
            results: &results,
            results_bytes: &bytes,
            blocked: &blocked,
            planned: &planned,
            baseline: "A",
        })
    };
    let report = build();
    let comparison = report
        .comparisons
        .iter()
        .find(|c| c.condition == "B" && c.scope == Scope::All)
        .unwrap();
    assert_eq!(comparison.tasks, 2);
    assert_eq!(
        (
            comparison.mcnemar.only_first,
            comparison.mcnemar.only_second
        ),
        (0, 1)
    );
    let a = report
        .metrics
        .iter()
        .find(|m| m.condition == "A" && m.scope == Scope::All)
        .unwrap();
    assert_eq!(a.pass_rate, Some(0.5));
    let text = report::render(&report);
    assert_eq!(text, report::render(&build()));
    assert!(text.contains("blocked: waiting for MPW-WPX"));
    assert!(text.contains("`git --version`"));
}

#[test]
fn max_trials_stops_early_and_a_later_run_continues() {
    let fixture = fixture();
    let experiment = experiment(&fixture);
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        conditions: vec!["A".into(), "B".into()],
        ..Filter::default()
    };
    let first = run::execute(&ctx, &set, &filter, Some(3), &mut |_| {}).unwrap();
    assert_eq!(first.ran, 3);
    let second = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert_eq!((second.ran, second.skipped_done), (5, 3));
    assert_eq!(run::read_results(&fixture.data).unwrap().len(), 8);
}

#[test]
fn a_broken_trial_is_a_setup_error_not_a_crash_and_is_retried() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    experiment.conditions.get_mut("B").unwrap().prepare =
        vec![argv(&["git", "apply", "/no/such/patch"])];
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        conditions: vec!["B".into()],
        replicates: vec![1],
        ..Filter::default()
    };
    let summary = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert_eq!((summary.ran, summary.setup_errors), (2, 2));
    let results = run::read_results(&fixture.data).unwrap();
    assert!(results
        .iter()
        .all(|r| r.status == Status::SetupError && !r.passed));
    assert!(results[0]
        .note
        .as_deref()
        .unwrap()
        .contains("prepare step 0"));
    assert_eq!(worktrees(&fixture.repo), 1);
    // Not counted as done: the next run tries again.
    let retry = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert_eq!(retry.ran, 2);
}

#[test]
fn a_test_the_agent_tampered_with_is_overwritten_before_judging() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    // The agent "solves" the task by writing its own, weaker version of the test.
    let tamper = fixture.patches.join("tamper.patch");
    std::fs::write(
        &tamper,
        "diff --git a/tests/a.pat b/tests/a.pat\nnew file mode 100644\n--- /dev/null\n+++ b/tests/a.pat\n@@ -0,0 +1 @@\n+todo\n",
    )
    .unwrap();
    experiment.agent = argv(&["git", "apply", &tamper.to_string_lossy()]);
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        conditions: vec!["A".into()],
        tasks: vec!["pr-2".into()],
        replicates: vec![1],
    };
    run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    let results = run::read_results(&fixture.data).unwrap();
    assert_eq!(results[0].status, Status::Failed);
    // The agent did write the weaker test; the harness judged against the owner's.
    assert!(
        results[0].change.contains("1 file changed"),
        "{:?}",
        results[0].change
    );
}

/// Stores `text` in the fixture repository and returns an agent command that prints it, so a
/// test can play back what a real CLI wrote without a model.
fn printing_agent(fixture: &Fixture, text: &str) -> Vec<String> {
    let file = fixture.patches.join("agent-output.json");
    std::fs::write(&file, text).unwrap();
    let blob = git(
        &fixture.repo,
        &["hash-object", "-w", &file.to_string_lossy()],
    )
    .unwrap();
    let repo = fixture.repo.to_string_lossy().into_owned();
    argv(&["git", "-C", &repo, "cat-file", "-p", blob.trim()])
}

const USAGE_LIMIT: &str = r#"{"type":"result","subtype":"success","is_error":true,"terminal_reason":"api_error","api_error_status":429,"api_error_type":"rate_limit_error","api_error":"usage_limit_reached","num_turns":26,"result":"You've hit your 5-hour limit · resets 9:10pm (Asia/Jakarta)","usage":{"input_tokens":48,"cache_creation_input_tokens":100,"cache_read_input_tokens":2000,"output_tokens":500}}"#;

#[test]
fn a_usage_limit_is_a_setup_error_that_stops_the_run_and_keeps_its_tokens() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    experiment.agent = printing_agent(&fixture, USAGE_LIMIT);
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        conditions: vec!["A".into(), "B".into()],
        ..Filter::default()
    };
    let mut log = Vec::new();
    let summary = run::execute(&ctx, &set, &filter, None, &mut |line| {
        log.push(line.to_owned());
    })
    .unwrap();
    // One trial ran into the limit; none of the seven others was started.
    assert_eq!((summary.ran, summary.setup_errors), (1, 1), "{log:?}");
    let stopped = summary.stopped.expect("the run says why it stopped");
    assert!(stopped.contains("usage limit"), "{stopped}");
    assert!(stopped.contains("9:10pm (Asia/Jakarta)"), "{stopped}");
    assert_eq!(worktrees(&fixture.repo), 1);

    let results = run::read_results(&fixture.data).unwrap();
    assert_eq!(results.len(), 1);
    let first = &results[0];
    assert_eq!(first.status, Status::SetupError);
    assert!(!first.passed);
    // The oracle never ran: nothing was measured.
    assert!(first.oracle.is_empty());
    let error = first.api_error.as_ref().unwrap();
    assert_eq!(error.kind, ApiErrorKind::UsageLimit);
    assert_eq!(error.status, Some(429));
    assert!(first
        .note
        .as_deref()
        .unwrap()
        .contains("usage_limit_reached"));
    // The quota the agent spent before the refusal is still on record.
    assert_eq!(first.total_tokens, Some(48 + 100 + 2000 + 500));

    // After the reset the same trial runs again, and the refused attempt stays as evidence.
    let first_id = first.trial.clone();
    experiment.agent = argv(&[
        "git",
        "apply",
        &format!(
            "{}/{{condition}}-{{task_id}}.patch",
            fixture.patches.to_string_lossy()
        ),
    ]);
    let ctx = context(&experiment, &fixture);
    let retry = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert_eq!((retry.ran, retry.setup_errors, retry.stopped), (8, 0, None));
    let raw = fixture.data.join("raw");
    assert!(raw.join(&first_id).join("agent.out").exists());
    let kept =
        std::fs::read_to_string(raw.join(format!("{first_id}.attempt-1/agent.out"))).unwrap();
    assert!(kept.contains("usage_limit_reached"));
    let results = run::read_results(&fixture.data).unwrap();
    assert!(results
        .iter()
        .any(|r| r.trial == first_id && r.status.counts()));
}

#[test]
fn a_provider_server_error_is_a_setup_error_but_the_run_goes_on() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    experiment.agent = printing_agent(
        &fixture,
        r#"{"type":"result","is_error":true,"api_error_status":529,"api_error_type":"overloaded_error","result":"API Error: Overloaded"}"#,
    );
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        conditions: vec!["A".into()],
        replicates: vec![1],
        ..Filter::default()
    };
    let summary = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert_eq!((summary.ran, summary.setup_errors), (2, 2));
    assert_eq!(summary.stopped, None);
    let results = run::read_results(&fixture.data).unwrap();
    assert!(results.iter().all(|r| r.status == Status::SetupError
        && r.api_error.as_ref().map(|e| e.kind) == Some(ApiErrorKind::Server)));
}

#[test]
fn an_agent_that_finishes_and_fails_is_still_failed_not_a_setup_error() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    // A clean finish whose own words mention rate limits: the oracle decides.
    experiment.agent = printing_agent(
        &fixture,
        r#"{"type":"result","is_error":false,"terminal_reason":"completed","result":"Handled HTTP 429 and the usage limit.","usage":{"input_tokens":5,"output_tokens":7}}"#,
    );
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        conditions: vec!["A".into()],
        tasks: vec!["pr-2".into()],
        replicates: vec![1],
    };
    run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    let results = run::read_results(&fixture.data).unwrap();
    assert_eq!(results[0].status, Status::Failed);
    assert_eq!(results[0].api_error, None);
    assert_eq!(results[0].oracle.len(), 1);
    assert_eq!(results[0].total_tokens, Some(12));
}

#[test]
fn a_retry_clears_only_its_own_leftover_checkout() {
    let fixture = fixture();
    let experiment = experiment(&fixture);
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let base = &set.tasks.iter().find(|t| t.id == "pr-2").unwrap().base_sha;
    // An interrupted run left a registered worktree for pr-2 and a plain folder for pr-3.
    let leftover = fixture.work.join("pr-2.A.r1");
    std::fs::create_dir_all(&fixture.work).unwrap();
    git(
        &fixture.repo,
        &[
            "worktree",
            "add",
            "--detach",
            &leftover.to_string_lossy(),
            base,
        ],
    )
    .unwrap();
    std::fs::write(leftover.join("half-done.txt"), "x").unwrap();
    std::fs::create_dir_all(fixture.work.join("pr-3.A.r1/junk")).unwrap();
    // Something else in the work directory that is not a trial of this run.
    let neighbour = fixture.work.join("not-a-trial");
    std::fs::create_dir_all(&neighbour).unwrap();
    std::fs::write(neighbour.join("keep.txt"), "keep").unwrap();

    let filter = Filter {
        conditions: vec!["A".into()],
        replicates: vec![1],
        ..Filter::default()
    };
    let summary = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert_eq!((summary.ran, summary.setup_errors), (2, 0));
    let results = run::read_results(&fixture.data).unwrap();
    let status = |id: &str| results.iter().find(|r| r.trial == id).unwrap().status;
    assert_eq!(status("pr-2.A.r1"), Status::Passed);
    // The left-behind file did not leak into the new attempt, and nothing is left registered.
    assert!(!leftover.exists());
    assert!(!fixture.work.join("pr-3.A.r1").exists());
    assert_eq!(worktrees(&fixture.repo), 1);
    assert_eq!(
        std::fs::read_to_string(neighbour.join("keep.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn validation_also_survives_a_leftover_checkout() {
    let fixture = fixture();
    let experiment = experiment(&fixture);
    let mut set = taskset::build(&experiment, None).unwrap();
    std::fs::create_dir_all(fixture.work.join("validate-pr-2-before/stale")).unwrap();
    std::fs::create_dir_all(&fixture.data).unwrap();
    mpw_eval::trial::validate(
        &experiment,
        &mut set,
        &fixture.data,
        &fixture.work,
        &mut |_| {},
    )
    .unwrap();
    assert!(set.tasks.iter().all(|t| t.validation.is_some()));
    assert_eq!(worktrees(&fixture.repo), 1);
}

#[test]
fn a_frozen_contract_goes_into_the_prompt_and_a_task_without_one_does_not_run() {
    let fixture = fixture();
    let experiment = experiment(&fixture);
    let set = taskset::build(&experiment, None).unwrap();
    std::fs::create_dir_all(fixture.data.join("contracts")).unwrap();
    std::fs::write(
        fixture.data.join("contracts/pr-2.md"),
        "- file `src/a.rs`\n",
    )
    .unwrap();
    std::fs::write(
        fixture.data.join("contracts/pr-3.md"),
        "- file `src/b.rs`\n",
    )
    .unwrap();
    mpw_eval::contracts::freeze(&fixture.data, &set).unwrap();
    let mut frozen = mpw_eval::contracts::load(&fixture.data).unwrap().unwrap();

    let mut ctx = context(&experiment, &fixture);
    ctx.contracts = Some(&frozen);
    let filter = Filter {
        conditions: vec!["A".into()],
        replicates: vec![1],
        ..Filter::default()
    };
    let meta = run::lock(&experiment, &set, &fixture.data, Some(&frozen)).unwrap();
    assert_eq!(meta.contracts_sha256, Some(frozen.hash()));
    run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    let prompt = std::fs::read_to_string(fixture.data.join("raw/pr-2.A.r1/prompt.md")).unwrap();
    assert!(prompt.contains("# Interface contract"), "{prompt}");
    assert!(prompt.contains("- file `src/a.rs`"), "{prompt}");
    let results = run::read_results(&fixture.data).unwrap();
    let first = results.iter().find(|r| r.task == "pr-2").unwrap();
    assert_eq!(first.contract_sha256.as_deref(), frozen.sha256("pr-2"));
    // The prompt hash covers the contract: different from a run without one.
    assert_ne!(
        first.prompt_sha256,
        format!(
            "{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                mpw_eval::trial::prompt_for(
                    set.tasks.iter().find(|t| t.id == "pr-2").unwrap(),
                    None
                )
                .as_bytes()
            )
        )
    );
    // A run that started under these contracts refuses to continue without them.
    assert!(run::lock(&experiment, &set, &fixture.data, None).is_err());

    // A task whose contract is absent is blocked, not run with a bare prompt.
    frozen.texts.remove("pr-3");
    let mut ctx = context(&experiment, &fixture);
    ctx.contracts = Some(&frozen);
    let planned = run::plan(&ctx, &set, &std::collections::BTreeSet::new(), &filter);
    let pr3 = planned.iter().find(|p| p.key.task == "pr-3").unwrap();
    assert_eq!(
        pr3.blocked.as_deref(),
        Some("no frozen interface contract for this task")
    );
}

#[test]
fn an_oracle_that_cannot_write_its_build_output_is_a_setup_error() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    // Stands in for the Windows linker failing on a file another process holds open: the
    // command exits non-zero and its message names LNK1104.
    experiment.oracles = vec![OracleRule {
        prefix: "tests/".into(),
        argv: argv(&["git", "show", "LNK1104"]),
    }];
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        conditions: vec!["A".into()],
        tasks: vec!["pr-2".into()],
        replicates: vec![1],
    };
    let summary = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert_eq!(summary.setup_errors, 1);
    let results = run::read_results(&fixture.data).unwrap();
    assert_eq!(results[0].status, Status::SetupError);
    assert!(!results[0].passed);
    assert_eq!(results[0].oracle.len(), 1);
    let note = results[0].note.as_deref().unwrap();
    assert!(note.contains("LNK1104"), "{note}");
    assert!(fixture.data.join("raw/pr-2.A.r1/change.patch").exists());
}

/// Every file of the repository's static rules.
const RULES: [&str; 3] = [".claude/rules/style.md", "AGENTS.md", "CLAUDE.md"];

/// A keeps the repository's rules, `S` strips them and then compiles, `P` only compiles.
fn isolation_experiment(fixture: &Fixture, agent: &[&str]) -> Experiment {
    let mut experiment = experiment(fixture);
    let compile = vec![argv(&[
        "git",
        "apply",
        &format!("{}/context.patch", fixture.patches.to_string_lossy()),
    ])];
    let condition = |strip_static_rules, prepare: &Vec<Vec<String>>| Condition {
        description: "isolation".into(),
        strip_static_rules,
        prepare: prepare.clone(),
        ..Condition::default()
    };
    experiment.conditions = BTreeMap::from([
        ("A".to_owned(), condition(false, &Vec::new())),
        ("P".to_owned(), condition(false, &compile)),
        ("S".to_owned(), condition(true, &compile)),
    ]);
    experiment.agent = argv(agent);
    experiment
}

fn run_one_task(
    fixture: &Fixture,
    experiment: &Experiment,
    set: &TaskSet,
    data: &Path,
) -> Vec<mpw_eval::trial::TrialResult> {
    let mut ctx = context(experiment, fixture);
    ctx.data = data;
    std::fs::create_dir_all(data).unwrap();
    let filter = Filter {
        tasks: vec!["pr-2".into()],
        replicates: vec![1],
        ..Filter::default()
    };
    run::execute(&ctx, set, &filter, None, &mut |_| {}).unwrap();
    run::read_results(data).unwrap()
}

#[test]
fn stripped_conditions_replace_the_static_rules_instead_of_stacking_on_them() {
    let fixture = fixture();
    // The agent lists the rule files on its disk; the oracle needs all of them to be back.
    let list = if cfg!(windows) {
        argv(&[
            "cmd.exe",
            "/c",
            r"for %f in (.claude\rules\style.md AGENTS.md CLAUDE.md) do @if exist %f echo %f",
        ])
    } else {
        argv(&[
            "sh",
            "-c",
            "for f in .claude/rules/style.md AGENTS.md CLAUDE.md; do if [ -f $f ]; then echo $f; fi; done",
        ])
    };
    let mut experiment = isolation_experiment(&fixture, &[]);
    experiment.agent = list;
    let mut oracle = argv(&["git", "hash-object", "--"]);
    oracle.extend(argv(&RULES));
    experiment.oracles = vec![OracleRule {
        prefix: "tests/".into(),
        argv: oracle,
    }];
    let set = taskset::build(&experiment, None).unwrap();
    let results = run_one_task(&fixture, &experiment, &set, &fixture.data);
    let of = |condition: &str| results.iter().find(|r| r.condition == condition).unwrap();
    let seen = |condition: &str| -> Vec<String> {
        std::fs::read_to_string(
            fixture
                .data
                .join(format!("raw/pr-2.{condition}.r1/agent.out")),
        )
        .unwrap()
        .lines()
        .map(|line| line.trim().replace('\\', "/"))
        .collect()
    };
    assert_eq!(seen("A"), RULES);
    assert_eq!(seen("P"), RULES);
    assert!(seen("S").is_empty(), "{:?}", seen("S"));

    // The files are back before the oracle judges, and their removal is not the agent's change.
    assert!(
        results.iter().all(|r| r.status == Status::Passed),
        "{results:?}"
    );
    assert_eq!(of("S").change, "");
    let patch = std::fs::read_to_string(fixture.data.join("raw/pr-2.S.r1/change.patch")).unwrap();
    assert_eq!(patch, "");
    // The same compiled file with and without the static rules is a different context.
    assert_ne!(of("S").context_sha256, of("P").context_sha256);
    assert_ne!(of("S").context_sha256, of("A").context_sha256);
    assert_eq!(worktrees(&fixture.repo), 1);
    // The owner's repository is untouched.
    assert_eq!(git(&fixture.repo, &["status", "--porcelain"]).unwrap(), "");

    // The agent starts at the same commit with nothing marked deleted.
    for (argv, data) in [
        (
            vec!["git", "status", "--porcelain", "--untracked-files=all"],
            "status-data",
        ),
        (vec!["git", "rev-parse", "HEAD"], "head-data"),
    ] {
        let data = fixture.data.with_file_name(data);
        run_one_task(
            &fixture,
            &isolation_experiment(&fixture, &argv),
            &set,
            &data,
        );
        let printed = |condition: &str| {
            std::fs::read_to_string(data.join(format!("raw/pr-2.{condition}.r1/agent.out")))
                .unwrap()
        };
        if argv[1] == "status" {
            // Only the compiled file, as in the unstripped condition: nothing listed as deleted.
            assert_eq!(printed("S"), printed("P"));
        } else {
            assert_eq!(printed("S"), printed("A"));
        }
    }
}

#[test]
fn a_rule_file_the_agent_writes_itself_is_not_overwritten() {
    let fixture = fixture();
    let patch = fixture.patches.join("new-rules.patch");
    std::fs::write(
        &patch,
        "diff --git a/AGENTS.md b/AGENTS.md\nnew file mode 100644\n--- /dev/null\n+++ b/AGENTS.md\n@@ -0,0 +1 @@\n+agent wrote this\n",
    )
    .unwrap();
    let mut experiment =
        isolation_experiment(&fixture, &["git", "apply", &patch.to_string_lossy()]);
    experiment.conditions.retain(|name, _| name == "S");
    experiment.oracles = vec![OracleRule {
        prefix: "tests/".into(),
        argv: argv(&["git", "grep", "-q", "agent wrote", "--", "AGENTS.md"]),
    }];
    let set = taskset::build(&experiment, None).unwrap();
    let results = run_one_task(&fixture, &experiment, &set, &fixture.data);
    assert_eq!(results[0].status, Status::Passed, "{results:?}");
}

/// A condition whose hooks only write down that, and with what, they were called.
fn recording_condition() -> Condition {
    let record = |key: &str, value: &str| {
        argv(&[
            "git",
            "config",
            "--file",
            "{result_dir}/events",
            "--add",
            key,
            value,
        ])
    };
    Condition {
        description: "learns".into(),
        strip_static_rules: true,
        reset: vec![
            record("hook.event", "reset.{replicate}"),
            record("hook.project", "{learning_project}"),
        ],
        learn: vec![
            record("hook.event", "learn.{task_id}.{replicate}"),
            record("hook.trial", "{trial_dir}"),
        ],
        ..Condition::default()
    }
}

fn recorded(data: &Path, key: &str) -> Vec<String> {
    let file = data.join("raw/hooks-C/events");
    git(
        data,
        &[
            "config",
            "--file",
            &file.to_string_lossy(),
            "--get-all",
            key,
        ],
    )
    .unwrap()
    .lines()
    .map(str::to_owned)
    .collect()
}

#[test]
fn a_learning_condition_resets_per_replicate_and_learns_from_train_tasks_only() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    experiment.conditions = BTreeMap::from([("C".to_owned(), recording_condition())]);
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let summary = run::execute(&ctx, &set, &Filter::default(), None, &mut |_| {}).unwrap();
    assert_eq!((summary.ran, summary.setup_errors), (4, 0));

    let train: Vec<&str> = set
        .tasks
        .iter()
        .filter(|task| task.split == Split::Train)
        .map(|task| task.id.as_str())
        .collect();
    assert_eq!(train.len(), 1, "the fixture has one train task");
    let train = train[0];
    assert_eq!(
        recorded(&fixture.data, "hook.event"),
        [
            "reset.1".to_owned(),
            format!("learn.{train}.1"),
            "reset.2".to_owned(),
            format!("learn.{train}.2"),
        ]
    );
    // Each replicate has a project of its own, and learn is told which trial to read.
    let projects = recorded(&fixture.data, "hook.project");
    assert!(projects[0].ends_with("C.r1") && projects[1].ends_with("C.r2"));
    let trials = recorded(&fixture.data, "hook.trial");
    assert!(trials[0].ends_with(&format!("{train}.C.r1")), "{trials:?}");
    assert!(Path::new(&trials[0]).join("change.patch").exists());

    // Running again repeats no hook.
    run::execute(&ctx, &set, &Filter::default(), None, &mut |_| {}).unwrap();
    assert_eq!(recorded(&fixture.data, "hook.event").len(), 4);
}

#[test]
fn a_learn_step_that_failed_runs_again_when_the_run_resumes() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    let mut failing = recording_condition();
    failing.learn = vec![argv(&["git", "show", "no-such-revision"])];
    experiment.conditions = BTreeMap::from([("C".to_owned(), failing)]);
    let set = taskset::build(&experiment, None).unwrap();
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        replicates: vec![1],
        ..Filter::default()
    };
    let ctx = context(&experiment, &fixture);
    let err = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap_err();
    assert!(err.to_string().contains("learn hook"), "{err}");
    assert_eq!(run::read_results(&fixture.data).unwrap().len(), 1);

    experiment.conditions = BTreeMap::from([("C".to_owned(), recording_condition())]);
    let ctx = context(&experiment, &fixture);
    let summary = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert_eq!((summary.ran, summary.skipped_done), (1, 1));
    let events = recorded(&fixture.data, "hook.event");
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0], "reset.1");
    assert!(events[1].starts_with("learn."), "{events:?}");
}

#[test]
fn the_note_about_leftover_processes_survives_a_locked_build_output() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    // The agent leaves a long-running program from its checkout behind.
    experiment.agent = if cfg!(windows) {
        argv(&[
            "cmd.exe",
            "/c",
            r"copy %SystemRoot%\System32\PING.EXE left.exe >nul & start /b .\left.exe -n 60 127.0.0.1 >nul",
        ])
    } else {
        argv(&[
            "sh",
            "-c",
            "cp /bin/sleep left && { ./left 60 >/dev/null 2>&1 & }",
        ])
    };
    experiment.oracles = vec![OracleRule {
        prefix: "tests/".into(),
        argv: argv(&["git", "show", "LNK1104"]),
    }];
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    std::fs::create_dir_all(&fixture.data).unwrap();
    let filter = Filter {
        conditions: vec!["A".into()],
        tasks: vec!["pr-2".into()],
        replicates: vec![1],
    };
    run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    let results = run::read_results(&fixture.data).unwrap();
    assert_eq!(results[0].status, Status::SetupError);
    let note = results[0].note.as_deref().unwrap();
    assert!(note.contains("stopped 1 process(es)"), "{note}");
    assert!(note.contains("LNK1104"), "{note}");
}

#[test]
fn a_cancel_requested_before_the_first_trial_runs_nothing_and_a_later_run_resumes() {
    let fixture = fixture();
    let experiment = experiment(&fixture);
    let set = taskset::build(&experiment, None).unwrap();
    let ctx = context(&experiment, &fixture);
    let cancel = std::sync::atomic::AtomicBool::new(true);
    let summary =
        run::execute_cancellable(&ctx, &set, &Filter::default(), None, &cancel, &mut |_| {})
            .unwrap();
    assert_eq!(summary.ran, 0);
    assert!(summary.cancelled);
    assert!(summary
        .stopped
        .as_deref()
        .unwrap_or("")
        .starts_with("cancelled"));
    assert!(run::read_results(&fixture.data).unwrap().is_empty());

    // The same data directory resumes once the cancel is no longer requested.
    let resume = std::sync::atomic::AtomicBool::new(false);
    let summary =
        run::execute_cancellable(&ctx, &set, &Filter::default(), None, &resume, &mut |_| {})
            .unwrap();
    assert!(summary.ran > 0);
    assert!(summary.stopped.is_none());
    assert!(!summary.cancelled);

    // With nothing left to do, a cancel stops nothing.
    let summary =
        run::execute_cancellable(&ctx, &set, &Filter::default(), None, &cancel, &mut |_| {})
            .unwrap();
    assert_eq!(summary.ran, 0);
    assert!(!summary.cancelled && summary.stopped.is_none());
}

#[test]
fn a_cancel_calls_no_learn_step_and_a_later_run_catches_up() {
    let fixture = fixture();
    let mut experiment = experiment(&fixture);
    experiment.conditions = BTreeMap::from([("C".to_owned(), recording_condition())]);
    let set = taskset::build(&experiment, None).unwrap();
    std::fs::create_dir_all(&fixture.data).unwrap();
    let ctx = context(&experiment, &fixture);
    let filter = Filter {
        replicates: vec![1],
        ..Filter::default()
    };
    let learned = |events: &[String]| events.iter().any(|e| e.starts_with("learn."));

    // Cancel arrives while the train trial runs: the trial is kept, its learn step waits.
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let summary = run::execute_cancellable(&ctx, &set, &filter, None, &cancel, &mut |line| {
        if line.starts_with("running ") {
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    })
    .unwrap();
    assert!(summary.cancelled);
    assert_eq!(summary.ran, 1);
    assert!(!learned(&recorded(&fixture.data, "hook.event")));

    // Cancel is already set when the run resumes: the unfinished learn step is not run either.
    let summary =
        run::execute_cancellable(&ctx, &set, &filter, None, &cancel, &mut |_| {}).unwrap();
    assert!(summary.cancelled);
    assert_eq!((summary.ran, summary.skipped_done), (0, 1));
    assert!(!learned(&recorded(&fixture.data, "hook.event")));

    let summary = run::execute(&ctx, &set, &filter, None, &mut |_| {}).unwrap();
    assert!(!summary.cancelled);
    assert_eq!((summary.ran, summary.skipped_done), (1, 1));
    assert!(learned(&recorded(&fixture.data, "hook.event")));
}
