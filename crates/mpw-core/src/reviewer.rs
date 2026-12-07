//! Capability-based reviewer engine, receipt validation, and SHA-pinned merge gate (`MPW-WP13`).
//!
//! Implements the 2026-12-04 capability-based reviewer rule:
//! * **No hardcoded model allow-list or effort numbers in code.** Reviewer profiles live in
//!   configuration (`.mindplace/reviewers.json`) and record model identity, capability tier
//!   (at or above Claude Sonnet 5.5 High vs below), qualification source (vendor tier, owner
//!   designation, or qualification note), and explicit owner merge-authority flag.
//! * **Adding a new model/version/effort** requires only adding a qualified profile entry in
//!   configuration—no code changes.
//! * **Review eligibility ≠ merge authority.** A qualified reviewer with `merge_authorized: false`
//!   may emit a valid `PASS` review, while the merge gate still refuses automatic merge.
//! * **Complete receipt enforcement:** exact model identity, exact 40-hex head SHA, per-item
//!   checklist results with evidence, P0/P1/P2 findings, and explicit `no_commits_in_pr`
//!   attestation—plus strict implementor ≠ reviewer and commit-author separation.

use crate::compiler::{self, CompileOptions, Role, Target};
use crate::llm::{LlmClient, LlmRequest, LlmRole};
use crate::projection::{Edge, Node};
use crate::ruleset::EffectiveRuleset;
use crate::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// Default configuration path inside a project repository.
pub const REGISTRY_PATH: &str = ".mindplace/reviewers.json";

/// Capability tier relative to the independent reviewer baseline (Claude Sonnet 5.5, effort High).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityTier {
    /// Meets or exceeds the Claude Sonnet 5.5 (effort High) capability baseline.
    AtOrAboveBaseline,
    /// Below the Sonnet capability class (e.g., Haiku/Flash/mini/lite class): ineligible to review.
    BelowBaseline,
}

/// Documented basis qualifying a reviewer profile.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QualificationSource {
    VendorTier {
        detail: String,
    },
    OwnerDesignation {
        by: String,
        date: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    QualificationNote {
        reference: String,
        summary: String,
    },
}

impl QualificationSource {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::VendorTier { detail } => {
                if detail.trim().is_empty() {
                    return Err(MpwError::ContractViolation(
                        "vendor_tier qualification requires non-empty detail".into(),
                    ));
                }
            }
            Self::OwnerDesignation { by, date, .. } => {
                if by.trim().is_empty() || date.trim().is_empty() {
                    return Err(MpwError::ContractViolation(
                        "owner_designation qualification requires non-empty by and date".into(),
                    ));
                }
            }
            Self::QualificationNote { reference, summary } => {
                if reference.trim().is_empty() || summary.trim().is_empty() {
                    return Err(MpwError::ContractViolation(
                        "qualification_note requires non-empty reference and summary".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// One configured reviewer profile in `.mindplace/reviewers.json`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewerProfile {
    /// Exact model identity (any vendor/version; matched without a hardcoded allow-list).
    pub model: String,
    /// Optional tool/surface constraint (e.g. `"claude-code"`, `"codex"`, `"antigravity"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    /// Optional free-form effort label (e.g. `"high"`, `"xhigh"`, `"deep"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub tier: CapabilityTier,
    /// Qualification record; profiles without a valid qualification are rejected.
    #[serde(default)]
    pub qualification: Option<QualificationSource>,
    /// Explicit owner authorization to merge reviewed PRs; review eligibility alone is false.
    #[serde(default)]
    pub merge_authorized: bool,
}

impl ReviewerProfile {
    fn matches(&self, model: &str, surface: Option<&str>, effort: Option<&str>) -> bool {
        if self.model.trim() != model.trim() {
            return false;
        }
        if let Some(req_surface) = &self.surface {
            if surface.map(str::trim) != Some(req_surface.trim()) {
                return false;
            }
        }
        if let Some(req_effort) = &self.effort {
            if effort.map(str::trim) != Some(req_effort.trim()) {
                return false;
            }
        }
        true
    }

    fn specificity(&self) -> u8 {
        u8::from(self.surface.is_some()) + u8::from(self.effort.is_some())
    }
}

/// Configuration-driven registry of reviewer capability profiles.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewerRegistry {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub profiles: Vec<ReviewerProfile>,
}

const fn default_schema_version() -> u32 {
    1
}

impl ReviewerRegistry {
    pub fn from_json(raw: &str) -> Result<Self> {
        let registry: Self = serde_json::from_str(raw).map_err(|err| {
            MpwError::InvalidInput(format!("invalid reviewer registry JSON: {err}"))
        })?;
        for profile in &registry.profiles {
            if profile.model.trim().is_empty() {
                return Err(MpwError::InvalidInput(
                    "reviewer profile model must not be empty".into(),
                ));
            }
        }
        Ok(registry)
    }

    /// Loads `.mindplace/reviewers.json` from a project root.
    pub fn load_project(root: &Path) -> Result<Self> {
        Self::load_file(&root.join(REGISTRY_PATH))
    }

    pub fn load_file(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path).map_err(|err| {
            MpwError::Unavailable(format!(
                "cannot read reviewer registry {}: {err}",
                path.display()
            ))
        })?;
        Self::from_json(&raw)
    }

    /// Finds the most specific matching profile for `(model, surface, effort)`.
    pub fn resolve(
        &self,
        model: &str,
        surface: Option<&str>,
        effort: Option<&str>,
    ) -> Option<&ReviewerProfile> {
        self.profiles
            .iter()
            .filter(|profile| profile.matches(model, surface, effort))
            .max_by_key(|profile| profile.specificity())
    }
}

/// Final verdict of a read-only review.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Pass,
    ChangesRequired,
}

/// Per-item checklist status in a review receipt.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecklistStatus {
    Pass,
    Fail,
    NotApplicable,
}

