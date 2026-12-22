//! `MPW-WP11`: the read API the UI uses, over a project with test data.

use mpw_core::claims::{ClaimStore, Clock, DispatchId};
use mpw_core::op_log;
use mpw_core::record::CnfRecord;
use mpw_core::SqliteStore;
use mpw_daemon::board::Board;
use mpw_daemon::http::{Server, ServerConfig};
use mpw_github::api::{CheckRun, Comment, GithubApi, Issue, OpenState, PullRequest, Review};
use mpw_github::mirror::{Mirror, MirrorConfig};
use mpw_github::{GithubError, GithubResult};
use mpw_notify::{Settings, Summary};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tempfile::TempDir;

const HOUR: i64 = 3_600_000;
const NOW: i64 = 1_800_000_000_000;

#[derive(Clone)]
struct ManualClock(Arc<AtomicI64>);

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn evidence() -> Value {
    json!([{
        "src": format!("src:v1:{}", "a".repeat(64)),
        "msg": 0, "span": [0, 10],
        "sha": format!("sha256:{}", "b".repeat(64)),
    }])
}

fn record(value: Value) -> CnfRecord {
    serde_json::from_value(value).expect("valid record")
}

fn node(key: &str, kind: &str, title: &str, attrs: Value) -> CnfRecord {
    record(json!({
        "op": "upsert", "key": key, "kind": kind, "title": title,
        "summary": format!("About {title}"), "attrs": attrs,
        "evidence": evidence(), "base_rev": 0,
    }))
}

fn task(name: &str, status: &str, importance: u32) -> CnfRecord {
    node(
        &format!("demo/task/{name}"),
        "task",
        &format!("Task {name}"),
        json!({ "status": status, "importance": importance }),
    )
}

fn key(name: &str) -> String {
    format!("demo/task/{name}")
}

fn append(root: &Path, session: u32, records: &[CnfRecord]) {
    let ulid = format!("01ARZ3NDEKTSV4RRFFQ69G5F{session:02}");
    op_log::append_records(root, &ulid, records).unwrap();
}

struct Fixture {
    dir: TempDir,
}

/// Eleven tasks, a rule chain, and claims made `NOW - 10h`: a question, a task in review
/// that was reworked three times, a running one with a stale heartbeat, and a blocked one.
fn fixture() -> Fixture {
    let dir = TempDir::new().unwrap();
    let mut records = vec![node("demo/topic/demo", "topic", "Demo project", json!({}))];
    for number in 1..=8 {
        records.push(task(&format!("ready{number}"), "ready", number));
    }
    for (name, status) in [
        ("running", "ready"),
        ("review", "ready"),
        ("blocked", "ready"),
        ("old", "done"),
    ] {
        records.push(task(name, status, 1));
    }
    records.push(node(
        "demo/rule/a1",
        "rule",
        "Check your work",
        json!({ "clause": "R-001" }),
    ));
    records.push(node(
        "demo/rule/b1",
        "rule",
        "Keep it small",
        json!({ "clause": "R-002" }),
    ));
    records.push(record(json!({
        "op": "supersede", "key": "demo/rule/a2", "kind": "rule", "supersedes": "demo/rule/a1",
        "title": "Check your work, and say how", "summary": "Newer",
        "attrs": { "clause": "R-001", "change": "amend" },
        "evidence": evidence(), "base_rev": 0,
    })));
    // `node()` sets no body, so the task with a body is written directly.
    records.push(record(json!({
        "op": "upsert", "key": "demo/task/detail", "kind": "task", "title": "Task with a body",
        "summary": "A task that waits on another one.",
        "body": "Intro line\n- [x] first thing\n* [ ] second thing\n- not a check\n\u{7}bell",
        "attrs": {
            "status": "blocked", "importance": 7,
            "environment": "Local Windows", "lock": "mpw-ui",
        },
        "evidence": evidence(), "base_rev": 0,
    })));
    records.push(record(json!({
        "op": "link", "from": "demo/task/detail", "rel": "depends_on", "to": "demo/task/old",
        "evidence": evidence(),
    })));
    records.push(record(json!({
        "op": "link", "from": "demo/task/ready1", "rel": "depends_on", "to": "demo/task/detail",
        "evidence": evidence(),
    })));
    append(dir.path(), 1, &records);

    let clock = ManualClock(Arc::new(AtomicI64::new(NOW - 10 * HOUR)));
    let index = {
        let mut index = SqliteStore::open_in_memory().unwrap();
        index.rebuild(dir.path()).unwrap();
        index
    };
    let mut claims = ClaimStore::open_with_clock(
        &ClaimStore::project_claims_path(dir.path()),
        Box::new(clock.clone()),
    )
    .unwrap();
    let day = 24 * HOUR;
    let running = claims
        .claim(&index, &key("running"), "agent-one", day)
        .unwrap();
    claims
        .checkpoint(&key("running"), &running.dispatch, "wrote the parser")
        .unwrap();

    let review = claims
        .claim(&index, &key("review"), "agent-two", day)
        .unwrap();
    for round in 0..3 {
        claims
            .report_done(
                &key("review"),
                &review.dispatch,
                &format!("done, round {round}"),
            )
            .unwrap();
        claims
            .rework(&key("review"), &review.dispatch, "reviewer", Some("again"))
            .unwrap();
    }
    claims
        .report_done(&key("review"), &review.dispatch, "finally done")
        .unwrap();
    claims
        .ask(&key("running"), &running.dispatch, "Which folder?")
        .unwrap();

    let blocked = claims
        .claim(&index, &key("blocked"), "agent-three", day)
        .unwrap();
    claims
        .block(
            &key("blocked"),
            &blocked.dispatch,
            "needs an owner decision",
        )
        .unwrap();
    Fixture { dir }
}

