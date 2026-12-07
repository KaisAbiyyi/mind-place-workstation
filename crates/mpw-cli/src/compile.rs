//! `mpw context compile`: rules and a task, compiled into the files an agent reads.

use crate::args::{usage, Args};
use crate::context::Session;
use crate::render::{line, output};
use crate::task::live_task;
use mpw_core::compiler::{
    compile_with_utility, CompileOptions, Compiled, GeneratedFile, Role, Target,
};
use mpw_core::ledger;
use mpw_core::materialize::{collect_assets, materialize};
use mpw_core::skills::{effective_task_skills, verify_installed_skill};
use mpw_core::utility::{score_clause_utilities, UtilityPolicy};
use mpw_core::{MpwError, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const HELP: &str = "\
USAGE: mpw context compile [--task <task>] [--role <role>] [--target <target>]
                           [--budget <tokens>] [--eviction-threshold <0..1>]
                           [--out <worktree>] [--print] [--project <dir>] [--json]

  --role                implementor (default), reviewer, planner, or all
  --target              claude (default), codex, or all
  --task                required unless the role is planner
  --budget              injected tokens; defaults to 2000, 3000 and 4000 per role
  --eviction-threshold  evict non-pinned clauses scoring below this threshold (0.0..1.0)
  --out                 write the files into this task worktree (not the main checkout);
                        the skills and MCP servers the task asks for are copied too
  --print               also print the compiled text

Without --out nothing is written; the output shows the measured size per role.";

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
        "compile" => compile_command(&mut args),
        other => Err(usage(format!(
            "unknown context command '{other}'; run `mpw context --help`"
        ))),
    }
}

fn pick<T: Copy>(
    value: Option<String>,
    all: &[T],
    parse: fn(&str) -> Option<T>,
    default: T,
    what: &str,
) -> Result<Vec<T>> {
    match value.as_deref() {
        None => Ok(vec![default]),
        Some("all") => Ok(all.to_vec()),
        Some(name) => parse(name)
            .map(|item| vec![item])
            .ok_or_else(|| usage(format!("unknown {what} '{name}'"))),
    }
}

