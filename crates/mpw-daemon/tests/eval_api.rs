//! `/v1/operator/eval/*` end to end over loopback HTTP (`MPW-WP22`).
//!
//! The daemon is the real `mpw-daemon` binary with a home folder of its own, so the rules that
//! keep checkouts out of the home folder can be tested on any machine. The "agent" is `git
//! apply` of a prepared patch, or this test binary waiting at a gate; the owner's test is a
//! `git grep`; the "distiller" is `git show` writing a file. No model is called and nothing
//! here spends quota.

use mpw_core::op_log;
use mpw_core::record::CnfRecord;
use mpw_eval::config::{Condition, Experiment, OracleRule};
use mpw_eval::proc::git;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const EVAL: &str = "/v1/operator/eval";
/// Names the folder of a gate; only the fake agent and fake oracle see it.
const GATE: &str = "MPW_TEST_GATE";

struct Fixture {
    dir: tempfile::TempDir,
    repo: PathBuf,
    patches: PathBuf,
    project: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn exp(&self, name: &str) -> PathBuf {
        self.path("eval-root").join(name)
    }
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
        for condition in ["A", "B", "C"] {
            std::fs::write(patches.join(format!("{condition}-{name}.patch")), &patch).unwrap();
        }
    }
    let project = dir.path().join("project");
    // The owner token is kept under `.git`, so the project must look like a repository.
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(project.join(".mindplace").join("log")).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    Fixture {
        dir,
        repo,
        patches,
        project,
        home,
    }
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn plain(description: &str) -> Condition {
    Condition {
        description: description.into(),
        ..Condition::default()
    }
}

/// Two tasks, conditions A and B, one replicate: four trials.
fn experiment(fixture: &Fixture, name: &str) -> Experiment {
    let mut experiment = Experiment::template(name, &fixture.repo);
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
        ("A".to_owned(), plain("static")),
        ("B".to_owned(), plain("other")),
    ]);
    experiment.validate().unwrap();
    experiment
}

/// The command that runs [`fake_agent_gate`] in this test binary.
fn gate_command() -> Vec<String> {
    let exe = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    argv(&[&exe, "--exact", "fake_agent_gate", "--nocapture"])
}

/// Not a test of its own: with `MPW_TEST_GATE` set it is the fake agent (or oracle), which says
/// it started and waits until the gate is opened.
#[test]
fn fake_agent_gate() {
    let Some(gate) = std::env::var_os(GATE).map(PathBuf::from) else {
        return;
    };
    std::fs::write(gate.join("started"), "").unwrap();
    wait_until("the gate to open", || gate.join("release").exists());
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Reply {
    status: u16,
    body: Value,
}

struct Daemon {
    child: Child,
    _stdout: BufReader<ChildStdout>,
    addr: SocketAddr,
    token: String,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(fixture: &Fixture) -> Daemon {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mpw-daemon"))
        .arg("serve")
        .arg("--project")
        .arg(&fixture.project)
        .args(["--bind", "127.0.0.1:0", "--eval-root"])
        .arg(fixture.path("eval-root"))
        .env("HOME", &fixture.home)
        .env("USERPROFILE", &fixture.home)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let addr = line
        .split_once("http://")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("the daemon did not start: {line:?}"))
        .parse()
        .unwrap();
    let token =
        std::fs::read_to_string(fixture.project.join(".git/mpw-daemon-owner-token")).unwrap();
    Daemon {
        child,
        _stdout: stdout,
        addr,
        token: token.trim().to_owned(),
    }
}

impl Daemon {
    fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        origin: Option<&str>,
        body: Option<&Value>,
    ) -> Reply {
        let addr = self.addr;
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
        let text = raw.split_once("\r\n\r\n").map_or("", |(_, body)| body);
        Reply {
            status,
            body: serde_json::from_str(text).unwrap_or(Value::Null),
        }
    }

    fn get(&self, route: &str) -> Reply {
        let path = format!("{EVAL}/{route}");
        self.send("GET", &path, Some(&self.token), None, None)
    }

    fn post(&self, route: &str, body: Value) -> Reply {
        let path = format!("{EVAL}/{route}");
        self.send("POST", &path, Some(&self.token), None, Some(&body))
    }

    /// A `POST` that must succeed.
    fn ok(&self, route: &str, body: Value) -> Value {
        let reply = self.post(route, body);
        assert_eq!(reply.status, 200, "{route}: {}", reply.body);
        reply.body
    }

    /// A `POST` that must be refused with this status and error code.
    fn refused(&self, route: &str, body: Value, status: u16, code: &str) -> String {
        let reply = self.post(route, body);
        assert_eq!(reply.status, status, "{route}: {}", reply.body);
        assert_eq!(reply.body["error"]["code"], code, "{route}: {}", reply.body);
        reply.body["error"]["message"].as_str().unwrap().to_owned()
    }

    fn state(&self, exp: &str) -> Value {
        let reply = self.get(&format!("state?exp={exp}"));
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.body
    }

    /// Waits until the background job of `exp` is no longer running, then returns the state.
    fn finished(&self, exp: &str) -> Value {
        let mut state = Value::Null;
        wait_until("the job to end", || {
            state = self.state(exp);
            state["job"]["status"] != "running"
        });
        state
    }

    /// Writes the experiment with a work folder, and builds its task set.
    fn prepare(&self, fixture: &Fixture, experiment: &Experiment) -> Value {
        self.ok(
            "init",
            json!({
                "exp": experiment.name,
                "experiment": experiment,
                "work_dir": fixture.path("work"),
            }),
        );
        self.ok("build", json!({ "exp": experiment.name }))
    }

    /// Starts a run and waits for it to succeed.
    fn run(&self, exp: &str, filter: Value) -> Value {
        let mut body = json!({ "exp": exp, "confirm_name": exp });
        for (key, value) in filter.as_object().unwrap() {
            body[key] = value.clone();
        }
        self.ok("run", body);
        let state = self.finished(exp);
        assert_eq!(state["job"]["status"], "done", "{}", state["job"]);
        state
    }
}

