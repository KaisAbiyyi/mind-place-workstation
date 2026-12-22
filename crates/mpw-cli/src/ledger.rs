use crate::args::{usage, Args};
use crate::context;
use crate::render::line;
use mpw_core::claims::{Clock, DispatchId, SystemClock};
use mpw_core::ledger::{self, Config, Entry, Provider, ReviewMetrics, Store};
use mpw_core::{ClaimStore, MpwError, Result};
use serde_json::json;
use std::fs::File;
use std::path::Path;

const LEDGER_HELP: &str = "mpw ledger list [--source <id>] [--limit <count>] [--json]
mpw ledger show <dispatch> [--json]
mpw ledger stats [--source <id>] [--json]
mpw ledger ingest <dispatch> --file <output> [--provider <claude|codex|agy>]
  [--source <id>] [--model <id>] [--role <role>] [--context-hash <sha256>]
  [--review <json-file>] [--json]
All commands accept --project <dir>.
";

const PACE_HELP: &str = "mpw pace status [--source <id>] [--json]
mpw pace override <source> --by <actor> --reason <text> [--json]
Both commands accept --project <dir>. Pace is advisory.
";

pub(crate) fn run(group: &str, items: &[String]) -> Result<String> {
    let help = if group == "pace" {
        PACE_HELP
    } else {
        LEDGER_HELP
    };
    let Some((command, rest)) = items.split_first() else {
        return Ok(help.into());
    };
    let mut args = Args::parse(rest)?;
    if args.help || matches!(command.as_str(), "--help" | "-h" | "help") {
        return Ok(help.into());
    }
    let project = args
        .take("project")
        .or_else(|| std::env::var("MPW_PROJECT").ok().filter(|s| !s.is_empty()));
    let current = std::env::current_dir().map_err(io_error)?;
    let root = context::locate(project.as_deref().map(Path::new), &current)?;
    let db = Store::open_project(&root)?;
    let source = args.take("source");
    let json = args.json;
    match (group, command.as_str()) {
        ("ledger", "show") => {
            let [id] = args.positionals(["dispatch"])?;
            let mut row = db
                .show(&id)?
                .ok_or_else(|| usage("no ledger record for this dispatch"))?;
            refresh_rework(&root, &mut row)?;
            output(&row, json, summary(&row))
        }
        ("ledger", "list") => {
            let limit = args.take_number("limit")?.unwrap_or(20).clamp(1, 200) as usize;
            args.positionals([])?;
            let mut rows = db.list(limit, source.as_deref())?;
            for row in &mut rows {
                refresh_rework(&root, row)?;
            }
            let text = if rows.is_empty() {
                "No dispatches.".into()
            } else {
                rows.iter().map(summary).collect::<Vec<_>>().join("\n")
            };
            output(&rows, json, text)
        }
        ("ledger", "stats") => {
            args.positionals([])?;
            let stats = db.stats(source.as_deref())?;
            let text = format!("{} dispatches, {} missing usage, {} turns, {} input / {} cached / {} output tokens, USD {:.6} across {} priced dispatches",
                stats.dispatches, stats.missing_usage, stats.turns, stats.tokens.input_tokens, stats.tokens.cached_tokens,
                stats.tokens.output_tokens, stats.known_cost_usd, stats.priced_dispatches);
            output(&stats, json, text)
        }
        ("ledger", "ingest") => ingest(&root, &db, &mut args, source),
        ("pace", "status") => {
            args.positionals([])?;
            let mut rows = db.pace(&Config::load(&root)?, SystemClock.now_ms())?;
            rows.retain(|row| source.as_ref().is_none_or(|name| &row.source == name));
            let text = if rows.is_empty() {
                "No matching pace sources configured.".into()
            } else {
                rows.iter()
                    .map(|row| {
                        let safe = row
                            .safe_daily_pace
                            .map_or_else(|| "reset due".into(), |v| format!("{v:.3}/day"));
                        format!(
                            "{} {} — burn {:.3}/day, safe {safe}, {:.2} days left",
                            line(&row.source),
                            row.level,
                            row.daily_burn,
                            row.days_until_reset
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            output(&rows, json, text)
        }
        ("pace", "override") => {
            let actor = args.require("by")?;
            let reason = args.require("reason")?;
            let [source] = args.positionals(["source"])?;
            let now = SystemClock.now_ms();
            let pace = db
                .pace(&Config::load(&root)?, now)?
                .into_iter()
                .find(|row| row.source == source)
                .ok_or_else(|| usage("no quota configured for this source"))?;
            let id = db.record_override(&pace, &actor, &reason, now)?;
            output(
                &json!({"id": id, "source": source, "actor": actor, "reason": reason, "at_ms": now}),
                json,
                format!("Pace override recorded for {} (#{id}).", line(&source)),
            )
        }
        _ => Err(usage(format!("unknown {group} command"))),
    }
}

fn ingest(root: &Path, db: &Store, args: &mut Args, source: Option<String>) -> Result<String> {
    let provider = args
        .take("provider")
        .map(|input| {
            serde_json::from_value::<Provider>(json!(input))
                .map_err(|_| usage("unknown ledger provider"))
        })
        .transpose()?;
    let file = args.require("file")?;
    let model = args.take("model");
    let role = args.take("role");
    let context_hash = args.take("context-hash");
    let review: Option<ReviewMetrics> = args
        .take("review")
        .map(|path| serde_json::from_reader(File::open(path).map_err(io_error)?).map_err(io_error))
        .transpose()?;
    let [id] = args.positionals(["dispatch"])?;
    let claims = ClaimStore::open_project(root)?;
    let dispatch = claims
        .dispatch(&DispatchId::new(&id))?
        .ok_or_else(|| usage("unknown worker dispatch"))?;
    let previous = db.show(&id)?;
    let provider = provider
        .or_else(|| previous.as_ref().map(|row| row.provider))
        .ok_or_else(|| usage("--provider is required for the first ingestion"))?;
    let mut usage = ledger::parse(provider, File::open(file).map_err(io_error)?);
    if let Some(model) = model {
        usage.model = Some(model);
    }
    let started_at_ms = previous
        .as_ref()
        .map_or(dispatch.claimed_at_ms, |row| row.started_at_ms);
    let finished_at_ms = previous
        .as_ref()
        .map_or_else(
            || {
                dispatch
                    .ended_at_ms
                    .or_else(|| {
                        usage
                            .duration_ms
                            .and_then(|ms| i64::try_from(ms).ok())
                            .and_then(|ms| started_at_ms.checked_add(ms))
                    })
                    .unwrap_or_else(|| SystemClock.now_ms())
            },
            |row| row.finished_at_ms,
        )
        .max(started_at_ms);
    let estimated_cost_usd = Config::load(root)?.cost(provider, &usage);
    let mut entry = Entry {
        dispatch_id: id,
        task_id: dispatch.task,
        provider,
        source: source
            .or_else(|| previous.as_ref().map(|row| row.source.clone()))
            .unwrap_or_else(|| provider.as_str().into()),
        role: role
            .or_else(|| previous.as_ref().map(|row| row.role.clone()))
            .unwrap_or_else(|| "implementor".into()),
        started_at_ms,
        finished_at_ms,
        duration_ms: finished_at_ms.saturating_sub(started_at_ms) as u64,
        context_hash: context_hash
            .or_else(|| previous.as_ref().and_then(|row| row.context_hash.clone())),
        usage,
        estimated_cost_usd,
        mode: previous.as_ref().and_then(|row| row.mode.clone()),
        place: previous.as_ref().and_then(|row| row.place.clone()),
        profile: previous.as_ref().and_then(|row| row.profile.clone()),
        review: review
            .or_else(|| previous.map(|row| row.review))
            .unwrap_or_default(),
    };
    refresh_rework(root, &mut entry)?;
    db.ingest(&entry, true)?;
    output(&entry, args.json, summary(&entry))
}

fn refresh_rework(root: &Path, row: &mut Entry) -> Result<()> {
    let count = ClaimStore::open_project(root)?
        .events(&row.task_id)?
        .into_iter()
        .filter(|event| {
            event.transition == mpw_core::status::Transition::Rework
                && event
                    .dispatch
                    .as_ref()
                    .is_some_and(|dispatch| dispatch.as_str() == row.dispatch_id)
        })
        .count() as u32;
    row.review.rework_count = row.review.rework_count.max(count);
    Ok(())
}

fn summary(row: &Entry) -> String {
    let tokens = row.usage.tokens.map_or_else(
        || "usage unavailable".into(),
        |tokens| {
            format!(
                "{} input / {} cached / {} output",
                tokens.input_tokens, tokens.cached_tokens, tokens.output_tokens
            )
        },
    );
    format!(
        "{} {} [{}] — {tokens}, {} turn(s), {} ms",
        line(&row.dispatch_id),
        line(&row.task_id),
        line(&row.source),
        row.usage.turns,
        row.duration_ms
    )
}

fn output(value: &impl serde::Serialize, json: bool, text: String) -> Result<String> {
    if json {
        serde_json::to_string_pretty(value).map_err(io_error)
    } else {
        Ok(text)
    }
}

fn io_error(error: impl std::fmt::Display) -> MpwError {
    MpwError::Unavailable(error.to_string())
}
