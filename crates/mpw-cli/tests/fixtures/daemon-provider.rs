use std::io::{BufRead, Write};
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

fn claude_hook(event: &str, session_id: Option<&str>, expected: i32) {
    let mut child = mpw()
        .args(["daemon", "hook", "claude"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let payload = match session_id {
        Some(sid) => format!("{{\"hook_event_name\":\"{event}\",\"session_id\":\"{sid}\"}}"),
        None => format!("{{\"hook_event_name\":\"{event}\"}}"),
    };
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = std::env::var("MPW_FIXTURE_MODE").unwrap_or_default();

    if mode == "pty_interactive" {
        println!(r#"{{"type":"system","session_id":"pty-sess-9001"}}"#);
        println!("PTY_READY");
        let _ = std::io::stdout().flush();
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if line.trim() == "COMPLETE" {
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
                        "completed via interactive pty",
                    ])
                    .status()
                    .unwrap()
                    .success());
                println!("PTY_DONE");
                let _ = std::io::stdout().flush();
                return;
            }
        }
        std::process::exit(1);
    }

    if mode == "pause_then_resume" {
        let is_claude_resume = args.first().map(String::as_str) == Some("--resume");
        let is_codex_resume = args.first().map(String::as_str) == Some("resume")
            || (args.first().map(String::as_str) == Some("exec")
                && args.get(1).map(String::as_str) == Some("resume"));
        let is_orca_run = args.first().map(String::as_str) == Some("run")
            && args.iter().any(|arg| arg == "--worktree");
        let is_orca_resume = args.first().map(String::as_str) == Some("resume")
            && args.iter().any(|arg| arg == "--worktree");

        if is_orca_resume {
            assert_eq!(args.get(1).map(String::as_str), Some("orca-sid-55"));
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
                    "orca resumed",
                ])
                .status()
                .unwrap()
                .success());
            println!("ORCA_RESUMED");
            let _ = std::io::stdout().flush();
            return;
        }
        if is_orca_run {
            println!(r#"{{"session_id":"orca-sid-55"}}"#);
            let _ = std::io::stdout().flush();
            return;
        }
        if is_claude_resume {
            assert_eq!(args.get(1).map(String::as_str), Some("claude-sid-77"));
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
                    "claude resumed",
                ])
                .status()
                .unwrap()
                .success());
            claude_hook("Stop", Some("claude-sid-77"), 0);
            println!(
                "{}",
                r#"{"type":"result","session_id":"claude-sid-77","num_turns":1,"usage":{"input_tokens":7,"output_tokens":5}}"#
            );
            let _ = std::io::stdout().flush();
            return;
        }
        if is_codex_resume {
            let sid = if args[0] == "exec" {
                args.iter().find(|arg| arg.as_str() == "codex-tid-88")
            } else {
                args.get(1)
            };
            assert_eq!(sid.map(String::as_str), Some("codex-tid-88"));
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
                    "codex resumed",
                ])
                .status()
                .unwrap()
                .success());
            assert!(mpw()
                .args([
                    "daemon",
                    "hook",
                    "codex",
                    r#"{"type":"agent-turn-complete","thread-id":"codex-tid-88"}"#,
                ])
                .status()
                .unwrap()
                .success());
            println!(
                "{}",
                r#"{"type":"turn.completed","thread_id":"codex-tid-88","usage":{"input_tokens":19,"cached_input_tokens":4,"output_tokens":6}}"#
            );
            let _ = std::io::stdout().flush();
            return;
        }

        // First pass: emit provider session id and exit without finishing acceptance.
        if args.iter().any(|arg| arg == "--settings") {
            claude_hook("SessionStart", Some("claude-sid-77"), 0);
            println!(r#"{{"type":"system","session_id":"claude-sid-77"}}"#);
        } else {
            println!(r#"{{"type":"thread.started","thread_id":"codex-tid-88"}}"#);
        }
        let _ = std::io::stdout().flush();
        return;
    }

    // agy and claude both take `-p`; only claude is given hook settings.
    let print = args.first().map(String::as_str) == Some("-p");
    let claude = print && args.iter().any(|arg| arg == "--settings");
    let agy = print && !claude;
    if claude {
        assert!(std::env::var_os("CLAUDECODE").is_none());
        assert!(std::env::var_os("CLAUDE_CODE_TEST_SESSION").is_none());
        for key in ["MPW_CHAT_ANTHROPIC_API_KEY", "MPW_CHAT_OPENAI_API_KEY"] {
            assert!(std::env::var_os(key).is_none(), "{key}");
        }
        // Only the login MPW keeps apart may be used (MPW-WP25, P4 and P5).
        for key in ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"] {
            assert!(std::env::var_os(key).is_none(), "{key}");
        }
        let home = std::path::PathBuf::from(std::env::var_os("MPW_HOME").unwrap());
        let config = std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
        assert_eq!(
            config.canonicalize().unwrap(),
            home.join("agents/claude/default").canonicalize().unwrap()
        );
        assert_eq!(
            std::env::var("OPENAI_API_KEY").as_deref(),
            Ok("fixture-runner-key")
        );
        assert_eq!(
            std::env::var("ANTHROPIC_TEST_TOKEN").as_deref(),
            Ok("fixture-token")
        );
        claude_hook("SessionStart", None, 0);
        claude_hook("Notification", None, 0);
        claude_hook("Stop", None, 2);
    } else if !agy {
        assert_eq!(args.first().map(String::as_str), Some("exec"));
        assert!(std::env::var_os("CODEX_WINDOWS_REGISTERED_CORE").is_none());
    }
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
        claude_hook("Stop", None, 0);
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
