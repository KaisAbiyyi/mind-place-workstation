//! `MPW-WP04` acceptance: two racing claims, a stale dispatch that cannot close a task, and
//! lease expiry; plus eligibility, rule pinning and the board overlay.

use mpw_core::claims::{Claim, Clock, DispatchId, DEFAULT_LEASE_TTL_MS, MIN_LEASE_TTL_MS};
use mpw_core::lanes::TaskStatus;
use mpw_core::op_log;
use mpw_core::record::CnfRecord;
use mpw_core::status::Transition;
use mpw_core::{ClaimStore, MpwError, SqliteStore};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Barrier};
use tempfile::TempDir;

const TTL: i64 = 60_000;
/// Later than the fixture's session ULID time, so tasks completed here are the newest.
const START: i64 = 1_800_000_000_000;

// ---------------------------------------------------------------- helpers

#[derive(Clone)]
struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    fn new() -> Self {
        Self(Arc::new(AtomicI64::new(START)))
    }

    fn advance(&self, millis: i64) {
        self.0.fetch_add(millis, Ordering::SeqCst);
    }

    fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now()
    }
}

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

fn upsert(key: &str, kind: &str, attrs: Value) -> CnfRecord {
    record(json!({
        "op": "upsert", "key": key, "kind": kind, "title": key,
        "summary": format!("Summary of {key}"), "attrs": attrs,
        "evidence": evidence(), "base_rev": 0,
    }))
}

fn task(name: &str, status: &str) -> CnfRecord {
    upsert(&key(name), "task", json!({ "status": status }))
}

fn patch_status(name: &str, base_rev: i64, status: &str) -> CnfRecord {
    record(json!({
        "op": "patch", "key": key(name), "attrs": { "status": status },
        "evidence": evidence(), "base_rev": base_rev,
    }))
}

fn depends(from: &str, on: &str) -> CnfRecord {
    record(json!({
        "op": "link", "from": key(from), "rel": "depends_on", "to": key(on),
        "evidence": evidence(),
    }))
}

fn key(name: &str) -> String {
    format!("mpw/task/{name}")
}

fn append(root: &Path, session: u32, records: &[CnfRecord]) {
    let ulid = format!("01ARZ3NDEKTSV4RRFFQ69G5F{session:02}");
    op_log::append_records(root, &ulid, records).expect("append");
}

fn index_of(root: &Path) -> SqliteStore {
    let mut index = SqliteStore::open_in_memory().expect("open index");
    index.rebuild(root).expect("rebuild");
    index
}

struct Project {
    dir: TempDir,
    clock: ManualClock,
    index: SqliteStore,
    claims: ClaimStore,
}

impl Project {
    /// `a` is ready, `b` waits for `a`, and `c` waits for `a` and `b`.
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        append(
            dir.path(),
            1,
            &[
                task("a", "ready"),
                task("b", "blocked"),
                task("c", "blocked"),
                task("free", "ready"),
                task("parked", "backlog"),
                task("local-gate", "local_gate"),
                task("owner-gate", "owner_gate"),
                task("imported", "claimed"),
                task("finished", "done"),
                task("odd", "someday"),
                task("after-odd", "ready"),
                upsert("mpw/rule/project", "rule", json!({ "clause": "R-001" })),
                upsert(
                    "mpw/rule/for-a",
                    "rule",
                    json!({ "clause": "R-100", "task": key("a") }),
                ),
            ],
        );
        append(
            dir.path(),
            1,
            &[
                depends("b", "a"),
                depends("c", "a"),
                depends("c", "b"),
                depends("after-odd", "odd"),
            ],
        );
        let clock = ManualClock::new();
        let index = index_of(dir.path());
        let claims = open_claims(dir.path(), &clock);
        Self {
            dir,
            clock,
            index,
            claims,
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn rebuild(&mut self) {
        self.index.rebuild(self.dir.path()).expect("rebuild");
    }

    fn claim(&mut self, name: &str, owner: &str) -> mpw_core::Result<Claim> {
        self.claims.claim(&self.index, &key(name), owner, TTL)
    }

    fn status(&self, name: &str) -> TaskStatus {
        let (tasks, _) = self.claims.board_tasks(&self.index).expect("board");
        tasks
            .iter()
            .find(|task| task.key == key(name))
            .expect("task on board")
            .status
    }

    /// Takes a ready task through the whole machine.
    fn finish(&mut self, name: &str) {
        let claim = self.claim(name, "worker").expect("claim");
        self.claims.start(&key(name), &claim.dispatch).unwrap();
        self.claims
            .submit_for_review(&key(name), &claim.dispatch)
            .unwrap();
        self.claims
            .complete(&key(name), &claim.dispatch, "reviewer")
            .unwrap();
    }
}

fn open_claims(root: &Path, clock: &ManualClock) -> ClaimStore {
    ClaimStore::open_with_clock(
        &ClaimStore::project_claims_path(root),
        Box::new(clock.clone()),
    )
    .expect("open claims")
}

fn code<T: std::fmt::Debug>(result: mpw_core::Result<T>) -> &'static str {
    result.expect_err("expected an error").code()
}

