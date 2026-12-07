use mpw_core::agent_loop::{self, ActInput, ActOutcome, Actuator, LoopClients, LoopConfig};
use mpw_core::claims::ClaimStore;
use mpw_core::distiller::{
    self, deterministic_lesson_key, promote_lesson_to_rule, DistillInput, PromotionOptions,
};
use mpw_core::lanes::TaskStatus;
use mpw_core::llm::{
    ApiDialect, ApiKey, CliProvider, HeadlessCliLlmClient, HttpApiLlmClient, LlmClient, LlmRequest,
    LlmResponse, LlmRole,
};
use mpw_core::op_log;
use mpw_core::planner::{self, AuthorTier, PlanRequest, PlannedTask};
use mpw_core::record::Evidence;
use mpw_core::reviewer::{
    self, CapabilityTier, ChecklistItem, ChecklistStatus, CiCheck, CiCheckStatus, FindingSeverity,
    GateCheck, GateKind, GateStatus, QualificationSource, ReviewContext, ReviewFinding,
    ReviewReceipt, ReviewVerdict, ReviewerProfile, ReviewerRegistry,
};
use mpw_core::{MpwError, PortHealth, PortKind, Result, SqliteStore};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::thread;

const HEAD_SHA: &str = "1111111111111111111111111111111111111111";
const OTHER_SHA: &str = "2222222222222222222222222222222222222222";
const SESSION_ULID_1: &str = "01J00000000000000000000001";
const SESSION_ULID_2: &str = "01J00000000000000000000002";

fn sample_evidence(quote: &str, msg: i64) -> Evidence {
    Evidence {
        src: format!("src:v1:{}", "a".repeat(64)),
        msg,
        span: [0, quote.len().max(1) as i64],
        sha: format!("sha256:{}", "b".repeat(64)),
        quote: Some(quote.to_owned()),
    }
}

fn sample_registry_json() -> &'static str {
    r#"{
        "schema_version": 1,
        "profiles": [
            {
                "model": "nova-vendor-model-9.4",
                "surface": "next-cli",
                "effort": "turbo-deep",
                "tier": "at_or_above_baseline",
                "qualification": {
                    "kind": "vendor_tier",
                    "detail": "Flagship tier benchmarked above Sonnet 5.5 High"
                },
                "merge_authorized": true
            },
            {
                "model": "review-only-sonnet-next",
                "tier": "at_or_above_baseline",
                "qualification": {
                    "kind": "owner_designation",
                    "by": "KaisAbiyyi",
                    "date": "2026-12-07"
                },
                "merge_authorized": false
            },
            {
                "model": "fast-haiku-mini-1",
                "tier": "below_baseline",
                "qualification": {
                    "kind": "vendor_tier",
                    "detail": "Small fast tier"
                },
                "merge_authorized": false
            },
            {
                "model": "unqualified-frontier-x",
                "tier": "at_or_above_baseline",
                "merge_authorized": false
            }
        ]
    }"#
}

fn base_context() -> ReviewContext {
    ReviewContext {
        task_key: "demo/task/auth-fix".into(),
        expected_head_sha: HEAD_SHA.into(),
        implementor_actor: "impl-session-1".into(),
        commit_authors: vec!["impl-session-1".into(), "helper-author-2".into()],
        ci_checks: vec![
            CiCheck {
                name: "Rust fmt, clippy, and test".into(),
                required: true,
                status: CiCheckStatus::Pass,
            },
            CiCheck {
                name: "TypeScript check, test, and build".into(),
                required: true,
                status: CiCheckStatus::Pass,
            },
        ],
        required_gates: Vec::new(),
        unresolved_conversations: 0,
        owner_hold: false,
    }
}

fn valid_receipt(model: &str, surface: Option<&str>, effort: Option<&str>) -> ReviewReceipt {
    ReviewReceipt {
        reviewer_actor: "reviewer-session-9".into(),
        model: model.into(),
        surface: surface.map(str::to_owned),
        effort: effort.map(str::to_owned),
        head_sha: HEAD_SHA.into(),
        verdict: ReviewVerdict::Pass,
        checklist: vec![ChecklistItem {
            item: "Scope and tests verified".into(),
            status: ChecklistStatus::Pass,
            evidence: "All 12 unit tests cover edge cases on HEAD".into(),
        }],
        findings: vec![ReviewFinding {
            severity: FindingSeverity::P2,
            clause: Some("R-010".into()),
            summary: "Minor doc wording suggestion".into(),
            location: Some("crates/mpw-core/src/lib.rs:10".into()),
        }],
        no_commits_in_pr: true,
    }
}

