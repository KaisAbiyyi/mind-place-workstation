//! Lesson distiller (cheap/Haiku-class) and planner-class rule promotion (`MPW-WP13`).
//!
//! * **Bounded & grounded:** extracts at most [`MAX_LESSON_CANDIDATES`] (3) lesson candidates
//!   per task, each referencing real CNF [`Evidence`] spans supplied by the caller.
//! * **Deterministic identity:** [`deterministic_lesson_key`] unifies equivalent lessons across
//!   tasks (`docs/design/context-compiler.md` §11).
//! * **Separated promotion authority:** only [`AuthorTier::PlannerClass`] may promote a lesson
//!   candidate into a CNF `rule` record (new or superseding an existing rule in the chain).

use crate::llm::{LlmClient, LlmRequest, LlmRole};
use crate::planner::AuthorTier;
use crate::record::{key_from_title, Attrs, CnfRecord, Evidence, NodeKind};
use crate::reviewer::ReviewFinding;
use crate::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Hard cap on candidate lessons distilled from a single task (`docs/design/context-compiler.md` §11).
pub const MAX_LESSON_CANDIDATES: usize = 3;

/// Input to the distiller for a completed or reviewed task.
#[derive(Clone, Debug)]
pub struct DistillInput {
    pub topic: String,
    pub task_key: String,
    pub task_summary: String,
    pub done_summary: String,
    pub review_findings: Vec<ReviewFinding>,
    /// Grounded CNF evidence spans from the task, review, or transcript.
    pub evidence: Vec<Evidence>,
    pub model_override: Option<String>,
}

/// One grounded lesson candidate produced by the distiller.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LessonCandidate {
    /// Deterministic key (`lesson:<topic>:<sha256-12>`) uniting identical lessons across runs.
    pub deterministic_key: String,
    /// Optional existing rule clause ID (e.g. `"R-014"`) this lesson amends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clause: Option<String>,
    pub title: String,
    /// One-line rule pointer (<= 240 chars) suitable for the context compiler.
    pub rule_summary: String,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Grounded evidence spans supporting this lesson (non-empty).
    pub evidence: Vec<Evidence>,
}

/// Structured output of [`run_distill`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DistillOutput {
    pub task_key: String,
    pub model: String,
    pub candidates: Vec<LessonCandidate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDistillPayload {
    lessons: Vec<RawLesson>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLesson {
    #[serde(default)]
    clause: Option<String>,
    title: String,
    rule_summary: String,
    rationale: String,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    paths: Vec<String>,
    /// 0-based indices into `DistillInput::evidence`.
    evidence_indices: Vec<usize>,
}

/// Computes a deterministic key uniting identical lessons across tasks (`lesson:<topic>:<hash12>`).
pub fn deterministic_lesson_key(topic: &str, clause: Option<&str>, title: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"mpw:lesson:v1\0");
    hasher.update(topic.trim().to_ascii_lowercase().as_bytes());
    hasher.update(b"\0");
    if let Some(clause) = clause.map(str::trim).filter(|c| !c.is_empty()) {
        hasher.update(b"clause:");
        hasher.update(clause.to_ascii_uppercase().as_bytes());
    } else {
        hasher.update(b"title:");
        let normalized: Vec<String> = title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        hasher.update(normalized.join("-").as_bytes());
    }
    let hex = format!("{:x}", hasher.finalize());
    format!(
        "lesson:{}:{}",
        topic.trim().to_ascii_lowercase(),
        &hex[..12]
    )
}

/// JSON Schema for cheap-model structured distillation output (`maxItems: 3`).
pub fn distiller_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["lessons"],
        "properties": {
            "lessons": {
                "type": "array",
                "maxItems": MAX_LESSON_CANDIDATES,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["title", "rule_summary", "rationale", "evidence_indices"],
                    "properties": {
                        "clause": { "type": ["string", "null"] },
                        "title": { "type": "string", "minLength": 1, "maxLength": 120 },
                        "rule_summary": { "type": "string", "minLength": 1, "maxLength": 240 },
                        "rationale": { "type": "string", "minLength": 1 },
                        "roles": { "type": "array", "items": { "type": "string" } },
                        "kinds": { "type": "array", "items": { "type": "string" } },
                        "paths": { "type": "array", "items": { "type": "string" } },
                        "evidence_indices": {
                            "type": "array",
                            "minItems": 1,
                            "items": { "type": "integer", "minimum": 0 }
                        }
                    }
                }
            }
        }
    })
}

