//! `MPW-WP14` acceptance: lesson utility scoring from ledger & review findings, eviction from
//! compiled set (while remaining in the chain), contradiction lint, deterministic lesson dedup,
//! and synthetic chain-growth proof that compiled prompt size stays bounded O(1) <= budget.

use mpw_core::compiler::{compile_with_utility, CompileOptions, Role, Target};
use mpw_core::distiller::{deterministic_lesson_key, LessonCandidate};
use mpw_core::ledger::{self, Provider, ReviewMetrics, Usage};
use mpw_core::op_log;
use mpw_core::record::{CnfRecord, Evidence};
use mpw_core::reviewer::{FindingSeverity, ReviewFinding};
use mpw_core::utility::{
    deduplicate_lessons, lint_contradictions, score_clause_utilities, ContradictionKind,
    LintSeverity, UtilityPolicy,
};
use mpw_core::SqliteStore;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tempfile::TempDir;

const TASK: &str = "demo/task/grow";
const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5F01";

fn evidence(msg: i64, tag: char) -> Evidence {
    Evidence {
        src: format!("src:v1:{}", tag.to_string().repeat(64)),
        msg,
        span: [0, 12],
        sha: format!("sha256:{}", tag.to_string().repeat(64)),
        quote: Some(format!("quote-{msg}")),
    }
}

fn evidence_json() -> Value {
    json!([{
        "src": format!("src:v1:{}", "a".repeat(64)),
        "msg": 0,
        "span": [0, 10],
        "sha": format!("sha256:{}", "b".repeat(64)),
    }])
}

fn record(value: Value) -> CnfRecord {
    serde_json::from_value(value).expect("valid CNF record")
}

fn node(key: &str, kind: &str, title: &str, summary: &str, attrs: Value) -> CnfRecord {
    record(json!({
        "op": "upsert",
        "key": key,
        "kind": kind,
        "title": title,
        "summary": summary,
        "attrs": attrs,
        "evidence": evidence_json(),
        "base_rev": 0,
    }))
}

fn edge(from: &str, rel: &str, to: &str) -> CnfRecord {
    record(json!({
        "op": "link",
        "from": from,
        "rel": rel,
        "to": to,
        "evidence": evidence_json(),
    }))
}

fn ledger_entry(
    dispatch_id: &str,
    findings: &[(&str, u32)],
    rework_count: u32,
    first_pass_ci: Option<bool>,
) -> ledger::Entry {
    let mut review_findings_by_clause = BTreeMap::new();
    for (clause, count) in findings {
        review_findings_by_clause.insert((*clause).to_owned(), *count);
    }
    ledger::Entry {
        dispatch_id: dispatch_id.to_owned(),
        task_id: TASK.to_owned(),
        provider: Provider::Claude,
        source: "claude".to_owned(),
        role: "implementor".to_owned(),
        started_at_ms: 1_000,
        finished_at_ms: 2_000,
        duration_ms: 1_000,
        context_hash: None,
        usage: Usage::default(),
        estimated_cost_usd: None,
        review: ReviewMetrics {
            rework_count,
            review_findings_by_clause,
            first_pass_ci,
        },
        mode: None,
        place: None,
        profile: None,
    }
}

