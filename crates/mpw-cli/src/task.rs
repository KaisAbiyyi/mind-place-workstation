//! `mpw task` and `mpw ask`: the worker contract on the command line.
//!
//! The dispatch id is printed only by `claim`. No other command shows it, so one session
//! does not pick up another's by accident.

use crate::args::{usage, Args};
use crate::context::Session;
use crate::render::{block, line, minutes_left, output};
use crate::rule::{rule_json, rule_line};
use mpw_core::claims::{Clock, DispatchId, SystemClock, TaskState};
use mpw_core::lanes::{self, Lane, TaskNode, DEFAULT_PAGE_SIZE};
use mpw_core::projection::{project_of, Node};
use mpw_core::record::NodeKind;
use mpw_core::status::Transition;
use mpw_core::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Without a hook that heartbeats, only the worker's own commands renew the lease, so the
/// CLI default is longer than the engine's.
const DEFAULT_LEASE_MINUTES: u64 = 60;
const MAX_LEASE_MINUTES: u64 = 24 * 60;
const OWNER_ENV: &str = "MPW_OWNER";
const SHOWN_CHECKPOINTS: usize = 3;

pub const HELP: &str = "\
USAGE: mpw task <COMMAND> [--project <dir>] [--json]

  list [--topic <topic>] [--lane now|up-next|done] [--offset <n>] [--limit <n>]
  show <task>
  claim <task> --owner <identity> [--lease-minutes <n>]     (or set MPW_OWNER)
  checkpoint <task> <note> --dispatch <id>
  done <task> --dispatch <id> --summary <text>
  ask <task> <question> --dispatch <id>                     (also: mpw ask ...)
  answer <question-id> <answer> --by <name>                 (for people)

Run `mpw guide` for the worker contract.";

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
        "list" => list(&mut args),
        "show" => show(&mut args),
        "claim" => claim(&mut args),
        "checkpoint" => checkpoint(&mut args),
        "done" => done(&mut args),
        "ask" => ask(&mut args),
        "answer" => answer(&mut args),
        other => Err(usage(format!(
            "unknown task command '{other}'; run `mpw task --help`"
        ))),
    }
}

fn list(args: &mut Args) -> Result<String> {
    let mut session = Session::open(args)?;
    let topic = args.take("topic");
    let lane = args.take("lane");
    let offset = args.take_number("offset")?;
    let limit = args.take_number("limit")?;
    args.positionals([])?;
    let shown: Vec<(&str, Lane)> = match lane.as_deref() {
        None if offset.is_some() => return Err(usage("--offset needs --lane")),
        None => vec![("now", Lane::Now), ("up-next", Lane::UpNext)],
        Some("now") => vec![("now", Lane::Now)],
        Some("up-next") => vec![("up-next", Lane::UpNext)],
        Some("done") => vec![("done", Lane::LastDone)],
        Some(other) => return Err(usage(format!("unknown lane '{other}'"))),
    };

    session.claims.expire_leases()?;
    let (lanes, ignored, tasks) = match &topic {
        Some(topic) => {
            if !session.index.projects()?.iter().any(|p| &p.id == topic) {
                return Err(usage(format!("no topic '{topic}'")));
            }
            let (lanes, ignored) = session.claims.lanes(&session.index, topic)?;
            let (tasks, _) = session.claims.board_tasks(&session.index)?;
            (lanes, ignored, tasks)
        }
        None => {
            let (tasks, ignored) = session.claims.board_tasks(&session.index)?;
            (lanes::compute(&tasks), ignored, tasks)
        }
    };
    let by_key: BTreeMap<&str, &TaskNode> =
        tasks.iter().map(|task| (task.key.as_str(), task)).collect();
    let questions = session.claims.open_question_counts()?;

    let mut text = Vec::new();
    let mut lane_values = serde_json::Map::new();
    for (name, lane) in shown {
        let page = lanes.page(
            lane,
            offset.unwrap_or(0) as usize,
            limit.unwrap_or(DEFAULT_PAGE_SIZE as u64) as usize,
        );
        text.push(format!("{name} ({})", page.total));
        let mut values = Vec::new();
        for task in page.keys.iter().filter_map(|key| by_key.get(key.as_str())) {
            let open = questions.get(&task.key).copied().unwrap_or(0);
            let marker = if open > 0 {
                format!("  [{open} open question(s)]")
            } else {
                String::new()
            };
            text.push(format!(
                "  {}  {}  {}{marker}",
                task.key,
                task.status.as_str(),
                line(&task.title)
            ));
            values.push(json!({
                "key": task.key,
                "title": task.title,
                "status": task.status.as_str(),
                "importance": task.importance,
                "depends_on": task.depends_on,
                "open_questions": open,
            }));
        }
        if page.has_more {
            let next = page.offset + page.keys.len();
            text.push(format!("  ... more: --lane {name} --offset {next}"));
        }
        lane_values.insert(
            name.to_owned(),
            json!({
                "total": page.total,
                "offset": page.offset,
                "has_more": page.has_more,
                "tasks": values,
            }),
        );
    }
    if !ignored.is_empty() {
        text.push(format!("ignored (no valid status): {}", ignored.join(", ")));
    }
    output(
        args.json,
        text,
        json!({ "lanes": lane_values, "ignored": ignored }),
    )
}