/// Runs the Haiku-class distiller via [`LlmClient`] and validates bounds, evidence, and dedup.
pub fn run_distill(llm: &dyn LlmClient, input: &DistillInput) -> Result<DistillOutput> {
    if input.evidence.is_empty() {
        return Err(MpwError::InvalidInput(
            "distillation requires at least one grounded evidence span".into(),
        ));
    }
    let system = "You are a concise, cheap lesson distiller (Haiku-class). Extract at most 3 \
                  reusable engineering lessons grounded in the supplied evidence indices. Never \
                  invent evidence. Return ONLY valid JSON matching the schema.";
    let findings_text = if input.review_findings.is_empty() {
        "(none)".to_owned()
    } else {
        input
            .review_findings
            .iter()
            .map(|f| {
                format!(
                    "- [{:?}] clause={}: {}",
                    f.severity,
                    f.clause.as_deref().unwrap_or("none"),
                    f.summary
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let evidence_index = input
        .evidence
        .iter()
        .enumerate()
        .map(|(idx, ev)| {
            format!(
                "[{idx}] src={} msg={} span={:?} quote={}",
                ev.src,
                ev.msg,
                ev.span,
                ev.quote.as_deref().unwrap_or("(none)")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = format!(
        "Project topic: `{}`\nTask: `{}`\nTask summary: {}\nDone summary: {}\n\n\
         Review findings:\n{findings_text}\n\n\
         Available evidence (cite by 0-based index in `evidence_indices`):\n{evidence_index}\n\n\
         Extract 0..=3 reusable lesson candidates.",
        input.topic, input.task_key, input.task_summary, input.done_summary
    );

    let mut request =
        LlmRequest::new(LlmRole::Distiller, system, prompt).with_json_schema(distiller_schema());
    if let Some(model) = &input.model_override {
        request = request.with_model(model.clone());
    }
    let response = llm.complete(&request)?;
    let raw: RawDistillPayload =
        serde_json::from_value(response.structured_json()?).map_err(|err| {
            MpwError::ContractViolation(format!("invalid distiller payload from LLM: {err}"))
        })?;

    if raw.lessons.len() > MAX_LESSON_CANDIDATES {
        return Err(MpwError::ContractViolation(format!(
            "distiller returned {} lessons, exceeding max {}",
            raw.lessons.len(),
            MAX_LESSON_CANDIDATES
        )));
    }

    let mut by_key: BTreeMap<String, LessonCandidate> = BTreeMap::new();
    for lesson in raw.lessons {
        let title = lesson.title.trim().to_owned();
        let rule_summary = lesson.rule_summary.trim().to_owned();
        let rationale = lesson.rationale.trim().to_owned();
        if title.is_empty() || rule_summary.is_empty() || rationale.is_empty() {
            return Err(MpwError::ContractViolation(
                "distilled lesson requires non-empty title, rule_summary, and rationale".into(),
            ));
        }
        if rule_summary.chars().count() > 240 {
            return Err(MpwError::ContractViolation(
                "distilled lesson rule_summary must be at most 240 characters".into(),
            ));
        }
        if lesson.evidence_indices.is_empty() {
            return Err(MpwError::ContractViolation(format!(
                "distilled lesson '{title}' must cite at least one evidence span"
            )));
        }
        let mut spans = Vec::new();
        let mut seen_idx = BTreeSet::new();
        for idx in lesson.evidence_indices {
            let ev = input.evidence.get(idx).ok_or_else(|| {
                MpwError::ContractViolation(format!(
                    "distilled lesson '{title}' cited out-of-range evidence index {idx}"
                ))
            })?;
            if seen_idx.insert(idx) {
                spans.push(ev.clone());
            }
        }
        let clause = lesson
            .clause
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty());
        let det_key = deterministic_lesson_key(&input.topic, clause.as_deref(), &title);

        if let Some(existing) = by_key.get_mut(&det_key) {
            for span in spans {
                if !existing.evidence.contains(&span) && existing.evidence.len() < 16 {
                    existing.evidence.push(span);
                }
            }
        } else {
            by_key.insert(
                det_key.clone(),
                LessonCandidate {
                    deterministic_key: det_key,
                    clause,
                    title,
                    rule_summary,
                    rationale,
                    roles: lesson.roles,
                    kinds: lesson.kinds,
                    paths: lesson.paths,
                    evidence: spans,
                },
            );
        }
    }

    Ok(DistillOutput {
        task_key: input.task_key.clone(),
        model: response.model,
        candidates: by_key.into_values().collect(),
    })
}

/// Parameters for promoting a [`LessonCandidate`] into a CNF `rule` record.
#[derive(Clone, Debug)]
pub struct PromotionOptions {
    pub topic: String,
    pub promoter_tier: AuthorTier,
    /// Clause ID to assign (overrides `candidate.clause` if supplied).
    pub clause: String,
    /// When `Some`, emits a `Supersede` record referencing this prior rule key (rule-chain append).
    pub supersedes_rule_key: Option<String>,
    /// Optional suffix for a new versioned title when superseding an existing rule key.
    pub version_tag: Option<String>,
    /// Optional initial compiler utility score (default `0.7`).
    pub utility: Option<f64>,
}

/// Promotes a grounded lesson candidate into a CNF `rule` record.
///
/// Enforces planner-class authority (`AuthorTier::PlannerClass`): cheaper models (such as the
/// Haiku-class distiller) cannot self-promote lessons into active project rules.
pub fn promote_lesson_to_rule(
    candidate: &LessonCandidate,
    options: &PromotionOptions,
) -> Result<CnfRecord> {
    if options.promoter_tier != AuthorTier::PlannerClass {
        return Err(MpwError::ContractViolation(
            "only a planner-class model may promote a distilled lesson into an active rule".into(),
        ));
    }
    if candidate.evidence.is_empty() {
        return Err(MpwError::ContractViolation(
            "cannot promote a lesson without grounded evidence".into(),
        ));
    }
    let clause = options.clause.trim();
    if clause.is_empty() {
        return Err(MpwError::InvalidInput(
            "rule promotion requires a non-empty clause ID".into(),
        ));
    }

    let title = match &options.version_tag {
        Some(tag) if !tag.trim().is_empty() => format!("{} ({})", candidate.title, tag.trim()),
        _ => candidate.title.clone(),
    };
    let key = key_from_title(&options.topic, NodeKind::Rule, &title)?;

    let mut attrs = Attrs::new();
    attrs.insert("clause".into(), Value::String(clause.to_owned()));
    attrs.insert("change".into(), Value::String("amend".into()));
    attrs.insert(
        "lesson_key".into(),
        Value::String(candidate.deterministic_key.clone()),
    );
    let utility = options.utility.unwrap_or(0.7);
    if !utility.is_finite() || !(0.0..=1.0).contains(&utility) {
        return Err(MpwError::InvalidInput(
            "rule utility must be finite and within 0..=1".into(),
        ));
    }
    attrs.insert("utility".into(), json!(utility));
    if !candidate.roles.is_empty() {
        attrs.insert("roles".into(), Value::String(candidate.roles.join(",")));
    }
    if !candidate.kinds.is_empty() {
        attrs.insert("kinds".into(), Value::String(candidate.kinds.join(",")));
    }
    if !candidate.paths.is_empty() {
        attrs.insert("paths".into(), Value::String(candidate.paths.join(",")));
    }

    let record = match &options.supersedes_rule_key {
        Some(prior) => CnfRecord::Supersede {
            key,
            kind: NodeKind::Rule,
            supersedes: prior.clone(),
            title,
            summary: candidate.rule_summary.clone(),
            body: Some(candidate.rationale.clone()),
            attrs,
            aliases: Vec::new(),
            evidence: candidate.evidence.clone(),
            confidence: None,
            base_rev: 0,
        },
        None => CnfRecord::Upsert {
            key,
            kind: NodeKind::Rule,
            title,
            summary: candidate.rule_summary.clone(),
            body: Some(candidate.rationale.clone()),
            attrs,
            aliases: Vec::new(),
            evidence: candidate.evidence.clone(),
            confidence: None,
            base_rev: 0,
        },
    };
    Ok(record)
}