struct MockLlm {
    model: String,
    payload: Value,
    seen_roles: Mutex<Vec<LlmRole>>,
}

impl MockLlm {
    fn new(model: &str, payload: Value) -> Self {
        Self {
            model: model.into(),
            payload,
            seen_roles: Mutex::new(Vec::new()),
        }
    }
}

impl LlmClient for MockLlm {
    fn adapter_name(&self) -> &'static str {
        "mock-llm"
    }

    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(PortKind::LlmClient, self.adapter_name()))
    }

    fn complete(&self, request: &LlmRequest) -> Result<LlmResponse> {
        self.seen_roles.lock().unwrap().push(request.role);
        Ok(LlmResponse {
            text: self.payload.to_string(),
            model: self.model.clone(),
            provider: self.adapter_name().into(),
            structured: Some(self.payload.clone()),
            usage: None,
        })
    }
}

struct StubActuator {
    head_sha: String,
    ci_checks: Vec<CiCheck>,
}

impl Actuator for StubActuator {
    fn execute(&self, claims: &mut ClaimStore, input: &ActInput<'_>) -> Result<ActOutcome> {
        claims.checkpoint(input.task_key, input.dispatch_id, "implemented changes")?;
        claims.report_done(
            input.task_key,
            input.dispatch_id,
            "All tests pass and acceptance checklist satisfied",
        )?;
        Ok(ActOutcome {
            head_sha: self.head_sha.clone(),
            commit_authors: vec![input.implementor_actor.to_owned()],
            done_summary: "All tests pass and acceptance checklist satisfied".into(),
            diff_summary: "+42 -3 in crates/mpw-core/src/feature.rs".into(),
            ci_checks: self.ci_checks.clone(),
            required_gates: Vec::new(),
            unresolved_conversations: 0,
            owner_hold: false,
            evidence: vec![sample_evidence(
                "Review caught missing timeout bound on loopback client",
                1,
            )],
        })
    }
}

#[test]
fn capability_registry_accepts_new_model_without_code_changes() {
    let registry = ReviewerRegistry::from_json(sample_registry_json()).unwrap();
    let context = base_context();
    let receipt = valid_receipt(
        "nova-vendor-model-9.4",
        Some("next-cli"),
        Some("turbo-deep"),
    );

    let eval = reviewer::evaluate_review(&registry, &context, receipt).unwrap();
    assert_eq!(eval.verdict, ReviewVerdict::Pass);
    assert_eq!(eval.blocking_findings, 0);
    assert_eq!(eval.findings_by_clause.get("R-010"), Some(&1));
    assert!(eval.merge_authorized_profile);

    let pinned = reviewer::require_merge_allowed(&context, &eval).unwrap();
    assert_eq!(pinned, HEAD_SHA);
}

#[test]
fn capability_registry_rejects_below_tier_unregistered_and_unqualified_profiles() {
    let registry = ReviewerRegistry::from_json(sample_registry_json()).unwrap();
    let context = base_context();

    let below = reviewer::evaluate_review(
        &registry,
        &context,
        valid_receipt("fast-haiku-mini-1", None, None),
    )
    .unwrap_err();
    assert_eq!(below.code(), "MPW_CONTRACT_VIOLATION");
    assert!(below
        .to_string()
        .contains("below the required capability tier"));

    let unknown = reviewer::evaluate_review(
        &registry,
        &context,
        valid_receipt("unlisted-model-v1", None, None),
    )
    .unwrap_err();
    assert_eq!(unknown.code(), "MPW_CONTRACT_VIOLATION");

    let unqualified = reviewer::evaluate_review(
        &registry,
        &context,
        valid_receipt("unqualified-frontier-x", None, None),
    )
    .unwrap_err();
    assert_eq!(unqualified.code(), "MPW_CONTRACT_VIOLATION");
    assert!(unqualified.to_string().contains("qualification"));
}