fn row<'a>(state: &'a Value, trial: &str) -> &'a Value {
    state["plan"]["trials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["trial"] == trial)
        .unwrap_or_else(|| panic!("no trial {trial} in {}", state["plan"]))
}

fn task_in(state: &Value, split: &str) -> String {
    state["taskset"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["split"] == split)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn save_contracts(daemon: &Daemon, exp: &str) {
    for task in ["pr-2", "pr-3"] {
        let text = format!("Make {task} say SOLVED.");
        daemon.ok(
            "contracts/save",
            json!({ "exp": exp, "task": task, "text": text }),
        );
    }
}

#[test]
fn the_eval_api_refuses_callers_without_owner_credential_or_same_origin() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let path = format!("{EVAL}/experiments");
    let anonymous = daemon.send("GET", &path, None, None, None);
    assert_eq!(anonymous.status, 403);
    let wrong = daemon.send("GET", &path, Some("00"), None, None);
    assert_eq!(wrong.status, 403);
    let token = Some(daemon.token.as_str());
    let foreign = daemon.send("GET", &path, token, Some("https://evil.example"), None);
    assert_eq!(foreign.status, 403);
    let owner = daemon.get("experiments");
    assert_eq!(owner.status, 200);
    assert_eq!(owner.body["experiments"], json!([]));
}

