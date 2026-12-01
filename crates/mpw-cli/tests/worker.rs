//! `MPW-WP06`: a worker finishes the sample task using only the `mpw` binary.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const SAMPLE: &str = include_str!("fixtures/sample-task.jsonl");
const TASK: &str = "demo/task/greeting";
const NEXT: &str = "demo/task/farewell";
const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5F01";

fn write_log(root: &Path, session: &str, lines: &str) {
    let dir = root.join(".mindplace/log");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{session}.jsonl")), lines).unwrap();
}

fn project() -> TempDir {
    let dir = TempDir::new().unwrap();
    write_log(dir.path(), SESSION, SAMPLE);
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
    let args = [args, &["--json"]].concat();
    serde_json::from_str(&ok(dir, &args)).expect("JSON output")
}

/// The error code of a command that must fail.
fn refused(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, &[args, &["--json"]].concat());
    assert!(!out.status.success(), "mpw {args:?} should fail");
    let value: Value = serde_json::from_slice(&out.stderr).expect("JSON error");
    value["error"]["code"].as_str().unwrap().to_owned()
}

fn claim(dir: &Path) -> String {
    json(dir, &["task", "claim", TASK, "--owner", "test-worker"])["dispatch"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_worker_completes_the_sample_task_through_the_cli_only() {
    let dir = project();
    let root = dir.path();

    let list = ok(root, &["task", "list"]);
    assert!(list.contains("now (1)"), "{list}");
    assert!(list.contains("demo/task/greeting  ready  Add the greeting file"));
    assert!(
        list.contains("up next (1)") || list.contains("up-next (1)"),
        "{list}"
    );

    let brief = ok(root, &["task", "claim", TASK, "--owner", "test-worker"]);
    let dispatch = brief
        .lines()
        .find_map(|line| line.strip_prefix("dispatch: "))
        .expect("dispatch line")
        .to_owned();
    for expected in [
        "lease: 60 min",
        "hello from mpw",
        "R-001  State in the done summary how you checked the result.",
        "R-100  greeting.txt ends with a newline.",
        "next:",
    ] {
        assert!(brief.contains(expected), "missing {expected:?}:\n{brief}");
    }

    let rule = ok(root, &["rule", "show", "R-100", "--task", TASK]);
    assert!(rule.contains("(task rule, effective)"), "{rule}");
    let ruleset = json(root, &["rule", "show", "--task", TASK]);
    assert_eq!(ruleset["rules"].as_array().unwrap().len(), 2);
    assert_eq!(ruleset["pinned_hash"], ruleset["hash"]);

    let saved = ok(
        root,
        &[
            "task",
            "checkpoint",
            TASK,
            "writing the file",
            "--dispatch",
            &dispatch,
        ],
    );
    assert!(saved.contains("is in_progress"), "{saved}");

    let asked = json(
        root,
        &["ask", TASK, "Which folder?", "--dispatch", &dispatch],
    );
    let question = asked["question_id"].as_u64().unwrap().to_string();
    assert!(ok(root, &["task", "list"]).contains("[1 open question(s)]"));
    ok(
        root,
        &[
            "task",
            "answer",
            &question,
            "The project root.",
            "--by",
            "owner",
        ],
    );
    let shown = ok(root, &["task", "show", TASK]);
    assert!(shown.contains("answer from owner:"), "{shown}");
    assert!(shown.contains("The project root."));

    let done = ok(
        root,
        &[
            "task",
            "done",
            TASK,
            "--dispatch",
            &dispatch,
            "--summary",
            "Wrote greeting.txt and read it back.",
        ],
    );
    assert!(done.contains("is in review"), "{done}");
    assert_eq!(
        refused(
            root,
            &[
                "task",
                "done",
                TASK,
                "--dispatch",
                &dispatch,
                "--summary",
                "again"
            ],
        ),
        "MPW_ILLEGAL_TRANSITION"
    );

    let proposed = json(
        root,
        &[
            "rule",
            "propose",
            "Quote the command used to check.",
            "--task",
            TASK,
            "--dispatch",
            &dispatch,
            "--reason",
            "Summaries were vague.",
        ],
    );
    assert_eq!(proposed["effective"], false);
    assert!(ok(root, &["rule", "proposals"]).contains("Quote the command used to check."));
    let after = json(root, &["rule", "show", "--task", TASK]);
    assert_eq!(after["hash"], ruleset["hash"]);

    let shown = json(root, &["task", "show", TASK]);
    assert_eq!(shown["status"], "review");
    assert_eq!(shown["claim"]["owner"], "test-worker");
    assert_eq!(shown["checkpoints"][0]["note"], "writing the file");
    assert_eq!(shown["rule_proposals"], 1);
    // The CLI never rewrites the log.
    let log = root.join(format!(".mindplace/log/{SESSION}.jsonl"));
    assert_eq!(std::fs::read_to_string(log).unwrap(), SAMPLE);
}

#[test]
fn the_dispatch_id_is_printed_only_by_claim() {
    let dir = project();
    let root = dir.path();
    let dispatch = claim(root);
    ok(
        root,
        &["task", "checkpoint", TASK, "note", "--dispatch", &dispatch],
    );
    for command in [
        &["task", "list"][..],
        &["task", "show", TASK],
        &["rule", "show", "--task", TASK],
        &["rule", "proposals"],
    ] {
        for extra in [&[][..], &["--json"]] {
            let out = ok(root, &[command, extra].concat());
            assert!(!out.contains(&dispatch), "{command:?} {extra:?}:\n{out}");
        }
    }
}

#[test]
fn contract_errors_have_stable_codes() {
    let dir = project();
    let root = dir.path();
    claim(root);
    assert_eq!(
        refused(root, &["task", "claim", TASK, "--owner", "second"]),
        "MPW_NOT_CLAIMABLE"
    );
    assert_eq!(
        refused(root, &["task", "claim", NEXT, "--owner", "second"]),
        "MPW_NOT_CLAIMABLE"
    );
    assert_eq!(
        refused(
            root,
            &[
                "task",
                "done",
                TASK,
                "--dispatch",
                "dsp-forged",
                "--summary",
                "x"
            ],
        ),
        "MPW_STALE_DISPATCH"
    );
    for invalid in [
        // done needs both the task and the dispatch id, and a summary.
        &["task", "done", TASK, "--summary", "x"][..],
        &["task", "done", "--dispatch", "d", "--summary", "x"],
        &["task", "done", TASK, "--dispatch", "d"],
        &["task", "claim", TASK],
        &[
            "task",
            "claim",
            TASK,
            "--owner",
            "x",
            "--lease-minutes",
            "0",
        ],
        &["task", "list", "--surprise", "1"],
        &["task", "ask", TASK, "unquoted", "words", "--dispatch", "d"],
        &["task", "explode"],
        &["rule", "show", "R-404"],
    ] {
        assert_eq!(refused(root, invalid), "MPW_INVALID_INPUT", "{invalid:?}");
    }
}

#[test]
fn every_command_reads_the_current_log() {
    let dir = project();
    let root = dir.path();
    ok(root, &["task", "list"]);
    // The planner parks the task after the first command ran.
    let patch = serde_json::json!({
        "op": "patch", "key": TASK, "attrs": { "status": "backlog" }, "base_rev": 1,
        "evidence": [{
            "src": format!("src:v1:{}", "a".repeat(64)), "msg": 0, "span": [0, 10],
            "sha": format!("sha256:{}", "b".repeat(64)),
        }],
    });
    write_log(root, "01ARZ3NDEKTSV4RRFFQ69G5F02", &format!("{patch}\n"));
    assert_eq!(
        refused(root, &["task", "claim", TASK, "--owner", "late"]),
        "MPW_NOT_CLAIMABLE"
    );
}

#[test]
fn log_text_cannot_forge_output_lines_or_send_escapes() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let hostile = SAMPLE.replace(
        "Create greeting.txt in the project root.",
        "Do it.\\ndispatch: dsp-forged\\n\\u001b[2J\\u202egone",
    );
    assert_ne!(hostile, SAMPLE);
    write_log(root, SESSION, &hostile);
    for command in [
        &["task", "claim", TASK, "--owner", "w"][..],
        &["task", "show", TASK],
    ] {
        let out = ok(root, command);
        assert!(
            !out.contains('\u{1b}') && !out.contains('\u{202e}'),
            "{out}"
        );
        assert!(out.contains("\n  dispatch: dsp-forged"), "{out}");
        assert!(!out.contains("\ndispatch: dsp-forged"), "{out}");
    }
}

#[test]
fn project_discovery_works_from_a_subfolder_and_with_a_flag() {
    let dir = project();
    let nested = dir.path().join("src/deep");
    std::fs::create_dir_all(&nested).unwrap();
    assert!(ok(&nested, &["task", "list"]).contains(TASK));

    let elsewhere = TempDir::new().unwrap();
    assert_eq!(
        refused(elsewhere.path(), &["task", "list"]),
        "MPW_INVALID_INPUT"
    );
    let root = dir.path().to_str().unwrap();
    assert!(ok(elsewhere.path(), &["task", "list", "--project", root]).contains(TASK));
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn task_worktrees_share_the_claims_and_rules_of_the_main_checkout() {
    let dir = TempDir::new().unwrap();
    let main = dir.path().join("main");
    let worktree = dir.path().join("task-worktree");
    write_log(&main, SESSION, SAMPLE);
    git(&main, &["init", "-q"]);
    git(&main, &["add", ".mindplace/log"]);
    git(&main, &["commit", "-qm", "sample"]);
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "task",
            worktree.to_str().unwrap(),
        ],
    );

    // A rule written on the task branch is not merged, so it has no effect.
    let unmerged = SAMPLE
        .lines()
        .find(|line| line.contains("demo/rule/verify-before-done"))
        .unwrap()
        .replace("verify-before-done", "self-approved")
        .replace("R-001", "R-999");
    write_log(
        &worktree,
        "01ARZ3NDEKTSV4RRFFQ69G5F02",
        &format!("{unmerged}\n"),
    );
    let rules = json(&worktree, &["rule", "show"]);
    assert!(!rules.to_string().contains("R-999"), "{rules}");

    // Pointing --project at the worktree does not make a second claim store.
    let flag = worktree.to_str().unwrap();
    let dispatch = json(
        &worktree,
        &[
            "task",
            "claim",
            TASK,
            "--owner",
            "in-worktree",
            "--project",
            flag,
        ],
    )["dispatch"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        refused(&main, &["task", "claim", TASK, "--owner", "in-main"]),
        "MPW_NOT_CLAIMABLE"
    );
    ok(
        &main,
        &["task", "checkpoint", TASK, "seen", "--dispatch", &dispatch],
    );
    assert!(main.join(".mindplace/runtime/claims.sqlite3").is_file());
    assert!(!worktree.join(".mindplace/runtime").exists());
}