#[test]
fn synthetic_chain_growth_stays_within_budget_while_evicted_rules_remain_in_chain() {
    // Build ledger history: 12 clean dispatches; clauses R-001 and R-002 repeatedly catch
    // review issues while dormant clauses are never cited.
    let mut ledger_entries = Vec::new();
    for n in 0..12 {
        let cited: &[(&str, u32)] = if n % 3 == 0 {
            &[("R-001", 2), ("R-002", 1)]
        } else {
            &[]
        };
        ledger_entries.push(ledger_entry(&format!("dsp-{n:032x}"), cited, 0, Some(true)));
    }
    let review_findings = vec![ReviewFinding {
        severity: FindingSeverity::P0,
        clause: Some("R-001".into()),
        location: Some("crates/mpw-core/src/compiler.rs".into()),
        summary: "Missing contradiction guard".into(),
    }];

    for chain_size in [10usize, 50, 150, 400] {
        let dir = TempDir::new().unwrap();
        let mut records = vec![node(
            TASK,
            "task",
            "Keep context bounded",
            "Verify prompt stays O(1) as the rule chain grows.",
            json!({ "status": "ready" }),
        )];
        for i in 1..=chain_size {
            let clause = format!("R-{i:03}");
            let key = format!("demo/rule/r{i:03}");
            let mut attrs = json!({ "clause": clause });
            if i == 3 {
                attrs["pinned"] = json!(true);
            }
            records.push(node(
                &key,
                "rule",
                &format!("Rule {clause}"),
                &format!(
                    "Rule {clause}: enforce deterministic bounded compilation and verify checks."
                ),
                attrs,
            ));
            // Also add a superseded older revision every 10th rule to grow the chain DAG.
            if i % 10 == 0 {
                let old_key = format!("demo/rule/r{i:03}-v0");
                records.push(node(
                    &old_key,
                    "rule",
                    &format!("Rule {clause} v0"),
                    "Superseded draft rule.",
                    json!({ "clause": clause }),
                ));
                records.push(edge(&key, "supersedes", &old_key));
            }
        }
        for chunk in records.chunks(150) {
            op_log::append_records(dir.path(), SESSION, chunk).unwrap();
        }
        let mut index = SqliteStore::open_in_memory().unwrap();
        index.rebuild(dir.path()).unwrap();

        let ruleset = index.effective_ruleset("demo", Some(TASK)).unwrap();
        let chain = index.rule_chain("demo", Some(TASK)).unwrap();
        let task_node = index.node(TASK).unwrap().unwrap();
        let edges = index.edges().unwrap();

        let scores = score_clause_utilities(
            &ruleset,
            &ledger_entries,
            &review_findings,
            &UtilityPolicy::default(),
        )
        .unwrap();

        // High-signal clauses R-001/R-002 score high; pinned R-003 is never threshold-evicted;
        // dormant rules (e.g. R-010) decay below eviction threshold but stay in `rule_chain()`.
        assert!(scores["demo/rule/r001"].score > 0.8);
        assert!(!scores["demo/rule/r001"].evict);
        assert!(scores["demo/rule/r002"].score > 0.6);
        assert!(!scores["demo/rule/r002"].evict);
        assert!(scores["demo/rule/r003"].pinned && !scores["demo/rule/r003"].evict);
        assert!(
            scores["demo/rule/r010"].evict,
            "dormant clause should be marked for eviction: {:?}",
            scores["demo/rule/r010"]
        );

        for role in Role::ALL {
            for target in Target::ALL {
                let compiled = compile_with_utility(
                    &ruleset,
                    Some(&task_node),
                    &edges,
                    CompileOptions {
                        role,
                        target,
                        budget_tokens: None,
                    },
                    &scores,
                )
                .unwrap();

                assert!(
                    compiled.report.tokens <= compiled.report.budget_tokens,
                    "chain_size={chain_size} {role:?} {target:?}: {} > {}",
                    compiled.report.tokens,
                    compiled.report.budget_tokens
                );
                assert!(
                    compiled.report.included.iter().any(|c| c == "R-001"),
                    "high-utility R-001 must stay compiled at chain_size={chain_size}"
                );
                assert!(
                    compiled.report.included.iter().any(|c| c == "R-002"),
                    "high-utility R-002 must stay compiled at chain_size={chain_size}"
                );
                assert!(
                    compiled.report.included.iter().any(|c| c == "R-003"),
                    "pinned R-003 must stay compiled at chain_size={chain_size}"
                );
                assert!(
                    compiled
                        .report
                        .omitted
                        .iter()
                        .any(|o| o.clause == "R-010" && o.reason == "evicted"),
                    "dormant R-010 must be evicted from compiled set"
                );
            }
        }

        // Evicted rules remain intact in the chain (never deleted from the op log).
        assert!(chain
            .iter()
            .any(|entry| entry.key == "demo/rule/r010" && entry.effective));
        assert_eq!(chain.len(), chain_size + chain_size / 10);
    }
}

