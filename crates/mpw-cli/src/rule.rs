//! `mpw rule`: read the effective rules and propose changes.

use crate::args::{usage, Args};
use crate::context::Session;
use crate::render::{block, line, output};
use crate::task::live_task;
use mpw_core::claims::DispatchId;
use mpw_core::ledger;
use mpw_core::ruleset::{EffectiveRule, RuleScope};
use mpw_core::utility::{lint_contradictions, score_clause_utilities, LintSeverity, UtilityPolicy};
use mpw_core::{MpwError, Result};
use serde_json::{json, Value};

pub const HELP: &str = "\
USAGE: mpw rule <COMMAND> [--project <dir>] [--json]

  show [<clause-or-key>] [--task <task>] [--topic <topic>]
  utility [--task <task>] [--topic <topic>] [--threshold <0..1>]
  lint [--task <task>] [--topic <topic>]
  propose <rule> --task <task> --dispatch <id> --reason <why> [--clause <id>]
  proposals [--task <task>]

A proposal is not a rule. It has no effect until a maintainer writes and merges a rule.";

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
        "show" => show(&mut args),
        "utility" => utility(&mut args),
        "lint" => lint(&mut args),
        "propose" => propose(&mut args),
        "proposals" => proposals(&mut args),
        other => Err(usage(format!(
            "unknown rule command '{other}'; run `mpw rule --help`"
        ))),
    }
}

/// One rule as a brief line: clause (or key) and one sentence.
pub fn rule_line(rule: &EffectiveRule) -> String {
    format!(
        "  {}  {}",
        line(rule.clause.as_deref().unwrap_or(&rule.key)),
        line(&rule.summary)
    )
}

fn scope_name(scope: &RuleScope) -> &'static str {
    match scope {
        RuleScope::Project => "project",
        RuleScope::Task(_) => "task",
    }
}

pub fn rule_json(rule: &EffectiveRule) -> Value {
    json!({
        "key": rule.key,
        "clause": rule.clause,
        "scope": scope_name(&rule.scope),
        "title": rule.title,
        "summary": rule.summary,
        "body": rule.body,
        "rev": rule.rev,
    })
}

/// The topic of `--task`, `--topic`, or the only topic of the project.
fn topic_of(session: &Session, task: Option<&str>, topic: Option<String>) -> Result<String> {
    if let Some(task) = task {
        let node = live_task(session, task)?;
        if topic.is_some_and(|topic| topic != node.project) {
            return Err(usage(format!("{task} is not in that topic")));
        }
        return Ok(node.project);
    }
    let known: Vec<String> = session
        .index
        .projects()?
        .into_iter()
        .map(|project| project.id)
        .collect();
    match (topic, known.as_slice()) {
        (Some(topic), _) if known.contains(&topic) => Ok(topic),
        (Some(topic), _) => Err(usage(format!("no topic '{topic}'"))),
        (None, [only]) => Ok(only.clone()),
        (None, _) => Err(usage(format!(
            "pass --topic or --task; topics: {}",
            known.join(", ")
        ))),
    }
}

fn show(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let task = args.take("task");
    let topic = args.take("topic");
    let reference = args.optional_positional("clause-or-key")?;
    let topic = topic_of(&session, task.as_deref(), topic)?;
    match reference {
        Some(reference) => show_one(args, &session, &topic, task.as_deref(), &reference),
        None => show_all(args, &session, &topic, task.as_deref()),
    }
}