/// One checklist verification result inside a review receipt.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChecklistItem {
    pub item: String,
    pub status: ChecklistStatus,
    pub evidence: String,
}

/// Severity of a review finding (`P0`/`P1` block merge; `P2` is advisory).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum FindingSeverity {
    P0,
    P1,
    P2,
}

impl FindingSeverity {
    pub const fn is_blocking(self) -> bool {
        matches!(self, Self::P0 | Self::P1)
    }
}

/// One structured finding reported by a reviewer.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewFinding {
    pub severity: FindingSeverity,
    /// Optional rule clause ID (e.g. `"R-014"`) violated by the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clause: Option<String>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

/// Complete review receipt required for a review to count.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewReceipt {
    pub reviewer_actor: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Exact 40-hex lowercase Git commit SHA reviewed.
    pub head_sha: String,
    pub verdict: ReviewVerdict,
    pub checklist: Vec<ChecklistItem>,
    #[serde(default)]
    pub findings: Vec<ReviewFinding>,
    /// Explicit declaration that the reviewer authored zero commits in this PR.
    pub no_commits_in_pr: bool,
}

/// State of a CI check on the reviewed head SHA.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CiCheckStatus {
    Pass,
    Fail,
    Pending,
    Skipped,
}

/// One CI check recorded on the PR head SHA.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CiCheck {
    pub name: String,
    #[serde(default = "default_true")]
    pub required: bool,
    pub status: CiCheckStatus,
}

const fn default_true() -> bool {
    true
}

/// Kind of non-CI gate (Local Windows or Owner gate).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GateKind {
    LocalWindows,
    Owner,
}

/// Outcome of a required local/owner gate.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GateStatus {
    Pass,
    Fail,
    Pending,
    NotRun,
}

/// One required Local Windows or Owner gate.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GateCheck {
    pub name: String,
    pub kind: GateKind,
    pub status: GateStatus,
}

/// Context provided by the orchestrator/GitHub mirror for review & merge validation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReviewContext {
    pub task_key: String,
    pub expected_head_sha: String,
    pub implementor_actor: String,
    /// Actors/sessions who authored or modified any commit in the PR.
    #[serde(default)]
    pub commit_authors: Vec<String>,
    #[serde(default)]
    pub ci_checks: Vec<CiCheck>,
    #[serde(default)]
    pub required_gates: Vec<GateCheck>,
    #[serde(default)]
    pub unresolved_conversations: u32,
    #[serde(default)]
    pub owner_hold: bool,
}

/// Validated outcome of [`evaluate_review`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReviewEvaluation {
    pub task_key: String,
    pub head_sha: String,
    pub reviewer_actor: String,
    pub model: String,
    pub verdict: ReviewVerdict,
    pub blocking_findings: usize,
    pub findings_by_clause: BTreeMap<String, u32>,
    pub merge_authorized_profile: bool,
    pub receipt: ReviewReceipt,
}

