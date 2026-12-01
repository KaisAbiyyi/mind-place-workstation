//! `MPW-WP03` acceptance: rebuilding from the op log gives identical state, and the lane
//! engine matches the Mind Place board rules on the MPW work-package board itself.

use mpw_core::lanes::{Lane, TaskStatus};
use mpw_core::op_log::{self, LoggedRecord};
use mpw_core::record::{CnfRecord, NodeKind};
use mpw_core::ruleset::RuleChange;
use mpw_core::{MpwError, SqliteStore, Store};
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;

// ---------------------------------------------------------------- record helpers

fn evidence() -> Value {
    json!([{
        "src": format!("src:v1:{}", "a".repeat(64)),
        "msg": 0,
        "span": [0, 10],
        "sha": format!("b3:{}", "b".repeat(64)),
    }])
}

fn record(value: Value) -> CnfRecord {
    serde_json::from_value(value).expect("valid record")
}

fn upsert(key: &str, kind: &str, title: &str, attrs: Value) -> CnfRecord {
    record(json!({
        "op": "upsert", "key": key, "kind": kind, "title": title,
        "summary": format!("Summary of {title}"), "attrs": attrs,
        "evidence": evidence(), "base_rev": 0,
    }))
}

fn patch(key: &str, base_rev: i64, attrs: Value) -> CnfRecord {
    record(json!({
        "op": "patch", "key": key, "attrs": attrs,
        "evidence": evidence(), "base_rev": base_rev,
    }))
}

fn supersede(key: &str, older: &str, title: &str, attrs: Value) -> CnfRecord {
    record(json!({
        "op": "supersede", "key": key, "kind": "rule", "supersedes": older,
        "title": title, "summary": format!("Summary of {title}"), "attrs": attrs,
        "evidence": evidence(), "base_rev": 0,
    }))
}

fn link(from: &str, rel: &str, to: &str) -> CnfRecord {
    record(json!({
        "op": "link", "from": from, "rel": rel, "to": to, "evidence": evidence(),
    }))
}

/// A valid session ULID that sorts by `n`.
fn ulid(n: u32) -> String {
    format!("01ARZ3NDEKTSV4RRFFQ69G5F{n:02}")
}

fn append(root: &Path, session: u32, records: &[CnfRecord]) {
    op_log::append_records(root, &ulid(session), records).expect("append");
}

fn records_of(root: &Path) -> Vec<LoggedRecord> {
    op_log::read_records(root).expect("read log")
}

fn rebuilt(root: &Path) -> SqliteStore {
    let mut store = SqliteStore::open_in_memory().expect("open");
    store.rebuild(root).expect("rebuild");
    store
}

// ---------------------------------------------------------------- the MPW board

/// Dependency graph of `docs/work-packages/README.md`, in creation order.
const BOARD: &[(u8, &[u8])] = &[
    (1, &[]),
    (2, &[1]),
    (3, &[2]),
    (4, &[3]),
    (5, &[3, 4]),
    (6, &[4]),
    (7, &[3]),
    (8, &[6, 7]),
    (9, &[8]),
    (10, &[8]),
    (11, &[3]),
    (12, &[8, 11]),
    (13, &[7, 8]),
    (14, &[10, 13]),
    (15, &[7]),
    (16, &[8]),
    (17, &[10, 13]),
    (18, &[3]),
    (19, &[14]),
    (20, &[16, 19]),
];

fn wp(id: u8) -> String {
    format!("mpw/task/wp{id:02}")
}

