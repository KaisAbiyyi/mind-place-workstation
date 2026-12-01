//! `MPW-WP06` worker contract: fenced reports, done exactly once, questions and rule
//! proposals.

use mpw_core::claims::{Claim, Clock, DispatchId};
use mpw_core::lanes::TaskStatus;
use mpw_core::op_log;
use mpw_core::record::CnfRecord;
use mpw_core::status::Transition;
use mpw_core::{ClaimStore, MpwError, SqliteStore};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Barrier};
use tempfile::TempDir;

const TTL: i64 = 60_000;
const START: i64 = 1_800_000_000_000;
const TASK: &str = "demo/task/greeting";
const SAMPLE: &str = include_str!("../../mpw-cli/tests/fixtures/sample-task.jsonl");

#[derive(Clone)]
struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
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

struct Held {
    dir: TempDir,
    clock: ManualClock,
    index: SqliteStore,
    claims: ClaimStore,
    claim: Claim,
}

fn sample_records() -> Vec<CnfRecord> {
    SAMPLE
        .lines()
        .map(|line| CnfRecord::from_json_line(line.as_bytes()).expect("fixture record"))
        .collect()
}

fn index_of(root: &Path) -> SqliteStore {
    let mut index = SqliteStore::open_in_memory().expect("open index");
    index.rebuild(root).expect("rebuild");
    index
}

/// The sample task, claimed.
fn held() -> Held {
    let dir = TempDir::new().unwrap();
    op_log::append_records(dir.path(), "01ARZ3NDEKTSV4RRFFQ69G5F01", &sample_records()).unwrap();
    let clock = ManualClock(Arc::new(AtomicI64::new(START)));
    let index = index_of(dir.path());
    let mut claims = ClaimStore::open_with_clock(
        &ClaimStore::project_claims_path(dir.path()),
        Box::new(clock.clone()),
    )
    .unwrap();
    let claim = claims.claim(&index, TASK, "worker", TTL).unwrap();
    Held {
        dir,
        clock,
        index,
        claims,
        claim,
    }
}

fn code<T: std::fmt::Debug>(result: mpw_core::Result<T>) -> &'static str {
    result.expect_err("expected an error").code()
}

#[test]
fn the_first_checkpoint_starts_the_task_and_each_one_renews_the_lease() {
    let mut held = held();
    let dispatch = held.claim.dispatch.clone();
    let state = held
        .claims
        .checkpoint(TASK, &dispatch, "reading the task")
        .unwrap();
    assert_eq!(state.status, TaskStatus::InProgress);
    for _ in 0..3 {
        held.clock.advance(TTL - 1);
        let state = held
            .claims
            .checkpoint(TASK, &dispatch, "still working")
            .unwrap();
        assert_eq!(state.lease_expires_at_ms, Some(held.clock.now() + TTL));
    }
    let notes = held.claims.checkpoints(TASK).unwrap();
    assert_eq!(notes.len(), 4);
    assert_eq!(notes[0].note, "reading the task");
    let starts = held
        .claims
        .events(TASK)
        .unwrap()
        .iter()
        .filter(|event| event.transition == Transition::Start)
        .count();
    assert_eq!(starts, 1);
}

#[test]
fn done_from_claimed_goes_to_review_once_and_keeps_the_summary() {
    let mut held = held();
    let dispatch = held.claim.dispatch.clone();
    let state = held
        .claims
        .report_done(TASK, &dispatch, "added the file; read it back")
        .unwrap();
    assert_eq!(state.status, TaskStatus::Review);

    let again = held
        .claims
        .report_done(TASK, &dispatch, "again")
        .unwrap_err();
    assert_eq!(again.code(), "MPW_ILLEGAL_TRANSITION");
    assert!(again.to_string().contains("already reported"), "{again}");
    assert_eq!(
        code(held.claims.checkpoint(TASK, &dispatch, "late")),
        "MPW_ILLEGAL_TRANSITION"
    );

    let reports: Vec<Option<String>> = held
        .claims
        .events(TASK)
        .unwrap()
        .into_iter()
        .filter(|event| event.transition == Transition::SubmitForReview)
        .map(|event| event.note)
        .collect();
    assert_eq!(reports, [Some("added the file; read it back".to_owned())]);

    // Rework opens a new round on the same dispatch, which may report done once more.
    held.claims
        .rework(TASK, &dispatch, "reviewer", Some("add a newline"))
        .unwrap();
    held.claims
        .report_done(TASK, &dispatch, "added the newline")
        .unwrap();
    assert_eq!(
        code(held.claims.report_done(TASK, &dispatch, "again")),
        "MPW_ILLEGAL_TRANSITION"
    );
}