fn show_all(args: &Args, session: &Session, topic: &str, task: Option<&str>) -> Result<String> {
    let ruleset = session.index.effective_ruleset(topic, task)?;
    let held = match task {
        Some(task) => session.claims.state(task)?.and_then(|state| state.dispatch),
        None => None,
    };
    let pinned = match held {
        Some(dispatch) => session
            .claims
            .dispatch(&dispatch)?
            .map(|dispatch| dispatch.ruleset_hash),
        None => None,
    };
    let mut text = vec![format!("rules ({}) {}", ruleset.rules.len(), ruleset.hash)];
    text.extend(ruleset.rules.iter().map(rule_line));
    if !ruleset.forks.is_empty() {
        text.push(format!("unresolved forks of: {}", ruleset.forks.join(", ")));
    }
    if let Some(pinned) = pinned.as_ref().filter(|pinned| **pinned != ruleset.hash) {
        text.push(format!(
            "note: the claim pinned {pinned}; these rules changed since"
        ));
    }
    text.push("detail: mpw rule show <clause-or-key>".to_owned());
    output(
        args.json,
        text,
        json!({
            "topic": topic,
            "task": task,
            "hash": ruleset.hash,
            "pinned_hash": pinned,
            "forks": ruleset.forks,
            "rules": ruleset.rules.iter().map(rule_json).collect::<Vec<_>>(),
        }),
    )
}

/// Shows the effective versions of a clause or key, or the newest one when none is.
fn show_one(
    args: &Args,
    session: &Session,
    topic: &str,
    task: Option<&str>,
    reference: &str,
) -> Result<String> {
    let chain = session.index.rule_chain(topic, task)?;
    let matches: Vec<_> = chain
        .iter()
        .filter(|entry| entry.key == reference || entry.clause.as_deref() == Some(reference))
        .collect();
    let mut chosen: Vec<_> = matches
        .iter()
        .copied()
        .filter(|entry| entry.effective)
        .collect();
    if chosen.is_empty() {
        chosen.extend(matches.first().copied());
    }
    if chosen.is_empty() {
        return Err(usage(format!(
            "no rule {reference:?} here (rules of a task need --task)"
        )));
    }
    let mut text = Vec::new();
    let mut values = Vec::new();
    for entry in chosen {
        let Some(node) = session.index.node(&entry.key)? else {
            continue;
        };
        let state = if entry.effective {
            "effective"
        } else {
            "NOT effective"
        };
        text.push(format!(
            "{}  {}  ({} rule, {state})",
            line(entry.clause.as_deref().unwrap_or("-")),
            entry.key,
            scope_name(&entry.scope)
        ));
        text.push(format!("title: {}", line(&node.title)));
        text.push(block(&node.summary));
        if let Some(body) = &node.body {
            text.push(block(body));
        }
        if !entry.superseded_by.is_empty() {
            text.push(format!("superseded by: {}", entry.superseded_by.join(", ")));
        }
        values.push(json!({
            "key": entry.key,
            "clause": entry.clause,
            "scope": scope_name(&entry.scope),
            "title": node.title,
            "summary": node.summary,
            "body": node.body,
            "rev": entry.rev,
            "effective": entry.effective,
            "supersedes": entry.supersedes,
            "superseded_by": entry.superseded_by,
        }));
    }
    output(args.json, text, json!({ "rules": values }))
}

fn utility(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let task = args.take("task");
    let topic = args.take("topic");
    let threshold = args
        .take("threshold")
        .map(|raw| {
            raw.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
                .ok_or_else(|| usage("--threshold must be a number in 0.0..=1.0"))
        })
        .transpose()?;
    args.positionals([])?;
    let topic = topic_of(&session, task.as_deref(), topic)?;
    let ruleset = session.index.effective_ruleset(&topic, task.as_deref())?;
    let entries = if session
        .root
        .join(".mindplace/runtime/ledger.sqlite3")
        .is_file()
    {
        ledger::Store::open_project(&session.root)?.list(10_000, None)?
    } else {
        Vec::new()
    };
    let mut policy = UtilityPolicy::default();
    if let Some(value) = threshold {
        policy.eviction_threshold = value;
    }
    let scores = score_clause_utilities(&ruleset, &entries, &[], &policy)?;
    let mut rows: Vec<_> = scores.values().collect();
    rows.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.clause.cmp(&b.clause))
            .then_with(|| a.key.cmp(&b.key))
    });
    let mut text = vec![format!(
        "utility ({} rules, {} ledger entries, eviction < {:.2})",
        rows.len(),
        entries.len(),
        policy.eviction_threshold
    )];
    for row in &rows {
        let status = if row.evict {
            "evict"
        } else if row.pinned {
            "pinned"
        } else {
            "keep"
        };
        text.push(format!(
            "  {:12} score={:.3}  citations={}  clean={}  [{}]",
            line(&row.clause),
            row.score,
            row.ledger_citations,
            row.clean_dispatches_without_citation,
            status
        ));
    }
    output(
        args.json,
        text,
        json!({
            "topic": topic,
            "task": task,
            "ledger_entries": entries.len(),
            "eviction_threshold": policy.eviction_threshold,
            "clauses": rows,
        }),
    )
}

