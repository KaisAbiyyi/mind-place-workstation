//! `mpw skill`: registry fetch, skills.lock commit pinning, diff preview, per-task activation,
//! agent worktree sync, and skill recommendations (`MPW-WP15`).

use crate::args::{usage, Args};
use crate::context::Session;
use crate::render::{line, output};
use crate::task::live_task;
use mpw_core::llm::{CliProvider, HeadlessCliLlmClient};
use mpw_core::skills::{
    activate_skill_for_task, deactivate_skill_for_task, effective_task_skills,
    install_or_update_skill, preview_skill_diff, recommend_skills_heuristic,
    recommend_skills_with_llm, set_skill_trust, sync_task_skills_to_worktree,
    verify_installed_skill, DiffKind, RegistryIndex, SkillAgent, SkillsLock, TaskSkillMap,
    TrustLabel,
};
use mpw_core::Result;
use serde_json::json;
use std::path::PathBuf;

pub const HELP: &str = "\
USAGE: mpw skill <COMMAND> [--project <dir>] [--json]

  search [<query>] --registry <url-or-file> [--trusted-only]
      Search skills in a free/open registry index
  diff <name> --registry <url-or-file>
      Preview unified diff and commit/trust changes before install or update
  install <name> --registry <url-or-file> [--apply]
      Preview diff (default) or install into .mindplace/skills/ and pin in skills.lock (--apply)
  update <name> --registry <url-or-file> [--apply]
      Preview diff (default) or update pinned skill in .mindplace/skills/ and skills.lock (--apply)
  trust <name> [--untrust]
      Mark an installed skill as trusted (or community with --untrust) in skills.lock
  list [--task <task>]
      List installed project skills, commit pins, trust labels, and per-task activation
  activate <name> --task <task>
      Activate an installed skill for a specific task only
  deactivate <name> --task <task>
      Deactivate a skill for a specific task
  sync --task <task> --out <worktree> [--target <claude|codex|agy|all>]
      Materialize only the task's active skills into its worktree agent skill folder(s)
  recommend <task> [--registry <url-or-file>] [--provider <claude|codex|agy>] [--model <id>]
      Recommend relevant skills for a task with reasons";

const FLAGS: &[&str] = &["apply", "trusted-only", "untrust"];

pub fn run(items: &[String]) -> Result<String> {
    let Some((command, rest)) = items.split_first() else {
        return Ok(HELP.to_owned());
    };
    if matches!(command.as_str(), "help" | "--help" | "-h") {
        return Ok(HELP.to_owned());
    }
    let mut args = Args::parse_with_flags(rest, FLAGS)?;
    if args.help {
        return Ok(HELP.to_owned());
    }
    match command.as_str() {
        "search" => search(&mut args),
        "diff" => diff(&mut args),
        "install" | "update" => install_or_update(command, &mut args),
        "trust" => trust(&mut args),
        "list" => list(&mut args),
        "activate" => activate(&mut args),
        "deactivate" => deactivate(&mut args),
        "sync" => sync(&mut args),
        "recommend" => recommend(&mut args),
        other => Err(usage(format!(
            "unknown skill command '{other}'; run `mpw skill --help`"
        ))),
    }
}

fn search(args: &mut Args) -> Result<String> {
    let source = args.require("registry")?;
    let trusted_only = args.take_flag("trusted-only");
    let query = args.optional_positional("query")?;
    let registry = RegistryIndex::fetch(&source)?;
    let hits = registry.search(query.as_deref(), trusted_only);
    let mut text = vec![format!(
        "registry {} ({} match(es))",
        line(&registry.registry),
        hits.len()
    )];
    for hit in &hits {
        text.push(format!(
            "  {}  [{}]  {}  {}",
            line(&hit.name),
            hit.trust_label.as_str(),
            &hit.commit[..8],
            line(&hit.description)
        ));
    }
    output(
        args.json,
        text,
        json!({
            "registry": registry.registry,
            "query": query,
            "trusted_only": trusted_only,
            "skills": hits,
        }),
    )
}