#[test]
fn an_experiment_runs_from_setup_to_report_and_each_lock_holds() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let exp = experiment(&fixture, "pilot");
    let built = daemon.prepare(&fixture, &exp);
    assert_eq!(built["task_ids"], json!(["pr-2", "pr-3"]));

    // A traversal id or an unknown task is refused before anything is written.
    for task in ["../x", "pr-99"] {
        daemon.refused(
            "contracts/save",
            json!({ "exp": "pilot", "task": task, "text": "t" }),
            400,
            "MPW_INVALID_INPUT",
        );
    }
    save_contracts(&daemon, "pilot");
    daemon.ok("contracts/check", json!({ "exp": "pilot" }));
    let frozen = daemon.ok("contracts/freeze", json!({ "exp": "pilot" }));
    let state = daemon.state("pilot");
    assert_eq!(state["contracts"]["verified"], true);
    assert_eq!(state["contracts"]["error"], Value::Null);
    assert_eq!(state["contracts"]["frozen"]["files"], frozen["files"]);

    // Frozen: the contracts and the task set are fixed, the other settings are not.
    let locked = [
        ("contracts/freeze", json!({ "exp": "pilot" })),
        (
            "contracts/save",
            json!({ "exp": "pilot", "task": "pr-2", "text": "changed" }),
        ),
        (
            "contracts/import",
            json!({ "exp": "pilot", "contracts": {} }),
        ),
        ("build", json!({ "exp": "pilot" })),
    ];
    for (route, body) in &locked {
        daemon.refused(route, body.clone(), 409, "MPW_EVAL_LOCKED");
    }
    let mut reseeded = exp.clone();
    reseeded.seed = "another".into();
    daemon.refused(
        "init",
        json!({ "exp": "pilot", "experiment": reseeded }),
        409,
        "MPW_EVAL_LOCKED",
    );
    let mut tuned = exp.clone();
    tuned.effort = "low".into();
    daemon.ok("init", json!({ "exp": "pilot", "experiment": tuned }));
    daemon.ok("init", json!({ "exp": "pilot", "experiment": exp }));

    daemon.ok("validate", json!({ "exp": "pilot" }));
    let validated = daemon.finished("pilot");
    assert_eq!(validated["job"]["kind"], "validate");
    assert_eq!(validated["job"]["status"], "done", "{}", validated["job"]);
    assert_eq!(validated["job"]["result"]["invalid"], json!([]));

    // Nothing starts without the exact name, or with a field nobody reads.
    for body in [
        json!({ "exp": "pilot" }),
        json!({ "exp": "pilot", "confirm_name": "pilot-typo" }),
        json!({ "exp": "pilot", "confirm_name": "pilot", "maxTrials": 1 }),
        json!({ "exp": "pilot", "confirm_name": "pilot", "condition": ["A"] }),
    ] {
        daemon.refused("run", body, 400, "MPW_INVALID_INPUT");
    }
    assert!(!fixture.exp("pilot").join("meta.json").exists());

    // Filters, then the cap, then the rest.
    let state = daemon.run(
        "pilot",
        json!({ "conditions": ["A"], "tasks": ["pr-2"], "replicates": [1] }),
    );
    assert_eq!(state["job"]["result"]["ran"], 1);
    assert_eq!(row(&state, "pr-2.A.r1")["status"], "passed");
    assert_eq!(row(&state, "pr-2.B.r1")["status"], Value::Null);
    let state = daemon.run("pilot", json!({ "max_trials": 1 }));
    assert_eq!(state["job"]["result"]["ran"], 1);
    assert_eq!(state["plan"]["trials_done"], 2);
    let state = daemon.run("pilot", json!({}));
    assert_eq!(state["plan"]["trials_done"], 4, "{}", state["plan"]);
    assert_eq!(state["plan"]["trials"].as_array().unwrap().len(), 4);
    assert_eq!(state["work_dir_error"], Value::Null);
    assert!(state["work_dir"].as_str().unwrap().ends_with("work"));

    // A started run fixes the whole setup.
    for (route, body) in [
        ("init", json!({ "exp": "pilot", "experiment": exp })),
        ("validate", json!({ "exp": "pilot" })),
        ("build", json!({ "exp": "pilot" })),
        ("contracts/freeze", json!({ "exp": "pilot" })),
    ] {
        daemon.refused(route, body, 409, "MPW_EVAL_LOCKED");
    }
    daemon.refused("cancel", json!({ "exp": "pilot" }), 409, "MPW_EVAL_BUSY");

    // A file edited by hand is noticed before anything starts.
    let mut edited = exp.clone();
    edited.effort = "low".into();
    edited.save(&fixture.exp("pilot")).unwrap();
    daemon.refused(
        "run",
        json!({ "exp": "pilot", "confirm_name": "pilot" }),
        409,
        "MPW_EVAL_LOCKED",
    );
    exp.save(&fixture.exp("pilot")).unwrap();

    let report = daemon.ok("report", json!({ "exp": "pilot" }));
    assert_eq!(report["trials"], 4);
    let state = daemon.state("pilot");
    assert!(!state["report"]["markdown"].as_str().unwrap().is_empty());

    let trial = daemon.get("trial?exp=pilot&trial=pr-2.A.r1");
    assert_eq!(trial.status, 200, "{}", trial.body);
    assert_eq!(trial.body["result"]["trial"], "pr-2.A.r1");
    assert_eq!(trial.body["change_patch"]["truncated"], false);
    assert_eq!(daemon.get("trial?exp=pilot&trial=..%2Fpilot").status, 400);
    let listed = daemon.get("experiments").body;
    assert_eq!(listed["experiments"][0]["locked"], true);
    assert_eq!(listed["experiments"][0]["effort"], "high");
    assert_eq!(listed["experiments"][0]["trials_recorded"], 4);
    assert_eq!(listed["experiments"][0]["error"], Value::Null);
}