#[test]
fn reviewer_rejects_incomplete_receipts_and_commit_authors() {
    let registry = ReviewerRegistry::from_json(sample_registry_json()).unwrap();
    let context = base_context();

    // Missing checklist
    let mut bad = valid_receipt(
        "nova-vendor-model-9.4",
        Some("next-cli"),
        Some("turbo-deep"),
    );
    bad.checklist.clear();
    assert!(reviewer::evaluate_review(&registry, &context, bad).is_err());

    // Wrong head SHA
    let mut bad = valid_receipt(
        "nova-vendor-model-9.4",
        Some("next-cli"),
        Some("turbo-deep"),
    );
    bad.head_sha = OTHER_SHA.into();
    assert!(reviewer::evaluate_review(&registry, &context, bad).is_err());

    // Missing no_commits_in_pr declaration
    let mut bad = valid_receipt(
        "nova-vendor-model-9.4",
        Some("next-cli"),
        Some("turbo-deep"),
    );
    bad.no_commits_in_pr = false;
    assert!(reviewer::evaluate_review(&registry, &context, bad).is_err());

    // PASS with P1 blocking finding
    let mut bad = valid_receipt(
        "nova-vendor-model-9.4",
        Some("next-cli"),
        Some("turbo-deep"),
    );
    bad.findings.push(ReviewFinding {
        severity: FindingSeverity::P1,
        clause: None,
        summary: "Race condition in lease check".into(),
        location: None,
    });
    assert!(reviewer::evaluate_review(&registry, &context, bad).is_err());

    // Implementor reviewing own work
    let mut bad = valid_receipt(
        "nova-vendor-model-9.4",
        Some("next-cli"),
        Some("turbo-deep"),
    );
    bad.reviewer_actor = "impl-session-1".into();
    assert!(reviewer::evaluate_review(&registry, &context, bad).is_err());

    // Commit author reviewing PR they modified
    let mut bad = valid_receipt(
        "nova-vendor-model-9.4",
        Some("next-cli"),
        Some("turbo-deep"),
    );
    bad.reviewer_actor = "helper-author-2".into();
    assert!(reviewer::evaluate_review(&registry, &context, bad).is_err());
}

#[test]
fn review_eligibility_is_separate_from_merge_authority_and_gates() {
    let registry = ReviewerRegistry::from_json(sample_registry_json()).unwrap();
    let context = base_context();
    let receipt = valid_receipt("review-only-sonnet-next", None, None);

    // Review itself is valid and PASSes...
    let eval = reviewer::evaluate_review(&registry, &context, receipt).unwrap();
    assert_eq!(eval.verdict, ReviewVerdict::Pass);
    assert!(!eval.merge_authorized_profile);

    // ...but merge gate denies because profile does not hold merge authority!
    let decision = reviewer::evaluate_merge_gate(&context, &eval);
    assert!(!decision.allowed);
    assert!(decision
        .blocking_reasons
        .iter()
        .any(|r| r.contains("merge authority")));

    // Authorized profile still blocked by skipped CI, pending local gate, unresolved thread, or hold.
    let auth_eval = reviewer::evaluate_review(
        &registry,
        &context,
        valid_receipt(
            "nova-vendor-model-9.4",
            Some("next-cli"),
            Some("turbo-deep"),
        ),
    )
    .unwrap();
    let mut blocked_ctx = base_context();
    blocked_ctx.ci_checks[0].status = CiCheckStatus::Skipped;
    blocked_ctx.required_gates.push(GateCheck {
        name: "Local Windows PTY".into(),
        kind: GateKind::LocalWindows,
        status: GateStatus::NotRun,
    });
    blocked_ctx.unresolved_conversations = 1;
    blocked_ctx.owner_hold = true;

    let blocked = reviewer::evaluate_merge_gate(&blocked_ctx, &auth_eval);
    assert!(!blocked.allowed);
    assert_eq!(blocked.blocking_reasons.len(), 4);
}

