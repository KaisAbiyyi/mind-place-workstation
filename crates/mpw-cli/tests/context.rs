//! `MPW-WP07` through the binary: measured size per role, and files written to a worktree.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const SAMPLE: &str = include_str!("fixtures/sample-task.jsonl");
const TASK: &str = "demo/task/greeting";
const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5F01";

fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

/// The sample project, with the task asking for a skill and an MCP server.
fn project() -> TempDir {
    let dir = TempDir::new().unwrap();
    let log = SAMPLE.replace(
        "{\"status\":\"ready\",\"importance\":2}",
        "{\"importance\":2,\"mcp\":\"files\",\"paths\":\"src/\",\"skills\":\"greeter\",\"status\":\"ready\"}",
    );
    assert_ne!(log, SAMPLE);
    write(dir.path(), &format!(".mindplace/log/{SESSION}.jsonl"), &log);
    write(
        dir.path(),
        ".mindplace/skills/greeter/SKILL.md",
        "---\nname: greeter\n---\nSay hello.\n",
    );
    write(
        dir.path(),
        ".mindplace/mcp/files.json",
        "{\"command\": \"files-server\"}",
    );
    dir
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mpw"))
        .current_dir(dir)
        .env_remove("MPW_PROJECT")
        .env_remove("MPW_OWNER")
        .args(args)
        .output()
        .expect("spawn mpw")
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "mpw {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn json(dir: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&ok(dir, &[args, &["--json"]].concat())).unwrap()
}

fn refused(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, &[args, &["--json"]].concat());
    assert!(!out.status.success(), "mpw {args:?} should fail");
    let value: Value = serde_json::from_slice(&out.stderr).unwrap();
    value["error"]["code"].as_str().unwrap().to_owned()
}

#[test]
fn the_size_of_every_role_is_measured_and_within_budget() {
    let dir = project();
    let report = json(
        dir.path(),
        &[
            "context", "compile", "--task", TASK, "--role", "all", "--target", "all",
        ],
    );
    let contexts = report["contexts"].as_array().unwrap();
    assert_eq!(contexts.len(), 6);
    for context in contexts {
        let (tokens, budget) = (
            context["tokens"].as_u64().unwrap(),
            context["budget_tokens"].as_u64().unwrap(),
        );
        assert!(tokens > 0 && tokens <= budget, "{context}");
    }
    let text = ok(
        dir.path(),
        &["context", "compile", "--task", TASK, "--role", "all"],
    );
    for role in ["implementor", "reviewer", "planner"] {
        assert!(text.contains(&format!("{role} (claude): ")), "{text}");
    }
    assert!(text.contains("/2000 tokens"), "{text}");
}

#[test]
fn a_budget_flag_is_obeyed_or_refused() {
    let dir = project();
    let out = json(
        dir.path(),
        &["context", "compile", "--task", TASK, "--budget", "200"],
    );
    assert!(out["contexts"][0]["tokens"].as_u64().unwrap() <= 200);
    assert_eq!(
        refused(
            dir.path(),
            &["context", "compile", "--task", TASK, "--budget", "5"]
        ),
        "MPW_INVALID_INPUT"
    );
}

#[test]
fn compiled_files_are_written_to_a_worktree_and_are_identical_every_time() {
    let dir = project();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let args = |out: &Path| -> Vec<String> {
        [
            "context", "compile", "--task", TASK, "--target", "all", "--out",
        ]
        .iter()
        .map(|part| (*part).to_owned())
        .chain([out.to_str().unwrap().to_owned()])
        .collect()
    };
    for out in [&first, &second] {
        let args = args(out.path());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let text = ok(dir.path(), &args);
        assert!(text.contains("wrote 5 file(s)"), "{text}");
    }
    let files = [
        ".claude/rules/mpw.md",
        ".claude/skills/greeter/SKILL.md",
        ".mcp.json",
        ".agents/skills/greeter/SKILL.md",
        "AGENTS.md",
    ];
    for file in files {
        let a = std::fs::read(first.path().join(file)).unwrap_or_else(|_| panic!("{file}"));
        let b = std::fs::read(second.path().join(file)).unwrap();
        assert_eq!(a, b, "{file}");
    }
    let claude = std::fs::read_to_string(first.path().join(".claude/rules/mpw.md")).unwrap();
    assert!(
        claude.contains("- R-001: State in the done summary"),
        "{claude}"
    );
    assert!(
        claude.contains("- R-100: greeting.txt ends with a newline."),
        "{claude}"
    );
    assert!(
        claude.contains(&format!("{TASK}: Add the greeting file")),
        "{claude}"
    );
    let servers = std::fs::read_to_string(first.path().join(".mcp.json")).unwrap();
    assert!(servers.contains("files-server"));
    // The main checkout is untouched.
    assert!(!dir.path().join(".claude").exists() && !dir.path().join("AGENTS.md").exists());

    // A second run changes nothing.
    let args = args(first.path());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    assert!(ok(dir.path(), &args).contains("wrote 0 file(s), 5 unchanged"));
}