#[test]
fn one_job_at_a_time_and_a_cancelled_run_resumes() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let gate = fixture.path("gate");
    std::fs::create_dir_all(&gate).unwrap();
    let mut exp = experiment(&fixture, "pilot");
    exp.agent = gate_command();
    exp.env
        .insert(GATE.into(), gate.to_string_lossy().into_owned());
    daemon.prepare(&fixture, &exp);
    daemon.ok("init", json!({ "exp": "other", "repo": fixture.repo }));

    let confirm = json!({ "exp": "pilot", "confirm_name": "pilot" });
    daemon.ok("run", confirm.clone());
    wait_until("the first trial's agent", || gate.join("started").exists());

    // The first trial's agent is running: nothing else starts or changes.
    for (route, body) in [
        ("validate", json!({ "exp": "pilot" })),
        ("run", confirm.clone()),
        ("init", json!({ "exp": "pilot", "experiment": exp })),
        ("build", json!({ "exp": "pilot" })),
        ("contracts/check", json!({ "exp": "pilot" })),
        ("report", json!({ "exp": "pilot" })),
    ] {
        daemon.refused(route, body, 409, "MPW_EVAL_BUSY");
    }
    let state = daemon.state("pilot");
    assert_eq!(state["job"]["status"], "running");
    assert_eq!(
        state["active_job"],
        json!({ "kind": "run", "experiment": "pilot" })
    );
    // Another experiment sees who holds the slot.
    let other = daemon.state("other");
    assert_eq!(other["job"], Value::Null);
    assert_eq!(other["active_job"], state["active_job"]);
    let cancel = daemon.ok("cancel", json!({ "exp": "pilot" }));
    assert_eq!(cancel["cancelling"], true);
    std::fs::write(gate.join("release"), "").unwrap();

    let state = daemon.finished("pilot");
    assert_eq!(state["job"]["status"], "cancelled", "{}", state["job"]);
    assert_eq!(state["job"]["result"]["ran"], 1);
    assert_eq!(state["plan"]["trials_done"], 1, "{}", state["plan"]);
    assert_eq!(state["active_job"], Value::Null);

    let state = daemon.run("pilot", json!({}));
    assert_eq!(state["job"]["result"]["skipped_done"], 1);
    assert_eq!(state["job"]["result"]["ran"], 3);
    assert_eq!(state["plan"]["trials_done"], 4);
}

#[test]
fn a_run_asked_for_during_validation_writes_no_meta() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let gate = fixture.path("gate");
    std::fs::create_dir_all(&gate).unwrap();
    let mut exp = experiment(&fixture, "pilot");
    // The owner's test command is the gate, so validation stays busy until it is opened.
    exp.oracles[0].argv = gate_command();
    exp.env
        .insert(GATE.into(), gate.to_string_lossy().into_owned());
    daemon.prepare(&fixture, &exp);

    daemon.ok("validate", json!({ "exp": "pilot" }));
    wait_until("the first oracle run", || gate.join("started").exists());
    daemon.refused(
        "run",
        json!({ "exp": "pilot", "confirm_name": "pilot" }),
        409,
        "MPW_EVAL_BUSY",
    );
    daemon.refused("validate", json!({ "exp": "pilot" }), 409, "MPW_EVAL_BUSY");
    daemon.refused("cancel", json!({ "exp": "pilot" }), 409, "MPW_EVAL_BUSY");
    assert!(!fixture.exp("pilot").join("meta.json").exists());
    std::fs::write(gate.join("release"), "").unwrap();
    assert_eq!(daemon.finished("pilot")["job"]["status"], "done");
    assert!(!fixture.exp("pilot").join("meta.json").exists());
}

#[test]
fn a_missing_agent_cli_fails_the_job_without_locking_the_experiment() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let mut exp = experiment(&fixture, "pilot");
    exp.cli_versions = vec![argv(&["git", "no-such-command"])];
    daemon.prepare(&fixture, &exp);
    daemon.ok("run", json!({ "exp": "pilot", "confirm_name": "pilot" }));
    let state = daemon.finished("pilot");
    assert_eq!(state["job"]["status"], "failed", "{}", state["job"]);
    assert_eq!(state["job"]["error_code"], "MPW_UNAVAILABLE");
    assert_eq!(state["meta"], Value::Null);
}