/// Outcome of [`evaluate_merge_gate`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MergeDecision {
    pub allowed: bool,
    pub pinned_head_sha: String,
    pub blocking_reasons: Vec<String>,
}

/// Validates a review receipt against the capability registry and governance rules.
pub fn evaluate_review(
    registry: &ReviewerRegistry,
    context: &ReviewContext,
    receipt: ReviewReceipt,
) -> Result<ReviewEvaluation> {
    if !is_full_hex_sha(&context.expected_head_sha) {
        return Err(MpwError::InvalidInput(format!(
            "expected_head_sha must be a 40-char lowercase hex SHA, got {:?}",
            context.expected_head_sha
        )));
    }
    if context.implementor_actor.trim().is_empty() {
        return Err(MpwError::InvalidInput(
            "implementor_actor must not be empty".into(),
        ));
    }

    // 1. Receipt completeness.
    validate_receipt_fields(&receipt, &context.expected_head_sha)?;

    // 2. Separation of duties: implementor != reviewer, and reviewer authored no commits in PR.
    let reviewer_norm = normalize_actor(&receipt.reviewer_actor);
    if reviewer_norm == normalize_actor(&context.implementor_actor) {
        return Err(MpwError::ContractViolation(format!(
            "implementor '{}' cannot review their own work",
            receipt.reviewer_actor
        )));
    }
    if context
        .commit_authors
        .iter()
        .any(|author| normalize_actor(author) == reviewer_norm)
    {
        return Err(MpwError::ContractViolation(format!(
            "reviewer '{}' authored or modified a commit in this PR and cannot review it",
            receipt.reviewer_actor
        )));
    }

    // 3. Capability-based registry lookup (zero hardcoded model allow-list).
    let profile = registry
        .resolve(
            &receipt.model,
            receipt.surface.as_deref(),
            receipt.effort.as_deref(),
        )
        .ok_or_else(|| {
            MpwError::ContractViolation(format!(
                "reviewer model '{}' (surface={:?}, effort={:?}) has no profile in reviewer registry",
                receipt.model, receipt.surface, receipt.effort
            ))
        })?;

    if profile.tier != CapabilityTier::AtOrAboveBaseline {
        return Err(MpwError::ContractViolation(format!(
            "reviewer model '{}' is below the required capability tier (Sonnet 5.5 High baseline)",
            profile.model
        )));
    }

    match &profile.qualification {
        Some(qual) => qual.validate()?,
        None => {
            return Err(MpwError::ContractViolation(format!(
                "reviewer profile '{}' is missing a qualification source",
                profile.model
            )));
        }
    }

    // 4. Consistency between verdict, checklist, and blocking findings.
    let blocking_findings = receipt
        .findings
        .iter()
        .filter(|finding| finding.severity.is_blocking())
        .count();
    let failed_checklist = receipt
        .checklist
        .iter()
        .filter(|item| item.status == ChecklistStatus::Fail)
        .count();
    if receipt.verdict == ReviewVerdict::Pass && (blocking_findings > 0 || failed_checklist > 0) {
        return Err(MpwError::ContractViolation(format!(
            "verdict PASS is invalid with {blocking_findings} blocking finding(s) and {failed_checklist} failed checklist item(s)"
        )));
    }

    let mut findings_by_clause = BTreeMap::new();
    for finding in &receipt.findings {
        if let Some(clause) = &finding.clause {
            let trimmed = clause.trim();
            if !trimmed.is_empty() {
                *findings_by_clause.entry(trimmed.to_owned()).or_insert(0) += 1;
            }
        }
    }

    Ok(ReviewEvaluation {
        task_key: context.task_key.clone(),
        head_sha: receipt.head_sha.clone(),
        reviewer_actor: receipt.reviewer_actor.clone(),
        model: receipt.model.clone(),
        verdict: receipt.verdict,
        blocking_findings,
        findings_by_clause,
        merge_authorized_profile: profile.merge_authorized,
        receipt,
    })
}

