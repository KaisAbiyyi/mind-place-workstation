use crate::args::{usage, Args};
use crate::context;
use mpw_core::{MpwError, Result};
use mpw_daemon::client;
use mpw_daemon::runtime::{DispatchRequest, HookEvent, HookRequest};
use serde_json::Value;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const HELP: &str = "\
USAGE:
  mpw daemon serve --project <dir> [--bind <addr>] [--ui <dir>]
  mpw daemon dispatch <task> --owner <name> --runner <copy-prompt|claude|codex|agy> --checks <file> [--project <dir>]
    [--source <id>] [--lease-ms <milliseconds>]
  mpw daemon status [--project <dir>]
  mpw daemon stop <dispatch> [--project <dir>]
  mpw daemon hook <claude|codex> [--project <dir>] [--dispatch <id>]

Checks are a JSON array of {path, text?}. Paths are relative to the task worktree.
";
const MAX_INPUT: u64 = 64 * 1024;

pub fn run(items: &[String]) -> Result<String> {
    let Some((command, rest)) = items.split_first() else {
        return Ok(HELP.into());
    };
    if command == "serve" && !rest.iter().any(|flag| flag == "--help" || flag == "-h") {
        return mpw_daemon::http::serve_command(rest).map(|never| match never {});
    }
    let mut args = Args::parse(rest)?;
    if args.help || matches!(command.as_str(), "help" | "--help" | "-h") {
        return Ok(HELP.into());
    }
    let given = args.take("project").or_else(|| {
        std::env::var("MPW_PROJECT")
            .ok()
            .filter(|value| !value.is_empty())
    });
    let current = std::env::current_dir().map_err(io_error)?;
    let project = || context::locate(given.as_deref().map(Path::new), &current);
    let result = match command.as_str() {
        "dispatch" => {
            let owner = args.require("owner")?;
            let runner: mpw_daemon::runner::RunnerKind =
                serde_json::from_value(Value::String(args.require("runner")?))
                    .map_err(|_| usage("runner must be copy-prompt, claude, codex or agy"))?;
            let checks = PathBuf::from(args.require("checks")?);
            let source = args.take("source");
            let lease_ms = args
                .take_number("lease-ms")?
                .map(i64::try_from)
                .transpose()
                .map_err(|_| usage("--lease-ms is out of range"))?;
            let [task] = args.positionals(["task"])?;
            let checks = input(File::open(checks).map_err(io_error)?)?;
            client::dispatch(
                &project()?,
                &DispatchRequest {
                    task,
                    owner,
                    runner,
                    checks,
                    lease_ms,
                    source,
                },
            )?
        }
        "status" => {
            args.positionals([])?;
            client::sessions(&project()?)?
        }
        "stop" => {
            let [dispatch] = args.positionals(["dispatch"])?;
            client::hook(
                &project()?,
                &HookRequest {
                    dispatch,
                    event: HookEvent::ManualStop,
                },
            )?
        }
        "hook" => {
            let dispatch = args
                .take("dispatch")
                .or_else(|| std::env::var("MPW_DISPATCH").ok())
                .ok_or_else(|| usage("hook needs MPW_DISPATCH or --dispatch"))?;
            let event = match rest.first().map(String::as_str) {
                Some("claude") => {
                    args.positionals(["provider"])?;
                    let payload: Value = input(std::io::stdin().lock())?;
                    match payload["hook_event_name"].as_str() {
                        Some("SessionStart") => HookEvent::ClaudeStart,
                        Some("Notification") => HookEvent::ClaudeWaiting,
                        Some("Stop") => HookEvent::ClaudeStop,
                        _ => return Err(usage("unsupported Claude hook event")),
                    }
                }
                Some("codex") => {
                    let [_, payload] = args.positionals(["provider", "notification JSON"])?;
                    let value: Value = input(payload.as_bytes())?;
                    if value["type"] != "agent-turn-complete" {
                        return Ok("ignored unrelated Codex notification".into());
                    }
                    HookEvent::CodexComplete
                }
                _ => return Err(usage("hook provider must be claude or codex")),
            };
            client::hook(&project()?, &HookRequest { dispatch, event })?;
            return Ok(String::new());
        }
        _ => return Err(usage("unknown daemon command; see mpw daemon --help")),
    };
    serde_json::to_string_pretty(&result).map_err(io_error)
}

fn input<T: serde::de::DeserializeOwned>(reader: impl Read) -> Result<T> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_INPUT + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err(usage("daemon input exceeds 64 KiB"));
    }
    serde_json::from_slice(&bytes).map_err(|err| usage(format!("daemon input JSON: {err}")))
}

fn io_error(err: impl std::fmt::Display) -> MpwError {
    MpwError::Unavailable(err.to_string())
}
