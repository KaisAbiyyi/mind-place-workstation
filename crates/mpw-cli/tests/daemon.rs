use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const TASK: &str = "demo/task/greeting";
const SAMPLE: &str = include_str!("fixtures/sample-task.jsonl");
const MPW: &str = env!("CARGO_BIN_EXE_mpw");

struct Project {
    dir: tempfile::TempDir,
    checks: PathBuf,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let logs = root.join(".mindplace/log");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("01ARZ3NDEKTSV4RRFFQ69G5F01.jsonl"), SAMPLE).unwrap();
        fs::write(
            root.join(".gitignore"),
            "/.mindplace/runtime/\n/.mindplace/daemon/\n/.mindplace/worktrees/\n",
        )
        .unwrap();
        let checks = root.join("checks.json");
        fs::write(
            &checks,
            json!([{"path":"greeting.txt","text":"hello from mpw\n"}]).to_string(),
        )
        .unwrap();
        git(root, &["init", "--initial-branch=main"]);
        git(root, &["add", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=MPW Test",
                "-c",
                "user.email=mpw@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "fixture",
            ],
        );
        Self { dir, checks }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn dispatch(&self, runner: &str) -> Value {
        decode(run(
            self.root(),
            &[
                "daemon",
                "dispatch",
                TASK,
                "--owner",
                "MPW test",
                "--runner",
                runner,
                "--checks",
                self.checks.to_str().unwrap(),
            ],
        ))
    }
}

struct Server {
    child: Child,
    addr: SocketAddr,
}