/// Writes the board as of 2026-12-01: WP01 and WP02 merged, WP03 claimed.
fn write_board(root: &Path) {
    let mut planner = vec![upsert(
        "mpw/topic/mpw",
        "topic",
        "Mind Place Workstation",
        json!({}),
    )];
    for (id, _) in BOARD {
        let status = match id {
            1 | 2 => "done",
            3 => "claimed",
            19 | 20 => "backlog",
            _ => "blocked",
        };
        let mut attrs = json!({ "status": status });
        match id {
            1 => attrs["completed"] = json!("2026-11-30"),
            2 => attrs["completed"] = json!("2026-12-01T10:57:00Z"),
            7 => attrs["importance"] = json!(3),
            _ => {}
        }
        planner.push(upsert(&wp(*id), "task", &format!("MPW-WP{id:02}"), attrs));
    }
    // One append holds at most 200 records; the board is well below that.
    append(root, 1, &planner);
    let edges: Vec<CnfRecord> = BOARD
        .iter()
        .flat_map(|(id, deps)| {
            deps.iter()
                .map(move |dep| link(&wp(*id), "depends_on", &wp(*dep)))
        })
        .collect();
    append(root, 1, &edges);
}

fn keys(view: &mpw_core::store::LaneView) -> Vec<&str> {
    view.tasks.iter().map(|task| task.key.as_str()).collect()
}

fn lane_keys(store: &SqliteStore, lane: Lane) -> Vec<String> {
    store
        .lane_page("mpw", lane, 0, 100)
        .expect("lane")
        .tasks
        .into_iter()
        .map(|task| task.key)
        .collect()
}

#[test]
fn lanes_match_the_mind_place_board_today() {
    let dir = TempDir::new().unwrap();
    write_board(dir.path());
    let store = rebuilt(dir.path());

    assert_eq!(lane_keys(&store, Lane::Now), [wp(3)]);
    // The direct successors of WP03 wait in Up Next, planner importance first (WP07).
    // WP05 also needs WP04, which is neither done nor in Now, so it stays out.
    assert_eq!(
        lane_keys(&store, Lane::UpNext),
        [wp(7), wp(4), wp(11), wp(18)]
    );
    assert_eq!(lane_keys(&store, Lane::LastDone), [wp(2), wp(1)]);

    let (lanes, ignored) = store.lanes("mpw").unwrap();
    assert!(ignored.is_empty());
    assert!(!lanes.up_next.contains(&wp(19)) && !lanes.now.contains(&wp(19)));
}

#[test]
fn lanes_advance_when_wp03_is_done() {
    let dir = TempDir::new().unwrap();
    write_board(dir.path());
    // A second session records the merge of WP03: patch status, merged on 2026-12-02.
    append(
        dir.path(),
        2,
        &[patch(
            &wp(3),
            1,
            json!({ "status": "done", "completed": "2026-12-02" }),
        )],
    );
    let store = rebuilt(dir.path());

    // The blocked successors of WP03 are now ready; importance puts WP07 first.
    assert_eq!(lane_keys(&store, Lane::Now), [wp(7), wp(4), wp(11), wp(18)]);
    // WP05 and WP06 follow WP04; WP15 follows WP07. WP08 also needs WP06, so it waits.
    assert_eq!(lane_keys(&store, Lane::UpNext), [wp(5), wp(6), wp(15)]);
    assert_eq!(lane_keys(&store, Lane::LastDone), [wp(3), wp(2), wp(1)]);
}

#[test]
fn lanes_page_with_load_more() {
    let dir = TempDir::new().unwrap();
    write_board(dir.path());
    append(
        dir.path(),
        2,
        &[patch(
            &wp(3),
            1,
            json!({ "status": "done", "completed": "2026-12-02" }),
        )],
    );
    let store = rebuilt(dir.path());

    let first = store.lane_page("mpw", Lane::Now, 0, 3).unwrap();
    assert_eq!(keys(&first), [wp(7), wp(4), wp(11)]);
    assert!(first.has_more);
    assert_eq!(first.total, 4);
    let second = store.lane_page("mpw", Lane::Now, 3, 3).unwrap();
    assert_eq!(keys(&second), [wp(18)]);
    assert!(!second.has_more);
    assert_eq!(second.tasks[0].status, TaskStatus::Blocked);
    assert_eq!(second.tasks[0].depends_on, [wp(3)]);
}