#[test]
fn planner_validates_dag_importance_cycles_and_draft_status() {
    let llm = MockLlm::new(
        "opus-planner-next",
        json!({
            "tasks": [
                {
                    "id": "t2",
                    "title": "Build consumer",
                    "summary": "Consume the schema",
                    "importance": 50.0,
                    "depends_on": ["t1"]
                },
                {
                    "id": "t1",
                    "title": "Define schema",
                    "summary": "Define core schema",
                    "importance": 95.0,
                    "depends_on": []
                }
            ]
        }),
    );

    let plan = planner::run_plan(
        &llm,
        &PlanRequest {
            topic: "demo".into(),
            goal: "Ship feature".into(),
            existing_tasks: Vec::new(),
            rules_summary: None,
            author_tier: AuthorTier::PlannerClass,
            model_override: None,
        },
    )
    .unwrap();
    assert!(!plan.draft);
    // Topologically sorted: t1 before t2
    assert_eq!(plan.tasks[0].id, "t1");
    assert_eq!(plan.tasks[1].id, "t2");
    assert_eq!(
        plan.tasks[1].depends_on_keys,
        vec![plan.tasks[0].key.clone()]
    );

    // Below-planner tier creates draft plan
    let draft = planner::run_plan(
        &llm,
        &PlanRequest {
            topic: "demo".into(),
            goal: "Ship feature".into(),
            existing_tasks: Vec::new(),
            rules_summary: None,
            author_tier: AuthorTier::BelowPlannerClass,
            model_override: None,
        },
    )
    .unwrap();
    assert!(draft.draft);

    // Cycle is rejected
    let cyclic = planner::validate_plan(
        "demo",
        vec![
            PlannedTask {
                id: "a".into(),
                title: "Task A".into(),
                summary: "A".into(),
                importance: 10.0,
                kind: None,
                paths: Vec::new(),
                depends_on: vec!["b".into()],
                acceptance: Vec::new(),
            },
            PlannedTask {
                id: "b".into(),
                title: "Task B".into(),
                summary: "B".into(),
                importance: 10.0,
                kind: None,
                paths: Vec::new(),
                depends_on: vec!["a".into()],
                acceptance: Vec::new(),
            },
        ],
        &[],
        AuthorTier::PlannerClass,
        "opus".into(),
    )
    .unwrap_err();
    assert_eq!(cyclic.code(), "MPW_CONTRACT_VIOLATION");
    assert!(cyclic.to_string().contains("cycle"));
}

