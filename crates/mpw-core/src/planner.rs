//! Goal-to-DAG task planner (`MPW-WP13`, `docs/design/agentic-loop-and-evaluation.md`).
//!
//! Turns a high-level goal into validated CNF `task` nodes, `depends_on` edges (acyclic DAG),
//! and planner `importance` scores. Plans authored below planner-class tier are marked `draft`
//! (`status: backlog`, `plan_draft: true`) until adopted by a planner-class model (`AGENTS.md` §2).

use crate::llm::{LlmClient, LlmRequest, LlmRole};
use crate::record::{key_from_title, Attrs, CnfRecord, Evidence, NodeKind, Relation};
use crate::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Authority tier of the model authoring a plan or promoting a lesson (`AGENTS.md` §2).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorTier {
    /// Opus-price-tier planner / architect class.
    PlannerClass,
    /// Lower tier: plans stay `draft`; cannot promote lessons into active rules.
    BelowPlannerClass,
}

/// Input to the planner.
#[derive(Clone, Debug)]
pub struct PlanRequest {
    pub topic: String,
    pub goal: String,
    /// Existing task keys in the project that planned tasks may depend on.
    pub existing_tasks: Vec<String>,
    /// Optional summary of active project rules.
    pub rules_summary: Option<String>,
    pub author_tier: AuthorTier,
    pub model_override: Option<String>,
}

/// One task proposed by the planner.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedTask {
    /// Short identifier referenced by `depends_on` inside the plan (or full CNF task key).
    pub id: String,
    pub title: String,
    pub summary: String,
    /// Planner priority (higher = earlier in `Now` / `Up Next`), in `0.0..=100.0`.
    pub importance: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acceptance: Vec<String>,
}

/// Validated planner output ready to emit into the CNF op log.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlanOutput {
    pub topic: String,
    pub draft: bool,
    pub model: String,
    /// Topologically sorted tasks (prerequisites before dependents).
    pub tasks: Vec<ResolvedPlannedTask>,
}

/// A planned task with its canonical CNF key and resolved prerequisite keys.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ResolvedPlannedTask {
    pub id: String,
    pub key: String,
    pub title: String,
    pub summary: String,
    pub importance: f64,
    pub kind: Option<String>,
    pub paths: Vec<String>,
    pub depends_on_keys: Vec<String>,
    pub acceptance: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlanPayload {
    tasks: Vec<PlannedTask>,
}

/// JSON Schema for structured planner output.
pub fn planner_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["tasks"],
        "properties": {
            "tasks": {
                "type": "array",
                "minItems": 1,
                "maxItems": 32,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id", "title", "summary", "importance"],
                    "properties": {
                        "id": { "type": "string", "minLength": 1 },
                        "title": { "type": "string", "minLength": 1 },
                        "summary": { "type": "string", "minLength": 1 },
                        "importance": { "type": "number", "minimum": 0, "maximum": 100 },
                        "kind": { "type": ["string", "null"] },
                        "paths": { "type": "array", "items": { "type": "string" } },
                        "depends_on": { "type": "array", "items": { "type": "string" } },
                        "acceptance": { "type": "array", "items": { "type": "string" } }
                    }
                }
            }
        }
    })
}

/// Runs the planner via [`LlmClient`] and validates the resulting task DAG and importance scores.
pub fn run_plan(llm: &dyn LlmClient, request: &PlanRequest) -> Result<PlanOutput> {
    if request.goal.trim().is_empty() {
        return Err(MpwError::InvalidInput(
            "planner goal must not be empty".into(),
        ));
    }
    let system = "You are the Mind Place Workstation planner. Decompose the goal into small, \
                  verifiable work-package tasks forming an acyclic DAG (`depends_on`) with numeric \
                  `importance` scores (0–100, higher first). Return ONLY valid JSON matching the schema.";
    let existing = if request.existing_tasks.is_empty() {
        "(none)".to_owned()
    } else {
        request.existing_tasks.join(", ")
    };
    let rules = request
        .rules_summary
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("(none)");
    let prompt = format!(
        "Project topic: `{}`\nExisting tasks: {existing}\nEffective rules summary:\n{rules}\n\n\
         Goal:\n{}\n\nProduce an acyclic DAG of tasks with `id`, `title`, `summary`, `importance`, \
         optional `kind`/`paths`/`acceptance`, and `depends_on` referencing earlier task `id`s or existing task keys.",
        request.topic,
        request.goal.trim()
    );
    let mut llm_req =
        LlmRequest::new(LlmRole::Planner, system, prompt).with_json_schema(planner_schema());
    if let Some(model) = &request.model_override {
        llm_req = llm_req.with_model(model.clone());
    }
    let response = llm.complete(&llm_req)?;
    let raw: RawPlanPayload =
        serde_json::from_value(response.structured_json()?).map_err(|err| {
            MpwError::ContractViolation(format!("invalid planner payload from LLM: {err}"))
        })?;
    validate_plan(
        &request.topic,
        raw.tasks,
        &request.existing_tasks,
        request.author_tier,
        response.model,
    )
}

