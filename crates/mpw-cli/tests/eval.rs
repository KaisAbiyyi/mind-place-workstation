//! `mpw eval` against a throwaway repository. No model is called.

use mpw_cli::execute;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn commit(repo: &Path, subject: &str, files: &[(&str, &str)]) {
    for (path, text) in files {
        let file = repo.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    git(repo, &["add", "--all"]);
    git(repo, &["commit", "-q", "-m", subject]);
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q", "-b", "main"]);
    git(repo, &["config", "user.name", "Owner"]);
    git(repo, &["config", "user.email", "owner@example.invalid"]);
    commit(repo, "init", &[("src/a.rs", "todo\n")]);
    commit(
        repo,
        "Add a (#2)\n\nSay SOLVED.",
        &[("src/a.rs", "SOLVED\n"), ("tests/a.pat", "SOLVED\n")],
    );
    dir
}

fn cli(args: &[&str]) -> mpw_core::Result<String> {
    execute(std::iter::once("mpw").chain(args.iter().copied()))
}

#[test]
fn init_build_plan_and_report_without_an_agent() {
    let repo = repo();
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("pilot");
    let (dir_arg, repo_arg) = (dir.to_str().unwrap(), repo.path().to_str().unwrap());

    cli(&[
        "eval", "init", "--dir", dir_arg, "--repo", repo_arg, "--name", "pilot",
    ])
    .unwrap();
    assert!(dir.join("experiment.json").exists());
    assert!(cli(&["eval", "init", "--dir", dir_arg, "--repo", repo_arg]).is_err());

    // Model and effort are empty: nothing runs until the owner locks them.
    let err = cli(&["eval", "build", "--dir", dir_arg]).unwrap_err();
    assert!(err.to_string().contains("locked"), "{err}");

    let path = dir.join("experiment.json");
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    value["model"] = "model-x".into();
    value["effort"] = "high".into();
    value["oracles"] = serde_json::json!([
        { "prefix": "tests/", "argv": ["git", "grep", "-q", "-F", "-f", "{file}", "--", "src"] }
    ]);
    std::fs::write(&path, value.to_string()).unwrap();

    let built = cli(&["eval", "build", "--dir", dir_arg]).unwrap();
    assert!(built.contains("1 tasks"), "{built}");
    assert!(built.contains("pilot calls for about 10"), "{built}");

    let planned: Value =
        serde_json::from_str(&cli(&["eval", "plan", "--dir", dir_arg, "--json"]).unwrap()).unwrap();
    let trials = planned["trials"].as_array().unwrap();
    // One task, four conditions, three replicates.
    assert_eq!(trials.len(), 12);
    let blocked = |name: &str| {
        trials
            .iter()
            .filter(|t| t["trial"].as_str().unwrap().contains(&format!(".{name}.")))
            .all(|t| !t["blocked"].is_null())
    };
    assert!(blocked("B") && blocked("C") && blocked("D"));
    assert!(trials
        .iter()
        .filter(|t| t["trial"].as_str().unwrap().contains(".A."))
        .all(|t| t["blocked"].is_null()));

    // `run` refuses without the typed confirmation, and starts nothing.
    let refused = cli(&["eval", "run", "--dir", dir_arg, "--execute", "oops"]).unwrap_err();
    assert!(refused.to_string().contains("--execute pilot"), "{refused}");
    assert!(cli(&["eval", "run", "--dir", dir_arg]).is_err());
    assert!(!dir.join("results.jsonl").exists());

    // The report renders from an empty run and says so.
    cli(&["eval", "report", "--dir", dir_arg]).unwrap();
    let report = std::fs::read_to_string(dir.join("report.md")).unwrap();
    assert!(report.contains("No trials have run yet."));
    assert!(report.contains("blocked: needs 'project' in the experiment file"));
    assert!(dir.join("summary.json").exists());
    assert!(cli(&["eval", "report", "--dir", dir_arg, "--baseline", "Z"]).is_err());
}

#[test]
fn interface_contracts_must_be_frozen_and_survive_a_rebuild() {
    let repo = repo();
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("pilot");
    let (dir_arg, repo_arg) = (dir.to_str().unwrap(), repo.path().to_str().unwrap());
    cli(&[
        "eval", "init", "--dir", dir_arg, "--repo", repo_arg, "--name", "pilot",
    ])
    .unwrap();
    let path = dir.join("experiment.json");
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    value["model"] = "model-x".into();
    value["effort"] = "high".into();
    value["oracles"] = serde_json::json!([
        { "prefix": "tests/", "argv": ["git", "grep", "-q", "-F", "-f", "{file}", "--", "src"] }
    ]);
    std::fs::write(&path, value.to_string()).unwrap();
    cli(&["eval", "build", "--dir", dir_arg]).unwrap();

    let plan = cli(&["eval", "plan", "--dir", dir_arg]).unwrap();
    assert!(plan.contains("interface contracts: none"), "{plan}");

    // A draft contract stops planning and running until the owner freezes it.
    let contract = dir.join("contracts").join("pr-2.md");
    std::fs::create_dir_all(contract.parent().unwrap()).unwrap();
    std::fs::write(&contract, "- file `src/a.rs`\n").unwrap();
    let err = cli(&["eval", "plan", "--dir", dir_arg]).unwrap_err();
    assert!(err.to_string().contains("not frozen"), "{err}");
    let err = cli(&["eval", "run", "--dir", dir_arg, "--execute", "pilot"]).unwrap_err();
    assert!(err.to_string().contains("not frozen"), "{err}");
    assert!(!dir.join("results.jsonl").exists());
    assert!(!dir.join("meta.json").exists());

    // The completeness check reads drafts, before anything is frozen.
    let checked = cli(&["eval", "check-contracts", "--dir", dir_arg]).unwrap();
    assert!(checked.contains("pr-2: "), "{checked}");
    assert!(checked.contains("heuristic"), "{checked}");

    let frozen = cli(&["eval", "freeze", "--dir", dir_arg]).unwrap();
    assert!(frozen.contains("froze 1 interface contracts"), "{frozen}");
    assert!(cli(&["eval", "freeze", "--dir", dir_arg]).is_err());
    let plan = cli(&["eval", "plan", "--dir", dir_arg]).unwrap();
    assert!(plan.contains("interface contracts: 1 frozen"), "{plan}");

    // Rebuilding the task set leaves the contracts alone.
    cli(&["eval", "build", "--dir", dir_arg]).unwrap();
    assert_eq!(
        std::fs::read_to_string(&contract).unwrap(),
        "- file `src/a.rs`\n"
    );
    cli(&["eval", "plan", "--dir", dir_arg]).unwrap();

    // Editing a frozen contract is caught.
    std::fs::write(&contract, "- file `src/b.rs`\n").unwrap();
    let err = cli(&["eval", "plan", "--dir", dir_arg]).unwrap_err();
    assert!(
        err.to_string().contains("changed after it was frozen"),
        "{err}"
    );
}

/// A stand-in for `claude`, compiled from `fixtures/distiller.rs`.
fn fake_distiller(dir: &Path) -> PathBuf {
    let path = dir.join(format!("fake-distiller{}", std::env::consts::EXE_SUFFIX));
    let source = dir.join("distiller.rs");
    std::fs::write(&source, include_str!("fixtures/distiller.rs")).unwrap();
    let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2021", "-o"])
        .arg(&path)
        .arg(&source)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    path
}

/// The real binary: `eval run` starts `{mpw}` as its own hooks.
fn mpw(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_mpw"))
        .env_remove("MPW_PROJECT")
        .args(args)
        .output()
        .unwrap()
}

fn mpw_ok(args: &[&str]) -> String {
    let out = mpw(args);
    assert!(
        out.status.success(),
        "mpw {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// The template's condition C from end to end, with the real `reset`, `context compile` and
/// `learn`, a `git apply` agent and a fake distiller. Nothing here calls a model.
#[test]
fn template_condition_c_learns_from_train_tasks_in_its_own_copy_of_the_project() {
    let repo = repo();
    let repo_dir = repo.path();
    commit(
        repo_dir,
        "Add rules",
        &[("CLAUDE.md", "@AGENTS.md\n"), ("AGENTS.md", "static\n")],
    );
    commit(
        repo_dir,
        "Add b (#3)\n\nSay SOLVED-b.",
        &[("src/b.rs", "SOLVED-b\n"), ("tests/b.pat", "SOLVED-b\n")],
    );

    let other = tempfile::tempdir().unwrap();
    let project = other.path().join("project");
    let log = project.join(".mindplace/log/01ARZ3NDEKTSV4RRFFQ69G5F01.jsonl");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, include_str!("fixtures/sample-task.jsonl")).unwrap();
    let patch = other.path().join("agent.patch");
    std::fs::write(
        &patch,
        "diff --git a/notes.txt b/notes.txt\nnew file mode 100644\n--- /dev/null\n+++ b/notes.txt\n@@ -0,0 +1 @@\n+done\n",
    )
    .unwrap();
    let calls = other.path().join("calls.txt");
    let distiller = fake_distiller(other.path());

    let data = other.path().join("data");
    let (dir_arg, repo_arg) = (data.to_str().unwrap(), repo_dir.to_str().unwrap());
    let work = other.path().join("work");
    cli(&[
        "eval", "init", "--dir", dir_arg, "--repo", repo_arg, "--name", "pilot",
    ])
    .unwrap();
    let path = data.join("experiment.json");
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    value["model"] = "model-x".into();
    value["effort"] = "high".into();
    value["replicates"] = 1.into();
    value["agent"] = serde_json::json!(["git", "apply", patch]);
    value["cli_versions"] = serde_json::json!([["git", "--version"]]);
    value["mpw_project"] = serde_json::json!(project);
    value["mpw_task"] = "demo/task/greeting".into();
    value["env"]["MPW_CLAUDE"] = serde_json::json!(distiller);
    value["env"]["MPW_FIXTURE_CALLS"] = serde_json::json!(calls);
    value["oracles"] = serde_json::json!([
        { "prefix": "tests/", "argv": ["git", "grep", "-q", "-F", "-f", "{file}", "--", "src"] }
    ]);
    value["conditions"]["C"]["requires"] = Value::Null;
    value["conditions"]["C"]["learn"][0]
        .as_array_mut()
        .unwrap()
        .extend(["--promoter-tier".into(), "planner".into()]);
    std::fs::write(&path, value.to_string()).unwrap();

    cli(&["eval", "build", "--dir", dir_arg]).unwrap();
    let ran = mpw_ok(&[
        "eval",
        "run",
        "--dir",
        dir_arg,
        "--execute",
        "pilot",
        "--condition",
        "B,C",
        "--work",
        work.to_str().unwrap(),
    ]);
    assert!(ran.contains("ran 4 trials"), "{ran}");

    let results: Vec<Value> = std::fs::read_to_string(data.join("results.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let of = |condition: &str, split: &str| {
        results
            .iter()
            .find(|r| r["condition"] == condition && r["split"] == split)
            .unwrap_or_else(|| panic!("no {condition} {split} trial in {results:?}"))
    };
    assert!(
        results.iter().all(|r| r["status"] == "failed"),
        "{results:?}"
    );
    // Before anything was learned C compiles what B compiles; after it, more.
    assert_eq!(
        of("C", "train")["context_sha256"],
        of("B", "train")["context_sha256"]
    );
    assert_ne!(
        of("C", "held_out")["context_sha256"],
        of("B", "held_out")["context_sha256"]
    );

    // One distiller call, for the train trial, isolated from the machine.
    let called = std::fs::read_to_string(&calls).unwrap();
    assert_eq!(called.lines().count(), 1, "{called}");
    for flag in [
        "--model claude-haiku-5-5",
        "--setting-sources project,local",
        "--strict-mcp-config",
        "--disallowedTools Bash",
    ] {
        assert!(called.contains(flag), "{flag}: {called}");
    }
    let trial = |result: &Value| data.join("raw").join(result["trial"].as_str().unwrap());
    let lessons: Value = serde_json::from_str(
        &std::fs::read_to_string(trial(of("C", "train")).join("lessons.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        lessons["promoted"].as_array().unwrap().len(),
        1,
        "{lessons}"
    );
    assert_eq!(lessons["total_tokens"], 7, "{lessons}");
    assert!(!trial(of("C", "held_out")).join("lessons.json").exists());

    // The lesson is in C's copy only, under a clause of its own and without the bad role.
    let copy = data.join("projects/C.r1");
    let added: String = std::fs::read_dir(copy.join(".mindplace/log"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    assert!(added.contains("R-LEARN-"), "{added}");
    assert!(!added.contains("developer"), "{added}");
    let owners: Vec<_> = std::fs::read_dir(project.join(".mindplace/log"))
        .unwrap()
        .collect();
    assert_eq!(owners.len(), 1, "the owner's project gained a log shard");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        include_str!("fixtures/sample-task.jsonl")
    );

    // `learn` refuses a held-out trial by the recorded split, before any model call.
    let held_out = trial(of("C", "held_out"));
    let refused = mpw(&[
        "eval",
        "learn",
        "--project",
        copy.to_str().unwrap(),
        "--trial",
        held_out.to_str().unwrap(),
        "--task",
        "demo/task/greeting",
        "--model",
        "m",
    ]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("held-out"),
        "{refused:?}"
    );
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), called);

    // `reset` replaces only copies it made, and only from a project without lessons.
    let project_arg = project.to_str().unwrap();
    let err = cli(&[
        "eval",
        "reset",
        "--baseline",
        project_arg,
        "--project",
        repo_arg,
    ])
    .unwrap_err();
    assert!(err.to_string().contains("not made by reset"), "{err}");
    let again = data.join("projects/fresh");
    let err = cli(&[
        "eval",
        "reset",
        "--baseline",
        copy.to_str().unwrap(),
        "--project",
        again.to_str().unwrap(),
    ])
    .unwrap_err();
    assert!(err.to_string().contains("already holds"), "{err}");
    // A used copy is moved aside, not deleted.
    cli(&[
        "eval",
        "reset",
        "--baseline",
        project_arg,
        "--project",
        copy.to_str().unwrap(),
    ])
    .unwrap();
    assert!(data.join("projects/C.r1.before-reset-1").is_dir());
    assert_eq!(
        std::fs::read_dir(copy.join(".mindplace/log"))
            .unwrap()
            .count(),
        1
    );
}
