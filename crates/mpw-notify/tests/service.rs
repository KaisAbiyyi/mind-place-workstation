//! The whole path: changes in the claim database and the GitHub mirror become notifications on
//! two recording servers, once each, and failures are retried or reported.

mod common;

use common::{start, Reply, Server};
use mpw_core::claims::{ClaimStore, Clock};
use mpw_core::notify::EventKind;
use mpw_core::op_log;
use mpw_core::record::CnfRecord;
use mpw_core::{Notifier, SqliteStore};
use mpw_github::api::{CheckRun, Comment, GithubApi, Issue, OpenState, PullRequest, Review};
use mpw_github::mirror::{Mirror, MirrorConfig};
use mpw_github::{GithubError, GithubResult};
use mpw_notify::outbox::{backoff_ms, MAX_ATTEMPTS};
use mpw_notify::{send_tests, Ntfy, Outbox, Secret, Service, Settings, Telegram};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tempfile::TempDir;

const START: i64 = 1_800_000_000_000;
const TTL: i64 = 60_000;
const BOT: &str = "123456789:AAEhBP0av28Z-7mLQ_k3XyZtUvWq0123456";
const SECRET_QUESTION: &str = "the API key is sk-live-0123456789";

#[derive(Clone)]
struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    fn advance(&self, millis: i64) {
        self.0.fetch_add(millis, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn evidence() -> Value {
    json!([{
        "src": format!("src:v1:{}", "a".repeat(64)), "msg": 0, "span": [0, 10],
        "sha": format!("sha256:{}", "b".repeat(64)),
    }])
}

fn task(name: &str) -> CnfRecord {
    serde_json::from_value(json!({
        "op": "upsert", "key": format!("demo/task/{name}"), "kind": "task",
        "title": format!("Secret title of {name}"), "summary": "A summary that must never be sent.",
        "attrs": { "status": "ready" }, "evidence": evidence(), "base_rev": 0,
    }))
    .unwrap()
}

fn key(name: &str) -> String {
    format!("demo/task/{name}")
}

struct Project {
    dir: TempDir,
    clock: ManualClock,
    index: SqliteStore,
    claims: ClaimStore,
}

fn project(names: &[&str]) -> Project {
    let dir = TempDir::new().unwrap();
    let records: Vec<CnfRecord> = names.iter().map(|name| task(name)).collect();
    op_log::append_records(dir.path(), "01ARZ3NDEKTSV4RRFFQ69G5F01", &records).unwrap();
    let mut index = SqliteStore::open_in_memory().unwrap();
    index.rebuild(dir.path()).unwrap();
    let clock = ManualClock(Arc::new(AtomicI64::new(START)));
    let claims = ClaimStore::open_with_clock(
        &ClaimStore::project_claims_path(dir.path()),
        Box::new(clock.clone()),
    )
    .unwrap();
    Project {
        dir,
        clock,
        index,
        claims,
    }
}

fn adapters(ntfy: &Server, telegram: &Server) -> Vec<Box<dyn Notifier>> {
    vec![
        Box::new(Ntfy::new(&ntfy.url(), "mpw-topic", None).unwrap()),
        Box::new(Telegram::new(&telegram.url(), Secret::new(BOT), "42").unwrap()),
    ]
}

fn outbox(root: &Path, clock: &ManualClock) -> Outbox {
    Outbox::open_with_clock(&Outbox::project_path(root), Box::new(clock.clone())).unwrap()
}

fn service(project: &Project, adapters: Vec<Box<dyn Notifier>>) -> Service {
    Service::new(
        project.dir.path(),
        adapters,
        outbox(project.dir.path(), &project.clock),
    )
}

fn ntfy_texts(server: &Server) -> Vec<String> {
    let mut texts: Vec<String> = server.requests().into_iter().map(|r| r.body).collect();
    texts.sort();
    texts
}

fn telegram_texts(server: &Server) -> Vec<String> {
    let mut texts: Vec<String> = server
        .requests()
        .into_iter()
        .map(|r| {
            let body: Value = serde_json::from_str(&r.body).unwrap();
            body["text"].as_str().unwrap().replace('\n', " | ")
        })
        .collect();
    texts.sort();
    texts
}

/// A GitHub that only knows one pull request and says its checks failed.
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

/// Makes one of everything happen: a question, a review, changes asked, done, a lost lease, a
/// block, and a red CI.
fn make_things_happen(project: &mut Project) {
    let (index, ttl) = (&project.index, TTL);
    let claims = &mut project.claims;

    let one = claims
        .claim(index, &key("one"), "worker", ttl * 100)
        .unwrap();
    claims.start(&key("one"), &one.dispatch).unwrap();
    claims
        .ask(&key("one"), &one.dispatch, SECRET_QUESTION)
        .unwrap();
    claims
        .submit_for_review(&key("one"), &one.dispatch)
        .unwrap();
    claims
        .rework(&key("one"), &one.dispatch, "reviewer", Some("fix it"))
        .unwrap();
    claims
        .submit_for_review(&key("one"), &one.dispatch)
        .unwrap();
    claims
        .complete(&key("one"), &one.dispatch, "reviewer")
        .unwrap();

    claims.claim(index, &key("two"), "worker", ttl).unwrap();
    project.clock.advance(ttl);
    claims.expire_leases().unwrap();

    let three = claims
        .claim(index, &key("three"), "worker", ttl * 100)
        .unwrap();
    claims
        .block(&key("three"), &three.dispatch, "needs a decision")
        .unwrap();

    let four = claims
        .claim(index, &key("four"), "worker", ttl * 100)
        .unwrap();
    claims.start(&key("four"), &four.dispatch).unwrap();
    let mut mirror = Mirror::open_project(project.dir.path(), MirrorConfig::default()).unwrap();
    mirror.link_pr(&key("four"), 7).unwrap();
    mirror.pull_pr_status(&RedCi).unwrap();
}

#[test]
fn every_kind_of_event_reaches_both_adapters_exactly_once() {
    let mut project = project(&["one", "two", "three", "four"]);
    let (ntfy, telegram) = (start(Reply::ok("{}")), start(Reply::ok(r#"{"ok":true}"#)));
    let mut service = service(&project, adapters(&ntfy, &telegram));

    // The first pass only records where things stand.
    let first = service.pass(&project.claims, false).unwrap();
    assert!(first.started && first.sent == 0);

    make_things_happen(&mut project);
    let report = service.pass(&project.claims, false).unwrap();
    assert!(!report.started);
    assert_eq!((report.retrying, report.dead), (0, 0), "{report:?}");

    let expected = [
        "demo/task/four has failing checks",
        "demo/task/one has a question",
        "demo/task/one is done",
        "demo/task/one needs changes",
        "demo/task/one waits for review",
        "demo/task/one waits for review",
        "demo/task/three is blocked",
        "demo/task/two lost its lease",
    ];
    assert_eq!(ntfy_texts(&ntfy), expected);
    assert_eq!(report.sent, expected.len() * 2);
    // Telegram carries the same events, each with its title.
    assert_eq!(telegram_texts(&telegram).len(), expected.len());
    assert!(telegram_texts(&telegram)
        .contains(&"Lease ended | demo/task/two lost its lease".to_owned()));
    let kinds: std::collections::BTreeSet<String> = ntfy
        .requests()
        .iter()
        .map(|r| r.header("title").unwrap().to_owned())
        .collect();
    assert_eq!(
        kinds.len(),
        EventKind::ALL.len(),
        "all five kinds: {kinds:?}"
    );

    // Nothing is sent twice, however often the pass runs, and the red CI is not news again.
    for _ in 0..3 {
        let again = service.pass(&project.claims, false).unwrap();
        assert_eq!((again.queued, again.sent), (0, 0));
    }
    assert_eq!(ntfy.requests().len(), expected.len());
}

#[test]
fn nothing_but_the_task_id_and_a_phrase_leaves_the_machine() {
    let mut project = project(&["one", "two", "three", "four"]);
    let (ntfy, telegram) = (start(Reply::ok("{}")), start(Reply::ok(r#"{"ok":true}"#)));
    let mut service = service(&project, adapters(&ntfy, &telegram));
    service.pass(&project.claims, false).unwrap();
    make_things_happen(&mut project);
    service.pass(&project.claims, false).unwrap();

    let everything: String = ntfy
        .requests()
        .iter()
        .chain(telegram.requests().iter())
        .map(|r| format!("{} {:?} {}", r.path.replace(BOT, ""), r.headers, r.body))
        .collect();
    for private in [
        SECRET_QUESTION,
        "sk-live",
        "Secret title",
        "must never be sent",
        "needs a decision",
        "fix it",
    ] {
        assert!(!everything.contains(private), "{private} was sent");
    }
}

#[test]
fn a_restart_does_not_send_anything_again() {
    let mut project = project(&["one", "two", "three", "four"]);
    let (ntfy, telegram) = (start(Reply::ok("{}")), start(Reply::ok(r#"{"ok":true}"#)));
    {
        let mut service = service(&project, adapters(&ntfy, &telegram));
        service.pass(&project.claims, false).unwrap();
        make_things_happen(&mut project);
        service.pass(&project.claims, false).unwrap();
    }
    let sent = ntfy.requests().len();
    assert!(sent > 0);

    // A new process with the same files.
    let mut restarted = service(&project, adapters(&ntfy, &telegram));
    let report = restarted.pass(&project.claims, false).unwrap();
    assert_eq!((report.started, report.queued, report.sent), (false, 0, 0));
    assert_eq!(ntfy.requests().len(), sent);
}

#[test]
fn history_is_not_sent_on_the_first_run_unless_asked() {
    let mut project = project(&["one", "two", "three", "four"]);
    make_things_happen(&mut project);
    let (ntfy, telegram) = (start(Reply::ok("{}")), start(Reply::ok(r#"{"ok":true}"#)));

    let mut quiet = service(&project, adapters(&ntfy, &telegram));
    let report = quiet.pass(&project.claims, false).unwrap();
    assert!(report.started);
    assert!(ntfy.requests().is_empty(), "old events stay old");
    // Nor does the red CI that was already there turn into news on the next pass.
    let next = quiet.pass(&project.claims, false).unwrap();
    assert_eq!((next.queued, next.sent), (0, 0));
    assert!(ntfy.requests().is_empty());
    assert_eq!(
        quiet.outbox().counts().unwrap().skipped,
        2,
        "one per adapter"
    );

    // A different outbox, so this is a first run again, this time with the history.
    let other = TempDir::new().unwrap();
    let mut backfill = Service::new(
        project.dir.path(),
        adapters(&ntfy, &telegram),
        outbox(other.path(), &project.clock),
    );
    let report = backfill.pass(&project.claims, true).unwrap();
    assert!(!report.started && report.sent > 0, "{report:?}");
    assert!(ntfy_texts(&ntfy).contains(&"demo/task/one is done".to_owned()));
}

#[test]
fn a_failing_adapter_is_retried_later_and_never_holds_back_the_other() {
    let mut project = project(&["one"]);
    let (ntfy, telegram) = (
        start(Reply::status(503, "down")),
        start(Reply::ok(r#"{"ok":true}"#)),
    );
    let mut service = service(&project, adapters(&ntfy, &telegram));
    service.pass(&project.claims, false).unwrap();

    let one = project
        .claims
        .claim(&project.index, &key("one"), "w", TTL * 100)
        .unwrap();
    project.claims.start(&key("one"), &one.dispatch).unwrap();
    project
        .claims
        .submit_for_review(&key("one"), &one.dispatch)
        .unwrap();

    let report = service.pass(&project.claims, false).unwrap();
    assert_eq!(
        (report.sent, report.retrying, report.dead),
        (1, 1, 0),
        "{report:?}"
    );
    assert_eq!(
        telegram.requests().len(),
        1,
        "the healthy adapter delivered"
    );
    assert_eq!(ntfy.requests().len(), 1);

    // Too early: not tried again.
    project.clock.advance(backoff_ms(0) - 1);
    assert_eq!(service.pass(&project.claims, false).unwrap().retrying, 0);
    assert_eq!(ntfy.requests().len(), 1);

    // After the wait, and once the server is back, it goes through.
    ntfy.script(vec![Reply::ok("{}")]);
    project.clock.advance(1);
    let report = service.pass(&project.claims, false).unwrap();
    assert_eq!((report.sent, report.retrying), (1, 0), "{report:?}");
    // The failed try and the one that went through: the same message twice.
    assert_eq!(
        ntfy_texts(&ntfy),
        [
            "demo/task/one waits for review",
            "demo/task/one waits for review"
        ]
    );
    assert_eq!(
        telegram.requests().len(),
        1,
        "and the other one was not sent again"
    );
    let counts = service.outbox().counts().unwrap();
    assert_eq!((counts.pending, counts.sent, counts.dead), (0, 2, 0));
}

#[test]
fn a_refusal_that_retrying_cannot_fix_is_given_up_at_once_and_shown() {
    let mut project = project(&["one"]);
    let (ntfy, telegram) = (
        start(Reply::status(401, "bad token")),
        start(Reply::ok(r#"{"ok":true}"#)),
    );
    let mut service = service(&project, adapters(&ntfy, &telegram));
    service.pass(&project.claims, false).unwrap();
    let one = project
        .claims
        .claim(&project.index, &key("one"), "w", TTL * 100)
        .unwrap();
    project.claims.start(&key("one"), &one.dispatch).unwrap();
    project
        .claims
        .submit_for_review(&key("one"), &one.dispatch)
        .unwrap();

    let report = service.pass(&project.claims, false).unwrap();
    assert_eq!((report.dead, report.retrying), (1, 0));
    project.clock.advance(backoff_ms(0) * 10);
    service.pass(&project.claims, false).unwrap();
    assert_eq!(ntfy.requests().len(), 1, "no second try");

    let failures = service.outbox().failures(10).unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(
        (failures[0].adapter.as_str(), failures[0].state.as_str()),
        ("ntfy", "dead")
    );
    assert!(failures[0].error.contains("401"), "{:?}", failures[0]);
}

#[test]
fn it_gives_up_after_the_attempt_limit() {
    let mut project = project(&["one"]);
    let (ntfy, telegram) = (
        start(Reply::status(503, "down")),
        start(Reply::ok(r#"{"ok":true}"#)),
    );
    let mut service = service(&project, adapters(&ntfy, &telegram));
    service.pass(&project.claims, false).unwrap();
    let one = project
        .claims
        .claim(&project.index, &key("one"), "w", TTL * 100)
        .unwrap();
    project.claims.start(&key("one"), &one.dispatch).unwrap();
    project
        .claims
        .submit_for_review(&key("one"), &one.dispatch)
        .unwrap();

    for _ in 0..(MAX_ATTEMPTS + 3) {
        service.pass(&project.claims, false).unwrap();
        project.clock.advance(backoff_ms(MAX_ATTEMPTS) + 1);
    }
    assert_eq!(ntfy.requests().len(), MAX_ATTEMPTS as usize);
    let counts = service.outbox().counts().unwrap();
    assert_eq!((counts.pending, counts.dead), (0, 1));
}

#[test]
fn an_adapter_that_is_no_longer_configured_does_not_stick() {
    let mut project = project(&["one"]);
    let (ntfy, telegram) = (start(Reply::ok("{}")), start(Reply::ok(r#"{"ok":true}"#)));
    {
        let mut both = service(&project, adapters(&ntfy, &telegram));
        both.pass(&project.claims, false).unwrap();
        // Queue something, then stop before sending: the telegram server is down.
        telegram.script(vec![Reply::status(503, "")]);
        let one = project
            .claims
            .claim(&project.index, &key("one"), "w", TTL * 100)
            .unwrap();
        project.claims.start(&key("one"), &one.dispatch).unwrap();
        project
            .claims
            .submit_for_review(&key("one"), &one.dispatch)
            .unwrap();
        both.pass(&project.claims, false).unwrap();
    }
    // Only ntfy is configured now.
    let only_ntfy: Vec<Box<dyn Notifier>> =
        vec![Box::new(Ntfy::new(&ntfy.url(), "mpw-topic", None).unwrap())];
    let mut service = service(&project, only_ntfy);
    project.clock.advance(backoff_ms(0) + 1);
    let report = service.pass(&project.claims, false).unwrap();
    assert_eq!(report.dead, 1, "{report:?}");
    assert_eq!(service.outbox().counts().unwrap().pending, 0);
}

#[test]
fn test_messages_cover_every_kind_on_every_adapter() {
    let (ntfy, telegram) = (start(Reply::ok("{}")), start(Reply::ok(r#"{"ok":true}"#)));
    let results = send_tests(&adapters(&ntfy, &telegram), &EventKind::ALL);
    assert_eq!(results.len(), 2 * EventKind::ALL.len());
    assert!(results.iter().all(|(_, _, result)| result.is_ok()));
    assert_eq!(ntfy.requests().len(), 5);
    assert_eq!(telegram.requests().len(), 5);
    assert!(ntfy_texts(&ntfy)
        .iter()
        .all(|text| text.starts_with("notify/task/test ")));
}

#[test]
fn settings_come_from_the_environment_and_are_checked() {
    let from = |pairs: &[(&str, &str)]| {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Settings::from_lookup(move |name| map.get(name).cloned())
    };
    assert!(from(&[]).unwrap().adapters().is_err(), "no target");
    assert!(
        from(&[("MPW_TELEGRAM_TOKEN", BOT)]).is_err(),
        "token without a chat"
    );
    assert!(
        from(&[("MPW_TELEGRAM_CHAT", "1")]).is_err(),
        "chat without a token"
    );
    assert!(
        from(&[("MPW_NTFY_TOPIC", "  ")]).unwrap().ntfy.is_none(),
        "blank is unset"
    );
    let both = from(&[
        ("MPW_NTFY_TOPIC", "mpw-topic"),
        ("MPW_TELEGRAM_TOKEN", BOT),
        ("MPW_TELEGRAM_CHAT", "42"),
    ])
    .unwrap()
    .adapters()
    .unwrap();
    let names: Vec<&str> = both.iter().map(|a| a.adapter_name()).collect();
    assert_eq!(names, ["ntfy", "telegram"]);
    let text = format!(
        "{:?}",
        from(&[("MPW_NTFY_TOPIC", "mpw-topic"), ("MPW_NTFY_TOKEN", "tk-1")]).unwrap()
    );
    assert!(
        !text.contains("mpw-topic") && !text.contains("tk-1"),
        "{text}"
    );
}