#[test]
fn a_task_without_a_valid_status_is_reported_not_placed() {
    let dir = TempDir::new().unwrap();
    append(
        dir.path(),
        1,
        &[
            upsert(
                "mpw/task/odd",
                "task",
                "Odd",
                json!({ "status": "finished" }),
            ),
            upsert(
                "mpw/task/fine",
                "task",
                "Fine",
                json!({ "status": "ready" }),
            ),
        ],
    );
    let store = rebuilt(dir.path());
    let (lanes, ignored) = store.lanes("mpw").unwrap();
    assert_eq!(lanes.now, ["mpw/task/fine"]);
    assert_eq!(ignored, ["mpw/task/odd"]);
}

// ---------------------------------------------------------------- rebuild identity

#[test]
fn rebuild_yields_identical_state() {
    let dir = TempDir::new().unwrap();
    write_board(dir.path());
    append(
        dir.path(),
        2,
        &[patch(&wp(3), 1, json!({ "status": "review" }))],
    );

    let first = rebuilt(dir.path());
    let second = rebuilt(dir.path());
    assert_eq!(
        first.state_digest().unwrap(),
        second.state_digest().unwrap()
    );
    assert_eq!(
        first.nodes("mpw", None).unwrap(),
        second.nodes("mpw", None).unwrap()
    );
    assert_eq!(first.edges().unwrap(), second.edges().unwrap());

    // Rebuilding an existing on-disk index in place changes nothing.
    let mut on_disk = SqliteStore::open_project(dir.path()).unwrap();
    let report = on_disk.rebuild(dir.path()).unwrap();
    assert_eq!(report.digest, first.state_digest().unwrap());
    let edges: usize = BOARD.iter().map(|(_, deps)| deps.len()).sum();
    assert_eq!(report.records, 1 + BOARD.len() + edges + 1);
    assert_eq!(report.edges, edges);
    assert_eq!(on_disk.rebuild(dir.path()).unwrap().digest, report.digest);

    // A reopened index file still holds the same state.
    drop(on_disk);
    let reopened = SqliteStore::open_project(dir.path()).unwrap();
    assert_eq!(reopened.state_digest().unwrap(), report.digest);
}

#[test]
fn rebuild_replaces_stale_rows() {
    let other = TempDir::new().unwrap();
    append(
        other.path(),
        1,
        &[upsert(
            "stale/task/old",
            "task",
            "Old",
            json!({ "status": "ready" }),
        )],
    );
    let dir = TempDir::new().unwrap();
    write_board(dir.path());

    let mut reused = SqliteStore::open_in_memory().unwrap();
    reused.rebuild(other.path()).unwrap();
    reused.rebuild(dir.path()).unwrap();
    assert_eq!(
        reused.state_digest().unwrap(),
        rebuilt(dir.path()).state_digest().unwrap()
    );
    assert!(reused.node("stale/task/old").unwrap().is_none());
}

#[test]
fn state_does_not_depend_on_when_files_were_written() {
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let early = [upsert(
        "p/task/a",
        "task",
        "A",
        json!({ "status": "ready" }),
    )];
    let late = [upsert(
        "p/task/b",
        "task",
        "B",
        json!({ "status": "ready" }),
    )];
    append(first.path(), 1, &early);
    append(first.path(), 2, &late);
    append(second.path(), 2, &late);
    append(second.path(), 1, &early);
    assert_eq!(
        rebuilt(first.path()).state_digest().unwrap(),
        rebuilt(second.path()).state_digest().unwrap()
    );
}

#[test]
fn growing_the_log_matches_a_fresh_rebuild() {
    let dir = TempDir::new().unwrap();
    write_board(dir.path());
    let mut incremental = SqliteStore::open_in_memory().unwrap();
    incremental.rebuild(dir.path()).unwrap();

    append(
        dir.path(),
        2,
        &[patch(
            &wp(3),
            1,
            json!({ "status": "done", "completed": "2026-12-02" }),
        )],
    );
    let report = incremental.rebuild(dir.path()).unwrap();
    assert_eq!(report.digest, rebuilt(dir.path()).state_digest().unwrap());
    assert_eq!(incremental.node(&wp(3)).unwrap().unwrap().rev, 2);
}