/// The node of a task key. Fails for unknown keys, other kinds and retired tasks.
pub fn live_task(session: &Session, key: &str) -> Result<Node> {
    match session.index.node(key)? {
        Some(node) if node.kind == NodeKind::Task && !node.retired => Ok(node),
        _ => Err(usage(format!("{key:?} is not a live task"))),
    }
}

fn claim(args: &mut Args) -> Result<String> {
    let mut session = Session::open(args)?;
    let owner = args
        .take("owner")
        .or_else(|| std::env::var(OWNER_ENV).ok())
        .filter(|owner| !owner.trim().is_empty())
        .ok_or_else(|| usage(format!("--owner (or {OWNER_ENV}) is required")))?;
    let minutes = args
        .take_number("lease-minutes")?
        .unwrap_or(DEFAULT_LEASE_MINUTES);
    if !(1..=MAX_LEASE_MINUTES).contains(&minutes) {
        return Err(usage(format!(
            "--lease-minutes must be 1..={MAX_LEASE_MINUTES}"
        )));
    }
    let [task] = args.positionals(["task"])?;

    // Read the brief first: once claimed, the dispatch id must reach the caller.
    let node = live_task(&session, &task)?;
    let ruleset = session
        .index
        .effective_ruleset(&node.project, Some(&task))?;
    let claim = session
        .claims
        .claim(&session.index, &task, &owner, minutes as i64 * 60_000)?;

    let mut text = vec![
        format!("claimed {task}"),
        format!("dispatch: {}", claim.dispatch),
        format!("lease: {minutes} min, renewed by checkpoint, ask and rule propose"),
        format!("title: {}", line(&node.title)),
        "summary:".to_owned(),
        block(&node.summary),
    ];
    if let Some(body) = &node.body {
        text.push("details:".to_owned());
        text.push(block(body));
    }
    text.push(format!(
        "rules ({}, pinned {}):",
        ruleset.rules.len(),
        claim.ruleset_hash
    ));
    text.extend(ruleset.rules.iter().map(rule_line));
    let project = session
        .project_flag
        .as_ref()
        .map_or_else(String::new, |dir| format!(" --project \"{}\"", line(dir)));
    let dispatch = &claim.dispatch;
    text.push("next:".to_owned());
    text.push(format!(
        "  mpw task checkpoint {task} --dispatch {dispatch}{project} \"<progress>\""
    ));
    text.push(format!(
        "  mpw task done {task} --dispatch {dispatch}{project} --summary \"<result>\""
    ));
    output(
        args.json,
        text,
        json!({
            "task": task,
            "owner": claim.owner,
            "dispatch": claim.dispatch.as_str(),
            "fence": claim.fence,
            "lease_minutes": minutes,
            "lease_expires_at_ms": claim.lease_expires_at_ms,
            "brief": {
                "title": node.title,
                "summary": node.summary,
                "body": node.body,
                "ruleset_hash": claim.ruleset_hash,
                "rules": ruleset.rules.iter().map(rule_json).collect::<Vec<_>>(),
            },
        }),
    )
}