fn log_bytes(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<(PathBuf, Vec<u8>)> = std::fs::read_dir(root.join(".mindplace/log"))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    files.sort();
    files
}

// ---------------------------------------------------------------- race

/// Each racer has its own connections, as separate sessions would.
fn race(root: &Path, racers: usize, round: usize) -> Vec<mpw_core::Result<Claim>> {
    let barrier = Arc::new(Barrier::new(racers));
    let handles: Vec<_> = (0..racers)
        .map(|racer| {
            let barrier = Arc::clone(&barrier);
            let root = root.to_path_buf();
            std::thread::spawn(move || -> mpw_core::Result<Claim> {
                let index = index_of(&root);
                let claims = ClaimStore::open_project(&root);
                // Wait even when opening failed, so the other racers are not left hanging.
                barrier.wait();
                claims?.claim(
                    &index,
                    &key("a"),
                    &format!("racer-{round}-{racer}"),
                    DEFAULT_LEASE_TTL_MS,
                )
            })
        })
        .collect();
    handles
        .into_iter()
        .map(|handle| handle.join().expect("racer"))
        .collect()
}

#[test]
fn two_racing_claims_give_exactly_one_winner() {
    for round in 0..25 {
        let project = Project::new();
        let results = race(project.root(), 2, round);
        let winners: Vec<&Claim> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert_eq!(winners.len(), 1, "round {round}: {results:?}");
        let loser = results.iter().find_map(|r| r.as_ref().err()).unwrap();
        assert!(matches!(loser, MpwError::NotClaimable(_)), "{loser:?}");

        let state = project.claims.state(&key("a")).unwrap().unwrap();
        assert_eq!(state.status, TaskStatus::Claimed);
        assert_eq!(state.dispatch.as_ref(), Some(&winners[0].dispatch));
        assert_eq!(project.claims.events(&key("a")).unwrap().len(), 1);
    }
}

#[test]
fn many_racing_claims_still_give_exactly_one_winner() {
    let project = Project::new();
    let results = race(project.root(), 12, 0);
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(results
        .iter()
        .filter_map(|r| r.as_ref().err())
        .all(|err| matches!(err, MpwError::NotClaimable(_))));
}

#[test]
fn a_held_task_cannot_be_claimed_again() {
    let mut project = Project::new();
    project.claim("a", "first").unwrap();
    assert_eq!(code(project.claim("a", "second")), "MPW_NOT_CLAIMABLE");
    assert_eq!(code(project.claim("a", "first")), "MPW_NOT_CLAIMABLE");
}

// ---------------------------------------------------------------- stale dispatch