#[test]
fn a_record_may_reference_a_node_created_in_a_later_session() {
    let dir = TempDir::new().unwrap();
    // Session 1 links to a node that only session 2 creates; ULID order alone would fail.
    append(
        dir.path(),
        1,
        &[
            upsert("p/task/a", "task", "A", json!({ "status": "blocked" })),
            link("p/task/a", "depends_on", "p/task/b"),
        ],
    );
    append(
        dir.path(),
        2,
        &[upsert(
            "p/task/b",
            "task",
            "B",
            json!({ "status": "ready" }),
        )],
    );
    // The log itself is valid (cross-session parents resolve), so the projection is too.
    let store = rebuilt(dir.path());
    assert_eq!(lane_keys_for(&store, "p", Lane::Now), ["p/task/b"]);
    assert_eq!(lane_keys_for(&store, "p", Lane::UpNext), ["p/task/a"]);
}

fn lane_keys_for(store: &SqliteStore, project: &str, lane: Lane) -> Vec<String> {
    store
        .lane_page(project, lane, 0, 100)
        .unwrap()
        .tasks
        .into_iter()
        .map(|task| task.key)
        .collect()
}

#[test]
fn stale_writes_are_recorded_as_conflicts() {
    let dir = TempDir::new().unwrap();
    append(
        dir.path(),
        1,
        &[upsert(
            "p/task/a",
            "task",
            "A",
            json!({ "status": "ready", "importance": 1 }),
        )],
    );
    // Two parallel sessions patch revision 1 of the same node.
    append(
        dir.path(),
        2,
        &[patch("p/task/a", 1, json!({ "status": "claimed" }))],
    );
    append(
        dir.path(),
        3,
        &[patch("p/task/a", 1, json!({ "status": "review" }))],
    );
    let store = rebuilt(dir.path());

    let node = store.node("p/task/a").unwrap().unwrap();
    assert_eq!(node.rev, 2);
    assert_eq!(node.attrs["status"], "claimed", "first in log order wins");
    assert_eq!(node.attrs["importance"], 1, "patch merges attrs");
    let conflicts = store.conflicts().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].session, ulid(3));
    assert_eq!((conflicts[0].base_rev, conflicts[0].current_rev), (1, 2));
    assert_eq!(conflicts[0].op, "patch");
}

#[test]
fn an_identical_repeated_upsert_is_not_a_conflict() {
    let dir = TempDir::new().unwrap();
    let same = upsert("p/task/a", "task", "A", json!({ "status": "ready" }));
    append(dir.path(), 1, std::slice::from_ref(&same));
    append(dir.path(), 2, std::slice::from_ref(&same));
    let store = rebuilt(dir.path());
    assert!(store.conflicts().unwrap().is_empty());
    assert_eq!(store.node("p/task/a").unwrap().unwrap().rev, 1);
}

#[test]
fn retire_and_unlink_are_projected() {
    let dir = TempDir::new().unwrap();
    append(
        dir.path(),
        1,
        &[
            upsert("p/task/a", "task", "A", json!({ "status": "blocked" })),
            upsert("p/task/b", "task", "B", json!({ "status": "ready" })),
            link("p/task/a", "depends_on", "p/task/b"),
        ],
    );
    append(
        dir.path(),
        2,
        &[record(json!({
            "op": "retire", "key": "p/task/b", "reason": "dropped",
            "evidence": evidence(), "base_rev": 1,
        }))],
    );
    let store = rebuilt(dir.path());
    let retired = store.node("p/task/b").unwrap().unwrap();
    assert!(retired.retired);
    assert_eq!(retired.retire_reason.as_deref(), Some("dropped"));
    // A retired prerequisite does not block: A is ready to work on.
    assert_eq!(lane_keys_for(&store, "p", Lane::Now), ["p/task/a"]);

    append(
        dir.path(),
        3,
        &[record(json!({
            "op": "unlink", "from": "p/task/a", "rel": "depends_on", "to": "p/task/b",
            "evidence": evidence(),
        }))],
    );
    assert!(rebuilt(dir.path()).edges().unwrap().is_empty());
}