#[test]
fn racing_done_reports_are_accepted_exactly_once() {
    for round in 0..15 {
        let held = held();
        let barrier = Arc::new(Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let root = held.dir.path().to_path_buf();
                let dispatch = held.claim.dispatch.clone();
                let clock = held.clock.clone();
                std::thread::spawn(move || {
                    let claims = ClaimStore::open_with_clock(
                        &ClaimStore::project_claims_path(&root),
                        Box::new(clock),
                    );
                    barrier.wait();
                    claims?.report_done(TASK, &dispatch, "finished")
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("reporter"))
            .collect();
        assert_eq!(
            results.iter().filter(|result| result.is_ok()).count(),
            1,
            "round {round}: {results:?}"
        );
        assert!(results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .all(|err| matches!(err, MpwError::IllegalTransition(_))));
        // claim, start, submit
        assert_eq!(held.claims.events(TASK).unwrap().len(), 3);
    }
}

#[test]
fn every_report_is_fenced() {
    let mut held = held();
    let old = held.claim.dispatch.clone();
    held.clock.advance(TTL);
    let new = held.claims.claim(&held.index, TASK, "next", TTL).unwrap();
    for stale in [&old, &DispatchId::new("dsp-forged")] {
        assert_eq!(
            code(held.claims.checkpoint(TASK, stale, "x")),
            "MPW_STALE_DISPATCH"
        );
        assert_eq!(
            code(held.claims.report_done(TASK, stale, "x")),
            "MPW_STALE_DISPATCH"
        );
        assert_eq!(
            code(held.claims.ask(TASK, stale, "x?")),
            "MPW_STALE_DISPATCH"
        );
        assert_eq!(
            code(held.claims.propose_rule(TASK, stale, None, "x", "y")),
            "MPW_STALE_DISPATCH"
        );
    }
    assert!(held.claims.checkpoints(TASK).unwrap().is_empty());
    assert!(held.claims.questions(TASK).unwrap().is_empty());
    assert!(held.claims.rule_proposals(None).unwrap().is_empty());
    assert_eq!(
        held.claims.state(TASK).unwrap().unwrap().dispatch,
        Some(new.dispatch)
    );
}

#[test]
fn questions_renew_the_lease_and_are_answered_once() {
    let mut held = held();
    let dispatch = held.claim.dispatch.clone();
    held.clock.advance(TTL - 1);
    let id = held.claims.ask(TASK, &dispatch, "Which folder?").unwrap();
    let state = held.claims.state(TASK).unwrap().unwrap();
    assert_eq!(state.status, TaskStatus::Claimed);
    assert_eq!(state.lease_expires_at_ms, Some(held.clock.now() + TTL));
    assert_eq!(held.claims.open_question_counts().unwrap()[TASK], 1);

    let answered = held.claims.answer(id, "owner", "The root.").unwrap();
    assert_eq!(answered.answer.unwrap().text, "The root.");
    assert_eq!(
        code(held.claims.answer(id, "owner", "Elsewhere.")),
        "MPW_ILLEGAL_TRANSITION"
    );
    let stored = &held.claims.questions(TASK).unwrap()[0];
    assert_eq!(stored.asked_by, "worker");
    assert_eq!(stored.answer.as_ref().unwrap().text, "The root.");
    assert!(held.claims.open_question_counts().unwrap().is_empty());
    for missing in [id + 1, u64::MAX] {
        assert_eq!(
            code(held.claims.answer(missing, "owner", "x")),
            "MPW_INVALID_INPUT"
        );
    }
}

#[test]
fn a_rule_proposal_changes_no_rules() {
    let mut held = held();
    let dispatch = held.claim.dispatch.clone();
    held.claims.report_done(TASK, &dispatch, "done").unwrap();
    let before = held.index.effective_ruleset("demo", Some(TASK)).unwrap();
    let records = op_log::read_records(held.dir.path()).unwrap();

    // Lessons may follow the done report: the dispatch is current until review ends.
    held.claims
        .propose_rule(
            TASK,
            &dispatch,
            Some("R-001"),
            "Quote the command you ran.",
            "The summary was vague.",
        )
        .unwrap();

    assert_eq!(op_log::read_records(held.dir.path()).unwrap(), records);
    let after = index_of(held.dir.path())
        .effective_ruleset("demo", Some(TASK))
        .unwrap();
    assert_eq!(after.hash, before.hash);
    let proposal = &held.claims.rule_proposals(Some(TASK)).unwrap()[0];
    assert_eq!(proposal.clause.as_deref(), Some("R-001"));
    assert_eq!(proposal.proposed_by, "worker");
    assert_eq!(proposal.ruleset_hash, held.claim.ruleset_hash);

    held.claims.complete(TASK, &dispatch, "reviewer").unwrap();
    assert_eq!(
        code(held.claims.propose_rule(TASK, &dispatch, None, "x", "y")),
        "MPW_STALE_DISPATCH"
    );
}

#[test]
fn empty_and_oversized_reports_are_rejected_without_changes() {
    let mut held = held();
    let dispatch = held.claim.dispatch.clone();
    let long = "x".repeat(2_001);
    for text in ["  ", long.as_str()] {
        assert_eq!(
            code(held.claims.checkpoint(TASK, &dispatch, text)),
            "MPW_INVALID_INPUT"
        );
        assert_eq!(
            code(held.claims.report_done(TASK, &dispatch, text)),
            "MPW_INVALID_INPUT"
        );
        assert_eq!(
            code(held.claims.ask(TASK, &dispatch, text)),
            "MPW_INVALID_INPUT"
        );
        assert_eq!(
            code(held.claims.propose_rule(TASK, &dispatch, None, text, "why")),
            "MPW_INVALID_INPUT"
        );
    }
    assert_eq!(held.claims.events(TASK).unwrap().len(), 1);
}