#[test]
fn distiller_caps_at_three_deduplicates_and_enforces_planner_promotion() {
    // Rejects > 3 lessons
    let too_many = MockLlm::new(
        "haiku-5-5",
        json!({
            "lessons": [
                {"title": "L1", "rule_summary": "S1", "rationale": "R1", "evidence_indices": [0]},
                {"title": "L2", "rule_summary": "S2", "rationale": "R2", "evidence_indices": [0]},
                {"title": "L3", "rule_summary": "S3", "rationale": "R3", "evidence_indices": [0]},
                {"title": "L4", "rule_summary": "S4", "rationale": "R4", "evidence_indices": [0]}
            ]
        }),
    );
    let input = DistillInput {
        topic: "demo".into(),
        task_key: "demo/task/one".into(),
        task_summary: "Fix timeout".into(),
        done_summary: "Added timeout".into(),
        review_findings: Vec::new(),
        evidence: vec![sample_evidence("timeout quote", 1)],
        model_override: None,
    };
    assert!(distiller::run_distill(&too_many, &input).is_err());

    // Deterministic key unites equivalent lessons
    let k1 = deterministic_lesson_key("demo", None, "Always Set HTTP Timeouts!");
    let k2 = deterministic_lesson_key("DEMO", None, "always set http timeouts");
    assert_eq!(k1, k2);

    // Valid distillation + promotion authority check
    let valid_distiller = MockLlm::new(
        "haiku-5-5",
        json!({
            "lessons": [
                {
                    "clause": "R-042",
                    "title": "Bound HTTP reads",
                    "rule_summary": "Always bound HTTP response reads and set explicit timeouts.",
                    "rationale": "Unbounded reads can exhaust memory on malicious or stalled peers.",
                    "roles": ["implementor", "reviewer"],
                    "evidence_indices": [0]
                }
            ]
        }),
    );
    let out = distiller::run_distill(&valid_distiller, &input).unwrap();
    assert_eq!(out.candidates.len(), 1);

    // Below-planner tier cannot promote
    let denied = promote_lesson_to_rule(
        &out.candidates[0],
        &PromotionOptions {
            topic: "demo".into(),
            promoter_tier: AuthorTier::BelowPlannerClass,
            clause: "R-042".into(),
            supersedes_rule_key: None,
            version_tag: None,
            utility: Some(0.8),
        },
    )
    .unwrap_err();
    assert_eq!(denied.code(), "MPW_CONTRACT_VIOLATION");

    // Planner tier succeeds
    let record = promote_lesson_to_rule(
        &out.candidates[0],
        &PromotionOptions {
            topic: "demo".into(),
            promoter_tier: AuthorTier::PlannerClass,
            clause: "R-042".into(),
            supersedes_rule_key: None,
            version_tag: None,
            utility: Some(0.8),
        },
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    op_log::append_records(dir.path(), SESSION_ULID_1, &[record]).unwrap();
    let mut store = SqliteStore::open_in_memory().unwrap();
    store.rebuild(dir.path()).unwrap();
    let rules = store.effective_ruleset("demo", None).unwrap();
    assert_eq!(rules.rules.len(), 1);
    assert_eq!(rules.rules[0].clause.as_deref(), Some("R-042"));
}

#[test]
fn full_observe_to_reflect_loop_completes_task_and_learns_rule() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ReviewerRegistry::from_json(sample_registry_json()).unwrap();

    let planner_llm = MockLlm::new(
        "opus-planner-next",
        json!({
            "tasks": [
                {
                    "id": "step-1",
                    "title": "Add loopback guard",
                    "summary": "Reject non-loopback plain HTTP endpoints",
                    "importance": 90.0,
                    "depends_on": []
                },
                {
                    "id": "step-2",
                    "title": "Add integration test",
                    "summary": "Verify loopback guard against mock server",
                    "importance": 60.0,
                    "depends_on": ["step-1"]
                }
            ]
        }),
    );
    let reviewer_llm = MockLlm::new(
        "nova-vendor-model-9.4",
        serde_json::to_value(valid_receipt(
            "nova-vendor-model-9.4",
            Some("next-cli"),
            Some("turbo-deep"),
        ))
        .unwrap(),
    );
    let distiller_llm = MockLlm::new(
        "haiku-5-5",
        json!({
            "lessons": [
                {
                    "title": "Require loopback for plain HTTP",
                    "rule_summary": "Allow plain http:// endpoints only on loopback addresses.",
                    "rationale": "Prevents bearer keys from crossing the network unencrypted.",
                    "roles": ["implementor", "reviewer"],
                    "evidence_indices": [0]
                }
            ]
        }),
    );

    let actuator = StubActuator {
        head_sha: HEAD_SHA.into(),
        ci_checks: vec![CiCheck {
            name: "CI".into(),
            required: true,
            status: CiCheckStatus::Pass,
        }],
    };

    let mut config = LoopConfig::new("demo", SESSION_ULID_1, "impl-session-1");
    config.goal = Some("Harden HTTP client security".into());
    config.plan_evidence = vec![sample_evidence("Owner requested HTTP client hardening", 0)];

    let trace = agent_loop::run_cycle(
        dir.path(),
        &registry,
        &LoopClients {
            planner: &planner_llm,
            reviewer: &reviewer_llm,
            distiller: &distiller_llm,
        },
        &actuator,
        &config,
    )
    .unwrap();

    assert_eq!(trace.assembled_task, "demo/task/add-loopback-guard");
    assert_eq!(trace.monitored_status_before_eval, "review");
    assert_eq!(trace.evaluation.verdict, ReviewVerdict::Pass);
    assert!(trace.merge_decision.allowed);
    assert_eq!(trace.final_task_status, "done");
    assert_eq!(trace.distill.candidates.len(), 1);
    assert_eq!(trace.promoted_rule_keys.len(), 1);
    assert_ne!(trace.observe.ruleset_hash, trace.post_reflect_ruleset_hash);

    // Next Observe sees the newly learned rule and the unblocked successor task in Now!
    let mut index = SqliteStore::open_project(dir.path()).unwrap();
    index.rebuild(dir.path()).unwrap();
    let mut claims = ClaimStore::open_project(dir.path()).unwrap();
    let (lanes, _) = claims.lanes(&index, "demo").unwrap();
    assert_eq!(lanes.last_done, vec!["demo/task/add-loopback-guard"]);
    assert_eq!(lanes.now, vec!["demo/task/add-integration-test"]);

    let ruleset = index.effective_ruleset("demo", None).unwrap();
    assert_eq!(ruleset.rules.len(), 1);
    assert_eq!(ruleset.rules[0].clause.as_deref(), Some("R-LEARN-001"));

    // Confirm the unblocked successor is claimable and pins the newly learned ruleset!
    let next_claim = claims
        .claim(
            &index,
            "demo/task/add-integration-test",
            "impl-session-2",
            mpw_core::claims::DEFAULT_LEASE_TTL_MS,
        )
        .unwrap();
    let next_task_ruleset = index
        .effective_ruleset("demo", Some("demo/task/add-integration-test"))
        .unwrap();
    assert_eq!(next_task_ruleset.rules.len(), 1);
    assert_eq!(next_claim.ruleset_hash, next_task_ruleset.hash);
    assert_eq!(
        claims
            .state("demo/task/add-integration-test")
            .unwrap()
            .unwrap()
            .status,
        TaskStatus::Claimed
    );
}