#[test]
fn a_draft_is_created_from_a_repository_and_completed_later() {
    let fixture = fixture();
    let daemon = serve(&fixture);

    let created = daemon.ok("init", json!({ "exp": "pilot", "repo": fixture.repo }));
    assert_eq!(created["ready"], false);
    assert!(created["not_ready"].as_str().unwrap().contains("model"));
    assert_eq!(created["experiment"]["model"], "");
    let repo = created["experiment"]["repo"].as_str().unwrap().to_owned();
    assert!(!repo.starts_with(r"\\?\"), "{repo}");

    let listed = daemon.get("experiments").body;
    assert_eq!(listed["experiments"][0]["effort"], "");
    assert_eq!(listed["experiments"][0]["ready"], false);
    assert_eq!(daemon.state("pilot")["ready"], false);

    // A draft can build its task set, but nothing that needs a model starts.
    daemon.ok(
        "init",
        json!({ "exp": "pilot", "work_dir": fixture.path("work") }),
    );
    daemon.ok("build", json!({ "exp": "pilot" }));
    for (route, body) in [
        ("validate", json!({ "exp": "pilot" })),
        ("run", json!({ "exp": "pilot", "confirm_name": "pilot" })),
    ] {
        let message = daemon.refused(route, body, 400, "MPW_INVALID_INPUT");
        assert!(message.contains("model"), "{message}");
    }

    let mut draft = daemon.state("pilot")["experiment"].clone();
    draft["model"] = json!("model-x");
    draft["effort"] = json!("high");
    let updated = daemon.ok("init", json!({ "exp": "pilot", "experiment": draft }));
    assert_eq!(updated["ready"], true, "{updated}");
    // An update that names only the experiment keeps what is stored.
    let kept = daemon.ok("init", json!({ "exp": "pilot" }));
    assert_eq!(kept["experiment"]["model"], "model-x");

    // What `mpw eval init` writes opens as a draft too.
    Experiment::template("cli", &fixture.repo)
        .save(&fixture.exp("cli"))
        .unwrap();
    assert_eq!(daemon.state("cli")["ready"], false);

    // A file that cannot be read is reported, and never written over by a template.
    std::fs::create_dir_all(fixture.exp("broken")).unwrap();
    let file = fixture.exp("broken").join("experiment.json");
    std::fs::write(&file, "not json").unwrap();
    daemon.refused(
        "init",
        json!({ "exp": "broken", "repo": fixture.repo }),
        400,
        "MPW_INVALID_INPUT",
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "not json");
    let listed = daemon.get("experiments").body;
    let broken = &listed["experiments"][0];
    assert_eq!(broken["id"], "broken");
    assert_eq!(broken["effort"], Value::Null);
    assert!(broken["error"]
        .as_str()
        .unwrap()
        .contains("experiment.json"));

    for body in [
        json!({ "exp": "none" }),
        json!({ "exp": "pilot.", "repo": fixture.repo }),
        json!({ "exp": "typo", "repository": fixture.repo }),
    ] {
        daemon.refused("init", body, 400, "MPW_INVALID_INPUT");
    }
}

#[test]
fn a_work_folder_that_would_break_isolation_is_refused() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let exp = experiment(&fixture, "pilot");
    let refused = [
        fixture.home.join("work"),
        fixture.repo.join("work"),
        fixture.project.join(".mindplace").join("work"),
        fixture.exp("pilot").join("work"),
        fixture.path("work").join("..").join("home").join("work"),
        PathBuf::from("relative/work"),
    ];
    for work in &refused {
        daemon.refused(
            "init",
            json!({ "exp": "pilot", "experiment": exp, "work_dir": work }),
            400,
            "MPW_INVALID_INPUT",
        );
    }
    // Nothing was written by the refused requests.
    assert!(!fixture.exp("pilot").exists());

    // Without a work folder nothing checks anything out.
    daemon.ok("init", json!({ "exp": "pilot", "experiment": exp }));
    daemon.ok("build", json!({ "exp": "pilot" }));
    for (route, body) in [
        ("validate", json!({ "exp": "pilot" })),
        ("run", json!({ "exp": "pilot", "confirm_name": "pilot" })),
    ] {
        let message = daemon.refused(route, body, 400, "MPW_INVALID_INPUT");
        assert!(message.contains("work_dir"), "{message}");
    }
    assert!(!fixture.exp("pilot").join("meta.json").exists());

    // A stored folder is checked again: the setup may have changed since.
    std::fs::write(
        fixture.exp("pilot").join("operator.json"),
        json!({ "work_dir": fixture.repo.join("work") }).to_string(),
    )
    .unwrap();
    daemon.refused(
        "validate",
        json!({ "exp": "pilot" }),
        400,
        "MPW_INVALID_INPUT",
    );
    assert!(daemon.state("pilot")["work_dir_error"]
        .as_str()
        .unwrap()
        .contains("repository"));
}

fn record(value: Value) -> CnfRecord {
    serde_json::from_value(value).unwrap()
}

fn node(key: &str, kind: &str, title: &str) -> CnfRecord {
    record(json!({
        "op": "upsert", "key": key, "kind": kind, "title": title,
        "summary": format!("About {title}"), "base_rev": 0,
        "evidence": [{
            "src": format!("src:v1:{}", "a".repeat(64)),
            "msg": 0, "span": [0, 10],
            "sha": format!("sha256:{}", "b".repeat(64)),
        }],
    }))
}

#[test]
fn building_maps_each_task_to_its_mpw_task_when_the_project_has_one() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let project = fixture.path("mpw-project");
    std::fs::create_dir_all(&project).unwrap();
    op_log::append_records(
        &project,
        "01ARZ3NDEKTSV4RRFFQ69G5F01",
        &[
            node("mpw/topic/mpw", "topic", "MPW"),
            node("mpw/task/pr-2", "task", "Add a"),
        ],
    )
    .unwrap();
    let mut exp = experiment(&fixture, "pilot");
    exp.mpw_project = Some(project.clone());
    let built = daemon.prepare(&fixture, &exp);
    assert_eq!(built["mpw_tasks"], 1);
    let tasks = daemon.state("pilot")["taskset"]["tasks"].clone();
    assert_eq!(tasks[0]["mpw_task"], "mpw/task/pr-2");
    assert_eq!(tasks[1]["mpw_task"], Value::Null);

    // Changing the project maps again, also once a frozen setup can no longer build.
    save_contracts(&daemon, "pilot");
    daemon.ok("contracts/freeze", json!({ "exp": "pilot" }));
    let mapped = |daemon: &Daemon| daemon.state("pilot")["taskset"]["tasks"][0]["mpw_task"].clone();
    exp.mpw_project = None;
    daemon.ok("init", json!({ "exp": "pilot", "experiment": exp }));
    assert_eq!(mapped(&daemon), Value::Null);
    exp.mpw_project = Some(project);
    daemon.ok("init", json!({ "exp": "pilot", "experiment": exp }));
    assert_eq!(mapped(&daemon), "mpw/task/pr-2");
    daemon.refused(
        "contracts/check",
        json!({ "exp": "pilot", "limt": 1 }),
        400,
        "MPW_INVALID_INPUT",
    );
}