/// Evaluates whether all merge-gate conditions hold on the exact reviewed head SHA.
pub fn evaluate_merge_gate(
    context: &ReviewContext,
    evaluation: &ReviewEvaluation,
) -> MergeDecision {
    let mut reasons = Vec::new();

    if evaluation.verdict != ReviewVerdict::Pass {
        reasons.push("review verdict is not PASS".into());
    }
    if evaluation.blocking_findings > 0 {
        reasons.push(format!(
            "{} blocking (P0/P1) finding(s) remain",
            evaluation.blocking_findings
        ));
    }
    if evaluation.head_sha != context.expected_head_sha {
        reasons.push(format!(
            "reviewed head SHA {} does not match current head SHA {}",
            evaluation.head_sha, context.expected_head_sha
        ));
    }
    if !evaluation.merge_authorized_profile {
        reasons.push(format!(
            "reviewer profile '{}' is review-eligible only and does not hold owner merge authority",
            evaluation.model
        ));
    }
    if context.owner_hold {
        reasons.push("PR is placed on hold by the owner".into());
    }
    if context.unresolved_conversations > 0 {
        reasons.push(format!(
            "{} review conversation(s) remain unresolved",
            context.unresolved_conversations
        ));
    }

    let required_ci: Vec<&CiCheck> = context.ci_checks.iter().filter(|c| c.required).collect();
    if required_ci.is_empty() {
        reasons.push("no required CI checks were reported for this SHA".into());
    }
    for check in required_ci {
        if check.status != CiCheckStatus::Pass {
            reasons.push(format!(
                "required CI check '{}' is {:?} (skipped/pending/failed is not PASS)",
                check.name, check.status
            ));
        }
    }

    for gate in &context.required_gates {
        if gate.status != GateStatus::Pass {
            reasons.push(format!(
                "required {:?} gate '{}' is {:?}",
                gate.kind, gate.name, gate.status
            ));
        }
    }

    MergeDecision {
        allowed: reasons.is_empty(),
        pinned_head_sha: evaluation.head_sha.clone(),
        blocking_reasons: reasons,
    }
}

/// Enforces [`evaluate_merge_gate`], returning the pinned head SHA when merge is allowed.
pub fn require_merge_allowed(
    context: &ReviewContext,
    evaluation: &ReviewEvaluation,
) -> Result<String> {
    let decision = evaluate_merge_gate(context, evaluation);
    if decision.allowed {
        Ok(decision.pinned_head_sha)
    } else {
        Err(MpwError::ContractViolation(format!(
            "merge gate denied for {}: {}",
            context.task_key,
            decision.blocking_reasons.join("; ")
        )))
    }
}

/// Builds the read-only reviewer prompt combining compiled rules, task context, and receipt schema.
pub fn build_review_prompt(
    ruleset: &EffectiveRuleset,
    edges: &[Edge],
    task: &Node,
    context: &ReviewContext,
    done_summary: &str,
    diff_summary: &str,
    pinned_ruleset_hash: Option<&str>,
) -> Result<(String, String)> {
    let compiled = compiler::compile(
        ruleset,
        Some(task),
        edges,
        CompileOptions {
            role: Role::Reviewer,
            target: Target::Claude,
            budget_tokens: None,
        },
    )?;
    let system = compiled
        .files
        .first()
        .map(|file| String::from_utf8_lossy(&file.content).into_owned())
        .unwrap_or_default();

    let drift_note = match pinned_ruleset_hash {
        Some(pinned) if pinned != ruleset.hash => format!(
            "\nNOTE: Ruleset changed since claim (pinned={pinned}, current={}). Judge against the pinned ruleset.",
            ruleset.hash
        ),
        _ => String::new(),
    };

    let prompt = format!(
        "Perform a strict read-only review of task `{task_key}` at exact head SHA `{sha}`.\n\
         Implementor: `{implementor}`.{drift_note}\n\n\
         ## Worker Done Summary\n{done_summary}\n\n\
         ## Diff / Change Summary\n{diff_summary}\n\n\
         Return a JSON object matching the review receipt schema. Include your exact model identity, \
         exact reviewed head SHA (`{sha}`), per-item checklist results with evidence, P0/P1/P2 findings \
         (with rule clause ID when applicable), and `no_commits_in_pr: true` only if you authored zero commits.",
        task_key = context.task_key,
        sha = context.expected_head_sha,
        implementor = context.implementor_actor,
    );
    Ok((system, prompt))
}

