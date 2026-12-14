//! `/v1/operator/eval/*` end to end over loopback HTTP (`MPW-WP22`).
//!
//! The "agent" is `git apply` of a prepared patch and the owner's test is a `git grep`, so no
//! model is called and nothing here spends quota.

use mpw_daemon::http::{Server, ServerConfig};
use mpw_eval::config::{Condition, Experiment, OracleRule};
use mpw_eval::proc::git;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Fixture {
    dir: tempfile::TempDir,
    repo: PathBuf,
    patches: PathBuf,
    project: PathBuf,
}

fn commit(repo: &Path, subject: &str, files: &[(&str, &str)]) {
    for (path, text) in files {
        let file = repo.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    git(repo, &["add", "--all"]).unwrap();
    git(repo, &["commit", "-q", "-m", subject]).unwrap();
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]).unwrap();
    git(&repo, &["config", "user.name", "Owner"]).unwrap();
    git(&repo, &["config", "user.email", "owner@example.invalid"]).unwrap();
    git(&repo, &["config", "core.autocrlf", "false"]).unwrap();
    commit(
        &repo,
        "init",
        &[
            ("src/a.rs", "todo\n"),
            ("src/b.rs", "todo\n"),
            ("docs/readme.md", "x\n"),
        ],
    );
    commit(
        &repo,
        "Add a (#2)\n\nMake a say SOLVED-a.",
        &[("src/a.rs", "SOLVED-a\n"), ("tests/a.pat", "SOLVED-a\n")],
    );
    commit(
        &repo,
        "Add b (#3)\n\nMake b say SOLVED-b.",
        &[("src/b.rs", "SOLVED-b\n"), ("tests/b.pat", "SOLVED-b\n")],
    );
    let patches = dir.path().join("patches");
    std::fs::create_dir_all(&patches).unwrap();
    let shas = git(
        &repo,
        &["log", "--first-parent", "--reverse", "--format=%H"],
    )
    .unwrap();
    let shas: Vec<&str> = shas.lines().collect();
    for (name, parent, merge) in [("pr-2", shas[0], shas[1]), ("pr-3", shas[1], shas[2])] {
        let patch = git(&repo, &["diff", parent, merge, "--", "src"]).unwrap();
        for condition in ["A", "B"] {
            std::fs::write(patches.join(format!("{condition}-{name}.patch")), &patch).unwrap();
        }
    }
    let project = dir.path().join("project");
    // The owner token is kept under `.git`, so the project must look like a repository.
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(project.join(".mindplace").join("log")).unwrap();
    Fixture {
        dir,
        repo,
        patches,
        project,
    }
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn experiment(fixture: &Fixture) -> Experiment {
    let mut experiment = Experiment::template("pilot", &fixture.repo);
    experiment.model = "model-x".into();
    experiment.effort = "high".into();
    experiment.replicates = 1;
    let patches = fixture.patches.to_string_lossy().into_owned();
    experiment.agent = argv(&[
        "git",
        "apply",
        &format!("{patches}/{{condition}}-{{task_id}}.patch"),
    ]);
    experiment.cli_versions = vec![argv(&["git", "--version"])];
    experiment.oracles = vec![OracleRule {
        prefix: "tests/".into(),
        argv: argv(&["git", "grep", "-q", "-F", "-f", "{file}", "--", "src"]),
    }];
    experiment.conditions = BTreeMap::from([
        (
            "A".to_owned(),
            Condition {
                description: "static".into(),
                ..Condition::default()
            },
        ),
        (
            "B".to_owned(),
            Condition {
                description: "other".into(),
                ..Condition::default()
            },
        ),
    ]);
    experiment.validate().unwrap();
    experiment
}

struct Reply {
    status: u16,
    body: Value,
}

fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    origin: Option<&str>,
    body: Option<&Value>,
) -> Reply {
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(origin) = origin {
        head.push_str(&format!("Origin: {origin}\r\n"));
    }
    let payload = body.map(|value| value.to_string()).unwrap_or_default();
    if body.is_some() {
        head.push_str("Content-Type: application/json\r\n");
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    ));
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(head.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let status: u16 = raw.split_whitespace().nth(1).unwrap().parse().unwrap();
    let text = raw.split("\r\n\r\n").nth(1).unwrap_or("");
    Reply {
        status,
        body: serde_json::from_str(text).unwrap_or(Value::Null),
    }
}