#[test]
fn a_stale_dispatch_cannot_close_the_task() {
    let mut project = Project::new();
    let task = key("a");
    let old = project.claim("a", "first").unwrap();
    project.claims.start(&task, &old.dispatch).unwrap();
    project.clock.advance(TTL);
    let new = project.claim("a", "second").unwrap();
    assert_ne!(old.dispatch, new.dispatch);
    assert!(new.fence > old.fence);
    project.claims.start(&task, &new.dispatch).unwrap();

    let stale = &old.dispatch;
    assert_eq!(
        code(project.claims.submit_for_review(&task, stale)),
        "MPW_STALE_DISPATCH"
    );
    project
        .claims
        .submit_for_review(&task, &new.dispatch)
        .unwrap();
    // The task is now in review, where `complete` would be legal for the current dispatch.
    let refused = project
        .claims
        .complete(&task, stale, "reviewer")
        .unwrap_err();
    assert!(refused.to_string().contains("ended by expire"), "{refused}");
    assert_eq!(refused.code(), "MPW_STALE_DISPATCH");
    assert_eq!(
        code(project.claims.rework(&task, stale, "reviewer", None)),
        "MPW_STALE_DISPATCH"
    );
    assert_eq!(
        code(project.claims.block(&task, stale, "no")),
        "MPW_STALE_DISPATCH"
    );
    assert_eq!(
        code(project.claims.release(&task, stale, None)),
        "MPW_STALE_DISPATCH"
    );
    assert_eq!(
        code(project.claims.heartbeat(&task, stale)),
        "MPW_STALE_DISPATCH"
    );
    assert_eq!(project.status("a"), TaskStatus::Review);

    project
        .claims
        .complete(&task, &new.dispatch, "reviewer")
        .unwrap();
    assert_eq!(project.status("a"), TaskStatus::Done);
}

#[test]
fn done_is_reported_exactly_once() {
    let mut project = Project::new();
    let task = key("a");
    let claim = project.claim("a", "worker").unwrap();
    project.claims.start(&task, &claim.dispatch).unwrap();
    project
        .claims
        .submit_for_review(&task, &claim.dispatch)
        .unwrap();
    assert_eq!(
        code(project.claims.submit_for_review(&task, &claim.dispatch)),
        "MPW_ILLEGAL_TRANSITION"
    );
    project
        .claims
        .complete(&task, &claim.dispatch, "reviewer")
        .unwrap();
    assert_eq!(
        code(project.claims.complete(&task, &claim.dispatch, "reviewer")),
        "MPW_STALE_DISPATCH"
    );
    assert_eq!(code(project.claim("a", "again")), "MPW_NOT_CLAIMABLE");

    // The audit trail names who did each step: the worker's own, then the reviewer's.
    let actors: Vec<String> = project
        .claims
        .events(&task)
        .unwrap()
        .into_iter()
        .map(|event| event.actor)
        .collect();
    assert_eq!(actors, ["worker", "worker", "worker", "reviewer"]);
}

#[test]
fn unknown_and_foreign_dispatches_are_stale() {
    let mut project = Project::new();
    let on_a = project.claim("a", "worker").unwrap();
    let on_free = project.claim("free", "worker").unwrap();
    for dispatch in [&on_free.dispatch, &DispatchId::new("dsp-forged")] {
        assert_eq!(
            code(project.claims.start(&key("a"), dispatch)),
            "MPW_STALE_DISPATCH"
        );
    }
    assert_eq!(
        code(project.claims.start(&key("parked"), &on_a.dispatch)),
        "MPW_STALE_DISPATCH"
    );
}

#[test]
fn a_released_dispatch_is_stale() {
    let mut project = Project::new();
    let task = key("a");
    let claim = project.claim("a", "worker").unwrap();
    let state = project
        .claims
        .release(&task, &claim.dispatch, Some("handing over"))
        .unwrap();
    assert_eq!(state.status, TaskStatus::Ready);
    assert_eq!(state.dispatch, None);
    assert_eq!(
        code(project.claims.start(&task, &claim.dispatch)),
        "MPW_STALE_DISPATCH"
    );
    project.claim("a", "next").unwrap();
}