#[test]
fn a_dependency_cycle_is_rejected_and_the_previous_state_is_kept() {
    let good = TempDir::new().unwrap();
    write_board(good.path());
    let cyclic = TempDir::new().unwrap();
    append(
        cyclic.path(),
        1,
        &[
            upsert("p/task/a", "task", "A", json!({ "status": "ready" })),
            upsert("p/task/b", "task", "B", json!({ "status": "ready" })),
            link("p/task/a", "depends_on", "p/task/b"),
            link("p/task/b", "depends_on", "p/task/a"),
        ],
    );

    let mut store = SqliteStore::open_in_memory().unwrap();
    store.rebuild(good.path()).unwrap();
    let before = store.state_digest().unwrap();
    let error = store.rebuild(cyclic.path()).unwrap_err();
    assert!(
        matches!(&error, MpwError::ContractViolation(message) if message.contains("cycle")),
        "{error}"
    );
    assert_eq!(store.state_digest().unwrap(), before);
}

#[test]
fn an_empty_log_gives_an_empty_index() {
    let dir = TempDir::new().unwrap();
    let mut store = SqliteStore::open_in_memory().unwrap();
    let report = store.rebuild(dir.path()).unwrap();
    assert_eq!((report.records, report.nodes, report.edges), (0, 0, 0));
    assert!(store.projects().unwrap().is_empty());
}

// ---------------------------------------------------------------- rules

fn write_rules(root: &Path) {
    append(
        root,
        1,
        &[
            upsert(
                "mpw/topic/mpw",
                "topic",
                "Mind Place Workstation",
                json!({}),
            ),
            upsert(
                "mpw/task/wp03",
                "task",
                "MPW-WP03",
                json!({ "status": "claimed" }),
            ),
            upsert(
                "mpw/rule/no-self-merge",
                "rule",
                "Implementor never merges",
                json!({ "clause": "R-001", "change": "amend" }),
            ),
            upsert(
                "mpw/rule/loopback-only",
                "rule",
                "Daemon binds loopback only",
                json!({ "clause": "R-002", "change": "amend" }),
            ),
            upsert(
                "mpw/rule/wp03-sqlite",
                "rule",
                "WP03 uses rusqlite",
                json!({ "clause": "R-100", "task": "mpw/task/wp03" }),
            ),
        ],
    );
    append(
        root,
        2,
        &[supersede(
            "mpw/rule/no-self-merge-v2",
            "mpw/rule/no-self-merge",
            "Implementor never reviews or merges",
            json!({ "clause": "R-001", "change": "amend" }),
        )],
    );
    append(
        root,
        3,
        &[supersede(
            "mpw/rule/loopback-only-retract",
            "mpw/rule/loopback-only",
            "Retract loopback rule",
            json!({ "clause": "R-002", "change": "retract" }),
        )],
    );
}

#[test]
fn effective_ruleset_follows_the_chain_and_pins_a_hash() {
    let dir = TempDir::new().unwrap();
    write_rules(dir.path());
    let store = rebuilt(dir.path());

    let project = store.effective_ruleset("mpw", None).unwrap();
    let keys: Vec<&str> = project.rules.iter().map(|rule| rule.key.as_str()).collect();
    assert_eq!(keys, ["mpw/rule/no-self-merge-v2"]);

    let task = store
        .effective_ruleset("mpw", Some("mpw/task/wp03"))
        .unwrap();
    let keys: Vec<&str> = task.rules.iter().map(|rule| rule.key.as_str()).collect();
    assert_eq!(keys, ["mpw/rule/no-self-merge-v2", "mpw/rule/wp03-sqlite"]);
    assert_ne!(project.hash, task.hash);

    // The pin survives a rebuild.
    assert_eq!(
        rebuilt(dir.path())
            .effective_ruleset("mpw", Some("mpw/task/wp03"))
            .unwrap()
            .hash,
        task.hash
    );

    // A new clause version changes the hash.
    append(
        dir.path(),
        4,
        &[supersede(
            "mpw/rule/no-self-merge-v3",
            "mpw/rule/no-self-merge-v2",
            "Implementor never reviews or merges a PR",
            json!({ "clause": "R-001", "change": "amend" }),
        )],
    );
    let updated = rebuilt(dir.path())
        .effective_ruleset("mpw", Some("mpw/task/wp03"))
        .unwrap();
    assert_ne!(updated.hash, task.hash);
}

