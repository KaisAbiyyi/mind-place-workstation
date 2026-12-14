//! `mpw eval` against a throwaway repository. No agent is started.

use mpw_cli::execute;
use serde_json::Value;
use std::path::Path;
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
