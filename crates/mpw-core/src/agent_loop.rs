//! Full outer agentic loop (`MPW-WP13`, `docs/design/agentic-loop-and-evaluation.md`):
//!
//! `Observe → Plan → Assemble → Act → Monitor → Evaluate → Reflect`.
//!
//! MPW owns the outer loop; CLI agents or runners act as actuators via [`Actuator`], while
//! planner, reviewer, and distiller invoke [`LlmClient`] adapters (default: subscription
//! headless CLI; optional: direct HTTP API).

use crate::claims::{ClaimStore, DispatchId, DEFAULT_LEASE_TTL_MS};
use crate::compiler::{self, CompileOptions, Compiled, Role, Target};
use crate::distiller::{self, DistillInput, DistillOutput, PromotionOptions};
use crate::lanes::TaskStatus;
use crate::llm::LlmClient;
use crate::op_log;
use crate::planner::{self, AuthorTier, PlanOutput, PlanRequest};
use crate::record::{CnfRecord, Evidence, NodeKind};
use crate::reviewer::{
    self, CiCheck, GateCheck, MergeDecision, ReviewContext, ReviewEvaluation, ReviewVerdict,
    ReviewerRegistry,
};
use crate::store::SqliteStore;
use crate::{MpwError, Result};
use serde::Serialize;
use std::path::Path;

/// Input passed to the [`Actuator`] during the `Act` phase.
pub struct ActInput<'a> {
    pub project_root: &'a Path,
    pub task_key: &'a str,
    pub dispatch_id: &'a DispatchId,
    pub implementor_actor: &'a str,
    pub compiled: &'a Compiled,
}

/// Output produced by an [`Actuator`] after executing a claimed task.
#[derive(Clone, Debug)]
pub struct ActOutcome {
    pub head_sha: String,
    pub commit_authors: Vec<String>,
    pub done_summary: String,
    pub diff_summary: String,
    pub ci_checks: Vec<CiCheck>,
    pub required_gates: Vec<GateCheck>,
    pub unresolved_conversations: u32,
    pub owner_hold: bool,
    pub evidence: Vec<Evidence>,
}

/// Actuator invoked during the `Act` phase (e.g., daemon headless runner or test harness).
pub trait Actuator {
    fn execute(&self, claims: &mut ClaimStore, input: &ActInput<'_>) -> Result<ActOutcome>;
}

/// Role-specific [`LlmClient`] bindings for one loop run.
pub struct LoopClients<'a> {
    pub planner: &'a dyn LlmClient,
    pub reviewer: &'a dyn LlmClient,
    pub distiller: &'a dyn LlmClient,
}

/// Configuration for one Observe → Reflect cycle.
#[derive(Clone, Debug)]
pub struct LoopConfig {
    pub topic: String,
    /// Canonical 26-char ULID used if Plan or Reflect appends records to `.mindplace/log/`.
    pub session_ulid: String,
    /// Optional goal to decompose during the `Plan` phase.
    pub goal: Option<String>,
    pub planner_tier: AuthorTier,
    pub implementor_actor: String,
    pub target: Target,
    pub lease_ttl_ms: i64,
    /// Whether to promote distilled lessons into active rules during `Reflect`
    /// (requires `planner_tier == AuthorTier::PlannerClass`).
    pub promote_lessons: bool,
    /// Prefix used when assigning clause IDs to newly promoted rules without an existing clause.
    pub clause_prefix: String,
    /// Grounded evidence spans attached to records written during `Plan`.
    pub plan_evidence: Vec<Evidence>,
    pub planner_model: Option<String>,
    pub reviewer_model: Option<String>,
    pub distiller_model: Option<String>,
}

impl LoopConfig {
    pub fn new(
        topic: impl Into<String>,
        session_ulid: impl Into<String>,
        implementor_actor: impl Into<String>,
    ) -> Self {
        Self {
            topic: topic.into(),
            session_ulid: session_ulid.into(),
            goal: None,
            planner_tier: AuthorTier::PlannerClass,
            implementor_actor: implementor_actor.into(),
            target: Target::Claude,
            lease_ttl_ms: DEFAULT_LEASE_TTL_MS,
            promote_lessons: true,
            clause_prefix: "R-LEARN".into(),
            plan_evidence: Vec::new(),
            planner_model: None,
            reviewer_model: None,
            distiller_model: None,
        }
    }
}

/// Snapshot produced by the `Observe` phase.
#[derive(Clone, Debug, Serialize)]
pub struct ObserveSnapshot {
    pub now_tasks: Vec<String>,
    pub up_next_tasks: Vec<String>,
    pub last_done_tasks: Vec<String>,
    pub effective_rule_count: usize,
    pub ruleset_hash: String,
    pub expired_leases_reclaimed: usize,
}