fn diff(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let source = args.require("registry")?;
    let [name] = args.positionals(["name"])?;
    let registry = RegistryIndex::fetch(&source)?;
    let (diff, _) = preview_skill_diff(&session.root, &registry, &name)?;
    let text = render_diff(&diff, false);
    output(args.json, text, json!({ "applied": false, "diff": diff }))
}

fn install_or_update(command: &str, args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let source = args.require("registry")?;
    let apply = args.take_flag("apply");
    let [name] = args.positionals(["name"])?;
    let registry = RegistryIndex::fetch(&source)?;
    if command == "update" {
        let lock = SkillsLock::load(&session.root)?;
        if !lock.skills.contains_key(&name) {
            return Err(usage(format!(
                "skill '{name}' is not installed; use `mpw skill install`"
            )));
        }
    }
    let diff = install_or_update_skill(&session.root, &registry, &name, apply)?;
    let text = render_diff(&diff, apply);
    output(args.json, text, json!({ "applied": apply, "diff": diff }))
}

fn render_diff(diff: &mpw_core::skills::SkillDiff, applied: bool) -> Vec<String> {
    let action = if diff.is_update { "update" } else { "install" };
    let mut text = vec![format!(
        "skill {} ({action}, trust={}, commit={} -> {})",
        line(&diff.name),
        diff.trust_label.as_str(),
        diff.previous_commit
            .as_deref()
            .map(|c| &c[..8.min(c.len())])
            .unwrap_or("none"),
        &diff.target_commit[..8.min(diff.target_commit.len())],
    )];
    for file in &diff.files {
        text.push(format!("  [{:?}] {}", file.kind, line(&file.path)));
        if file.kind != DiffKind::Unchanged && !file.unified_diff.is_empty() {
            text.push(file.unified_diff.trim_end().to_owned());
        }
    }
    if applied {
        text.push(format!(
            "applied: pinned {} in .mindplace/skills.lock",
            diff.target_sha256
        ));
    } else {
        text.push("preview only (nothing written); re-run with --apply to install".to_owned());
    }
    text
}

fn trust(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let untrust = args.take_flag("untrust");
    let [name] = args.positionals(["name"])?;
    let label = if untrust {
        TrustLabel::Community
    } else {
        TrustLabel::Trusted
    };
    let updated = set_skill_trust(&session.root, &name, label)?;
    output(
        args.json,
        vec![format!(
            "skill {} trust_label={}",
            line(&updated.name),
            updated.trust_label.as_str()
        )],
        json!({ "skill": updated }),
    )
}

fn list(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let task = args.take("task");
    args.positionals([])?;
    let lock = SkillsLock::load(&session.root)?;
    let map = TaskSkillMap::load(&session.root)?;
    let active_for_task = match &task {
        Some(task_key) => {
            let node = live_task(&session, task_key)?;
            let attr_skills = parse_task_attr_skills(&node);
            effective_task_skills(&session.root, task_key, &attr_skills)?
        }
        None => Vec::new(),
    };
    let mut rows = Vec::new();
    let mut text = vec![format!("installed skills ({})", lock.skills.len())];
    for entry in lock.skills.values() {
        let verified = verify_installed_skill(&session.root, &entry.name).is_ok();
        let active = active_for_task.iter().any(|s| s == &entry.name);
        let active_tasks: Vec<String> = map
            .tasks
            .iter()
            .filter(|(_, skills)| skills.iter().any(|s| s == &entry.name))
            .map(|(t, _)| t.clone())
            .collect();
        text.push(format!(
            "  {}  [{}]  {}  verified={}{}",
            line(&entry.name),
            entry.trust_label.as_str(),
            &entry.commit[..8.min(entry.commit.len())],
            verified,
            if task.is_some() {
                format!("  active={active}")
            } else {
                String::new()
            }
        ));
        rows.push(json!({
            "name": entry.name,
            "registry": entry.registry,
            "commit": entry.commit,
            "sha256": entry.sha256,
            "trusted": entry.trusted,
            "trust_label": entry.trust_label,
            "verified": verified,
            "active_for_task": active,
            "active_tasks": active_tasks,
        }));
    }
    output(
        args.json,
        text,
        json!({
            "task": task,
            "active_for_task": active_for_task,
            "skills": rows,
        }),
    )
}