#[test]
fn skipping_a_status_is_illegal_and_changes_nothing() {
    let mut project = Project::new();
    let task = key("a");
    let claim = project.claim("a", "worker").unwrap();
    assert_eq!(
        code(project.claims.submit_for_review(&task, &claim.dispatch)),
        "MPW_ILLEGAL_TRANSITION"
    );
    assert_eq!(
        code(project.claims.complete(&task, &claim.dispatch, "reviewer")),
        "MPW_ILLEGAL_TRANSITION"
    );
    assert_eq!(
        code(project.claims.unblock(&task, "owner", None)),
        "MPW_ILLEGAL_TRANSITION"
    );
    assert_eq!(project.status("a"), TaskStatus::Claimed);
    assert_eq!(project.claims.events(&task).unwrap().len(), 1);
}

// ---------------------------------------------------------------- leases

#[test]
fn an_expired_lease_returns_the_task_to_ready_with_a_reclaim_note() {
    let mut project = Project::new();
    let task = key("a");
    let claim = project.claim("a", "worker-1").unwrap();
    assert_eq!(claim.lease_expires_at_ms, START + TTL);

    project.clock.advance(TTL - 1);
    assert!(project.claims.expire_leases().unwrap().is_empty());
    project.clock.advance(1);
    let reclaims = project.claims.expire_leases().unwrap();
    assert_eq!(reclaims.len(), 1);
    assert_eq!(reclaims[0].task, task);
    assert_eq!(reclaims[0].owner, "worker-1");
    assert_eq!(reclaims[0].dispatch, claim.dispatch);
    assert_eq!(reclaims[0].expired_at_ms, START + TTL);
    assert_eq!(reclaims[0].last_heartbeat_ms, START);
    assert!(project.claims.expire_leases().unwrap().is_empty());

    assert_eq!(project.status("a"), TaskStatus::Ready);
    let state = project.claims.state(&task).unwrap().unwrap();
    assert_eq!((state.dispatch, state.lease_expires_at_ms), (None, None));
    let event = project.claims.events(&task).unwrap().pop().unwrap();
    assert_eq!(event.transition, Transition::Expire);
    assert_eq!(
        (event.from, event.to),
        (TaskStatus::Claimed, TaskStatus::Ready)
    );
    assert_eq!(event.dispatch, Some(claim.dispatch.clone()));
    assert!(event.note.unwrap().contains("reclaimed: lease of worker-1"));
    let ended = project.claims.dispatch(&claim.dispatch).unwrap().unwrap();
    assert_eq!(ended.end_reason.as_deref(), Some("expire"));
    assert_eq!(ended.heartbeat_at_ms, START);
}

#[test]
fn heartbeats_keep_the_lease_alive() {
    let mut project = Project::new();
    let task = key("a");
    let claim = project.claim("a", "worker").unwrap();
    project.claims.start(&task, &claim.dispatch).unwrap();
    for _ in 0..5 {
        project.clock.advance(TTL - 1);
        let expires = project.claims.heartbeat(&task, &claim.dispatch).unwrap();
        assert_eq!(expires, project.clock.now() + TTL);
    }
    assert!(project.claims.expire_leases().unwrap().is_empty());
    assert_eq!(project.status("a"), TaskStatus::InProgress);
}

#[test]
fn an_ended_lease_is_refused_before_any_sweep() {
    let mut project = Project::new();
    let task = key("a");
    let claim = project.claim("a", "worker").unwrap();
    project.clock.advance(TTL);
    assert_eq!(
        code(project.claims.heartbeat(&task, &claim.dispatch)),
        "MPW_STALE_DISPATCH"
    );
    // The reclaim made while refusing the heartbeat is kept.
    let state = project.claims.state(&task).unwrap().unwrap();
    assert_eq!(state.status, TaskStatus::Ready);
    assert_eq!(project.claims.events(&task).unwrap().len(), 2);
}

