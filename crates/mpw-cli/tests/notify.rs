//! `MPW-WP16` through the binary: test messages, and notifications for what a worker does.

#[path = "../../mpw-notify/tests/common/mod.rs"]
mod common;

use common::{start, Reply, Server};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const SAMPLE: &str = include_str!("fixtures/sample-task.jsonl");
const TASK: &str = "demo/task/greeting";
const TOPIC: &str = "mpw-secret-topic-77";
const BOT: &str = "123456789:AAEhBP0av28Z-7mLQ_k3XyZtUvWq0123456";

fn project() -> TempDir {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join(".mindplace/log");
    std::fs::create_dir_all(&log).unwrap();
    std::fs::write(log.join("01ARZ3NDEKTSV4RRFFQ69G5F01.jsonl"), SAMPLE).unwrap();
    dir
}

fn run(dir: &Path, envs: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mpw"));
    command
        .current_dir(dir)
        .env_remove("MPW_PROJECT")
        .env_remove("MPW_OWNER")
        .env_remove("MPW_NTFY_TOPIC")
        .env_remove("MPW_NTFY_SERVER")
        .env_remove("MPW_NTFY_TOKEN")
        .env_remove("MPW_TELEGRAM_TOKEN")
        .env_remove("MPW_TELEGRAM_CHAT")
        .env_remove("MPW_TELEGRAM_SERVER")
        .args(args);
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("spawn mpw")
}

fn ok(dir: &Path, envs: &[(&str, &str)], args: &[&str]) -> String {
    let out = run(dir, envs, args);
    assert!(
        out.status.success(),
        "mpw {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn ntfy_env(server: &Server) -> Vec<(&'static str, String)> {
    vec![
        ("MPW_NTFY_SERVER", server.url()),
        ("MPW_NTFY_TOPIC", TOPIC.to_owned()),
    ]
}

fn refs<'a>(envs: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    envs.iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

#[test]
fn test_messages_go_to_every_target_and_show_which_worked() {
    let dir = project();
    let ntfy = start(Reply::ok("{}"));
    let telegram = start(Reply::ok(r#"{"ok":true}"#));
    let mut envs = ntfy_env(&ntfy);
    envs.push(("MPW_TELEGRAM_SERVER", telegram.url()));
    envs.push(("MPW_TELEGRAM_TOKEN", BOT.to_owned()));
    envs.push(("MPW_TELEGRAM_CHAT", "42".to_owned()));

    let text = ok(dir.path(), &refs(&envs), &["notify", "test"]);
    for kind in [
        "needs_you",
        "done",
        "review_failed",
        "ci_red",
        "lease_expired",
    ] {
        assert!(text.contains(&format!("ntfy  {kind}  sent")), "{text}");
        assert!(text.contains(&format!("telegram  {kind}  sent")), "{text}");
    }
    assert!(text.contains("Check your phone"));
    assert_eq!(ntfy.requests().len(), 5);
    assert_eq!(telegram.requests().len(), 5);
    assert!(!text.contains(TOPIC) && !text.contains(BOT), "{text}");

    // One kind only.
    let before = ntfy.requests().len();
    ok(
        dir.path(),
        &refs(&envs),
        &["notify", "test", "--kind", "ci_red"],
    );
    assert_eq!(ntfy.requests().len(), before + 1);
}

#[test]
fn a_failing_target_fails_the_command_and_never_prints_its_secret() {
    let dir = project();
    let ntfy = start(Reply::status(401, "nope"));
    let out = run(
        dir.path(),
        &refs(&ntfy_env(&ntfy)),
        &["notify", "test", "--kind", "done"],
    );
    assert!(!out.status.success());
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(shown.contains("FAILED") && shown.contains("401"), "{shown}");
    assert!(!shown.contains(TOPIC), "{shown}");
}

#[test]
fn nothing_runs_without_a_target_or_with_a_wrong_one() {
    let dir = project();
    for args in [&["notify", "test"][..], &["notify", "run", "--once"]] {
        let out = run(dir.path(), &[], args);
        assert!(!out.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("no notification target"));
    }
    let out = run(
        dir.path(),
        &[("MPW_TELEGRAM_TOKEN", BOT)],
        &["notify", "test"],
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("both MPW_TELEGRAM_TOKEN"));
    let server = start(Reply::ok("{}"));
    for bad in [
        &["notify", "test", "--kind", "nope"][..],
        &["notify", "dance"],
    ] {
        assert!(
            !run(dir.path(), &refs(&ntfy_env(&server)), bad)
                .status
                .success(),
            "{bad:?}"
        );
    }
    assert!(server.requests().is_empty());
}

#[test]
fn what_a_worker_does_becomes_notifications_once() {
    let dir = project();
    let root = dir.path();
    let server = start(Reply::ok("{}"));
    let envs = ntfy_env(&server);
    let envs = refs(&envs);
    let json = |args: &[&str]| -> Value {
        serde_json::from_str(&ok(root, &envs, &[args, &["--json"]].concat())).unwrap()
    };

    // The first run records where things stand and sends nothing.
    let first = json(&["notify", "run", "--once"]);
    assert_eq!(first["started"], true);

    // A worker claims the task, asks a question and reports done.
    let claim = json(&["task", "claim", TASK, "--owner", "test-worker"]);
    let dispatch = claim["dispatch"].as_str().unwrap().to_owned();
    ok(
        root,
        &envs,
        &["ask", TASK, "Which folder?", "--dispatch", &dispatch],
    );
    ok(
        root,
        &envs,
        &[
            "task",
            "done",
            TASK,
            "--dispatch",
            &dispatch,
            "--summary",
            "all done",
        ],
    );

    let report = json(&["notify", "run", "--once"]);
    assert_eq!(
        (report["noticed"].as_u64(), report["sent"].as_u64()),
        (Some(2), Some(2)),
        "{report}"
    );
    let mut texts: Vec<String> = server.requests().into_iter().map(|r| r.body).collect();
    texts.sort();
    assert_eq!(
        texts,
        [
            "demo/task/greeting has a question",
            "demo/task/greeting waits for review"
        ]
    );
    let everything = format!("{:?}", server.requests());
    for private in [
        "Which folder?",
        "all done",
        "Add the greeting file",
        "test-worker",
    ] {
        assert!(!everything.contains(private), "{private} was sent");
    }

    // Running again sends nothing new, and the status says what happened.
    let again = json(&["notify", "run", "--once"]);
    assert_eq!(
        (again["queued"].as_u64(), again["sent"].as_u64()),
        (Some(0), Some(0))
    );
    let status = json(&["notify", "status"]);
    assert_eq!(
        (
            status["sent"].as_u64(),
            status["pending"].as_u64(),
            status["dead"].as_u64()
        ),
        (Some(2), Some(0), Some(0))
    );
    assert_eq!(status["targets"][0], "ntfy");
    assert!(!status.to_string().contains(TOPIC));
    let text = ok(root, &envs, &["notify", "status"]);
    assert!(
        text.contains("targets: ntfy") && text.contains("sent 2, waiting 0"),
        "{text}"
    );
}