#[test]
fn contradiction_lint_detects_direct_editorial_inherited_duplicate_and_stale_issues() {
    let dir = TempDir::new().unwrap();
    let records = vec![
        // Active rules A1 -> A2 (editorial) and B1 directly contradicting A1:
        // editorial change does NOT resolve the contradiction -> InheritedEditorial (Error).
        node(
            "demo/rule/a1",
            "rule",
            "Rule A1",
            "Always run offline.",
            json!({ "clause": "R-001" }),
        ),
        node(
            "demo/rule/a2",
            "rule",
            "Rule A2",
            "Always run offline (wording tweak).",
            json!({ "clause": "R-001", "change": "editorial" }),
        ),
        edge("demo/rule/a2", "supersedes", "demo/rule/a1"),
        node(
            "demo/rule/b1",
            "rule",
            "Rule B1",
            "Always fetch live from network.",
            json!({ "clause": "R-002" }),
        ),
        edge("demo/rule/a1", "contradicts", "demo/rule/b1"),
        // Active rule C1 (self-contradiction tested via injected edge below since op_log rejects self-edges).
        node(
            "demo/rule/c1",
            "rule",
            "Rule C1",
            "Paradox rule.",
            json!({ "clause": "R-003" }),
        ),
        // Unresolved fork creating duplicate active clause R-004.
        node(
            "demo/rule/d0",
            "rule",
            "Rule D0",
            "Original D.",
            json!({ "clause": "R-004" }),
        ),
        node(
            "demo/rule/d1",
            "rule",
            "Rule D1",
            "Left fork D.",
            json!({ "clause": "R-004", "change": "amend" }),
        ),
        node(
            "demo/rule/d2",
            "rule",
            "Rule D2",
            "Right fork D.",
            json!({ "clause": "R-004", "change": "amend" }),
        ),
        edge("demo/rule/d1", "supersedes", "demo/rule/d0"),
        edge("demo/rule/d2", "supersedes", "demo/rule/d0"),
        // Retracted rule with stale contradiction edge.
        node(
            "demo/rule/e1",
            "rule",
            "Rule E1",
            "Old E.",
            json!({ "clause": "R-005" }),
        ),
        node(
            "demo/rule/e2",
            "rule",
            "Rule E2",
            "Retract E.",
            json!({ "clause": "R-005", "change": "retract" }),
        ),
        edge("demo/rule/e2", "supersedes", "demo/rule/e1"),
        edge("demo/rule/e1", "contradicts", "demo/rule/b1"),
    ];
    op_log::append_records(dir.path(), SESSION, &records).unwrap();
    let mut index = SqliteStore::open_in_memory().unwrap();
    index.rebuild(dir.path()).unwrap();

    let ruleset = index.effective_ruleset("demo", None).unwrap();
    let chain = index.rule_chain("demo", None).unwrap();
    let mut edges = index.edges().unwrap();
    edges.push(mpw_core::projection::Edge {
        from: "demo/rule/c1".into(),
        rel: mpw_core::record::Relation::Contradicts,
        to: "demo/rule/c1".into(),
    });

    let report = lint_contradictions(&ruleset, &chain, &edges);
    assert!(report.has_errors());
    assert!(report.issues.iter().any(|i| {
        i.kind == ContradictionKind::InheritedEditorial && i.severity == LintSeverity::Error
    }));
    assert!(report.issues.iter().any(|i| {
        i.kind == ContradictionKind::SelfContradiction && i.severity == LintSeverity::Error
    }));
    assert!(report.issues.iter().any(|i| {
        i.kind == ContradictionKind::DuplicateActiveClause && i.severity == LintSeverity::Warning
    }));
    assert!(report.issues.iter().any(|i| {
        i.kind == ContradictionKind::StaleContradictionEdge && i.severity == LintSeverity::Warning
    }));
}