fn board(fixture: &Fixture) -> Board {
    Board::open(fixture.dir.path()).unwrap()
}

fn names(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["key"].as_str().unwrap())
        .collect()
}

#[test]
fn home_lists_projects_what_needs_a_person_and_what_runs_long() {
    let fixture = fixture();
    let home = board(&fixture).home(NOW).unwrap();

    let project = &home["projects"][0];
    assert_eq!(project["id"], "demo");
    assert_eq!(project["name"], "Demo project");
    assert_eq!(project["active"], 2);
    assert_eq!(project["rules"], 2, "rules in effect, not versions");
    assert_eq!(project["done_last_7_days"], 0);
    assert_eq!(project["oldest_active_since_ms"], NOW - 10 * HOUR);

    let kinds: Vec<(&str, &str)> = home["needs_you"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["kind"].as_str().unwrap(),
                item["task"].as_str().unwrap(),
            )
        })
        .collect();
    let want = [
        ("blocked", key("blocked")),
        ("question", key("running")),
        ("review", key("review")),
    ];
    for (kind, task) in &want {
        assert!(
            kinds.contains(&(kind, task.as_str())),
            "{kind} {task}: {kinds:?}"
        );
    }
    let question = home["needs_you"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "question")
        .unwrap();
    assert_eq!(question["text"], "Which folder?");
    assert_eq!(question["by"], "agent-one");
    let review = home["needs_you"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "review")
        .unwrap();
    assert_eq!(review["text"], "finally done");

    let groups = home["in_progress"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["project"], "demo");
    let held: Vec<&str> = names(&groups[0]["tasks"]);
    assert_eq!(held, [key("review").as_str(), key("running").as_str()]);
    let running = &groups[0]["tasks"][1];
    assert_eq!(running["owner"], "agent-one");
    assert_eq!(running["last_note"], "wrote the parser");

    // A held task that has been quiet for 10 hours is flagged; so is the reworked one.
    let long: Vec<(&str, Vec<&str>)> = home["running_long"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            let codes = task["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w["code"].as_str().unwrap())
                .collect();
            (task["key"].as_str().unwrap(), codes)
        })
        .collect();
    let codes_of = |name: &str| {
        long.iter()
            .find(|(task, _)| *task == key(name))
            .map(|(_, codes)| codes.clone())
            .unwrap_or_default()
    };
    assert_eq!(codes_of("running"), ["stale_heartbeat", "slow_in_status"]);
    assert_eq!(codes_of("review"), ["review_loop"]);
}