fn compile_command(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    let roles = pick(
        args.take("role"),
        &Role::ALL,
        Role::parse,
        Role::Implementor,
        "role",
    )?;
    let targets = pick(
        args.take("target"),
        &Target::ALL,
        Target::parse,
        Target::Claude,
        "target",
    )?;
    let budget = args.take_number("budget")?.map(|value| value as usize);
    let threshold = args
        .take("eviction-threshold")
        .map(|raw| {
            raw.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
                .ok_or_else(|| usage("--eviction-threshold must be a number in 0.0..=1.0"))
        })
        .transpose()?;
    let out = args.take("out");
    let task = args.take("task");
    let print = args.print;
    args.positionals([])?;
    if out.is_some() && roles.len() > 1 {
        return Err(usage("--out writes one role; pass --role <role>"));
    }

    let task_node = match &task {
        Some(key) => Some(live_task(&session, key)?),
        None => None,
    };
    if task_node.is_none() && roles.iter().any(|role| *role != Role::Planner) {
        return Err(usage("--task is required unless the role is planner"));
    }
    let project = match &task_node {
        Some(node) => node.project.clone(),
        None => only_project(&session)?,
    };
    let ruleset = session.index.effective_ruleset(&project, task.as_deref())?;
    let edges = session.index.edges()?;
    let ledger_entries = load_ledger_entries(&session.root)?;
    let utilities = if !ledger_entries.is_empty() || threshold.is_some() {
        let mut policy = UtilityPolicy::default();
        if let Some(value) = threshold {
            policy.eviction_threshold = value;
        }
        score_clause_utilities(&ruleset, &ledger_entries, &[], &policy)?
    } else {
        BTreeMap::new()
    };

    let mut results: Vec<Compiled> = Vec::new();
    for role in &roles {
        for target in &targets {
            results.push(compile_with_utility(
                &ruleset,
                task_node.as_ref(),
                &edges,
                CompileOptions {
                    role: *role,
                    target: *target,
                    budget_tokens: budget,
                },
                &utilities,
            )?);
        }
    }

    let mut text = Vec::new();
    for compiled in &results {
        let report = &compiled.report;
        let mut why: BTreeMap<&str, usize> = BTreeMap::new();
        for omitted in &report.omitted {
            *why.entry(omitted.reason).or_default() += 1;
        }
        let left_out = if why.is_empty() {
            String::new()
        } else {
            let parts: Vec<String> = why.iter().map(|(why, n)| format!("{n} {why}")).collect();
            format!(", left out: {}", parts.join(", "))
        };
        text.push(format!(
            "{} ({}): {}/{} tokens (at start {}), {} rules{left_out}",
            report.role.as_str(),
            report.target.as_str(),
            report.tokens,
            report.budget_tokens,
            report.always_tokens,
            report.included.len(),
        ));
    }

    let mut written = Value::Null;
    if let Some(out) = out {
        let dir = PathBuf::from(&out);
        let dir = dir
            .canonicalize()
            .map_err(|err| usage(format!("--out {out}: {err}")))?;
        if root_of(&session.root) == dir {
            return Err(usage(
                "--out is the main checkout; write into a task worktree instead",
            ));
        }
        let mut files: Vec<GeneratedFile> = Vec::new();
        for compiled in &results {
            files.extend(compiled.files.iter().cloned());
            let claude = compiled.report.target == Target::Claude;
            let active_skills = match task.as_deref() {
                Some(task_key) => {
                    let skills = effective_task_skills(&session.root, task_key, &compiled.skills)?;
                    for name in &skills {
                        verify_installed_skill(&session.root, name)?;
                    }
                    skills
                }
                None => compiled.skills.clone(),
            };
            files.extend(collect_assets(
                &session.root,
                claude,
                &active_skills,
                &compiled.mcp,
            )?);
        }
        let report = materialize(&dir, &files)?;
        text.push(format!(
            "wrote {} file(s), {} unchanged, {} removed in {}",
            report.written.len(),
            report.unchanged.len(),
            report.removed.len(),
            line(&out)
        ));
        for path in &report.kept_edited {
            text.push(format!("kept (edited since it was generated): {path}"));
        }
        written = json!({
            "written": report.written,
            "unchanged": report.unchanged,
            "removed": report.removed,
            "kept_edited": report.kept_edited,
        });
    }
    if print {
        for compiled in &results {
            for file in &compiled.files {
                text.push(format!("--- {}", file.path));
                text.push(String::from_utf8_lossy(&file.content).trim_end().to_owned());
            }
        }
    }

    let value = json!({
        "contexts": results.iter().map(context_json).collect::<Vec<_>>(),
        "materialized": written,
    });
    output(args.json, text, value)
}

fn load_ledger_entries(root: &std::path::Path) -> Result<Vec<ledger::Entry>> {
    if !root.join(".mindplace/runtime/ledger.sqlite3").is_file() {
        return Ok(Vec::new());
    }
    ledger::Store::open_project(root)?.list(10_000, None)
}

fn only_project(session: &Session) -> Result<String> {
    let mut projects = session.index.projects()?;
    match (projects.pop(), projects.is_empty()) {
        (Some(project), true) => Ok(project.id),
        _ => Err(MpwError::InvalidInput(
            "the project has several topics; pass --task".into(),
        )),
    }
}

fn root_of(root: &std::path::Path) -> PathBuf {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

fn context_json(compiled: &Compiled) -> Value {
    let report = &compiled.report;
    json!({
        "role": report.role.as_str(),
        "target": report.target.as_str(),
        "budget_tokens": report.budget_tokens,
        "tokens": report.tokens,
        "always_tokens": report.always_tokens,
        "bytes": report.bytes,
        "ruleset_hash": report.ruleset_hash,
        "included": report.included,
        "omitted": report.omitted.iter().map(|omitted| json!({
            "clause": omitted.clause,
            "key": omitted.key,
            "reason": omitted.reason,
        })).collect::<Vec<_>>(),
        "skills": compiled.skills,
        "mcp": compiled.mcp,
        "files": compiled.files.iter().map(|file| json!({
            "path": file.path,
            "content": String::from_utf8_lossy(&file.content),
        })).collect::<Vec<_>>(),
    })
}