fn lint(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let task = args.take("task");
    let topic = args.take("topic");
    args.positionals([])?;
    let topic = topic_of(&session, task.as_deref(), topic)?;
    let ruleset = session.index.effective_ruleset(&topic, task.as_deref())?;
    let chain = session.index.rule_chain(&topic, task.as_deref())?;
    let edges = session.index.edges()?;
    let report = lint_contradictions(&ruleset, &chain, &edges);
    let errors = report.errors().count();
    let warnings = report.warnings().count();
    let mut text = vec![format!(
        "lint ({topic}): {errors} error(s), {warnings} warning(s)"
    )];
    for issue in &report.issues {
        let level = match issue.severity {
            LintSeverity::Error => "ERROR",
            LintSeverity::Warning => "WARN ",
        };
        text.push(format!(
            "  [{level}] {:?}: {}",
            issue.kind,
            line(&issue.message)
        ));
    }
    if report.has_errors() {
        return Err(MpwError::ContractViolation(format!(
            "contradiction lint found {errors} error(s): {}",
            report
                .errors()
                .map(|issue| issue.message.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        )));
    }
    output(
        args.json,
        text,
        json!({
            "topic": topic,
            "task": task,
            "errors": errors,
            "warnings": warnings,
            "issues": report.issues,
        }),
    )
}

fn propose(args: &mut Args) -> Result<String> {
    let mut session = Session::open(args)?;
    let task = args.require("task")?;
    let dispatch = DispatchId::new(args.require("dispatch")?);
    let reason = args.require("reason")?;
    let clause = args.take("clause");
    let [rule] = args.positionals(["rule"])?;
    let id = session
        .claims
        .propose_rule(&task, &dispatch, clause.as_deref(), &rule, &reason)?;
    output(
        args.json,
        vec![
            format!("proposal {id} recorded"),
            "It is not a rule: nothing changes until a maintainer writes and merges one."
                .to_owned(),
        ],
        json!({ "proposal_id": id, "task": task, "effective": false }),
    )
}

fn proposals(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let task = args.take("task");
    args.positionals([])?;
    let proposals = session.claims.rule_proposals(task.as_deref())?;
    let mut text = vec![format!(
        "proposals ({}), none is in effect",
        proposals.len()
    )];
    for proposal in &proposals {
        text.push(format!(
            "{}  {}  {}  by {}",
            proposal.id,
            line(proposal.clause.as_deref().unwrap_or("new clause")),
            proposal.task,
            line(&proposal.proposed_by)
        ));
        text.push(block(&proposal.rule));
        text.push("  why:".to_owned());
        text.push(block(&proposal.reason));
    }
    let values: Vec<Value> = proposals
        .iter()
        .map(|proposal| {
            json!({
                "id": proposal.id,
                "task": proposal.task,
                "proposed_by": proposal.proposed_by,
                "clause": proposal.clause,
                "rule": proposal.rule,
                "reason": proposal.reason,
                "ruleset_hash": proposal.ruleset_hash,
                "proposed_at_ms": proposal.proposed_at_ms,
            })
        })
        .collect();
    output(args.json, text, json!({ "proposals": values }))
}