/// Complete trace across all seven stages of one Observe → Reflect cycle.
#[derive(Clone, Debug, Serialize)]
pub struct LoopTrace {
    pub observe: ObserveSnapshot,
    pub plan: Option<PlanOutput>,
    pub assembled_task: String,
    pub dispatch_id: String,
    pub pinned_ruleset_hash: String,
    pub compiled_tokens: usize,
    pub monitored_status_before_eval: String,
    pub evaluation: ReviewEvaluation,
    pub merge_decision: MergeDecision,
    pub final_task_status: String,
    pub distill: DistillOutput,
    pub promoted_rule_keys: Vec<String>,
    pub post_reflect_ruleset_hash: String,
}

/// Executes one full Observe → Plan → Assemble → Act → Monitor → Evaluate → Reflect cycle.
pub fn run_cycle(
    root: &Path,
    registry: &ReviewerRegistry,
    clients: &LoopClients<'_>,
    actuator: &dyn Actuator,
    config: &LoopConfig,
) -> Result<LoopTrace> {
    let mut index = SqliteStore::open_project(root)?;
    index.rebuild(root)?;
    let mut claims = ClaimStore::open_project(root)?;

    // 1. OBSERVE
    let reclaimed = claims.expire_leases()?;
    let (lanes, _) = claims.lanes(&index, &config.topic)?;
    let initial_ruleset = index.effective_ruleset(&config.topic, None)?;
    let observe = ObserveSnapshot {
        now_tasks: lanes.now.clone(),
        up_next_tasks: lanes.up_next.clone(),
        last_done_tasks: lanes.last_done.clone(),
        effective_rule_count: initial_ruleset.rules.len(),
        ruleset_hash: initial_ruleset.hash.clone(),
        expired_leases_reclaimed: reclaimed.len(),
    };

    // 2. PLAN
    let plan = if let Some(goal) = &config.goal {
        let existing_tasks: Vec<String> = index
            .nodes(&config.topic, Some(NodeKind::Task))?
            .into_iter()
            .filter(|n| !n.retired)
            .map(|n| n.key)
            .collect();
        let rules_summary = if initial_ruleset.rules.is_empty() {
            None
        } else {
            Some(
                initial_ruleset
                    .rules
                    .iter()
                    .map(|r| format!("- {}: {}", r.clause.as_deref().unwrap_or(&r.key), r.summary))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        let planned = planner::run_plan(
            clients.planner,
            &PlanRequest {
                topic: config.topic.clone(),
                goal: goal.clone(),
                existing_tasks,
                rules_summary,
                author_tier: config.planner_tier,
                model_override: config.planner_model.clone(),
            },
        )?;
        let records = planner::plan_to_cnf_records(&planned, &config.plan_evidence)?;
        op_log::append_records(root, &config.session_ulid, &records)?;
        op_log::generate_views(root)?;
        index.rebuild(root)?;
        Some(planned)
    } else {
        None
    };

    // 3. ASSEMBLE
    let (lanes, _) = claims.lanes(&index, &config.topic)?;
    let (board_tasks, _) = claims.board_tasks(&index)?;
    let task_key = lanes
        .now
        .iter()
        .find(|key| {
            board_tasks
                .iter()
                .find(|t| &t.key == *key)
                .is_some_and(|t| matches!(t.status, TaskStatus::Ready | TaskStatus::Blocked))
        })
        .cloned()
        .ok_or_else(|| {
            MpwError::NotClaimable(format!(
                "no ready task available in Now lane for topic '{}'",
                config.topic
            ))
        })?;

    let claim = claims.claim(
        &index,
        &task_key,
        &config.implementor_actor,
        config.lease_ttl_ms,
    )?;
    let task_node = index
        .node(&task_key)?
        .ok_or_else(|| MpwError::ContractViolation(format!("task node missing: {task_key}")))?;
    let task_ruleset = index.effective_ruleset(&config.topic, Some(&task_key))?;
    let edges = index.edges()?;
    let compiled = compiler::compile(
        &task_ruleset,
        Some(&task_node),
        &edges,
        CompileOptions {
            role: Role::Implementor,
            target: config.target,
            budget_tokens: None,
        },
    )?;

    // 4. ACT
    let act_outcome = actuator.execute(
        &mut claims,
        &ActInput {
            project_root: root,
            task_key: &task_key,
            dispatch_id: &claim.dispatch,
            implementor_actor: &config.implementor_actor,
            compiled: &compiled,
        },
    )?;

    // 5. MONITOR
    let state = claims.state(&task_key)?.ok_or_else(|| {
        MpwError::ContractViolation(format!("missing claim state for {task_key}"))
    })?;
    if state.dispatch.as_ref() != Some(&claim.dispatch) {
        return Err(MpwError::StaleDispatch(format!(
            "task {task_key} dispatch changed during Act phase"
        )));
    }
    if state.status != TaskStatus::Review {
        return Err(MpwError::ContractViolation(format!(
            "monitor expected task {task_key} in review after Act, found {}",
            state.status.as_str()
        )));
    }
    let monitored_status_before_eval = state.status.as_str().to_owned();

    // 6. EVALUATE
    let review_context = ReviewContext {
        task_key: task_key.clone(),
        expected_head_sha: act_outcome.head_sha.clone(),
        implementor_actor: config.implementor_actor.clone(),
        commit_authors: act_outcome.commit_authors.clone(),
        ci_checks: act_outcome.ci_checks.clone(),
        required_gates: act_outcome.required_gates.clone(),
        unresolved_conversations: act_outcome.unresolved_conversations,
        owner_hold: act_outcome.owner_hold,
    };
    let evaluation = reviewer::run_review(
        clients.reviewer,
        registry,
        &task_ruleset,
        &edges,
        &task_node,
        &review_context,
        &act_outcome.done_summary,
        &act_outcome.diff_summary,
        Some(&claim.ruleset_hash),
        config.reviewer_model.as_deref(),
    )?;
    let merge_decision = reviewer::evaluate_merge_gate(&review_context, &evaluation);

    let final_state = match evaluation.verdict {
        ReviewVerdict::Pass if merge_decision.allowed => {
            claims.complete(&task_key, &claim.dispatch, &evaluation.reviewer_actor)?
        }
        ReviewVerdict::ChangesRequired => {
            let note = evaluation
                .receipt
                .findings
                .first()
                .map(|f| f.summary.as_str())
                .unwrap_or("review requested changes");
            claims.rework(
                &task_key,
                &claim.dispatch,
                &evaluation.reviewer_actor,
                Some(note),
            )?
        }
        ReviewVerdict::Pass => {
            // Valid PASS review, but merge gate denied (e.g., review-only profile or pending gate):
            // task remains in Review until an authorized merge actor completes it.
            state
        }
    };

    // 7. REFLECT
    let distill = distiller::run_distill(
        clients.distiller,
        &DistillInput {
            topic: config.topic.clone(),
            task_key: task_key.clone(),
            task_summary: task_node.summary.clone(),
            done_summary: act_outcome.done_summary.clone(),
            review_findings: evaluation.receipt.findings.clone(),
            evidence: act_outcome.evidence.clone(),
            model_override: config.distiller_model.clone(),
        },
    )?;

    let mut promoted_rule_keys = Vec::new();
    if config.promote_lessons && !distill.candidates.is_empty() {
        let current_rules = index.effective_ruleset(&config.topic, None)?;
        let mut records: Vec<CnfRecord> = Vec::new();
        for (idx, candidate) in distill.candidates.iter().enumerate() {
            let clause = candidate
                .clause
                .clone()
                .unwrap_or_else(|| format!("{}-{:03}", config.clause_prefix, idx + 1));
            let prior = current_rules
                .rules
                .iter()
                .find(|r| r.clause.as_deref() == Some(clause.as_str()));
            let record = distiller::promote_lesson_to_rule(
                candidate,
                &PromotionOptions {
                    topic: config.topic.clone(),
                    promoter_tier: config.planner_tier,
                    clause,
                    supersedes_rule_key: prior.map(|r| r.key.clone()),
                    version_tag: prior.map(|r| format!("v{}", r.rev + 1)),
                    utility: Some(0.75),
                },
            )?;
            let key = match &record {
                CnfRecord::Upsert { key, .. } | CnfRecord::Supersede { key, .. } => key.clone(),
                _ => unreachable!("promote_lesson_to_rule only emits Upsert or Supersede"),
            };
            promoted_rule_keys.push(key);
            records.push(record);
        }
        if !records.is_empty() {
            op_log::append_records(root, &config.session_ulid, &records)?;
            op_log::generate_views(root)?;
            index.rebuild(root)?;
        }
    }

    let post_reflect_ruleset_hash = index.effective_ruleset(&config.topic, None)?.hash;

    Ok(LoopTrace {
        observe,
        plan,
        assembled_task: task_key,
        dispatch_id: claim.dispatch.as_str().to_owned(),
        pinned_ruleset_hash: claim.ruleset_hash,
        compiled_tokens: compiled.report.tokens,
        monitored_status_before_eval,
        evaluation,
        merge_decision,
        final_task_status: final_state.status.as_str().to_owned(),
        distill,
        promoted_rule_keys,
        post_reflect_ruleset_hash,
    })
}