impl Server {
    fn start(project: &Project, providers: &[(&str, &Path)]) -> Self {
        let root = project.root();
        let discovery = root.join(".mindplace/daemon/endpoint.json");
        let mut command = cli(root);
        command
            .args(["daemon", "serve", "--project"])
            .arg(root)
            .args(["--bind", "127.0.0.1:0"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        for (name, path) in providers {
            command.env(name, path);
        }
        let old = fs::read(&discovery).ok();
        let mut child = command.spawn().unwrap();
        let result = wait_for(|| {
            assert!(child.try_wait().unwrap().is_none(), "daemon exited");
            let raw = fs::read(&discovery).ok()?;
            if old.as_ref() == Some(&raw) {
                return None;
            }
            serde_json::from_slice::<Value>(&raw).ok()?["address"]
                .as_str()?
                .parse()
                .ok()
        });
        Self {
            child,
            addr: result,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out waiting for daemon"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn git(root: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn cli(root: &Path) -> Command {
    let mut command = Command::new(MPW);
    command
        .current_dir(root)
        .env_remove("MPW_PROJECT")
        .env_remove("MPW_DISPATCH");
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    cli(root).args(args).output().unwrap()
}

fn decode(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn blocked(output: Output) {
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("MPW_ACCEPTANCE_PENDING"),
        "{output:?}"
    );
}

fn post(addr: SocketAddr, route: &str, extra: &str) -> String {
    let mut socket = TcpStream::connect(addr).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(socket, "POST {route} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n{extra}\r\n{{}}").unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).unwrap();
    reply
}

#[test]
fn copy_prompt_gates_worker_done_and_persists_across_daemon_restart() {
    let project = Project::new();
    let server = Server::start(&project, &[]);
    assert!(post(server.addr, "/v1/dispatch", "").starts_with("HTTP/1.1 403"));
    let token = fs::read_to_string(project.root().join(".git/mpw-daemon-owner-token")).unwrap();
    assert!(post(
        server.addr,
        "/v1/dispatch",
        &format!(
            "Authorization: Bearer {token}\r\nOrigin: http://{}\r\n",
            server.addr
        )
    )
    .starts_with("HTTP/1.1 403"));

    let session = project.dispatch("copy-prompt");
    let worktree = Path::new(session["worktree"].as_str().unwrap());
    let dispatch = session["dispatch"].as_str().unwrap();
    assert!(worktree.join(".git").is_file());
    assert!(worktree.join("AGENTS.md").is_file());
    assert!(session["prompt"].as_str().unwrap().contains(dispatch));
    assert!(!project.root().join("AGENTS.md").exists());
    let second = run(
        project.root(),
        &[
            "daemon",
            "dispatch",
            TASK,
            "--owner",
            "other",
            "--runner",
            "copy-prompt",
            "--checks",
            project.checks.to_str().unwrap(),
        ],
    );
    assert!(String::from_utf8_lossy(&second.stderr).contains("MPW_NOT_CLAIMABLE"));
    let done = [
        "task",
        "done",
        TASK,
        "--dispatch",
        dispatch,
        "--summary",
        "checked exact bytes",
    ];
    blocked(run(worktree, &done));
    blocked(run(project.root(), &["daemon", "stop", dispatch]));
    fs::write(worktree.join("greeting.txt"), "hello from mpw").unwrap();
    blocked(run(worktree, &done));
    fs::write(worktree.join("greeting.txt"), "hello from mpw\n").unwrap();
    assert!(run(worktree, &done).status.success());
    let out = decode(run(project.root(), &["daemon", "stop", dispatch]));
    assert_eq!(out["status"], "done");
    let state = decode(run(project.root(), &["task", "show", TASK, "--json"]));
    assert_eq!(state["status"], "review");
    drop(server);

    let restarted = Server::start(&project, &[]);
    let sessions = decode(run(project.root(), &["daemon", "status"]));
    assert_eq!(sessions[0]["status"], "done");
    assert_eq!(sessions[0]["last_event"], "copy-prompt:stop");
    assert!(restarted.addr.ip().is_loopback());
}

#[cfg(unix)]
#[test]
fn headless_adapters_drive_hook_status_and_claude_stop_blocks_early_finish() {
    use std::os::unix::fs::PermissionsExt;

    let tools = tempfile::tempdir().unwrap();
    let provider = tools.path().join("provider");
    fs::write(&provider, r#"#!/bin/sh
set -eu
if [ "$1" = '-p' ]; then
    printf '%s' '{"hook_event_name":"SessionStart"}' | mpw daemon hook claude
    printf '%s' '{"hook_event_name":"Notification","notification_type":"permission_prompt"}' | mpw daemon hook claude
    code=0
    printf '%s' '{"hook_event_name":"Stop"}' | mpw daemon hook claude || code=$?
    [ "$code" -eq 2 ]
else
    [ "$1" = 'exec' ] && [ "$2" = '--json' ]
    [ -z "${CODEX_WINDOWS_REGISTERED_CORE:-}" ]
fi
printf 'hello from mpw\n' > greeting.txt
mpw task done demo/task/greeting --dispatch "$MPW_DISPATCH" --summary 'controlled test output'
if [ "$1" = '-p' ]; then
    printf '%s' '{"hook_event_name":"Stop"}' | mpw daemon hook claude
elif [ "$(basename "$0")" != delayed ]; then
    mpw daemon hook codex '{"type":"agent-turn-complete"}'
fi
"#).unwrap();
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o755)).unwrap();
    let delayed = tools.path().join("delayed");
    fs::copy(&provider, &delayed).unwrap();
    for (runner, env, event, executable) in [
        ("claude", "MPW_CLAUDE", "claude:Stop", &provider),
        ("codex", "MPW_CODEX", "codex:agent-turn-complete", &provider),
        ("codex", "MPW_CODEX", "runner_exit", &delayed),
    ] {
        let project = Project::new();
        let _server = Server::start(
            &project,
            &[
                (env, executable),
                ("CODEX_WINDOWS_REGISTERED_CORE", Path::new("parent-only")),
            ],
        );
        let session = project.dispatch(runner);
        assert!(session["prompt"].is_null());
        let status = wait_for(|| {
            let view = decode(run(project.root(), &["daemon", "status"]));
            matches!(view[0]["status"].as_str(), Some("done" | "failed")).then(|| view[0].clone())
        });
        assert_eq!(status["status"], "done", "{status:?}");
        assert_eq!(status["last_event"], event);
        if event == "runner_exit" {
            let dispatch = session["dispatch"].as_str().unwrap();
            let hook = run(
                project.root(),
                &[
                    "daemon",
                    "hook",
                    "codex",
                    "--dispatch",
                    dispatch,
                    r#"{"type":"agent-turn-complete"}"#,
                ],
            );
            assert!(hook.status.success(), "{hook:?}");
            let status = decode(run(project.root(), &["daemon", "status"]));
            assert_eq!(status[0]["last_event"], "codex:agent-turn-complete");
        }
    }
}