#[test]
fn loop_keeps_task_in_review_when_reviewer_lacks_merge_authority() {
    let dir = tempfile::tempdir().unwrap();
    let registry = ReviewerRegistry::from_json(sample_registry_json()).unwrap();

    let planner_llm = MockLlm::new(
        "opus-planner-next",
        json!({
            "tasks": [{
                "id": "only",
                "title": "Fix parser",
                "summary": "Handle empty lines",
                "importance": 80.0
            }]
        }),
    );
    let reviewer_llm = MockLlm::new(
        "review-only-sonnet-next",
        serde_json::to_value(valid_receipt("review-only-sonnet-next", None, None)).unwrap(),
    );
    let distiller_llm = MockLlm::new("haiku-5-5", json!({ "lessons": [] }));

    let actuator = StubActuator {
        head_sha: HEAD_SHA.into(),
        ci_checks: vec![CiCheck {
            name: "CI".into(),
            required: true,
            status: CiCheckStatus::Pass,
        }],
    };
    let mut config = LoopConfig::new("demo", SESSION_ULID_2, "impl-session-1");
    config.goal = Some("Fix parser".into());
    config.plan_evidence = vec![sample_evidence("Bug report", 0)];

    let trace = agent_loop::run_cycle(
        dir.path(),
        &registry,
        &LoopClients {
            planner: &planner_llm,
            reviewer: &reviewer_llm,
            distiller: &distiller_llm,
        },
        &actuator,
        &config,
    )
    .unwrap();
    assert_eq!(trace.evaluation.verdict, ReviewVerdict::Pass);
    assert!(!trace.merge_decision.allowed);
    assert_eq!(trace.final_task_status, "review");
}

#[test]
fn http_api_llm_client_enforces_tls_redacts_key_and_parses_both_dialects() {
    let key = ApiKey::new("sk-secret-value-12345").unwrap();
    assert!(!format!("{key:?}").contains("sk-secret"));

    // Plain http:// to non-loopback is rejected
    let err = HttpApiLlmClient::new(
        ApiDialect::OpenAiChat,
        Some("http://example.com".into()),
        "gpt-next",
        key.clone(),
    )
    .unwrap_err();
    assert_eq!(err.code(), "MPW_INVALID_INPUT");

    // Loopback mock server for Anthropic Messages
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(req.contains("POST /v1/messages "));
        assert!(req
            .to_ascii_lowercase()
            .contains("x-api-key: sk-secret-value-12345"));
        let body = json!({
            "model": "claude-sonnet-5-5",
            "content": [{"type": "text", "text": "{\"ok\":true}"}],
            "usage": {"input_tokens": 12, "output_tokens": 5}
        })
        .to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).unwrap();
    });

    let client = HttpApiLlmClient::new(
        ApiDialect::AnthropicMessages,
        Some(format!("http://{addr}")),
        "claude-sonnet-5-5",
        key.clone(),
    )
    .unwrap();
    let resp = client
        .complete(
            &LlmRequest::new(LlmRole::Distiller, "sys", "prompt")
                .with_json_schema(json!({"type": "object"})),
        )
        .unwrap();
    handle.join().unwrap();
    assert_eq!(resp.model, "claude-sonnet-5-5");
    assert_eq!(resp.structured_json().unwrap()["ok"], json!(true));
    assert_eq!(resp.usage.unwrap().tokens.unwrap().input_tokens, 12);

    // Loopback mock server for OpenAI Chat Completions
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(req.contains("POST /v1/chat/completions "));
        assert!(req.contains("Bearer sk-secret-value-12345"));
        let body = json!({
            "model": "astra-next",
            "choices": [{"message": {"content": "{\"tasks\":[]}"}}],
            "usage": {"prompt_tokens": 20, "completion_tokens": 8}
        })
        .to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).unwrap();
    });

    let openai = HttpApiLlmClient::new(
        ApiDialect::OpenAiChat,
        Some(format!("http://{addr}")),
        "astra-next",
        key,
    )
    .unwrap();
    let resp = openai
        .complete(
            &LlmRequest::new(LlmRole::Planner, "sys", "prompt")
                .with_json_schema(json!({"type": "object"})),
        )
        .unwrap();
    handle.join().unwrap();
    assert_eq!(resp.model, "astra-next");
    assert_eq!(resp.structured_json().unwrap()["tasks"], json!([]));
    assert_eq!(resp.usage.unwrap().tokens.unwrap().output_tokens, 8);
}

