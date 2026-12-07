//! `mpw loop`: planner, capability-based reviewer gate, and distiller commands (`MPW-WP13`).

use crate::args::{usage, Args};
use crate::context::Session;
use crate::render::{line, output};
use mpw_core::distiller::{self, DistillInput, PromotionOptions};
use mpw_core::llm::{CliProvider, HeadlessCliLlmClient};
use mpw_core::op_log;
use mpw_core::planner::{self, AuthorTier, PlanRequest};
use mpw_core::record::{Evidence, NodeKind};
use mpw_core::reviewer::{
    self, CiCheck, CiCheckStatus, ReviewContext, ReviewFinding, ReviewReceipt, ReviewerRegistry,
};
use mpw_core::{MpwError, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

pub const HELP: &str = "\
USAGE: mpw loop <COMMAND> [--project <dir>] [--json]

  reviewers [--registry <path>]
      List capability-based reviewer profiles from .mindplace/reviewers.json
  review <task> --head <sha> --implementor <actor> --receipt <file>
      [--registry <path>] [--commit-authors <a,b>] [--ci <name=pass|fail|pending|skipped,...>]
      [--unresolved <n>] [--owner-hold <true|false>]
      Validate a review receipt against capability tier, separation of duties, and merge gate
  plan <goal> --topic <slug> [--provider <claude|codex|agy>] [--model <id>]
      [--tier <planner|below>] [--apply-session <ulid>]
      Decompose a goal into a validated task DAG + importance scores
  distill <task> --summary <text> [--findings <file>] [--provider <claude|codex|agy>]
      [--model <id>] [--promote-session <ulid>] [--promoter-tier <planner|below>]
      [--clause-prefix <prefix>]
      Distill <= 3 grounded lesson candidates and optionally promote as planner-class";

pub fn run(items: &[String]) -> Result<String> {
    let Some((command, rest)) = items.split_first() else {
        return Ok(HELP.to_owned());
    };
    if matches!(command.as_str(), "help" | "--help" | "-h") {
        return Ok(HELP.to_owned());
    }
    let mut args = Args::parse(rest)?;
    if args.help {
        return Ok(HELP.to_owned());
    }
    match command.as_str() {
        "reviewers" => reviewers(&mut args),
        "review" => review(&mut args),
        "plan" => plan(&mut args),
        "distill" => distill(&mut args),
        other => Err(usage(format!(
            "unknown loop command '{other}'; run `mpw loop --help`"
        ))),
    }
}

fn reviewers(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let registry_path = args.take("registry");
    args.positionals([])?;
    let registry = load_registry(&session.root, registry_path.as_deref())?;
    let text = if registry.profiles.is_empty() {
        "No reviewer profiles configured.".into()
    } else {
        registry
            .profiles
            .iter()
            .map(|p| {
                format!(
                    "{}  tier={:?}  surface={}  effort={}  merge_authorized={}",
                    line(&p.model),
                    p.tier,
                    p.surface.as_deref().unwrap_or("*"),
                    p.effort.as_deref().unwrap_or("*"),
                    p.merge_authorized
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let value = serde_json::to_value(&registry)
        .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
    output(args.json, vec![text], value)
}

fn review(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let head_sha = args.require("head")?;
    let implementor = args.require("implementor")?;
    let receipt_path = args.require("receipt")?;
    let registry_path = args.take("registry");
    let commit_authors = parse_csv(args.take("commit-authors"));
    let ci_checks = parse_ci_checks(args.take("ci"))?;
    let unresolved = args.take_number("unresolved")?.unwrap_or(0) as u32;
    let owner_hold = parse_bool(args.take("owner-hold"), "owner-hold")?;
    let [task_key] = args.positionals(["task"])?;

    let registry = load_registry(&session.root, registry_path.as_deref())?;
    let raw_receipt = std::fs::read_to_string(&receipt_path).map_err(|err| {
        MpwError::Unavailable(format!("cannot read receipt {receipt_path}: {err}"))
    })?;
    let receipt: ReviewReceipt = serde_json::from_str(&raw_receipt)
        .map_err(|err| MpwError::InvalidInput(format!("invalid review receipt JSON: {err}")))?;

    let context = ReviewContext {
        task_key,
        expected_head_sha: head_sha,
        implementor_actor: implementor,
        commit_authors,
        ci_checks,
        required_gates: Vec::new(),
        unresolved_conversations: unresolved,
        owner_hold,
    };

    let evaluation = reviewer::evaluate_review(&registry, &context, receipt)?;
    let merge_decision = reviewer::evaluate_merge_gate(&context, &evaluation);
    let payload = json!({
        "evaluation": evaluation,
        "merge_decision": merge_decision,
    });
    let text = format!(
        "review {:?} for {} at {} by {} ({}) — merge_allowed={}",
        evaluation.verdict,
        line(&evaluation.task_key),
        line(&evaluation.head_sha),
        line(&evaluation.reviewer_actor),
        line(&evaluation.model),
        merge_decision.allowed
    );
    output(args.json, vec![text], payload)
}

fn plan(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let topic = args.require("topic")?;
    let provider = parse_provider(args.take("provider"))?;
    let model = args.take("model");
    let tier = parse_tier(args.take("tier"), "tier")?;
    let apply_session = args.take("apply-session");
    let [goal] = args.positionals(["goal"])?;

    let existing_tasks: Vec<String> = session
        .index
        .nodes(&topic, Some(NodeKind::Task))?
        .into_iter()
        .filter(|n| !n.retired)
        .map(|n| n.key)
        .collect();
    let ruleset = session.index.effective_ruleset(&topic, None)?;
    let rules_summary = (!ruleset.rules.is_empty()).then(|| {
        ruleset
            .rules
            .iter()
            .map(|r| format!("- {}: {}", r.clause.as_deref().unwrap_or(&r.key), r.summary))
            .collect::<Vec<_>>()
            .join("\n")
    });

    let mut client = HeadlessCliLlmClient::new(provider);
    if let Some(m) = &model {
        client = client.with_model(m.clone());
    }
    let output_plan = planner::run_plan(
        &client,
        &PlanRequest {
            topic: topic.clone(),
            goal: goal.clone(),
            existing_tasks,
            rules_summary,
            author_tier: tier,
            model_override: model,
        },
    )?;

    if let Some(ulid) = apply_session {
        let evidence = vec![synthetic_cli_evidence("plan", &goal)];
        let records = planner::plan_to_cnf_records(&output_plan, &evidence)?;
        op_log::append_records(&session.root, &ulid, &records)?;
        op_log::generate_views(&session.root)?;
    }

    let text = format!(
        "Planned {} task(s) for {} (draft={}, model={})",
        output_plan.tasks.len(),
        line(&output_plan.topic),
        output_plan.draft,
        line(&output_plan.model)
    );
    let value = serde_json::to_value(&output_plan)
        .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
    output(args.json, vec![text], value)
}

fn distill(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let summary = args.require("summary")?;
    let findings_path = args.take("findings");
    let provider = parse_provider(args.take("provider"))?;
    let model = args.take("model");
    let promote_session = args.take("promote-session");
    let promoter_tier = parse_tier(args.take("promoter-tier"), "promoter-tier")?;
    let clause_prefix = args
        .take("clause-prefix")
        .unwrap_or_else(|| "R-LEARN".to_owned());
    let [task_key] = args.positionals(["task"])?;

    let node = session
        .index
        .node(&task_key)?
        .ok_or_else(|| usage(format!("unknown task '{task_key}'")))?;
    let review_findings: Vec<ReviewFinding> = match findings_path {
        Some(path) => {
            let raw = std::fs::read_to_string(&path).map_err(|err| {
                MpwError::Unavailable(format!("cannot read findings {path}: {err}"))
            })?;
            serde_json::from_str(&raw)
                .map_err(|err| MpwError::InvalidInput(format!("invalid findings JSON: {err}")))?
        }
        None => Vec::new(),
    };
    let evidence = vec![synthetic_cli_evidence(&task_key, &summary)];

    let mut client = HeadlessCliLlmClient::new(provider);
    if let Some(m) = &model {
        client = client.with_model(m.clone());
    }
    let distilled = distiller::run_distill(
        &client,
        &DistillInput {
            topic: node.project.clone(),
            task_key: task_key.clone(),
            task_summary: node.summary.clone(),
            done_summary: summary,
            review_findings,
            evidence,
            model_override: model,
        },
    )?;

    let mut promoted = Vec::new();
    if let Some(ulid) = promote_session {
        let mut records = Vec::new();
        for (idx, candidate) in distilled.candidates.iter().enumerate() {
            let clause = candidate
                .clause
                .clone()
                .unwrap_or_else(|| format!("{clause_prefix}-{:03}", idx + 1));
            let record = distiller::promote_lesson_to_rule(
                candidate,
                &PromotionOptions {
                    topic: node.project.clone(),
                    promoter_tier,
                    clause,
                    supersedes_rule_key: None,
                    version_tag: None,
                    utility: Some(0.75),
                },
            )?;
            if let mpw_core::record::CnfRecord::Upsert { key, .. }
            | mpw_core::record::CnfRecord::Supersede { key, .. } = &record
            {
                promoted.push(key.clone());
            }
            records.push(record);
        }
        if !records.is_empty() {
            op_log::append_records(&session.root, &ulid, &records)?;
            op_log::generate_views(&session.root)?;
        }
    }

    let payload = json!({
        "distill": distilled,
        "promoted_rule_keys": promoted,
    });
    let text = format!(
        "Distilled {} lesson candidate(s) for {} (promoted={})",
        distilled.candidates.len(),
        line(&distilled.task_key),
        promoted.len()
    );
    output(args.json, vec![text], payload)
}

fn load_registry(root: &Path, explicit: Option<&str>) -> Result<ReviewerRegistry> {
    match explicit {
        Some(path) => ReviewerRegistry::load_file(Path::new(path)),
        None => ReviewerRegistry::load_project(root),
    }
}

fn parse_provider(value: Option<String>) -> Result<CliProvider> {
    match value {
        None => Ok(CliProvider::Claude),
        Some(raw) => CliProvider::parse(&raw).ok_or_else(|| {
            usage(format!(
                "unknown provider '{raw}'; use claude, codex, or agy"
            ))
        }),
    }
}

fn parse_tier(value: Option<String>, flag: &str) -> Result<AuthorTier> {
    match value.as_deref() {
        None | Some("planner") => Ok(AuthorTier::PlannerClass),
        Some("below") => Ok(AuthorTier::BelowPlannerClass),
        Some(other) => Err(usage(format!(
            "--{flag} must be 'planner' or 'below', got '{other}'"
        ))),
    }
}

fn parse_bool(value: Option<String>, flag: &str) -> Result<bool> {
    match value.as_deref() {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(other) => Err(usage(format!(
            "--{flag} must be true or false, got '{other}'"
        ))),
    }
}

fn parse_csv(value: Option<String>) -> Vec<String> {
    value
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_ci_checks(value: Option<String>) -> Result<Vec<CiCheck>> {
    let mut checks = Vec::new();
    for entry in parse_csv(value) {
        let Some((name, state)) = entry.split_once('=') else {
            return Err(usage(format!(
                "invalid --ci entry '{entry}'; expected name=pass|fail|pending|skipped"
            )));
        };
        let status = match state.trim().to_ascii_lowercase().as_str() {
            "pass" => CiCheckStatus::Pass,
            "fail" => CiCheckStatus::Fail,
            "pending" => CiCheckStatus::Pending,
            "skipped" => CiCheckStatus::Skipped,
            other => {
                return Err(usage(format!(
                    "unknown CI status '{other}' for '{name}'; use pass, fail, pending, or skipped"
                )));
            }
        };
        checks.push(CiCheck {
            name: name.trim().to_owned(),
            required: true,
            status,
        });
    }
    Ok(checks)
}

fn synthetic_cli_evidence(scope: &str, text: &str) -> Evidence {
    let src_hash = format!(
        "{:x}",
        Sha256::digest(format!("mpw:cli:{scope}").as_bytes())
    );
    let content_hash = format!("{:x}", Sha256::digest(text.as_bytes()));
    let quote: String = text.chars().take(200).collect();
    Evidence {
        src: format!("src:v1:{src_hash}"),
        msg: 0,
        span: [0, text.len().max(1) as i64],
        sha: format!("sha256:{content_hash}"),
        quote: (!quote.is_empty()).then_some(quote),
    }
}