#[test]
fn rule_chain_lists_newest_first_with_supersedes_links() {
    let dir = TempDir::new().unwrap();
    write_rules(dir.path());
    let store = rebuilt(dir.path());
    let chain = store.rule_chain("mpw", None).unwrap();
    let keys: Vec<&str> = chain.iter().map(|entry| entry.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "mpw/rule/loopback-only-retract",
            "mpw/rule/no-self-merge-v2",
            "mpw/rule/loopback-only",
            "mpw/rule/no-self-merge",
        ]
    );
    assert_eq!(chain[0].change, Some(RuleChange::Retract));
    assert_eq!(chain[0].supersedes, ["mpw/rule/loopback-only"]);
    assert_eq!(chain[3].superseded_by, ["mpw/rule/no-self-merge-v2"]);
    assert!(chain[1].effective && !chain[0].effective && !chain[3].effective);
}

#[test]
fn ruleset_rejects_a_task_outside_the_project() {
    let dir = TempDir::new().unwrap();
    write_rules(dir.path());
    let store = rebuilt(dir.path());
    for task in ["mpw/task/missing", "mpw/rule/no-self-merge"] {
        assert!(matches!(
            store.effective_ruleset("mpw", Some(task)),
            Err(MpwError::InvalidInput(_))
        ));
    }
    assert!(matches!(
        store.effective_ruleset("other", Some("mpw/task/wp03")),
        Err(MpwError::InvalidInput(_))
    ));
}

// ---------------------------------------------------------------- store port

#[test]
fn projects_are_listed_with_counts() {
    let dir = TempDir::new().unwrap();
    write_rules(dir.path());
    let store = rebuilt(dir.path());
    let projects = store.projects().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, "mpw");
    assert_eq!(projects[0].name, "Mind Place Workstation");
    assert_eq!(projects[0].tasks, 1);
    assert_eq!(projects[0].rules, 5);
    assert_eq!(store.nodes("mpw", Some(NodeKind::Task)).unwrap().len(), 1);
}

#[test]
fn sqlite_store_satisfies_the_store_port() {
    let store = SqliteStore::open_in_memory().unwrap();
    assert_eq!(store.adapter_name(), "sqlite");
    let health = store.health().unwrap();
    assert!(health.ready);
    assert_eq!(health.port, mpw_core::PortKind::Store);
}

#[test]
fn an_index_from_a_newer_schema_is_refused() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("index.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.pragma_update(None, "user_version", 99).unwrap();
    }
    assert!(matches!(
        SqliteStore::open(&path),
        Err(MpwError::ContractViolation(_))
    ));
}

#[test]
fn records_are_read_in_canonical_order() {
    let dir = TempDir::new().unwrap();
    append(
        dir.path(),
        2,
        &[upsert(
            "p/task/b",
            "task",
            "B",
            json!({ "status": "ready" }),
        )],
    );
    append(
        dir.path(),
        1,
        &[upsert(
            "p/task/a",
            "task",
            "A",
            json!({ "status": "ready" }),
        )],
    );
    let records = records_of(dir.path());
    assert_eq!(
        records
            .iter()
            .map(|r| (r.session.clone(), r.line))
            .collect::<Vec<_>>(),
        [(ulid(1), 1), (ulid(2), 1)]
    );
}
