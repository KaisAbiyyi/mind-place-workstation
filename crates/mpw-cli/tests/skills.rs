//! `MPW-WP15` CLI integration tests: `mpw skill search|diff|install|activate|sync|recommend`.

use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const SAMPLE: &str = include_str!("fixtures/sample-task.jsonl");
const TASK: &str = "demo/task/greeting";
const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5F01";

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mpw"))
        .current_dir(dir)
        .env_remove("MPW_PROJECT")
        .env_remove("MPW_OWNER")
        .args(args)
        .output()
        .expect("spawn mpw")
}

fn json_ok(dir: &Path, args: &[&str]) -> Value {
    let out = run(dir, &[args, &["--json"]].concat());
    assert!(
        out.status.success(),
        "mpw {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn skill_cli_end_to_end_install_activate_sync_and_recommend() {
    let dir = TempDir::new().unwrap();
    let log_dir = dir.path().join(".mindplace/log");
    fs::create_dir_all(&log_dir).unwrap();
    fs::write(log_dir.join(format!("{SESSION}.jsonl")), SAMPLE).unwrap();

    let reg_path = dir.path().join("registry.json");
    fs::write(
        &reg_path,
        json!({
            "schema_version": 1,
            "registry": "free-registry",
            "trusted_publishers": ["mpw-official"],
            "skills": [
                {
                    "name": "greeting-checker",
                    "publisher": "mpw-official",
                    "description": "Verify greeting file formatting and trailing newline",
                    "tags": ["greeting", "newline"],
                    "commit": "c".repeat(40),
                    "files": [
                        { "path": "SKILL.md", "content": "---\nname: greeting-checker\n---\nEnsure greeting.txt ends with LF.\n" }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let reg = reg_path.to_str().unwrap();

    let found = json_ok(
        dir.path(),
        &[
            "skill",
            "search",
            "greeting",
            "--registry",
            reg,
            "--trusted-only",
        ],
    );
    assert_eq!(found["skills"].as_array().unwrap().len(), 1);

    // Preview install without --apply writes nothing.
    let preview = json_ok(
        dir.path(),
        &["skill", "install", "greeting-checker", "--registry", reg],
    );
    assert_eq!(preview["applied"], false);
    assert!(!dir.path().join(".mindplace/skills.lock").exists());

    // Apply install -> creates skills.lock and .mindplace/skills/greeting-checker.
    let applied = json_ok(
        dir.path(),
        &[
            "skill",
            "install",
            "greeting-checker",
            "--registry",
            reg,
            "--apply",
        ],
    );
    assert_eq!(applied["applied"], true);
    assert!(dir.path().join(".mindplace/skills.lock").is_file());

    // Recommend recommends greeting-checker with a clear reason.
    let rec = json_ok(dir.path(), &["skill", "recommend", TASK]);
    assert_eq!(rec["recommendations"][0]["name"], "greeting-checker");
    assert!(rec["recommendations"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("greeting"));

    // Activate for TASK and sync into a task worktree.
    let act = json_ok(
        dir.path(),
        &["skill", "activate", "greeting-checker", "--task", TASK],
    );
    assert_eq!(act["active"], json!(["greeting-checker"]));

    let wt = TempDir::new().unwrap();
    let synced = json_ok(
        dir.path(),
        &[
            "skill",
            "sync",
            "--task",
            TASK,
            "--out",
            wt.path().to_str().unwrap(),
            "--target",
            "all",
        ],
    );
    assert_eq!(synced["active_skills"], json!(["greeting-checker"]));
    assert!(wt
        .path()
        .join(".claude/skills/greeting-checker/SKILL.md")
        .is_file());
    assert!(wt
        .path()
        .join(".agents/skills/greeting-checker/SKILL.md")
        .is_file());
    assert!(!dir.path().join(".claude/skills").exists());
    assert!(!dir.path().join(".agents/skills").exists());
}