#[test]
fn review_is_never_reclaimed_and_rework_starts_a_new_lease() {
    let mut project = Project::new();
    let task = key("a");
    let claim = project.claim("a", "worker").unwrap();
    project.claims.start(&task, &claim.dispatch).unwrap();
    let state = project
        .claims
        .submit_for_review(&task, &claim.dispatch)
        .unwrap();
    assert_eq!(state.lease_expires_at_ms, None);

    project.clock.advance(TTL * 100);
    assert!(project.claims.expire_leases().unwrap().is_empty());
    assert_eq!(code(project.claim("a", "poacher")), "MPW_NOT_CLAIMABLE");
    assert_eq!(
        code(project.claims.heartbeat(&task, &claim.dispatch)),
        "MPW_ILLEGAL_TRANSITION"
    );

    let state = project
        .claims
        .rework(&task, &claim.dispatch, "reviewer", Some("fix the tests"))
        .unwrap();
    assert_eq!(state.status, TaskStatus::InProgress);
    assert_eq!(state.lease_expires_at_ms, Some(project.clock.now() + TTL));
    project.clock.advance(TTL);
    assert_eq!(project.claims.expire_leases().unwrap().len(), 1);
}

#[test]
fn lease_length_and_owner_are_validated() {
    let mut project = Project::new();
    for ttl in [0, -1, MIN_LEASE_TTL_MS - 1, i64::MAX] {
        let result = project.claims.claim(&project.index, &key("a"), "w", ttl);
        assert_eq!(code(result), "MPW_INVALID_INPUT", "ttl {ttl}");
    }
    assert_eq!(code(project.claim("a", "  ")), "MPW_INVALID_INPUT");
    assert!(project.claims.state(&key("a")).unwrap().is_none());
}

// ---------------------------------------------------------------- eligibility

#[test]
fn only_ready_tasks_with_done_prerequisites_are_claimable() {
    let mut project = Project::new();
    for name in [
        "b",
        "c",
        "parked",
        "local-gate",
        "owner-gate",
        "imported",
        "finished",
        "odd",
        // Its prerequisite is live but has no valid status: fail closed.
        "after-odd",
    ] {
        assert_eq!(
            code(project.claim(name, "worker")),
            "MPW_NOT_CLAIMABLE",
            "{name}"
        );
    }
    for name in ["mpw/task/missing", "mpw/rule/project"] {
        let result = project.claims.claim(&project.index, name, "worker", TTL);
        assert_eq!(code(result), "MPW_INVALID_INPUT", "{name}");
    }
}

#[test]
fn completing_prerequisites_unblocks_successors() {
    let mut project = Project::new();
    project.finish("a");
    // `b` is `blocked` in the log and its only prerequisite is now done.
    let (lanes, _) = project.claims.lanes(&project.index, "mpw").unwrap();
    assert!(lanes.now.contains(&key("b")));
    assert!(lanes.up_next.contains(&key("c")));
    assert_eq!(lanes.last_done[0], key("a"));
    // `c` also needs `b`.
    let refused = project.claim("c", "worker").unwrap_err();
    assert!(refused.to_string().contains(&key("b")), "{refused}");
    assert!(!refused.to_string().contains(&key("a")), "{refused}");
    project.finish("b");
    project.claim("c", "worker").unwrap();
}

#[test]
fn a_retired_prerequisite_does_not_block() {
    let mut project = Project::new();
    append(
        project.root(),
        2,
        &[record(json!({
            "op": "retire", "key": key("a"), "reason": "dropped",
            "evidence": evidence(), "base_rev": 1,
        }))],
    );
    project.rebuild();
    assert_eq!(code(project.claim("a", "worker")), "MPW_INVALID_INPUT");
    project.claim("b", "worker").unwrap();
}

// ---------------------------------------------------------------- blocked

#[test]
fn a_blocked_task_stays_blocked_until_unblocked() {
    let mut project = Project::new();
    let task = key("a");
    let claim = project.claim("a", "worker").unwrap();
    let state = project
        .claims
        .block(&task, &claim.dispatch, "needs an owner decision")
        .unwrap();
    assert_eq!((state.status, state.dispatch), (TaskStatus::Blocked, None));
    // Unlike a `blocked` status in the log, all prerequisites being done does not help.
    assert_eq!(code(project.claim("a", "other")), "MPW_NOT_CLAIMABLE");
    project.clock.advance(TTL * 10);
    assert!(project.claims.expire_leases().unwrap().is_empty());

    project
        .claims
        .unblock(&task, "owner", Some("decided"))
        .unwrap();
    assert_eq!(project.status("a"), TaskStatus::Ready);
    project.claim("a", "other").unwrap();
}