fn activate(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let task = args.require("task")?;
    let [name] = args.positionals(["name"])?;
    let _ = live_task(&session, &task)?;
    let active = activate_skill_for_task(&session.root, &task, &name)?;
    output(
        args.json,
        vec![format!(
            "activated {} for {} (active: {})",
            line(&name),
            line(&task),
            active.join(", ")
        )],
        json!({ "task": task, "skill": name, "active": active }),
    )
}

fn deactivate(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let task = args.require("task")?;
    let [name] = args.positionals(["name"])?;
    let _ = live_task(&session, &task)?;
    let active = deactivate_skill_for_task(&session.root, &task, &name)?;
    output(
        args.json,
        vec![format!(
            "deactivated {} for {} (active: {})",
            line(&name),
            line(&task),
            if active.is_empty() {
                "none".to_owned()
            } else {
                active.join(", ")
            }
        )],
        json!({ "task": task, "skill": name, "active": active }),
    )
}

fn sync(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let task = args.require("task")?;
    let out = PathBuf::from(args.require("out")?);
    let target = args.take("target");
    args.positionals([])?;
    let agents = match target.as_deref() {
        None | Some("all") => SkillAgent::ALL.to_vec(),
        Some(raw) => vec![SkillAgent::parse(raw).ok_or_else(|| {
            usage(format!(
                "unknown target '{raw}'; expected claude, codex, agy, or all"
            ))
        })?],
    };
    let node = live_task(&session, &task)?;
    let attr_skills = parse_task_attr_skills(&node);
    let (active, written) =
        sync_task_skills_to_worktree(&session.root, &out, &task, &attr_skills, &agents)?;
    let text = vec![format!(
        "synced {} active skill(s) for {}: wrote {}, unchanged {}, removed {}",
        active.len(),
        line(&task),
        written.written.len(),
        written.unchanged.len(),
        written.removed.len()
    )];
    output(
        args.json,
        text,
        json!({
            "task": task,
            "active_skills": active,
            "written": written.written,
            "unchanged": written.unchanged,
            "removed": written.removed,
        }),
    )
}

fn recommend(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let registry_src = args.take("registry");
    let provider_raw = args.take("provider");
    let model = args.take("model");
    let limit = args.take_number("limit")?.map(|v| v as usize).unwrap_or(3);
    let [task] = args.positionals(["task"])?;
    let node = live_task(&session, &task)?;
    let installed = SkillsLock::load(&session.root)?;
    let registry = registry_src
        .as_deref()
        .map(RegistryIndex::fetch)
        .transpose()?;

    let report = match provider_raw {
        Some(raw) => {
            let provider = CliProvider::parse(&raw)
                .ok_or_else(|| usage("provider must be claude, codex, or agy"))?;
            let llm = HeadlessCliLlmClient::new(provider);
            recommend_skills_with_llm(
                &llm,
                &node,
                &installed,
                registry.as_ref(),
                model.as_deref(),
                limit,
            )?
        }
        None => recommend_skills_heuristic(&node, &installed, registry.as_ref(), limit),
    };
    let mut text = vec![format!(
        "recommendations for {} ({}, {} hit(s))",
        line(&report.task),
        report.method,
        report.recommendations.len()
    )];
    for rec in &report.recommendations {
        text.push(format!(
            "  {}  [{}, conf={:.2}, installed={}]  {}",
            line(&rec.name),
            rec.trust_label.as_str(),
            rec.confidence,
            rec.already_installed,
            line(&rec.reason)
        ));
    }
    output(args.json, text, serde_json::to_value(&report).unwrap())
}

fn parse_task_attr_skills(task: &mpw_core::projection::Node) -> Vec<String> {
    task.attrs
        .get("skills")
        .and_then(serde_json::Value::as_str)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}