fn compile_cli_fixture(dir: &Path) -> std::path::PathBuf {
    let src = dir.join("fake-llm-cli.rs");
    let bin = dir.join(format!("fake-llm-cli{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(
        &src,
        r#"
use std::env;
use std::fs;

fn main() {
    let args: Vec<String> = env::args().collect();
    // Never pass --bare to claude
    assert!(!args.iter().any(|a| a == "--bare"), "claude must never receive --bare");
    if args.get(1).map(String::as_str) == Some("exec") {
        // Codex mode
        assert!(args.iter().any(|a| a == "--output-schema"));
        if let Some(pos) = args.iter().position(|a| a == "--output-last-message") {
            let out = &args[pos + 1];
            fs::write(out, "{\"kind\":\"codex\"}").unwrap();
        }
        println!("{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":10,\"cached_input_tokens\":2,\"output_tokens\":4}}}}");
    } else if args.iter().any(|a| a == "--output-format") {
        // Claude mode
        assert!(args.iter().any(|a| a == "--json-schema"));
        assert!(env::var_os("CLAUDECODE").is_none());
        println!("{{\"type\":\"result\",\"model\":\"claude-sonnet-5-5\",\"structured_output\":{{\"kind\":\"claude\"}},\"usage\":{{\"input_tokens\":15,\"output_tokens\":6}}}}");
    } else {
        // Agy mode
        println!("{{\"kind\":\"agy\"}}");
    }
}
"#,
    )
    .unwrap();
    let status = Command::new("rustc")
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("rustc available for test fixture");
    assert!(status.success(), "rustc failed to compile fixture");
    bin
}

#[test]
fn headless_cli_llm_client_supports_claude_codex_and_agy_without_bare_flag() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = compile_cli_fixture(dir.path());
    let req = LlmRequest::new(LlmRole::Planner, "system prompt", "user prompt")
        .with_json_schema(json!({"type": "object"}));

    let claude = HeadlessCliLlmClient::new(CliProvider::Claude).with_executable(&fixture);
    assert!(claude.health().unwrap().ready);
    let claude_res = claude.complete(&req).unwrap();
    assert_eq!(claude_res.model, "claude-sonnet-5-5");
    assert_eq!(
        claude_res.structured_json().unwrap()["kind"],
        json!("claude")
    );

    let codex = HeadlessCliLlmClient::new(CliProvider::Codex)
        .with_executable(&fixture)
        .with_model("codex-next");
    let codex_res = codex.complete(&req).unwrap();
    assert_eq!(codex_res.model, "codex-next");
    assert_eq!(codex_res.structured_json().unwrap()["kind"], json!("codex"));

    let agy = HeadlessCliLlmClient::new(CliProvider::Agy)
        .with_executable(&fixture)
        .with_model("gemini-4-neon");
    let agy_res = agy.complete(&req).unwrap();
    assert_eq!(agy_res.model, "gemini-4-neon");
    assert_eq!(agy_res.structured_json().unwrap()["kind"], json!("agy"));

    // Confirm ReviewerProfile also supports QualificationNote cleanly
    let custom_reg = ReviewerRegistry {
        schema_version: 1,
        profiles: vec![ReviewerProfile {
            model: "gemini-4-neon".into(),
            surface: None,
            effort: Some("high".into()),
            tier: CapabilityTier::AtOrAboveBaseline,
            qualification: Some(QualificationSource::QualificationNote {
                reference: "QA-2026-12".into(),
                summary: "Passed parity benchmark".into(),
            }),
            merge_authorized: false,
        }],
    };
    let receipt = valid_receipt("gemini-4-neon", None, Some("high"));
    assert!(reviewer::evaluate_review(&custom_reg, &base_context(), receipt).is_ok());

    // Confirm empty prompt rejected
    let err = claude
        .complete(&LlmRequest::new(LlmRole::Planner, "", "   "))
        .unwrap_err();
    assert!(matches!(err, MpwError::InvalidInput(_)));
}