fn show(args: &mut Args) -> Result<String> {
    let mut session = Session::open(args)?;
    let [task] = args.positionals(["task"])?;
    session.claims.expire_leases()?;
    let node = live_task(&session, &task)?;
    let (board, _) = session.claims.board_tasks(&session.index)?;
    let entry = board.iter().find(|entry| entry.key == task);
    let status = entry.map(|entry| entry.status.as_str());
    let prerequisites: Vec<(String, Option<&str>)> = entry
        .map(|entry| entry.depends_on.clone())
        .unwrap_or_default()
        .into_iter()
        .map(|key| {
            let status = board
                .iter()
                .find(|other| other.key == key)
                .map(|other| other.status.as_str());
            (key, status)
        })
        .collect();

    let state = session.claims.state(&task)?;
    let held = match state.as_ref().and_then(|state| state.dispatch.as_ref()) {
        Some(dispatch) => session.claims.dispatch(dispatch)?,
        None => None,
    };
    let current_hash = session
        .index
        .effective_ruleset(project_of(&task), Some(&task))?
        .hash;
    let events = session.claims.events(&task)?;
    let latest = |transition: Transition| {
        events
            .iter()
            .rev()
            .find(|event| event.transition == transition)
    };
    let checkpoints = session.claims.checkpoints(&task)?;
    let questions = session.claims.questions(&task)?;
    let proposals = session.claims.rule_proposals(Some(&task))?;

    let mut text = vec![
        format!("{task}  {}", status.unwrap_or("no valid status")),
        format!("title: {}", line(&node.title)),
        "summary:".to_owned(),
        block(&node.summary),
    ];
    if let Some(body) = &node.body {
        text.push("details:".to_owned());
        text.push(block(body));
    }
    for (key, status) in &prerequisites {
        text.push(format!(
            "depends on: {key}  {}",
            status.unwrap_or("retired")
        ));
    }
    if let Some(held) = &held {
        let lease = state
            .as_ref()
            .and_then(|state| state.lease_expires_at_ms)
            .map_or_else(
                || "no lease".to_owned(),
                |at| {
                    format!(
                        "lease ends in {} min",
                        minutes_left(at, SystemClock.now_ms())
                    )
                },
            );
        text.push(format!(
            "held by: {} (fence {}, {lease})",
            line(&held.owner),
            held.fence
        ));
        if held.ruleset_hash != current_hash {
            text.push(format!(
                "note: rules changed since the claim; review against {}",
                held.ruleset_hash
            ));
        }
    }
    // The notes a worker needs: its own report, review feedback and why it was reclaimed.
    for (label, transition) in [
        ("last done report", Transition::SubmitForReview),
        ("last review feedback", Transition::Rework),
        ("last block reason", Transition::Block),
        ("last reclaim", Transition::Expire),
    ] {
        if let Some(note) = latest(transition).and_then(|event| event.note.as_deref()) {
            text.push(format!("{label}:"));
            text.push(block(note));
        }
    }
    let skipped = checkpoints.len().saturating_sub(SHOWN_CHECKPOINTS);
    if !checkpoints.is_empty() {
        text.push(format!("checkpoints ({}):", checkpoints.len()));
        for checkpoint in &checkpoints[skipped..] {
            text.push(block(&checkpoint.note));
        }
    }
    for question in &questions {
        text.push(format!("question {}:", question.id));
        text.push(block(&question.question));
        match &question.answer {
            Some(answer) => {
                text.push(format!("answer from {}:", line(&answer.answered_by)));
                text.push(block(&answer.text));
            }
            None => text.push("  (not answered yet)".to_owned()),
        }
    }
    if !proposals.is_empty() {
        text.push(format!(
            "rule proposals: {} (see `mpw rule proposals`)",
            proposals.len()
        ));
    }

    let events: Vec<Value> = events
        .iter()
        .map(|event| {
            json!({
                "transition": event.transition.as_str(),
                "from": event.from.as_str(),
                "to": event.to.as_str(),
                "actor": event.actor,
                "note": event.note,
                "at_ms": event.at_ms,
            })
        })
        .collect();
    let claim = held.as_ref().map(|held| {
        json!({
            "owner": held.owner,
            "fence": held.fence,
            "claimed_at_ms": held.claimed_at_ms,
            "heartbeat_at_ms": held.heartbeat_at_ms,
            "lease_expires_at_ms": state.as_ref().and_then(|s| s.lease_expires_at_ms),
            "pinned_ruleset_hash": held.ruleset_hash,
        })
    });
    output(
        args.json,
        text,
        json!({
            "task": task,
            "status": status,
            "title": node.title,
            "summary": node.summary,
            "body": node.body,
            "depends_on": prerequisites
                .iter()
                .map(|(key, status)| json!({ "key": key, "status": status }))
                .collect::<Vec<_>>(),
            "claim": claim,
            "current_ruleset_hash": current_hash,
            "events": events,
            "checkpoints": checkpoints
                .iter()
                .map(|c| json!({ "note": c.note, "at_ms": c.at_ms }))
                .collect::<Vec<_>>(),
            "questions": questions
                .iter()
                .map(|q| json!({
                    "id": q.id,
                    "asked_by": q.asked_by,
                    "question": q.question,
                    "asked_at_ms": q.asked_at_ms,
                    "answer": q.answer.as_ref().map(|a| json!({
                        "text": a.text,
                        "answered_by": a.answered_by,
                        "answered_at_ms": a.answered_at_ms,
                    })),
                }))
                .collect::<Vec<_>>(),
            "rule_proposals": proposals.len(),
        }),
    )
}

