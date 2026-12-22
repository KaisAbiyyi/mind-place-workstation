//! Stands in for `claude` and `agy` in the workspace tests. It behaves like the parts of the
//! official programs MPW relies on (spike S1-S3) and knows no real account.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn out() -> PathBuf {
    PathBuf::from(std::env::var_os("MPW_FIXTURE_OUT").unwrap())
}

fn say(text: &str) {
    println!("{text}");
    let _ = std::io::stdout().flush();
}

fn hook(event: &str) {
    let mut child = Command::new(format!("mpw{}", std::env::consts::EXE_SUFFIX))
        .args(["daemon", "hook", "claude"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let body = format!("{{\"hook_event_name\":\"{event}\",\"session_id\":\"fixture-sid-1\"}}");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

fn login(file: PathBuf) {
    say("CODE-ONLY-ON-SCREEN");
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).unwrap();
    if line.trim() == "owner-signs-in" {
        std::fs::write(file, "signed in").unwrap();
        say("SIGNED-IN");
    } else {
        std::process::exit(1);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let name = std::env::current_exe().unwrap();
    let claude = name.file_stem().unwrap().to_string_lossy().contains("claude");
    let config = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    // Without the variable, Claude Code uses `.claude` in the user's home.
    let folder = config.clone().unwrap_or_else(|| {
        let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        PathBuf::from(std::env::var_os(name).unwrap()).join(".claude")
    });
    let state = if claude {
        folder.join("fixture-login")
    } else {
        out().join("agy-login")
    };

    match words.as_slice() {
        ["--version"] if claude => return say("2.1.345 (Claude Code)"),
        ["--version"] => return say("1.5.28"),
        ["auth", "status"] if claude => {
            let mut calls = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(out().join("status-calls.txt"))
                .unwrap();
            let given = config
                .as_ref()
                .map_or_else(|| "-".into(), |dir| dir.display().to_string());
            calls.write_all(format!("{given}\n").as_bytes()).unwrap();
            // A marker makes it answer for a login folder that is not the one it was given.
            let dir = if out().join("claude-elsewhere").is_file() {
                out()
            } else {
                folder.clone()
            };
            let dir = dir.display().to_string().replace('\\', "\\\\");
            say(&format!(
                "{{\"loggedIn\":{},\"authMethod\":\"{}\",\"email\":\"account@example.test\",\
                 \"orgName\":\"Fixture Org\",\"configDirectory\":\"{dir}\"}}",
                state.is_file(),
                if state.is_file() { "claude.ai" } else { "none" },
            ));
            std::process::exit(i32::from(!state.is_file()));
        }
        ["auth", "login"] if claude => return login(state),
        ["login"] if !claude => return login(state),
        ["auth", "logout"] if claude => return std::fs::remove_file(state).unwrap(),
        ["logout"] if !claude => return std::fs::remove_file(state).unwrap(),
        ["login", "--status"] if !claude => std::process::exit(i32::from(!state.is_file())),
        _ => {}
    }

    // A session. What it was given goes to a file the test reads.
    let dispatch = std::env::var("MPW_DISPATCH").unwrap();
    let mut report = format!("cwd={}\n", std::env::current_dir().unwrap().display());
    for name in [
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
    ] {
        if let Some(value) = std::env::var_os(name) {
            report.push_str(&format!("{name}={}\n", value.to_string_lossy()));
        }
    }
    for arg in &args {
        report.push_str(&format!("arg={}\n", arg.replace('\n', " ")));
    }
    std::fs::write(out().join(format!("{dispatch}.txt")), report).unwrap();

    if let Some(at) = words.iter().position(|word| *word == "--add-dir") {
        let plan = PathBuf::from(&args[at + 1]).join("plan.json");
        std::fs::copy(out().join("plan.json"), plan).unwrap();
        say("PLAN-WRITTEN");
    } else if claude {
        hook("SessionStart");
    }
    say("SESSION-READY");
    for line in std::io::stdin().lock().lines() {
        match line.unwrap().trim() {
            "ASK" => {
                hook("Notification");
                say("WAITING");
            }
            "EXIT" => return say("BYE"),
            _ => {}
        }
    }
}
