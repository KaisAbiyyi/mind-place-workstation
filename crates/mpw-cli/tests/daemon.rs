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
const TEST_LEASE_MS: u64 = 5_000;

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

/// One `MPW_HOME` for this test process, so no test touches the real one.
fn home() -> &'static Path {
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    HOME.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

fn cli(root: &Path) -> Command {
    let binary = if Path::new(MPW).is_file() {
        PathBuf::from(MPW)
    } else {
        std::env::current_exe()
            .unwrap()
            .with_file_name(format!("mpw{}", std::env::consts::EXE_SUFFIX))
    };
    let mut command = Command::new(binary);
    command
        .current_dir(root)
        .env("MPW_HOME", home())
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

fn operator_request(
    addr: SocketAddr,
    path: &str,
    auth: &str,
    payload: Option<Value>,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    match payload {
        Some(payload) => {
            let payload = payload.to_string();
            write!(stream, "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}", payload.len()).unwrap();
        }
        None => write!(stream, "GET {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n").unwrap(),
    }
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    (
        headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

#[test]
fn operator_browser_flow_requires_same_origin_and_cannot_bypass_acceptance() {
    let project = Project::new();
    let server = Server::start(&project, &[]);
    let token = fs::read_to_string(project.root().join(".git/mpw-daemon-owner-token")).unwrap();
    let auth = format!(
        "Authorization: Bearer {token}\r\nOrigin: http://{}\r\n",
        server.addr
    );
    let foreign = format!("Authorization: Bearer {token}\r\nOrigin: https://example.test\r\n");
    let task_path = "/v1/operator/task/demo/task/greeting";
    assert_eq!(operator_request(server.addr, task_path, "", None).0, 403);
    assert_eq!(
        operator_request(server.addr, task_path, &foreign, None).0,
        403
    );
    assert_eq!(operator_request(server.addr, task_path, &auth, None).0, 200);
    let template = json!({"project":"demo","previous":null,"text":"Use the reviewed fixture."});
    let (status, history) = operator_request(
        server.addr,
        "/v1/operator/templates",
        &auth,
        Some(template.clone()),
    );
    assert_eq!(status, 200, "{history}");
    let first = history[0]["version"].as_str().unwrap().to_owned();
    let view = project
        .root()
        .join(".mindplace/views")
        .join(format!("{}.md", first.to_ascii_uppercase()));
    assert!(view.is_file());
    mpw_core::op_log::verify(project.root(), "HEAD").unwrap();
    fs::remove_file(&view).unwrap();
    let (retry_status, retried) =
        operator_request(server.addr, "/v1/operator/templates", &auth, Some(template));
    assert_eq!(retry_status, 200, "{retried}");
    assert_eq!(retried, history);
    assert!(view.is_file());
    assert_eq!(
        operator_request(
            server.addr,
            "/v1/operator/templates",
            &auth,
            Some(json!({"project":"demo","previous":null,"text":"A stale conflicting edit."}))
        )
        .0,
        409
    );
    let (status, history) = operator_request(
        server.addr,
        "/v1/operator/templates",
        &auth,
        Some(json!({"project":"demo","previous":first,"text":"Use the newer fixture."})),
    );
    assert_eq!(status, 200, "{history}");
    assert_eq!(history[1]["previous"], first);
    assert_eq!(history[0]["head"], false);
    assert_eq!(history[1]["head"], true);
    mpw_core::op_log::verify(project.root(), "HEAD").unwrap();
    let log = mpw_core::op_log::read_records(project.root()).unwrap();
    assert!(
        log.iter().any(|line| matches!(&line.record,
        mpw_core::record::CnfRecord::Supersede { supersedes, .. } if supersedes.ends_with(&first)))
    );
    let request = json!({"task":TASK, "owner":"Browser operator", "runner":"copy-prompt",
        "template_version":first,"checks":[{"path":"greeting.txt","text":"hello from mpw\n"}]});
    assert_eq!(
        operator_request(
            server.addr,
            "/v1/operator/dispatch",
            &foreign,
            Some(request.clone())
        )
        .0,
        403
    );
    let (status, session) =
        operator_request(server.addr, "/v1/operator/dispatch", &auth, Some(request));
    assert_eq!(status, 200, "{session}");
    assert!(session["prompt"]
        .as_str()
        .unwrap()
        .contains("Use the reviewed fixture."));
    assert!(!session["prompt"]
        .as_str()
        .unwrap()
        .contains("Use the newer fixture."));
    let dispatch = session["dispatch"].as_str().unwrap();
    let (_, detail) = operator_request(server.addr, task_path, &auth, None);
    assert_eq!(detail["session"]["dispatch"], dispatch);
    assert_eq!(detail["copy_prompt"], session["prompt"]);
    assert!(detail["pinned_ruleset"].as_str().is_some());
    drop(server);
    let server = Server::start(&project, &[]);
    let token = fs::read_to_string(project.root().join(".git/mpw-daemon-owner-token")).unwrap();
    let auth = format!(
        "Authorization: Bearer {token}\r\nOrigin: http://{}\r\n",
        server.addr
    );
    assert_eq!(
        operator_request(server.addr, task_path, &auth, None).1["copy_prompt"],
        session["prompt"]
    );
    let complete = json!({"task": TASK, "dispatch": dispatch, "summary": "Verified greeting"});
    let (status, error) = operator_request(
        server.addr,
        "/v1/operator/done",
        &auth,
        Some(complete.clone()),
    );
    assert_eq!(status, 409);
    assert_eq!(error["error"]["code"], "MPW_ACCEPTANCE_PENDING");
    let worktree = Path::new(session["worktree"].as_str().unwrap());
    fs::write(worktree.join("greeting.txt"), b"hello from mpw\n").unwrap();
    let (status, result) =
        operator_request(server.addr, "/v1/operator/done", &auth, Some(complete));
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["status"], "review");
    let state = decode(run(project.root(), &["task", "show", TASK, "--json"]));
    assert_eq!(state["status"], "review");
}

#[test]
fn operator_review_verdicts_need_the_credential_an_independent_reviewer_and_the_right_dispatch() {
    let project = Project::new();
    let server = Server::start(&project, &[]);
    let token = fs::read_to_string(project.root().join(".git/mpw-daemon-owner-token")).unwrap();
    let auth = format!(
        "Authorization: Bearer {token}\r\nOrigin: http://{}\r\n",
        server.addr
    );
    let foreign = format!("Authorization: Bearer {token}\r\nOrigin: https://example.test\r\n");
    let task_path = "/v1/operator/task/demo/task/greeting";

    // Ready -> In Progress -> Review, through the same operator API the UI uses.
    let session = project.dispatch("copy-prompt");
    let dispatch = session["dispatch"].as_str().unwrap().to_owned();
    let worktree = Path::new(session["worktree"].as_str().unwrap());
    fs::write(worktree.join("greeting.txt"), b"hello from mpw\n").unwrap();
    let done = json!({"task": TASK, "dispatch": dispatch, "summary": "Verified greeting"});
    let (status, result) =
        operator_request(server.addr, "/v1/operator/done", &auth, Some(done.clone()));
    assert_eq!(
        (status, &result["status"]),
        (200, &json!("review")),
        "{result}"
    );

    // The task detail names the dispatch under review and who did the work.
    let (_, detail) = operator_request(server.addr, task_path, &auth, None);
    assert_eq!(detail["review"]["dispatch"], dispatch);
    assert_eq!(detail["review"]["implementor"], "MPW test");

    let verdict = json!({"task": TASK, "dispatch": dispatch, "reviewer": "Reviewer Rina"});
    for route in ["complete", "rework"] {
        let path = format!("/v1/operator/{route}");
        // No credential, or a foreign origin: refused before anything is read.
        assert_eq!(
            operator_request(server.addr, &path, "", Some(verdict.clone())).0,
            403
        );
        assert_eq!(
            operator_request(server.addr, &path, &foreign, Some(verdict.clone())).0,
            403
        );
        // The implementor cannot review their own work, whatever the letter case.
        for name in ["MPW test", "  mpw TEST "] {
            let own = json!({"task": TASK, "dispatch": dispatch, "reviewer": name});
            let (status, error) = operator_request(server.addr, &path, &auth, Some(own));
            assert_eq!(status, 403, "{route}: {error}");
            assert_eq!(error["error"]["code"], "MPW_CONTRACT_VIOLATION");
        }
        // No reviewer, a malformed dispatch, and fields nobody defined.
        for body in [
            json!({"task": TASK, "dispatch": dispatch, "reviewer": "  "}),
            json!({"task": TASK, "dispatch": "not-a-dispatch", "reviewer": "Rina"}),
            json!({"task": TASK, "dispatch": dispatch, "reviewer": "Rina", "extra": true}),
        ] {
            let (status, error) = operator_request(server.addr, &path, &auth, Some(body.clone()));
            assert_eq!(status, 400, "{route} {body}: {error}");
        }
        // A well-formed dispatch that is not the one under review is stale.
        let other = format!("dsp-{}", "0".repeat(32));
        let stale = json!({"task": TASK, "dispatch": other, "reviewer": "Rina"});
        let (status, error) = operator_request(server.addr, &path, &auth, Some(stale));
        assert_eq!(status, 409, "{route}: {error}");
    }
    assert_eq!(
        decode(run(project.root(), &["task", "show", TASK, "--json"]))["status"],
        "review",
        "no refused verdict changed the task"
    );

    // Review -> Rework, with a note: the task goes back to work and the note is kept.
    let rework = json!({"task": TASK, "dispatch": dispatch, "reviewer": "Reviewer Rina",
        "note": "Add the trailing newline check."});
    let (status, result) =
        operator_request(server.addr, "/v1/operator/rework", &auth, Some(rework));
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["status"], "in_progress");
    let (_, detail) = operator_request(server.addr, task_path, &auth, None);
    assert_eq!(detail["reworks"], 1);
    assert!(detail["review"].is_null(), "not in review any more");
    // Nothing to review now: a verdict on a task that is not in Review is an illegal move.
    let (status, error) = operator_request(
        server.addr,
        "/v1/operator/complete",
        &auth,
        Some(verdict.clone()),
    );
    assert_eq!(status, 409, "{error}");

    // The worker reports again, and an independent reviewer accepts: Review -> Done.
    let (status, result) = operator_request(server.addr, "/v1/operator/done", &auth, Some(done));
    assert_eq!(
        (status, &result["status"]),
        (200, &json!("review")),
        "{result}"
    );
    let (status, result) = operator_request(
        server.addr,
        "/v1/operator/complete",
        &auth,
        Some(verdict.clone()),
    );
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["status"], "done");
    assert_eq!(
        decode(run(project.root(), &["task", "show", TASK, "--json"]))["status"],
        "done"
    );
    // Done is final: neither verdict can be given twice.
    for route in ["complete", "rework"] {
        let path = format!("/v1/operator/{route}");
        let (status, _) = operator_request(server.addr, &path, &auth, Some(verdict.clone()));
        assert_eq!(status, 409, "{route} after done");
    }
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
    let transcript = project.root().join("manual.json");
    fs::write(
        &transcript,
        r#"{"type":"result","num_turns":2,"total_cost_usd":0.01,"usage":{"input_tokens":55,"output_tokens":13}}"#,
    ).unwrap();
    let review = project.root().join("review.json");
    fs::write(
        &review,
        r#"{"review_findings_by_clause":{"C1":1},"first_pass_ci":true}"#,
    )
    .unwrap();
    let entry = decode(run(
        project.root(),
        &[
            "ledger",
            "ingest",
            dispatch,
            "--file",
            transcript.to_str().unwrap(),
            "--review",
            review.to_str().unwrap(),
            "--provider",
            "claude",
            "--source",
            "claude-a",
            "--json",
        ],
    ));
    assert_eq!(entry["usage"]["tokens"]["input_tokens"], 55);
    assert_eq!(entry["review"]["first_pass_ci"], true);
    let stats = decode(run(
        project.root(),
        &["ledger", "stats", "--source", "claude-a", "--json"],
    ));
    assert_eq!(stats["dispatches"], 1);
    assert_eq!(stats["known_cost_usd"], 0.01);
    drop(server);

    let restarted = Server::start(&project, &[]);
    let sessions = decode(run(project.root(), &["daemon", "status"]));
    assert_eq!(sessions[0]["status"], "done");
    assert_eq!(sessions[0]["last_event"], "copy-prompt:stop");
    assert!(restarted.addr.ip().is_loopback());
}

