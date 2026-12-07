use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn mpw() -> Command {
    let name = format!("mpw{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap();
    let binary = std::env::split_paths(&path)
        .map(|dir| dir.join(&name))
        .find(|candidate| candidate.is_file())
        .unwrap();
    Command::new(binary)
}

fn claude_hook(event: &str, expected: i32) {
    let mut child = mpw()
        .args(["daemon", "hook", "claude"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{{\"hook_event_name\":\"{event}\"}}").as_bytes())
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(expected));
}

fn hold_until_released() {
    std::fs::write("runner-ready", "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !std::path::Path::new("runner-release").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn main() {
    // agy and claude both take `-p`; only claude is given hook settings.
    let print = std::env::args().nth(1).as_deref() == Some("-p");
    let claude = print && std::env::args().any(|arg| arg == "--settings");
    let agy = print && !claude;
    if claude {
        assert!(std::env::var_os("CLAUDECODE").is_none());
        assert!(std::env::var_os("CLAUDE_CODE_TEST_SESSION").is_none());
        assert_eq!(
            std::env::var("CLAUDE_CODE_OAUTH_TOKEN").as_deref(),
            Ok("fixture-auth")
        );
        assert_eq!(
            std::env::var("ANTHROPIC_TEST_TOKEN").as_deref(),
            Ok("fixture-token")
        );
        claude_hook("SessionStart", 0);
        claude_hook("Notification", 0);
        claude_hook("Stop", 2);
    } else if !agy {
        assert_eq!(std::env::args().nth(1).as_deref(), Some("exec"));
        assert!(std::env::var_os("CODEX_WINDOWS_REGISTERED_CORE").is_none());
    }
    let mode = std::env::var("MPW_FIXTURE_MODE").unwrap_or_default();
    if mode == "quiet" {
        hold_until_released();
        return;
    }
    std::fs::write("greeting.txt", b"hello from mpw\n").unwrap();
    let dispatch = std::env::var("MPW_DISPATCH").unwrap();
    assert!(mpw()
        .args([
            "task",
            "done",
            "demo/task/greeting",
            "--dispatch",
            &dispatch,
            "--summary",
            "controlled fixture"
        ])
        .status()
        .unwrap()
        .success());
    if agy {
        // agy has no hooks: it finishes the task, then spends a trailing turn
        // running with no usage metadata before the process exits.
        if mode == "trailing" {
            hold_until_released();
        }
    } else if claude {
        claude_hook("Stop", 0);
        println!(
            "{}",
            r#"{"type":"result","num_turns":2,"usage":{"input_tokens":11,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":7}}"#
        );
    } else {
        if mode != "delayed" {
            assert!(mpw()
                .args([
                    "daemon",
                    "hook",
                    "codex",
                    r#"{"type":"agent-turn-complete"}"#
                ])
                .status()
                .unwrap()
                .success());
        }
        println!(
            "{}",
            r#"{"type":"turn.completed","usage":{"input_tokens":31,"cached_input_tokens":18,"output_tokens":9}}"#
        );
    }
}