#[test]
fn contracts_are_imported_in_one_large_request_and_read_back() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let exp = experiment(&fixture, "pilot");
    daemon.prepare(&fixture, &exp);
    daemon.ok(
        "contracts/save",
        json!({ "exp": "pilot", "task": "pr-2", "text": "old draft" }),
    );

    // Together well over the 64 KiB other routes accept.
    let large = |letter: &str| letter.repeat(50 * 1024);
    let both = json!({ "pr-2": large("a"), "pr-3": large("b") });
    let imported = daemon.ok(
        "contracts/import",
        json!({ "exp": "pilot", "contracts": both }),
    );
    assert_eq!(imported["imported"], 2);
    let read = daemon.get("contracts?exp=pilot").body;
    assert_eq!(read["contracts"], both);
    assert_eq!(read["frozen"], Value::Null);
    let contracts = daemon.state("pilot")["contracts"].clone();
    assert_eq!(contracts["drafts"], json!(["pr-2", "pr-3"]));
    assert_eq!(contracts["verified"], false);
    assert!(contracts["error"].as_str().unwrap().contains("not frozen"));

    // One bad entry leaves every draft as it was.
    daemon.refused(
        "contracts/import",
        json!({ "exp": "pilot", "contracts": { "pr-2": "new", "pr-99": "x" } }),
        400,
        "MPW_INVALID_INPUT",
    );
    assert_eq!(daemon.get("contracts?exp=pilot").body["contracts"], both);
    // An import replaces the whole set.
    daemon.ok(
        "contracts/import",
        json!({ "exp": "pilot", "contracts": { "pr-3": "only" } }),
    );
    assert_eq!(
        daemon.get("contracts?exp=pilot").body["contracts"],
        json!({ "pr-3": "only" })
    );
    // One contract keeps its own limit.
    let message = daemon.refused(
        "contracts/save",
        json!({ "exp": "pilot", "task": "pr-2", "text": "x".repeat(70 * 1024) }),
        400,
        "MPW_INVALID_INPUT",
    );
    assert!(message.contains("at most"), "{message}");
}