/// Validates planned tasks, checks DAG acyclicity, and returns them in topological order.
pub fn validate_plan(
    topic: &str,
    tasks: Vec<PlannedTask>,
    existing_tasks: &[String],
    author_tier: AuthorTier,
    model: String,
) -> Result<PlanOutput> {
    if tasks.is_empty() {
        return Err(MpwError::InvalidInput(
            "plan must contain at least one task".into(),
        ));
    }

    let existing_set: BTreeSet<&str> = existing_tasks.iter().map(String::as_str).collect();
    let mut id_to_key: BTreeMap<String, String> = BTreeMap::new();
    let mut key_set: BTreeSet<String> = BTreeSet::new();

    for task in &tasks {
        let id = task.id.trim();
        if id.is_empty() {
            return Err(MpwError::InvalidInput(
                "planned task id must not be empty".into(),
            ));
        }
        if !task.importance.is_finite() || !(0.0..=100.0).contains(&task.importance) {
            return Err(MpwError::InvalidInput(format!(
                "task '{id}' importance must be finite and within 0..=100"
            )));
        }
        if task.summary.trim().is_empty() {
            return Err(MpwError::InvalidInput(format!(
                "task '{id}' summary must not be empty"
            )));
        }
        let key = key_from_title(topic, NodeKind::Task, &task.title)?;
        if id_to_key.insert(id.to_owned(), key.clone()).is_some() {
            return Err(MpwError::InvalidInput(format!(
                "duplicate planned task id '{id}'"
            )));
        }
        if !key_set.insert(key.clone()) {
            return Err(MpwError::InvalidInput(format!(
                "duplicate planned task key '{key}'"
            )));
        }
    }

    // Resolve dependencies and build in-degree table for Kahn topological sort.
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut resolved_by_id: BTreeMap<String, ResolvedPlannedTask> = BTreeMap::new();

    for task in tasks {
        let id = task.id.trim().to_owned();
        let key = id_to_key[&id].clone();
        let mut dep_keys = Vec::new();
        let mut seen_deps = BTreeSet::new();
        let mut internal_deps = 0usize;

        for dep in &task.depends_on {
            let dep = dep.trim();
            if dep.is_empty() {
                continue;
            }
            if dep == id || dep == key {
                return Err(MpwError::ContractViolation(format!(
                    "planned task '{id}' cannot depend on itself"
                )));
            }
            if let Some(target_key) = id_to_key.get(dep) {
                if seen_deps.insert(target_key.clone()) {
                    dep_keys.push(target_key.clone());
                    dependents
                        .entry(dep.to_owned())
                        .or_default()
                        .push(id.clone());
                    internal_deps += 1;
                }
            } else if existing_set.contains(dep) {
                if seen_deps.insert(dep.to_owned()) {
                    dep_keys.push(dep.to_owned());
                }
            } else {
                return Err(MpwError::InvalidInput(format!(
                    "planned task '{id}' depends on unknown task '{dep}'"
                )));
            }
        }
        in_degree.insert(id.clone(), internal_deps);
        resolved_by_id.insert(
            id.clone(),
            ResolvedPlannedTask {
                id,
                key,
                title: task.title.trim().to_owned(),
                summary: task.summary.trim().to_owned(),
                importance: task.importance,
                kind: task
                    .kind
                    .map(|k| k.trim().to_owned())
                    .filter(|k| !k.is_empty()),
                paths: task.paths,
                depends_on_keys: dep_keys,
                acceptance: task.acceptance,
            },
        );
    }

    // Kahn's algorithm detects cycles deterministically.
    let mut queue: VecDeque<String> = in_degree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut ordered = Vec::with_capacity(resolved_by_id.len());
    while let Some(id) = queue.pop_front() {
        if let Some(task) = resolved_by_id.remove(&id) {
            ordered.push(task);
        }
        if let Some(children) = dependents.get(&id) {
            for child in children {
                if let Some(deg) = in_degree.get_mut(child) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push_back(child.clone());
                    }
                }
            }
        }
    }
    if !resolved_by_id.is_empty() {
        let cycle_ids: Vec<&str> = resolved_by_id.keys().map(String::as_str).collect();
        return Err(MpwError::ContractViolation(format!(
            "planned task DAG contains a cycle involving: {}",
            cycle_ids.join(", ")
        )));
    }

    Ok(PlanOutput {
        topic: topic.to_owned(),
        draft: author_tier == AuthorTier::BelowPlannerClass,
        model,
        tasks: ordered,
    })
}

/// Converts a validated [`PlanOutput`] into append-only CNF op-log records (`Upsert` + `Link`).
pub fn plan_to_cnf_records(plan: &PlanOutput, evidence: &[Evidence]) -> Result<Vec<CnfRecord>> {
    if evidence.is_empty() {
        return Err(MpwError::InvalidInput(
            "CNF records require at least one evidence span".into(),
        ));
    }
    let mut records = Vec::new();
    for task in &plan.tasks {
        let mut attrs = Attrs::new();
        let status = if plan.draft {
            "backlog"
        } else if task.depends_on_keys.is_empty() {
            "ready"
        } else {
            "blocked"
        };
        attrs.insert("status".into(), Value::String(status.into()));
        attrs.insert("importance".into(), json!(task.importance));
        if plan.draft {
            attrs.insert("plan_draft".into(), Value::Bool(true));
        }
        if let Some(kind) = &task.kind {
            attrs.insert("kind".into(), Value::String(kind.clone()));
        }
        if !task.paths.is_empty() {
            attrs.insert("paths".into(), Value::String(task.paths.join(",")));
        }
        let body = if task.acceptance.is_empty() {
            None
        } else {
            Some(
                task.acceptance
                    .iter()
                    .map(|item| format!("- {item}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        records.push(CnfRecord::Upsert {
            key: task.key.clone(),
            kind: NodeKind::Task,
            title: task.title.clone(),
            summary: task.summary.clone(),
            body,
            attrs,
            aliases: Vec::new(),
            evidence: evidence.to_vec(),
            confidence: None,
            base_rev: 0,
        });
    }
    for task in &plan.tasks {
        for dep_key in &task.depends_on_keys {
            records.push(CnfRecord::Link {
                from: task.key.clone(),
                rel: Relation::DependsOn,
                to: dep_key.clone(),
                evidence: evidence.to_vec(),
                confidence: None,
            });
        }
    }
    Ok(records)
}