#[test]
fn a_ready_task_can_be_blocked_but_a_held_one_needs_its_dispatch() {
    let mut project = Project::new();
    let state = project
        .claims
        .block_ready(&project.index, &key("a"), "owner", "on hold")
        .unwrap();
    assert_eq!(state.status, TaskStatus::Blocked);
    assert_eq!(code(project.claim("a", "worker")), "MPW_NOT_CLAIMABLE");

    project.claim("free", "worker").unwrap();
    let result = project
        .claims
        .block_ready(&project.index, &key("free"), "owner", "on hold");
    assert_eq!(code(result), "MPW_NOT_CLAIMABLE");
    assert_eq!(project.status("free"), TaskStatus::Claimed);
}

// ---------------------------------------------------------------- rule pinning

#[test]
fn a_claim_pins_the_effective_ruleset_hash() {
    let mut project = Project::new();
    let pinned = project
        .index
        .effective_ruleset("mpw", Some(&key("a")))
        .unwrap()
        .hash;
    let claim = project.claim("a", "worker").unwrap();
    assert_eq!(claim.ruleset_hash, pinned);
    // The task's own rule is part of the pin.
    assert_ne!(
        pinned,
        project.index.effective_ruleset("mpw", None).unwrap().hash
    );

    append(
        project.root(),
        2,
        &[upsert(
            "mpw/rule/later",
            "rule",
            json!({ "clause": "R-002" }),
        )],
    );
    project.rebuild();
    let current = project
        .index
        .effective_ruleset("mpw", Some(&key("a")))
        .unwrap()
        .hash;
    assert_ne!(current, pinned);
    let dispatch = project.claims.dispatch(&claim.dispatch).unwrap().unwrap();
    assert_eq!(dispatch.ruleset_hash, pinned);

    // A new claim pins the new version.
    project
        .claims
        .release(&key("a"), &claim.dispatch, None)
        .unwrap();
    assert_eq!(project.claim("a", "worker").unwrap().ruleset_hash, current);
}

// ---------------------------------------------------------------- volatile state

#[test]
fn claim_state_stays_out_of_the_log_and_survives_an_index_rebuild() {
    let mut project = Project::new();
    let before = log_bytes(project.root());
    let claim = project.claim("a", "worker").unwrap();
    project.claims.start(&key("a"), &claim.dispatch).unwrap();
    assert_eq!(log_bytes(project.root()), before);

    project.rebuild();
    assert_eq!(project.status("a"), TaskStatus::InProgress);

    // A new session sees the claim; the index alone knows nothing about it.
    project.claims = open_claims(project.root(), &project.clock);
    assert_eq!(code(project.claim("a", "other")), "MPW_NOT_CLAIMABLE");
    project
        .claims
        .heartbeat(&key("a"), &claim.dispatch)
        .unwrap();
    let (log_only, _) = project.index.lanes("mpw").unwrap();
    assert!(log_only.now.contains(&key("a")));
}

#[test]
fn the_log_wins_when_it_says_done_or_parks_a_returned_task() {
    let mut project = Project::new();
    let released = project.claim("a", "worker").unwrap();
    project
        .claims
        .release(&key("a"), &released.dispatch, None)
        .unwrap();
    project.claim("free", "worker").unwrap();
    append(
        project.root(),
        2,
        &[
            patch_status("a", 1, "backlog"),
            patch_status("free", 1, "done"),
        ],
    );
    project.rebuild();
    assert_eq!(project.status("a"), TaskStatus::Backlog);
    assert_eq!(code(project.claim("a", "worker")), "MPW_NOT_CLAIMABLE");
    assert_eq!(project.status("free"), TaskStatus::Done);
}

#[test]
fn a_reclaimed_task_that_was_blocked_in_the_log_shows_ready() {
    let mut project = Project::new();
    project.finish("a");
    project.claim("b", "worker").unwrap();
    project.clock.advance(TTL);
    project.claims.expire_leases().unwrap();
    assert_eq!(project.status("b"), TaskStatus::Ready);
}