#[test]
fn an_existing_agents_file_keeps_its_text_around_the_block() {
    let dir = project();
    let worktree = TempDir::new().unwrap();
    write(worktree.path(), "AGENTS.md", "# Our rules\n\nBe kind.\n");
    ok(
        dir.path(),
        &[
            "context",
            "compile",
            "--task",
            TASK,
            "--target",
            "codex",
            "--out",
            worktree.path().to_str().unwrap(),
        ],
    );
    let text = std::fs::read_to_string(worktree.path().join("AGENTS.md")).unwrap();
    assert!(text.starts_with("# Our rules\n\nBe kind.\n\n<!-- mpw:begin v1 role=implementor"));
    assert!(text.contains("R-100 [") || text.contains("- R-100:"));
}

#[test]
fn the_main_checkout_and_conflicts_are_refused() {
    let dir = project();
    let root = dir.path().to_str().unwrap();
    assert_eq!(
        refused(
            dir.path(),
            &["context", "compile", "--task", TASK, "--out", root]
        ),
        "MPW_INVALID_INPUT"
    );
    let worktree = TempDir::new().unwrap();
    write(worktree.path(), ".claude/rules/mpw.md", "mine\n");
    assert_eq!(
        refused(
            dir.path(),
            &[
                "context",
                "compile",
                "--task",
                TASK,
                "--out",
                worktree.path().to_str().unwrap()
            ]
        ),
        "MPW_CONTRACT_VIOLATION"
    );
    assert_eq!(
        std::fs::read_to_string(worktree.path().join(".claude/rules/mpw.md")).unwrap(),
        "mine\n"
    );
    for invalid in [
        &["context", "compile"][..],
        &["context", "compile", "--task", TASK, "--role", "janitor"],
        &[
            "context", "compile", "--task", TASK, "--role", "all", "--out", ".",
        ],
        &["context", "compile", "--task", "demo/task/none"],
        &["context", "bogus"],
    ] {
        assert_eq!(
            refused(dir.path(), invalid),
            "MPW_INVALID_INPUT",
            "{invalid:?}"
        );
    }
}

#[test]
fn a_planner_context_needs_no_task_and_prints_on_request() {
    let dir = project();
    let text = ok(
        dir.path(),
        &["context", "compile", "--role", "planner", "--print"],
    );
    assert!(text.contains("--- .claude/rules/mpw.md"), "{text}");
    assert!(
        text.contains("# MPW · planner") && !text.contains("## Task"),
        "{text}"
    );
}

#[test]
fn rule_utility_and_lint_cli_report_scores_eviction_and_contradictions() {
    let dir = project();
    // Clean project passes lint with zero errors.
    let lint = json(dir.path(), &["rule", "lint"]);
    assert_eq!(lint["errors"], 0);
    assert_eq!(lint["warnings"], 0);

    // Baseline utility report lists all effective rules.
    let util = json(dir.path(), &["rule", "utility", "--task", TASK]);
    assert_eq!(util["clauses"].as_array().unwrap().len(), 2);

    // Explicit eviction threshold evicts default-0.5 rules from compiled context while leaving
    // them visible in `mpw rule show`.
    let compiled = json(
        dir.path(),
        &[
            "context",
            "compile",
            "--task",
            TASK,
            "--eviction-threshold",
            "0.8",
        ],
    );
    let omitted = compiled["contexts"][0]["omitted"].as_array().unwrap();
    assert!(
        omitted.iter().any(|item| item["reason"] == "evicted"),
        "{compiled}"
    );
    let shown = json(dir.path(), &["rule", "show", "--task", TASK]);
    assert_eq!(shown["rules"].as_array().unwrap().len(), 2);
}