#[test]
fn a_task_in_detail_has_its_checklist_neighbours_and_rules() {
    let fixture = fixture();
    let detail = board(&fixture)
        .task("demo", "demo/task/detail", NOW)
        .unwrap();
    assert_eq!(detail["title"], "Task with a body");
    assert_eq!(detail["status"], "blocked");
    assert_eq!(detail["environment"], "Local Windows");
    assert_eq!(detail["lock"], "mpw-ui");
    assert_eq!(
        detail["acceptance"],
        json!([
            { "text": "first thing", "done": true },
            { "text": "second thing", "done": false },
        ])
    );
    assert!(
        !detail["body"].as_str().unwrap().contains('\u{7}'),
        "control characters are removed"
    );
    assert_eq!(detail["prerequisites"][0]["key"], key("old"));
    assert_eq!(detail["prerequisites"][0]["status"], "done");
    assert_eq!(detail["opens"][0]["key"], key("ready1"));
    assert_eq!(detail["opens"][0]["status"], "ready");
    let rules: Vec<&str> = detail["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rule| rule["clause"].as_str().unwrap())
        .collect();
    assert_eq!(rules, ["R-001", "R-002"]);
    assert!(detail["ruleset_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(detail["since_ms"].is_i64());
}

#[test]
fn task_detail_refuses_unknown_wrong_kind_and_foreign_tasks() {
    let fixture = fixture();
    let board = board(&fixture);
    assert!(board.task("demo", "demo/task/nope", NOW).is_err());
    assert!(board.task("demo", "demo/rule/a2", NOW).is_err());
    assert!(board.task("nope", "demo/task/old", NOW).is_err());
    assert!(board.task("demo", "other/task/old", NOW).is_err());
}

#[test]
fn the_rule_budget_reports_each_role_against_its_budget() {
    let fixture = fixture();
    let budget = board(&fixture).rules_budget("demo").unwrap();
    let roles = budget["roles"].as_array().unwrap();
    let names: Vec<&str> = roles.iter().map(|r| r["role"].as_str().unwrap()).collect();
    assert_eq!(names, ["implementor", "reviewer", "planner"]);
    let budgets: Vec<u64> = roles
        .iter()
        .map(|r| r["budget_tokens"].as_u64().unwrap())
        .collect();
    assert_eq!(budgets, [2000, 3000, 4000]);
    for role in roles {
        assert!(role["tokens"].as_u64().unwrap() > 0, "{role}");
        assert!(role["tokens"].as_u64().unwrap() <= role["budget_tokens"].as_u64().unwrap());
        assert_eq!(role["included"], 2);
    }
    assert!(board(&fixture).rules_budget("nope").is_err());
}

#[test]
fn nothing_is_flagged_for_a_fresh_claim() {
    let fixture = fixture();
    // Eleven minutes after the claims, nothing is stale or slow. The reworked task is still
    // flagged, because three rounds of requested changes do not age away.
    let home = board(&fixture).home(NOW - 10 * HOUR + 11 * 60_000).unwrap();
    let flags: Vec<(&str, &str)> = home["running_long"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|task| {
            task["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .map(move |warning| {
                    (
                        task["key"].as_str().unwrap(),
                        warning["code"].as_str().unwrap(),
                    )
                })
        })
        .collect();
    assert_eq!(flags, [("demo/task/review", "review_loop")]);
}

#[test]
fn a_project_has_three_lanes_of_five_and_a_rule_chain_newest_first() {
    let fixture = fixture();
    let project = board(&fixture).project("demo", NOW).unwrap();

    let now = &project["lanes"]["now"];
    assert_eq!(
        now["total"],
        8 + 2 + 1,
        "ready tasks and the three held ones count as Now"
    );
    assert_eq!(now["tasks"].as_array().unwrap().len(), 5);
    assert_eq!(now["has_more"], true);
    // Importance first: the highest of the ready tasks.
    assert_eq!(now["tasks"][0]["key"], key("ready8"));
    assert_eq!(project["lanes"]["last_done"]["tasks"][0]["key"], key("old"));

    let chain = project["chain"].as_array().unwrap();
    let order: Vec<&str> = chain
        .iter()
        .map(|entry| entry["key"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["demo/rule/a2", "demo/rule/b1", "demo/rule/a1"]);
    assert_eq!(chain[0]["effective"], true);
    assert_eq!(chain[0]["change"], "amend");
    assert_eq!(chain[0]["supersedes"], json!(["demo/rule/a1"]));
    assert_eq!(chain[2]["effective"], false);
    assert_eq!(chain[2]["superseded_by"], json!(["demo/rule/a2"]));
    assert_eq!(project["ruleset"]["count"], 2);
}

#[test]
fn load_more_pages_a_lane_to_its_end() {
    let fixture = fixture();
    let board = board(&fixture);
    let mut seen = Vec::new();
    let mut offset = 0;
    loop {
        let page = board.lane("demo", "now", offset, 5, NOW).unwrap();
        seen.extend(names(&page["tasks"]).into_iter().map(str::to_owned));
        offset = (page["offset"].as_u64().unwrap() + page["tasks"].as_array().unwrap().len() as u64)
            as usize;
        if !page["has_more"].as_bool().unwrap() {
            break;
        }
    }
    assert_eq!(seen.len(), 11);
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 11);
    assert_eq!(
        board.lane("demo", "up-next", 0, 5, NOW).unwrap_err().code(),
        "MPW_INVALID_INPUT"
    );
    assert_eq!(
        board.project("nope", NOW).unwrap_err().code(),
        "MPW_INVALID_INPUT"
    );
}

#[test]
fn tasks_that_ask_questions_say_so() {
    let fixture = fixture();
    let page = board(&fixture).lane("demo", "now", 0, 100, NOW).unwrap();
    let running = page["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["key"] == key("running"))
        .unwrap();
    assert_eq!(running["open_questions"], 1);
}

#[test]
fn a_dispatch_id_never_leaves_the_daemon() {
    let fixture = fixture();
    let claims = ClaimStore::open_project(fixture.dir.path()).unwrap();
    let state = claims.state(&key("running")).unwrap().unwrap();
    let dispatch: DispatchId = state.dispatch.unwrap();
    let board = board(&fixture);
    let everything = format!(
        "{}{}{}",
        board.home(NOW).unwrap(),
        board.project("demo", NOW).unwrap(),
        board.lane("demo", "now", 0, 100, NOW).unwrap()
    );
    assert!(!everything.contains(dispatch.as_str()));
}

// ---------------------------------------------------------------- HTTP

fn serve(fixture: &Fixture, ui_dir: Option<PathBuf>, allow: Vec<String>) -> SocketAddr {
    let server = Server::bind(ServerConfig {
        bind_addr: "127.0.0.1:0".into(),
        project: fixture.dir.path().to_path_buf(),
        ui_dir,
        allow_origins: allow,
        eval_root: None,
        home: None,
    })
    .unwrap();
    let addr = server.local_addr();
    std::thread::spawn(move || server.run());
    addr
}

struct Reply {
    status: u16,
    headers: String,
    body: String,
}

fn request(addr: SocketAddr, raw: &str) -> Reply {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(raw.as_bytes()).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    Reply {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        headers: head.to_owned(),
        body: body.to_owned(),
    }
}

fn get(addr: SocketAddr, path: &str, extra: &str) -> Reply {
    request(
        addr,
        &format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}\r\n"),
    )
}

#[test]
fn the_api_answers_over_http_on_loopback() {
    let fixture = fixture();
    let addr = serve(&fixture, None, vec![]);
    assert!(addr.ip().is_loopback());

    let home = get(addr, "/v1/home", "");
    assert_eq!(home.status, 200);
    assert!(home.headers.contains("application/json") && home.headers.contains("no-store"));
    let value: Value = serde_json::from_str(&home.body).unwrap();
    assert_eq!(value["projects"][0]["id"], "demo");

    let health: Value = serde_json::from_str(&get(addr, "/health", "").body).unwrap();
    assert_eq!(health["status"], "read-only");
    assert_eq!(health["mode"], "daemon-first");

    let project = get(addr, "/v1/projects/demo", "");
    assert_eq!(project.status, 200);
    let page = get(addr, "/v1/projects/demo/lanes/now?offset=5&limit=3", "");
    let page: Value = serde_json::from_str(&page.body).unwrap();
    assert_eq!(page["offset"], 5);
    assert_eq!(page["tasks"].as_array().unwrap().len(), 3);
    let page: Value =
        serde_json::from_str(&get(addr, "/v1/projects/demo/lanes/up-next", "").body).unwrap();
    assert!(page["total"].is_number());

    let detail: Value =
        serde_json::from_str(&get(addr, "/v1/projects/demo/tasks/task/detail", "").body).unwrap();
    assert_eq!(detail["key"], "demo/task/detail");
    let budget = get(addr, "/v1/projects/demo/rules/budget", "");
    assert_eq!(budget.status, 200);
    assert_eq!(
        get(addr, "/v1/projects/demo/tasks/task/missing", "").status,
        400
    );
    assert_eq!(
        get(addr, "/v1/projects/demo/tasks/Task/detail", "").status,
        404
    );
    assert_eq!(
        get(addr, "/v1/projects/demo/tasks/task/a/b", "").status,
        404
    );

    assert_eq!(get(addr, "/v1/projects/nope", "").status, 404);
    assert_eq!(get(addr, "/v1/projects/Demo!", "").status, 404);
    assert_eq!(
        get(addr, "/v1/projects/demo/lanes/now?offset=x", "").status,
        400
    );
    assert_eq!(get(addr, "/v1/nothing", "").status, 404);
    assert_eq!(get(addr, "/", "").status, 404);
}

#[test]
fn only_get_from_a_loopback_host_and_the_same_origin_is_served() {
    let fixture = fixture();
    let addr = serve(&fixture, None, vec!["tauri://localhost".into()]);

    for method in ["POST", "PUT", "DELETE"] {
        let reply = request(
            addr,
            &format!("{method} /v1/home HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\n\r\n"),
        );
        assert_eq!(reply.status, 405, "{method}");
        assert!(reply.headers.contains("Allow: GET"));
    }
    // A name that points at 127.0.0.1 but is not a loopback name (DNS rebinding).
    let rebound = request(
        addr,
        &format!(
            "GET /v1/home HTTP/1.1\r\nHost: evil.example:{}\r\n\r\n",
            addr.port()
        ),
    );
    assert_eq!(rebound.status, 403);
    assert_eq!(request(addr, "GET /v1/home HTTP/1.1\r\n\r\n").status, 403);
    let wrong_port = request(addr, "GET /v1/home HTTP/1.1\r\nHost: 127.0.0.1:1\r\n\r\n");
    assert_eq!(wrong_port.status, 403);
    let localhost = request(
        addr,
        &format!(
            "GET /v1/home HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
            addr.port()
        ),
    );
    assert_eq!(localhost.status, 200);

    // Another site's page may not read it; an allowed origin may, and only that one.
    let foreign = get(addr, "/v1/home", "Origin: https://evil.example\r\n");
    assert_eq!(foreign.status, 403);
    assert!(!foreign.headers.contains("Access-Control-Allow-Origin"));
    let same = get(addr, "/v1/home", &format!("Origin: http://{addr}\r\n"));
    assert_eq!(same.status, 200);
    assert!(!same.headers.contains("Access-Control-Allow-Origin"));
    let allowed = get(addr, "/v1/home", "Origin: tauri://localhost\r\n");
    assert_eq!(allowed.status, 200);
    assert!(allowed
        .headers
        .contains("Access-Control-Allow-Origin: tauri://localhost"));
    assert!(!allowed.headers.contains("Access-Control-Allow-Origin: *"));
}

#[test]
fn oversized_and_malformed_requests_are_refused() {
    let fixture = fixture();
    let addr = serve(&fixture, None, vec![]);
    let long = format!(
        "GET /{} HTTP/1.1\r\nHost: {addr}\r\n\r\n",
        "a".repeat(9_000)
    );
    assert_eq!(request(addr, &long).status, 431);
    assert_eq!(request(addr, "NONSENSE\r\n\r\n").status, 400);
    assert_eq!(get(addr, "/v1/%68ome", "").status, 400);
    let extra = format!("GET /v1/home HTTP/1.1 extra\r\nHost: {addr}\r\n\r\n");
    assert_eq!(request(addr, &extra).status, 400);
}

#[test]
fn ui_files_are_served_from_one_folder_and_nothing_else() {
    let fixture = fixture();
    let ui = TempDir::new().unwrap();
    std::fs::write(
        ui.path().join("index.html"),
        "<!doctype html><title>x</title>",
    )
    .unwrap();
    std::fs::write(ui.path().join("app.js"), "export {}").unwrap();
    std::fs::write(ui.path().join("secret.env"), "TOKEN=1").unwrap();
    std::fs::create_dir(ui.path().join("sub")).unwrap();
    std::fs::write(ui.path().join("sub/mpw.css"), "a{}").unwrap();
    std::fs::write(ui.path().join(".hidden.js"), "x").unwrap();
    let outside = fixture.dir.path().join("outside.js");
    std::fs::write(&outside, "secret").unwrap();
    let addr = serve(&fixture, Some(ui.path().to_path_buf()), vec![]);

    let index = get(addr, "/", "");
    assert_eq!(index.status, 200);
    assert!(
        index.headers.contains("text/html") && index.headers.contains("Content-Security-Policy")
    );
    assert!(index.body.contains("<title>x</title>"));
    let script = get(addr, "/app.js", "");
    assert!(script.headers.contains("text/javascript"));
    assert!(get(addr, "/sub/mpw.css", "").headers.contains("text/css"));

    for path in [
        "/secret.env",
        "/.hidden.js",
        "/missing.js",
        "/sub/",
        "/sub",
        "/../outside.js",
        "/sub/../../outside.js",
        "//app.js",
        "/C:/x.js",
    ] {
        assert_eq!(get(addr, path, "").status, 404, "{path}");
    }
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_in_the_ui_folder_is_not_followed() {
    let fixture = fixture();
    let ui = TempDir::new().unwrap();
    let secret = fixture.dir.path().join("secret.js");
    std::fs::write(&secret, "secret").unwrap();
    std::os::unix::fs::symlink(&secret, ui.path().join("link.js")).unwrap();
    let addr = serve(&fixture, Some(ui.path().to_path_buf()), vec![]);
    assert_eq!(get(addr, "/link.js", "").status, 404);
}

#[test]
fn a_non_loopback_bind_and_a_missing_project_are_refused() {
    let fixture = fixture();
    let config = |bind: &str, project: PathBuf| ServerConfig {
        bind_addr: bind.into(),
        project,
        ui_dir: None,
        allow_origins: vec![],
        eval_root: None,
        home: None,
    };
    let err = Server::bind(config("0.0.0.0:7474", fixture.dir.path().to_path_buf()))
        .err()
        .unwrap();
    assert_eq!(err.code(), "MPW_CONTRACT_VIOLATION");
    let empty = TempDir::new().unwrap();
    let err = Server::bind(config("127.0.0.1:0", empty.path().to_path_buf()))
        .err()
        .unwrap();
    assert_eq!(err.code(), "MPW_INVALID_INPUT");
}

/// A GitHub that says every pull request is open with one failing check.
struct RedCi;

impl GithubApi for RedCi {
    fn authenticated_login(&self) -> GithubResult<String> {
        Err(GithubError::Protocol("not used".into()))
    }
    fn issue(&self, _: u64) -> GithubResult<Issue> {
        Err(GithubError::Protocol("not used".into()))
    }
    fn add_labels(&self, _: u64, _: &[String]) -> GithubResult<()> {
        Ok(())
    }
    fn remove_label(&self, _: u64, _: &str) -> GithubResult<()> {
        Ok(())
    }
    fn add_assignees(&self, _: u64, _: &[String]) -> GithubResult<()> {
        Ok(())
    }
    fn remove_assignees(&self, _: u64, _: &[String]) -> GithubResult<()> {
        Ok(())
    }
    fn comments(&self, _: u64) -> GithubResult<Vec<Comment>> {
        Ok(Vec::new())
    }
    fn create_comment(&self, _: u64, _: &str) -> GithubResult<Comment> {
        Err(GithubError::Protocol("not used".into()))
    }
    fn update_comment(&self, _: u64, _: &str) -> GithubResult<()> {
        Ok(())
    }
    fn pull_request(&self, number: u64) -> GithubResult<PullRequest> {
        Ok(PullRequest {
            number,
            state: OpenState::Open,
            merged: false,
            draft: false,
            head_sha: "abc123def".into(),
            title: "t".into(),
            author: "a".into(),
        })
    }
    fn check_runs(&self, _: &str) -> GithubResult<Vec<CheckRun>> {
        Ok(vec![CheckRun {
            name: "Rust".into(),
            status: "completed".into(),
            conclusion: Some("failure".into()),
        }])
    }
    fn reviews(&self, _: u64) -> GithubResult<Vec<Review>> {
        Ok(Vec::new())
    }
}

const TOPIC: &str = "topic-SECRET-0123456789";
const BOT: &str = "123456789:AAEhBP0av28Z-SECRET-k3XyZtUvWq0123456";
const CHAT: &str = "-1001234567890";

fn every_source_fixture() -> (TempDir, Board) {
    let dir = TempDir::new().unwrap();
    let mut records = vec![node("demo/topic/demo", "topic", "Demo project", json!({}))];
    for name in ["rework", "lapse", "ci", "quiet"] {
        records.push(task(name, "ready", 1));
    }
    append(dir.path(), 1, &records);
    let clock = ManualClock(Arc::new(AtomicI64::new(NOW - 10 * HOUR)));
    let index = {
        let mut index = SqliteStore::open_in_memory().unwrap();
        index.rebuild(dir.path()).unwrap();
        index
    };
    let mut claims = ClaimStore::open_with_clock(
        &ClaimStore::project_claims_path(dir.path()),
        Box::new(clock.clone()),
    )
    .unwrap();
    let day = 24 * HOUR;

    // Review asked for changes and the worker has not submitted again.
    let rework = claims
        .claim(&index, &key("rework"), "agent-one", day)
        .unwrap();
    claims.start(&key("rework"), &rework.dispatch).unwrap();
    claims
        .submit_for_review(&key("rework"), &rework.dispatch)
        .unwrap();
    clock.0.store(NOW - 4 * HOUR, Ordering::SeqCst);
    claims
        .rework(
            &key("rework"),
            &rework.dispatch,
            "Rina",
            Some("Add the trailing newline check."),
        )
        .unwrap();

    // A lease that ran out and nobody took the task back.
    clock.0.store(NOW - 10 * HOUR, Ordering::SeqCst);
    claims
        .claim(&index, &key("lapse"), "agent-two", HOUR)
        .unwrap();
    clock.0.store(NOW - 6 * HOUR, Ordering::SeqCst);
    claims.expire_leases().unwrap();

    // A task in progress whose pull request has red checks.
    clock.0.store(NOW - 3 * HOUR, Ordering::SeqCst);
    let ci = claims
        .claim(&index, &key("ci"), "agent-three", day)
        .unwrap();
    claims.start(&key("ci"), &ci.dispatch).unwrap();
    let mut mirror = Mirror::open_project(dir.path(), MirrorConfig::default()).unwrap();
    mirror.link_pr(&key("ci"), 7).unwrap();
    mirror.pull_pr_status(&RedCi).unwrap();
    drop(mirror);
    let board = Board::open(dir.path()).unwrap();
    (dir, board)
}

fn needs(home: &Value) -> Vec<(String, String)> {
    home["needs_you"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["kind"].as_str().unwrap().to_owned(),
                item["task"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn needs_you_has_every_source_the_work_package_names() {
    // Questions, reviews and blocks come from the main fixture.
    let fixture = fixture();
    let home = board(&fixture).home_with(NOW, Summary::default()).unwrap();
    let kinds: Vec<String> = needs(&home).into_iter().map(|(kind, _)| kind).collect();
    for kind in ["question", "review", "blocked"] {
        assert!(kinds.contains(&kind.to_owned()), "{kind}: {kinds:?}");
    }

    // The rest from a project of their own.
    let (_dir, board) = every_source_fixture();
    let home = board.home_with(NOW, Summary::default()).unwrap();
    let found = needs(&home);
    for (kind, name) in [
        ("changes_requested", "rework"),
        ("lease_expired", "lapse"),
        ("ci_red", "ci"),
    ] {
        assert!(
            found.contains(&(kind.to_owned(), key(name))),
            "{kind} {name}: {found:?}"
        );
    }
    assert!(
        !found.iter().any(|(_, task)| *task == key("quiet")),
        "{found:?}"
    );
    assert_eq!(found.len(), 3, "nothing else: {found:?}");

    let item = |kind: &str| {
        home["needs_you"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["kind"] == kind)
            .unwrap()
    };
    let rework = item("changes_requested");
    assert_eq!(rework["text"], "Add the trailing newline check.");
    assert_eq!(rework["by"], "Rina");
    assert_eq!(rework["since_ms"], NOW - 4 * HOUR);
    assert_eq!(item("lease_expired")["since_ms"], NOW - 6 * HOUR);
    assert_eq!(item("ci_red")["task"], key("ci"));
    // Oldest first: the lapsed lease, then the rework, then the red check.
    assert_eq!(
        found
            .iter()
            .map(|(kind, _)| kind.as_str())
            .collect::<Vec<_>>(),
        ["lease_expired", "changes_requested", "ci_red"]
    );
}

#[test]
fn a_task_leaves_needs_you_when_the_work_moves_on() {
    let (dir, board) = every_source_fixture();
    let index = {
        let mut index = SqliteStore::open_in_memory().unwrap();
        index.rebuild(dir.path()).unwrap();
        index
    };
    let mut claims = ClaimStore::open_project(dir.path()).unwrap();
    // The lapsed task is taken again, and the reworked one submitted again.
    let again = claims
        .claim(&index, &key("lapse"), "agent-two", 24 * HOUR)
        .unwrap();
    claims.start(&key("lapse"), &again.dispatch).unwrap();
    let state = claims.state(&key("rework")).unwrap().unwrap();
    claims
        .submit_for_review(&key("rework"), state.dispatch.as_ref().unwrap())
        .unwrap();
    let found = needs(&board.home_with(NOW, Summary::default()).unwrap());
    assert!(
        !found
            .iter()
            .any(|(kind, _)| kind == "lease_expired" || kind == "changes_requested"),
        "{found:?}"
    );
    assert!(
        found.contains(&("review".to_owned(), key("rework"))),
        "{found:?}"
    );
    assert!(
        found.contains(&("ci_red".to_owned(), key("ci"))),
        "{found:?}"
    );
}

#[test]
fn the_home_view_says_whether_phone_notifications_are_on_and_nothing_else() {
    let (_dir, board) = every_source_fixture();
    let secrets = |name: &str| match name {
        "MPW_NTFY_TOPIC" => Some(TOPIC.to_owned()),
        "MPW_NTFY_TOKEN" => Some("tk_SECRET_ntfy_token".to_owned()),
        "MPW_NTFY_SERVER" => Some("https://ntfy.internal.example".to_owned()),
        "MPW_TELEGRAM_TOKEN" => Some(BOT.to_owned()),
        "MPW_TELEGRAM_CHAT" => Some(CHAT.to_owned()),
        _ => None,
    };
    let home = board
        .home_with(NOW, Settings::summary_from_lookup(secrets))
        .unwrap();
    assert_eq!(
        home["notifications"],
        json!({"active": true, "ntfy": true, "telegram": true, "misconfigured": false})
    );
    let text = home.to_string();
    for secret in ["SECRET", TOPIC, BOT, CHAT, "ntfy.internal.example", "tk_"] {
        assert!(!text.contains(secret), "the home view leaks {secret:?}");
    }

    // Off, and half set: a Telegram token with no chat is reported, not echoed.
    let off = board
        .home_with(NOW, Settings::summary_from_lookup(|_| None))
        .unwrap();
    assert_eq!(
        off["notifications"],
        json!({"active": false, "ntfy": false, "telegram": false, "misconfigured": false})
    );
    let half = board
        .home_with(
            NOW,
            Settings::summary_from_lookup(|name| {
                (name == "MPW_TELEGRAM_TOKEN").then(|| BOT.to_owned())
            }),
        )
        .unwrap();
    assert_eq!(half["notifications"]["misconfigured"], true);
    assert_eq!(half["notifications"]["active"], false);
    assert!(!half.to_string().contains(BOT));

    // `home` itself reads the environment of this process and answers with the same four flags.
    let flags = board.home(NOW).unwrap()["notifications"].clone();
    for name in ["active", "ntfy", "telegram", "misconfigured"] {
        assert!(flags[name].is_boolean(), "{name}: {flags}");
    }
    assert_eq!(flags.as_object().unwrap().len(), 4);
}