fn lease_text(state: &TaskState) -> String {
    state.lease_expires_at_ms.map_or_else(String::new, |at| {
        format!(
            ", lease ends in {} min",
            minutes_left(at, SystemClock.now_ms())
        )
    })
}

fn checkpoint(args: &mut Args) -> Result<String> {
    let mut session = Session::open(args)?;
    let dispatch = DispatchId::new(args.require("dispatch")?);
    let [task, note] = args.positionals(["task", "note"])?;
    let state = session.claims.checkpoint(&task, &dispatch, &note)?;
    output(
        args.json,
        vec![format!(
            "checkpoint saved: {task} is {}{}",
            state.status.as_str(),
            lease_text(&state)
        )],
        json!({
            "task": task,
            "status": state.status.as_str(),
            "lease_expires_at_ms": state.lease_expires_at_ms,
        }),
    )
}

fn done(args: &mut Args) -> Result<String> {
    let mut session = Session::open(args)?;
    let dispatch = DispatchId::new(args.require("dispatch")?);
    let summary = args.require("summary")?;
    let [task] = args.positionals(["task"])?;
    let state = session.claims.report_done(&task, &dispatch, &summary)?;
    let open = session
        .claims
        .open_question_counts()?
        .get(&task)
        .copied()
        .unwrap_or(0);
    let mut text = vec![
        format!("done reported: {task} is in review"),
        "Stop here. Someone else reviews and merges; do not review your own work.".to_owned(),
    ];
    if open > 0 {
        text.push(format!("note: {open} question(s) are still unanswered"));
    }
    output(
        args.json,
        text,
        json!({ "task": task, "status": state.status.as_str(), "open_questions": open }),
    )
}

pub fn ask(args: &mut Args) -> Result<String> {
    let mut session = Session::open(args)?;
    let dispatch = DispatchId::new(args.require("dispatch")?);
    let [task, question] = args.positionals(["task", "question"])?;
    let id = session.claims.ask(&task, &dispatch, &question)?;
    output(
        args.json,
        vec![
            format!("question {id} recorded for {task}"),
            format!("The answer appears in `mpw task show {task}`."),
        ],
        json!({ "task": task, "question_id": id }),
    )
}

fn answer(args: &mut Args) -> Result<String> {
    let mut session = Session::open(args)?;
    let by = args.require("by")?;
    let [id, answer] = args.positionals(["question-id", "answer"])?;
    let id: u64 = id
        .parse()
        .map_err(|_| usage("<question-id> must be a number"))?;
    let question = session.claims.answer(id, &by, &answer)?;
    output(
        args.json,
        vec![format!("question {id} on {} answered", question.task)],
        json!({ "question_id": id, "task": question.task }),
    )
}