#[test]
fn a_learning_condition_shows_its_lessons_and_a_long_patch_is_cut() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let mut exp = experiment(&fixture, "pilot");
    let mut learning = plain("learns");
    // The fake distiller writes the lessons file of the trial it is told about.
    learning.learn = vec![argv(&[
        "git",
        "show",
        "-s",
        "--format=format:[\"fake-lesson\"]",
        "--output={trial_dir}/lessons.json",
        "HEAD",
    ])];
    exp.conditions = BTreeMap::from([("C".to_owned(), learning)]);
    daemon.prepare(&fixture, &exp);
    let state = daemon.state("pilot");
    let train = task_in(&state, "train");
    let held_out = task_in(&state, "held_out");

    // The held-out task's agent writes far more than the preview shows.
    let lines: String = (0..4000)
        .map(|n| format!("+line {n:04} of a long file ✖\n"))
        .collect();
    let patch = format!(
        "diff --git a/src/long.txt b/src/long.txt\nnew file mode 100644\n--- /dev/null\n\
         +++ b/src/long.txt\n@@ -0,0 +1,4000 @@\n{lines}"
    );
    std::fs::write(fixture.patches.join(format!("C-{held_out}.patch")), patch).unwrap();
    daemon.run("pilot", json!({}));

    let taught = daemon
        .get(&format!("trial?exp=pilot&trial={train}.C.r1"))
        .body;
    assert_eq!(taught["lessons"], json!(["fake-lesson"]), "{taught}");
    let long = daemon
        .get(&format!("trial?exp=pilot&trial={held_out}.C.r1"))
        .body;
    assert_eq!(long["lessons"], Value::Null);
    assert_eq!(long["change_patch"]["truncated"], true);
    let shown = long["change_patch"]["preview"].as_str().unwrap();
    assert!(shown.len() <= 64 * 1024, "{}", shown.len());
    assert!(!shown.contains('\u{fffd}'));
}

#[test]
fn a_retried_trial_shows_its_newest_attempt() {
    let fixture = fixture();
    let daemon = serve(&fixture);
    let flag = fixture.path("ready-flag");
    let mut exp = experiment(&fixture, "pilot");
    let mut needs_flag = plain("fails to prepare until the flag exists");
    needs_flag.prepare = vec![argv(&["git", "hash-object", &flag.to_string_lossy()])];
    exp.conditions = BTreeMap::from([("A".to_owned(), needs_flag)]);
    daemon.prepare(&fixture, &exp);
    let filter = json!({ "tasks": ["pr-2"] });

    let state = daemon.run("pilot", filter.clone());
    assert_eq!(state["job"]["result"]["setup_errors"], 1);
    let first = daemon.get("trial?exp=pilot&trial=pr-2.A.r1").body;
    assert_eq!(first["result"]["status"], "setup_error");

    std::fs::write(&flag, "").unwrap();
    let state = daemon.run("pilot", filter);
    assert_eq!(state["job"]["result"]["passed"], 1);
    let retried = daemon.get("trial?exp=pilot&trial=pr-2.A.r1").body;
    assert_eq!(retried["result"]["status"], "passed", "{retried}");
    assert!(retried["change_patch"]["preview"]
        .as_str()
        .unwrap()
        .contains("SOLVED-a"));
    assert_eq!(row(&state, "pr-2.A.r1")["status"], "passed");
    assert_eq!(
        daemon.get("experiments").body["experiments"][0]["trials_recorded"],
        1
    );
}