/// JSON Schema describing [`ReviewReceipt`] for structured `LlmClient` output.
pub fn review_receipt_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "reviewer_actor",
            "model",
            "head_sha",
            "verdict",
            "checklist",
            "findings",
            "no_commits_in_pr"
        ],
        "properties": {
            "reviewer_actor": { "type": "string", "minLength": 1 },
            "model": { "type": "string", "minLength": 1 },
            "surface": { "type": ["string", "null"] },
            "effort": { "type": ["string", "null"] },
            "head_sha": { "type": "string", "minLength": 40, "maxLength": 40 },
            "verdict": { "type": "string", "enum": ["pass", "changes_required"] },
            "checklist": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["item", "status", "evidence"],
                    "properties": {
                        "item": { "type": "string", "minLength": 1 },
                        "status": { "type": "string", "enum": ["pass", "fail", "not_applicable"] },
                        "evidence": { "type": "string", "minLength": 1 }
                    }
                }
            },
            "findings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["severity", "summary"],
                    "properties": {
                        "severity": { "type": "string", "enum": ["P0", "P1", "P2"] },
                        "clause": { "type": ["string", "null"] },
                        "summary": { "type": "string", "minLength": 1 },
                        "location": { "type": ["string", "null"] }
                    }
                }
            },
            "no_commits_in_pr": { "type": "boolean" }
        }
    })
}

/// Runs a review via [`LlmClient`] and validates the returned receipt against the registry & context.
#[allow(clippy::too_many_arguments)]
pub fn run_review(
    llm: &dyn LlmClient,
    registry: &ReviewerRegistry,
    ruleset: &EffectiveRuleset,
    edges: &[Edge],
    task: &Node,
    context: &ReviewContext,
    done_summary: &str,
    diff_summary: &str,
    pinned_ruleset_hash: Option<&str>,
    model_override: Option<&str>,
) -> Result<ReviewEvaluation> {
    let (system, prompt) = build_review_prompt(
        ruleset,
        edges,
        task,
        context,
        done_summary,
        diff_summary,
        pinned_ruleset_hash,
    )?;
    let mut request = LlmRequest::new(LlmRole::Reviewer, system, prompt)
        .with_json_schema(review_receipt_schema());
    if let Some(model) = model_override {
        request = request.with_model(model);
    }
    let response = llm.complete(&request)?;
    let json = response.structured_json()?;
    let receipt: ReviewReceipt = serde_json::from_value(json).map_err(|err| {
        MpwError::ContractViolation(format!("invalid review receipt from LLM: {err}"))
    })?;
    evaluate_review(registry, context, receipt)
}

fn validate_receipt_fields(receipt: &ReviewReceipt, expected_head_sha: &str) -> Result<()> {
    if receipt.reviewer_actor.trim().is_empty() {
        return Err(MpwError::ContractViolation(
            "incomplete review receipt: reviewer_actor is required".into(),
        ));
    }
    if receipt.model.trim().is_empty() {
        return Err(MpwError::ContractViolation(
            "incomplete review receipt: exact model identity is required".into(),
        ));
    }
    if !is_full_hex_sha(&receipt.head_sha) {
        return Err(MpwError::ContractViolation(format!(
            "incomplete review receipt: head_sha must be a 40-char lowercase hex SHA, got {:?}",
            receipt.head_sha
        )));
    }
    if receipt.head_sha != expected_head_sha {
        return Err(MpwError::ContractViolation(format!(
            "review receipt head_sha {} does not match expected head SHA {}",
            receipt.head_sha, expected_head_sha
        )));
    }
    if receipt.checklist.is_empty() {
        return Err(MpwError::ContractViolation(
            "incomplete review receipt: per-item checklist results are required".into(),
        ));
    }
    for (idx, item) in receipt.checklist.iter().enumerate() {
        if item.item.trim().is_empty() || item.evidence.trim().is_empty() {
            return Err(MpwError::ContractViolation(format!(
                "incomplete review receipt: checklist item #{idx} requires non-empty item and evidence"
            )));
        }
    }
    for (idx, finding) in receipt.findings.iter().enumerate() {
        if finding.summary.trim().is_empty() {
            return Err(MpwError::ContractViolation(format!(
                "incomplete review receipt: finding #{idx} requires non-empty summary"
            )));
        }
    }
    if !receipt.no_commits_in_pr {
        return Err(MpwError::ContractViolation(
            "incomplete review receipt: reviewer must declare no_commits_in_pr=true".into(),
        ));
    }
    Ok(())
}

fn is_full_hex_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn normalize_actor(actor: &str) -> String {
    actor.trim().to_ascii_lowercase()
}