fn provider_fixture(dir: &Path) -> PathBuf {
    if let Some(prebuilt) = std::env::var_os("MPW_TEST_PROVIDER") {
        return PathBuf::from(prebuilt);
    }
    let path = dir.join(format!("fixture-provider{}", std::env::consts::EXE_SUFFIX));
    let source = dir.join("daemon_provider.rs");
    fs::write(&source, include_str!("fixtures/daemon-provider.rs")).unwrap();
    let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2021", "-o"])
        .arg(&path)
        .arg(&source)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    path
}

#[test]
fn headless_adapters_drive_hook_status_and_claude_stop_blocks_early_finish() {
    let tools = tempfile::tempdir().unwrap();
    let provider = provider_fixture(tools.path());
    for (runner, env, event, mode, input, cached) in [
        ("claude", "MPW_CLAUDE", "claude:Stop", "normal", 11, 3),
        (
            "codex",
            "MPW_CODEX",
            "codex:agent-turn-complete",
            "normal",
            31,
            18,
        ),
        ("codex", "MPW_CODEX", "runner_exit", "delayed", 31, 18),
    ] {
        let project = Project::new();
        let _server = Server::start(
            &project,
            &[
                (env, &provider),
                ("MPW_FIXTURE_MODE", Path::new(mode)),
                ("CODEX_WINDOWS_REGISTERED_CORE", Path::new("parent-only")),
                ("CLAUDECODE", Path::new("parent-only")),
                ("CLAUDE_CODE_TEST_SESSION", Path::new("parent-only")),
                ("CLAUDE_CODE_OAUTH_TOKEN", Path::new("fixture-auth")),
                ("ANTHROPIC_TEST_TOKEN", Path::new("fixture-token")),
                ("ANTHROPIC_API_KEY", Path::new("fixture-runner-key")),
                ("OPENAI_API_KEY", Path::new("fixture-runner-key")),
                (
                    "MPW_CHAT_ANTHROPIC_API_KEY",
                    Path::new("fixture-not-for-runner"),
                ),
                (
                    "MPW_CHAT_OPENAI_API_KEY",
                    Path::new("fixture-not-for-runner"),
                ),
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
        let dispatch = session["dispatch"].as_str().unwrap();
        let entry = wait_for(|| {
            let output = run(project.root(), &["ledger", "show", dispatch, "--json"]);
            output.status.success().then(|| decode(output))
        });
        assert_eq!(entry["usage"]["tokens"]["input_tokens"], input);
        assert_eq!(entry["usage"]["tokens"]["cached_tokens"], cached);
        if event == "runner_exit" {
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

fn quiet_dispatch(project: &Project) -> PathBuf {
    let result = decode(run(
        project.root(),
        &[
            "daemon",
            "dispatch",
            TASK,
            "--owner",
            "MPW test",
            "--runner",
            "codex",
            "--checks",
            project.checks.to_str().unwrap(),
            "--lease-ms",
            &TEST_LEASE_MS.to_string(),
        ],
    ));
    let worktree = PathBuf::from(result["worktree"].as_str().unwrap());
    wait_for(|| worktree.join("runner-ready").is_file().then_some(()));
    worktree
}

fn task_status(project: &Project) -> String {
    decode(run(project.root(), &["task", "show", TASK, "--json"]))["status"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn daemon_renews_a_quiet_runner_until_it_exits() {
    let tools = tempfile::tempdir().unwrap();
    let provider = provider_fixture(tools.path());
    let project = Project::new();
    let _server = Server::start(
        &project,
        &[
            ("MPW_CODEX", &provider),
            ("MPW_FIXTURE_MODE", Path::new("quiet")),
        ],
    );
    let worktree = quiet_dispatch(&project);
    std::thread::sleep(Duration::from_millis(TEST_LEASE_MS + 400));
    let status = task_status(&project);
    assert!(
        matches!(status.as_str(), "claimed" | "in_progress"),
        "{status}"
    );
    fs::write(worktree.join("runner-release"), "").unwrap();
    wait_for(|| (task_status(&project) == "ready").then_some(()));
}

#[test]
fn daemon_restart_keeps_a_surviving_worktree_reserved_after_lease_expiry() {
    let tools = tempfile::tempdir().unwrap();
    let provider = provider_fixture(tools.path());
    let project = Project::new();
    let old = Server::start(
        &project,
        &[
            ("MPW_CODEX", &provider),
            ("MPW_FIXTURE_MODE", Path::new("quiet")),
        ],
    );
    let worktree = quiet_dispatch(&project);
    drop(old);
    std::thread::sleep(Duration::from_millis(TEST_LEASE_MS + 400));

    let _server = Server::start(&project, &[]);
    assert_eq!(task_status(&project), "ready");
    let second = run(
        project.root(),
        &[
            "daemon",
            "dispatch",
            TASK,
            "--owner",
            "another actor",
            "--runner",
            "copy-prompt",
            "--checks",
            project.checks.to_str().unwrap(),
        ],
    );
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("MPW_NOT_CLAIMABLE"));

    fs::write(worktree.join("runner-release"), "").unwrap();
    wait_for(|| {
        let view = decode(run(project.root(), &["daemon", "status"]));
        (view[0]["status"] == "failed").then_some(())
    });
    let next = wait_for(|| {
        let output = run(
            project.root(),
            &[
                "daemon",
                "dispatch",
                TASK,
                "--owner",
                "next actor",
                "--runner",
                "copy-prompt",
                "--checks",
                project.checks.to_str().unwrap(),
            ],
        );
        output.status.success().then(|| decode(output))
    });
    assert_eq!(next["worktree"], worktree.to_str().unwrap());
}

#[test]
fn claude_stop_fails_open_on_unreachable_daemon_and_stale_dispatch() {
    let project = Project::new();
    let stop = || {
        let mut child = cli(project.root())
            .args([
                "daemon",
                "hook",
                "claude",
                "--dispatch",
                "dsp-00112233445566778899aabbccddeeff",
            ])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"hook_event_name":"Stop"}"#)
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    assert!(stop().contains("MPW_UNAVAILABLE"));
    let _server = Server::start(&project, &[]);
    assert!(stop().contains("MPW_STALE_DISPATCH"));
}

#[test]
fn agy_session_records_runner_exit_promptly_after_the_trailing_turn() {
    let tools = tempfile::tempdir().unwrap();
    let provider = provider_fixture(tools.path());
    let project = Project::new();
    let _server = Server::start(
        &project,
        &[
            ("MPW_AGY", &provider),
            ("MPW_FIXTURE_MODE", Path::new("trailing")),
        ],
    );
    let session = project.dispatch("agy");
    let worktree = PathBuf::from(session["worktree"].as_str().unwrap());
    wait_for(|| worktree.join("runner-ready").is_file().then_some(()));

    // agy has reported done but is still finishing its trailing turn.
    assert_eq!(task_status(&project), "review");
    let status = decode(run(project.root(), &["daemon", "status"]));
    assert_eq!(status[0]["status"], "working", "{status:?}");
    assert_eq!(status[0]["last_event"], "runner_start");

    fs::write(worktree.join("runner-release"), "").unwrap();
    let released = Instant::now();
    let status = wait_for(|| {
        let view = decode(run(project.root(), &["daemon", "status"]));
        matches!(view[0]["status"].as_str(), Some("done" | "failed")).then(|| view[0].clone())
    });
    assert_eq!(status["status"], "done", "{status:?}");
    assert_eq!(status["last_event"], "runner_exit");
    assert!(
        released.elapsed() < Duration::from_secs(5),
        "runner_exit lagged the process exit by {:?}",
        released.elapsed()
    );

    // No usage metadata from agy: the ledger entry exists and says so.
    let dispatch = session["dispatch"].as_str().unwrap();
    let entry = wait_for(|| {
        let output = run(project.root(), &["ledger", "show", dispatch, "--json"]);
        output.status.success().then(|| decode(output))
    });
    assert_eq!(entry["provider"], "agy");
    assert_eq!(entry["usage"]["missing_usage"], true);
    assert!(entry["usage"]["tokens"].is_null());
    assert_eq!(task_status(&project), "review");
}

#[test]
fn interactive_pty_survives_client_detach_and_reattach() {
    let tools = tempfile::tempdir().unwrap();
    let provider = provider_fixture(tools.path());
    let project = Project::new();
    let server = Server::start(
        &project,
        &[
            ("MPW_AGY", &provider),
            ("MPW_FIXTURE_MODE", Path::new("pty_interactive")),
        ],
    );
    let token = fs::read_to_string(project.root().join(".git/mpw-daemon-owner-token")).unwrap();
    let auth = format!(
        "Authorization: Bearer {token}\r\nOrigin: http://{}\r\n",
        server.addr
    );

    let session = decode(run(
        project.root(),
        &[
            "daemon",
            "dispatch",
            TASK,
            "--owner",
            "MPW PTY test",
            "--runner",
            "agy",
            "--mode",
            "pty",
            "--cols",
            "100",
            "--rows",
            "30",
            "--checks",
            project.checks.to_str().unwrap(),
        ],
    ));
    let dispatch = session["dispatch"].as_str().unwrap();
    assert_eq!(session["mode"], "pty");

    // First client attaches and reads initial output, then disconnects (simulating UI close).
    let first_chunk = wait_for(|| {
        let chunk = decode(run(
            project.root(),
            &[
                "daemon",
                "pty",
                "read",
                dispatch,
                "--offset",
                "0",
                "--wait-ms",
                "500",
            ],
        ));
        chunk["data"]
            .as_str()
            .is_some_and(|text| text.contains("PTY_READY"))
            .then_some(chunk)
    });
    assert_eq!(first_chunk["alive"], true);
    let path = format!("/v1/operator/terminal/{dispatch}");
    assert_eq!(operator_request(server.addr, &path, "", None).0, 403);
    assert_eq!(
        operator_request(server.addr, &path, &auth, None).1["alive"],
        true
    );
    assert_eq!(first_chunk["cols"], 100);
    assert_eq!(first_chunk["rows"], 30);
    let offset_after_detach = first_chunk["next_offset"].as_u64().unwrap();

    // No UI/client is connected while we wait: the daemon keeps the PTY agent alive.
    std::thread::sleep(Duration::from_millis(300));
    let status = decode(run(project.root(), &["daemon", "status"]));
    assert_eq!(status[0]["status"], "working");
    assert_eq!(status[0]["pty_alive"], true);
    assert_eq!(status[0]["provider_session_id"], "pty-sess-9001");

    // Second client ("reopened UI") resizes and sends interactive input through the PTY.
    let resized = decode(run(
        project.root(),
        &[
            "daemon", "pty", "resize", dispatch, "--cols", "132", "--rows", "40",
        ],
    ));
    assert_eq!(resized["cols"], 132);
    assert_eq!(resized["rows"], 40);

    let (code, input_reply) = operator_request(
        server.addr,
        "/v1/operator/input",
        &auth,
        Some(json!({"dispatch":dispatch, "data":"COMPLETE\r\n"})),
    );
    assert_eq!(code, 200, "{input_reply}");
    assert!(input_reply["written"].as_u64().unwrap() >= 9);

    let finished = wait_for(|| {
        let view = decode(run(project.root(), &["daemon", "status"]));
        matches!(view[0]["status"].as_str(), Some("done" | "failed")).then(|| view[0].clone())
    });
    assert_eq!(finished["status"], "done", "{finished:?}");
    assert_eq!(task_status(&project), "review");

    // Reading persisted scrollback after exit still serves the delta and full log.
    let delta = decode(run(
        project.root(),
        &[
            "daemon",
            "pty",
            "read",
            dispatch,
            "--offset",
            &offset_after_detach.to_string(),
        ],
    ));
    assert_eq!(delta["alive"], false);
    assert_eq!(
        operator_request(server.addr, &path, &auth, None).1["alive"],
        false
    );
    assert!(
        delta["data"].as_str().unwrap().contains("PTY_DONE"),
        "{delta:?}"
    );
}

#[test]
fn claude_codex_and_orca_sessions_persist_and_resume_across_daemon_restart() {
    let tools = tempfile::tempdir().unwrap();
    let provider = provider_fixture(tools.path());

    for (runner, env_var, mode, expected_sid) in [
        ("claude", "MPW_CLAUDE", "headless", "claude-sid-77"),
        ("codex", "MPW_CODEX", "pty", "codex-tid-88"),
        ("orca", "MPW_ORCA", "pty", "orca-sid-55"),
    ] {
        let project = Project::new();
        let server = Server::start(
            &project,
            &[
                (env_var, &provider),
                ("MPW_FIXTURE_MODE", Path::new("pause_then_resume")),
            ],
        );
        let session = decode(run(
            project.root(),
            &[
                "daemon",
                "dispatch",
                TASK,
                "--owner",
                "MPW Resume test",
                "--runner",
                runner,
                "--mode",
                mode,
                "--checks",
                project.checks.to_str().unwrap(),
            ],
        ));
        let dispatch = session["dispatch"].as_str().unwrap();

        // First run pauses before acceptance is satisfied -> session waits with saved provider id.
        let paused = wait_for(|| {
            let view = decode(run(project.root(), &["daemon", "status"]));
            (view[0]["status"] == "waiting" && view[0]["resumable"] == true)
                .then(|| view[0].clone())
        });
        assert_eq!(paused["provider_session_id"], expected_sid, "{paused:?}");

        // Restart the daemon to verify persisted session id survives restart before resuming.
        drop(server);
        let restarted = Server::start(
            &project,
            &[
                (env_var, &provider),
                ("MPW_FIXTURE_MODE", Path::new("pause_then_resume")),
            ],
        );
        let after_restart = decode(run(project.root(), &["daemon", "status"]));
        assert_eq!(after_restart[0]["provider_session_id"], expected_sid);
        assert_eq!(after_restart[0]["resumable"], true);

        let token = fs::read_to_string(project.root().join(".git/mpw-daemon-owner-token")).unwrap();
        let auth = format!(
            "Authorization: Bearer {token}\r\nOrigin: http://{}\r\n",
            restarted.addr
        );
        let (code, resumed) = operator_request(
            restarted.addr,
            "/v1/operator/resume",
            &auth,
            Some(json!({"dispatch":dispatch, "prompt":"finish greeting.txt"})),
        );
        assert_eq!(code, 200, "{resumed}");
        assert_eq!(resumed["dispatch"], dispatch);
        assert_eq!(resumed["provider_session_id"], expected_sid);
        assert_eq!(resumed["resume_count"], 1);

        let finished = wait_for(|| {
            let view = decode(run(project.root(), &["daemon", "status"]));
            matches!(view[0]["status"].as_str(), Some("done" | "failed")).then(|| view[0].clone())
        });
        assert_eq!(finished["status"], "done", "{runner}: {finished:?}");
        assert_eq!(task_status(&project), "review");
    }
}

#[test]
fn missing_optional_orca_cli_fails_cleanly_without_breaking_daemon() {
    let project = Project::new();
    let _server = Server::start(&project, &[("MPW_ORCA", Path::new("missing-orca.exe"))]);
    let failed = run(
        project.root(),
        &[
            "daemon",
            "dispatch",
            TASK,
            "--owner",
            "MPW test",
            "--runner",
            "orca",
            "--checks",
            project.checks.to_str().unwrap(),
        ],
    );
    assert!(!failed.status.success());
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("MPW_UNAVAILABLE"),
        "{failed:?}"
    );
    // Daemon remains healthy for other runners.
    let copy = project.dispatch("copy-prompt");
    assert!(copy["prompt"].is_string());
}