#[test]
fn deterministic_lesson_dedup_is_order_independent_and_matches_active_rules() {
    let dir = TempDir::new().unwrap();
    let records = vec![node(
        "demo/rule/r014",
        "rule",
        "Pin locked Cargo tests",
        "Always run cargo test with --locked.",
        json!({ "clause": "R-014" }),
    )];
    op_log::append_records(dir.path(), SESSION, &records).unwrap();
    let mut index = SqliteStore::open_in_memory().unwrap();
    index.rebuild(dir.path()).unwrap();
    let ruleset = index.effective_ruleset("demo", None).unwrap();

    let c1 = LessonCandidate {
        deterministic_key: deterministic_lesson_key("demo", Some("R-014"), "Pin locked tests"),
        clause: Some("R-014".into()),
        title: "Pin locked Cargo tests".into(),
        rule_summary: "Always run cargo test with --locked.".into(),
        rationale: "Avoid lockfile drift in CI.".into(),
        roles: vec!["implementor".into()],
        kinds: vec!["rust".into()],
        paths: vec!["crates/**".into()],
        evidence: vec![evidence(1, 'a')],
    };
    let c2 = LessonCandidate {
        deterministic_key: "stale-key-ignored".into(),
        clause: Some("r-014".into()),
        title: "Pin locked cargo tests!".into(),
        rule_summary: "Always run cargo test with --locked.".into(),
        rationale: "Avoid lockfile drift.".into(),
        roles: vec!["reviewer".into()],
        kinds: vec!["rust".into()],
        paths: vec!["Cargo.lock".into()],
        evidence: vec![evidence(1, 'a'), evidence(2, 'b')],
    };
    let c3 = LessonCandidate {
        deterministic_key: deterministic_lesson_key("demo", None, "Keep ConPTY master closed"),
        clause: None,
        title: "Keep ConPTY master closed".into(),
        rule_summary: "Drop MasterPty after child exit to drain EOF.".into(),
        rationale: "Prevents 2s reader stall on Windows.".into(),
        roles: vec!["implementor".into()],
        kinds: vec![],
        paths: vec!["crates/mpw-daemon/**".into()],
        evidence: vec![evidence(3, 'c')],
    };
    let c4 = LessonCandidate {
        deterministic_key: "other".into(),
        clause: None,
        title: "keep conpty master closed!!!".into(),
        rule_summary: "Drop MasterPty after child exit to drain EOF.".into(),
        rationale: "Prevents 2s reader stall on Windows.".into(),
        roles: vec!["implementor".into()],
        kinds: vec![],
        paths: vec![],
        evidence: vec![evidence(4, 'd')],
    };

    let forward = vec![
        ("demo/task/1".into(), c1.clone()),
        ("demo/task/2".into(), c2.clone()),
        ("demo/task/3".into(), c3.clone()),
        ("demo/task/4".into(), c4.clone()),
    ];
    let mut reversed = forward.clone();
    reversed.reverse();

    let report_fwd = deduplicate_lessons("demo", &forward, Some(&ruleset));
    let report_rev = deduplicate_lessons("demo", &reversed, Some(&ruleset));
    assert_eq!(report_fwd, report_rev, "dedup must be order-independent");
    assert_eq!(report_fwd.input_count, 4);
    assert_eq!(report_fwd.unique_count, 2);
    assert_eq!(report_fwd.merged_duplicates, 2);
    assert_eq!(report_fwd.matched_existing_rules, 1);

    let r014 = report_fwd
        .lessons
        .iter()
        .find(|item| item.existing_rule_key.as_deref() == Some("demo/rule/r014"))
        .expect("R-014 lesson matched active rule");
    assert_eq!(r014.support_count, 2);
    assert_eq!(r014.source_tasks, vec!["demo/task/1", "demo/task/2"]);
    assert_eq!(r014.candidate.evidence.len(), 2);
    assert_eq!(r014.candidate.roles, vec!["implementor", "reviewer"]);
    assert_eq!(r014.candidate.paths, vec!["Cargo.lock", "crates/**"]);
}