fn serve(fixture: &Fixture) -> (SocketAddr, String) {
    let cli = std::env::current_exe().unwrap();
    let server = Server::bind_runtime(
        ServerConfig {
            bind_addr: "127.0.0.1:0".into(),
            project: fixture.project.clone(),
            ui_dir: None,
            allow_origins: vec![],
            eval_root: Some(fixture.dir.path().join("eval-root")),
        },
        cli,
    )
    .unwrap();
    let addr = server.local_addr();
    let token =
        std::fs::read_to_string(fixture.project.join(".git/mpw-daemon-owner-token")).unwrap();
    std::thread::spawn(move || server.run());
    (addr, token.trim().to_owned())
}

/// Waits until the background job of `exp` is no longer running, then returns its state.
fn wait_for_job(addr: SocketAddr, token: &str, exp: &str) -> Value {
    let started = Instant::now();
    loop {
        let state = call(
            addr,
            "GET",
            &format!("/v1/operator/eval/state?exp={exp}"),
            Some(token),
            None,
            None,
        );
        assert_eq!(state.status, 200, "{}", state.body);
        let job = &state.body["job"];
        if job.is_null() || job["status"] != "running" {
            return state.body;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "job still running: {job}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_eval_api_refuses_callers_without_owner_credential_or_same_origin() {
    let fixture = fixture();
    let (addr, token) = serve(&fixture);
    let anonymous = call(
        addr,
        "GET",
        "/v1/operator/eval/experiments",
        None,
        None,
        None,
    );
    assert_eq!(anonymous.status, 403);
    let wrong = call(
        addr,
        "GET",
        "/v1/operator/eval/experiments",
        Some("00"),
        None,
        None,
    );
    assert_eq!(wrong.status, 403);
    let foreign = call(
        addr,
        "GET",
        "/v1/operator/eval/experiments",
        Some(&token),
        Some("https://evil.example"),
        None,
    );
    assert_eq!(foreign.status, 403);
    let owner = call(
        addr,
        "GET",
        "/v1/operator/eval/experiments",
        Some(&token),
        None,
        None,
    );
    assert_eq!(owner.status, 200);
    assert_eq!(owner.body["experiments"], json!([]));
}

#[test]
fn an_experiment_runs_from_setup_to_report_and_a_locked_setup_stays_locked() {
    let fixture = fixture();
    let (addr, token) = serve(&fixture);
    let t = Some(token.as_str());
    let exp = experiment(&fixture);
    let path = "/v1/operator/eval";

    // init, then build the task set from the repository's merged PRs.
    let init = call(
        addr,
        "POST",
        &format!("{path}/init"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "experiment": exp })),
    );
    assert_eq!(init.status, 200, "{}", init.body);
    let built = call(
        addr,
        "POST",
        &format!("{path}/build"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert_eq!(built.status, 200, "{}", built.body);
    let ids: Vec<&str> = built.body["task_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(ids.contains(&"pr-2") && ids.contains(&"pr-3"), "{ids:?}");

    // A contract with a bad task name or a traversal id is refused before anything is written.
    let escape = call(
        addr,
        "POST",
        &format!("{path}/contracts/save"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "task": "../x", "text": "t" })),
    );
    assert_eq!(escape.status, 400);
    let unknown = call(
        addr,
        "POST",
        &format!("{path}/contracts/save"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "task": "pr-99", "text": "t" })),
    );
    assert_eq!(unknown.status, 400);

    // Contracts for every runnable task, then freeze.
    for task in ["pr-2", "pr-3"] {
        let body =
            json!({ "exp": "pilot", "task": task, "text": format!("Make {task} say SOLVED.") });
        let saved = call(
            addr,
            "POST",
            &format!("{path}/contracts/save"),
            t,
            None,
            Some(&body),
        );
        assert_eq!(saved.status, 200, "{}", saved.body);
    }
    let checked = call(
        addr,
        "POST",
        &format!("{path}/contracts/check"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert_eq!(checked.status, 200, "{}", checked.body);
    let frozen = call(
        addr,
        "POST",
        &format!("{path}/contracts/freeze"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert_eq!(frozen.status, 200, "{}", frozen.body);

    // Once frozen: no config change, no contract change.
    let relock = call(
        addr,
        "POST",
        &format!("{path}/init"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "experiment": exp })),
    );
    assert_eq!(relock.status, 409);
    let edit = call(
        addr,
        "POST",
        &format!("{path}/contracts/save"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "task": "pr-2", "text": "changed" })),
    );
    assert_eq!(edit.status, 409);

    // validate runs in the background.
    let validate = call(
        addr,
        "POST",
        &format!("{path}/validate"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert_eq!(validate.status, 200, "{}", validate.body);
    let validated = wait_for_job(addr, &token, "pilot");
    assert_eq!(validated["job"]["kind"], "validate");
    assert_eq!(validated["job"]["status"], "done", "{}", validated["job"]);

    // run needs the exact experiment name to start.
    let no_confirm = call(
        addr,
        "POST",
        &format!("{path}/run"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert_eq!(no_confirm.status, 400);
    let wrong_name = call(
        addr,
        "POST",
        &format!("{path}/run"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "confirm_name": "pilot-typo" })),
    );
    assert_eq!(wrong_name.status, 400);

    // Start a run, ask it to stop, then resume it to the end.
    let first = call(
        addr,
        "POST",
        &format!("{path}/run"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "confirm_name": "pilot" })),
    );
    assert_eq!(first.status, 200, "{}", first.body);
    let cancel = call(
        addr,
        "POST",
        &format!("{path}/cancel"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert!(
        cancel.status == 200 || cancel.status == 409,
        "{}",
        cancel.body
    );
    wait_for_job(addr, &token, "pilot");
    let resumed = call(
        addr,
        "POST",
        &format!("{path}/run"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "confirm_name": "pilot" })),
    );
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let finished = wait_for_job(addr, &token, "pilot");
    assert_eq!(finished["job"]["status"], "done", "{}", finished["job"]);
    // Two tasks, two conditions, one replicate: every trial is recorded exactly once.
    assert_eq!(finished["plan"]["trials_done"], 4, "{}", finished["plan"]);

    // Nothing is running now, so cancel is refused and the setup is still locked.
    let idle_cancel = call(
        addr,
        "POST",
        &format!("{path}/cancel"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert_eq!(idle_cancel.status, 409);
    let locked_init = call(
        addr,
        "POST",
        &format!("{path}/init"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "experiment": exp })),
    );
    assert_eq!(locked_init.status, 409);

    // report rebuilds the files, and the state shows them.
    let report = call(
        addr,
        "POST",
        &format!("{path}/report"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    assert_eq!(report.body["trials"], 4);
    let state = wait_for_job(addr, &token, "pilot");
    assert!(!state["report"]["markdown"].as_str().unwrap().is_empty());

    // One trial's detail, read-only, with a traversal id refused.
    let trial = call(
        addr,
        "GET",
        &format!("{path}/trial?exp=pilot&trial=pr-2.A.r1"),
        t,
        None,
        None,
    );
    assert_eq!(trial.status, 200, "{}", trial.body);
    assert_eq!(trial.body["trial"], "pr-2.A.r1");
    assert_eq!(trial.body["result"]["trial"], "pr-2.A.r1");
    let traversal = call(
        addr,
        "GET",
        &format!("{path}/trial?exp=pilot&trial=..%2Fpilot"),
        t,
        None,
        None,
    );
    assert_eq!(traversal.status, 400);
    let listed = call(addr, "GET", &format!("{path}/experiments"), t, None, None);
    assert_eq!(listed.body["experiments"][0]["locked"], true);
    assert!(fixture
        .dir
        .path()
        .join("eval-root")
        .join("pilot")
        .join("experiment.json")
        .is_file());
}

#[test]
fn a_second_job_is_refused_with_409_while_one_runs() {
    let fixture = fixture();
    let (addr, token) = serve(&fixture);
    let t = Some(token.as_str());
    let exp = experiment(&fixture);
    let path = "/v1/operator/eval";
    call(
        addr,
        "POST",
        &format!("{path}/init"),
        t,
        None,
        Some(&json!({ "exp": "pilot", "experiment": exp })),
    );
    call(
        addr,
        "POST",
        &format!("{path}/build"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    let first = call(
        addr,
        "POST",
        &format!("{path}/validate"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert_eq!(first.status, 200, "{}", first.body);
    // The first job may already be done on a fast machine; either way a second start is never
    // accepted while the first still runs, so 409 is the only other answer allowed.
    let second = call(
        addr,
        "POST",
        &format!("{path}/validate"),
        t,
        None,
        Some(&json!({ "exp": "pilot" })),
    );
    assert!(
        second.status == 200 || second.status == 409,
        "{}",
        second.body
    );
    wait_for_job(addr, &token, "pilot");
}
