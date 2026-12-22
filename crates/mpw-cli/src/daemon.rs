use crate::args::{usage, Args};
use crate::context;
use mpw_core::{MpwError, Result};
use mpw_daemon::client;
use mpw_daemon::runner::{RunnerKind, SessionMode};
use mpw_daemon::runtime::{
    DispatchRequest, HookEvent, HookRequest, PtyCloseRequest, PtyInputRequest, PtyResizeRequest,
    ResumeRequest,
};
use serde_json::Value;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const HELP: &str = "\
USAGE:
  mpw daemon serve (--home <dir> | --project <dir>) [--bind <addr>] [--ui <dir>] [--eval-root <dir>]
  mpw daemon dispatch <task> --owner <name> --runner <copy-prompt|claude|codex|agy|orca> --checks <file>
    [--mode <headless|pty>] [--cols <n>] [--rows <n>] [--source <id>] [--lease-ms <milliseconds>] [--project <dir>]
    [--model <id>] [--effort <low|medium|high>] [--template-version <id>]
  mpw daemon resume <dispatch> [--prompt <text>] [--session <provider-id>] [--mode <headless|pty>]
    [--cols <n>] [--rows <n>] [--lease-ms <milliseconds>] [--project <dir>]
  mpw daemon pty read <dispatch> [--offset <n>] [--wait-ms <ms>] [--project <dir>]
  mpw daemon pty input <dispatch> <text> [--project <dir>]
  mpw daemon pty resize <dispatch> --cols <n> --rows <n> [--project <dir>]
  mpw daemon pty close <dispatch> [--project <dir>]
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
            let runner: RunnerKind = serde_json::from_value(Value::String(args.require("runner")?))
                .map_err(|_| usage("runner must be copy-prompt, claude, codex, agy or orca"))?;
            let mode = match args.take("mode") {
                Some(raw) => serde_json::from_value(Value::String(raw))
                    .map_err(|_| usage("mode must be headless or pty"))?,
                None => SessionMode::Headless,
            };
            let cols = take_u16(&mut args, "cols")?;
            let rows = take_u16(&mut args, "rows")?;
            let checks = PathBuf::from(args.require("checks")?);
            let source = args.take("source");
            let model = args.take("model");
            let effort = args.take("effort");
            let template_version = args.take("template-version");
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
                    model,
                    effort,
                    template_version,
                    mode,
                    cols,
                    rows,
                    permission: None,
                    confirm_full_access: false,
                    profile: None,
                },
            )?
        }
        "resume" => {
            let prompt = args.take("prompt");
            let provider_session_id = args.take("session");
            let mode = args
                .take("mode")
                .map(|raw| {
                    serde_json::from_value(Value::String(raw))
                        .map_err(|_| usage("mode must be headless or pty"))
                })
                .transpose()?;
            let cols = take_u16(&mut args, "cols")?;
            let rows = take_u16(&mut args, "rows")?;
            let lease_ms = args
                .take_number("lease-ms")?
                .map(i64::try_from)
                .transpose()
                .map_err(|_| usage("--lease-ms is out of range"))?;
            let [dispatch] = args.positionals(["dispatch"])?;
            client::resume(
                &project()?,
                &ResumeRequest {
                    dispatch,
                    prompt,
                    mode,
                    provider_session_id,
                    cols,
                    rows,
                    lease_ms,
                    confirm_full_access: false,
                },
            )?
        }
        "pty" => run_pty(rest, &project()?)?,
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
                    provider_session_id: None,
                },
            )?
        }
        "hook" => {
            let dispatch = args
                .take("dispatch")
                .or_else(|| std::env::var("MPW_DISPATCH").ok())
                .ok_or_else(|| usage("hook needs MPW_DISPATCH or --dispatch"))?;
            let (event, provider_session_id) = match rest.first().map(String::as_str) {
                Some("claude") => {
                    args.positionals(["provider"])?;
                    let payload: Value = input(std::io::stdin().lock())?;
                    let event = match payload["hook_event_name"].as_str() {
                        Some("SessionStart") => HookEvent::ClaudeStart,
                        Some("Notification") => HookEvent::ClaudeWaiting,
                        Some("Stop") => HookEvent::ClaudeStop,
                        _ => return Err(usage("unsupported Claude hook event")),
                    };
                    let sid = payload["session_id"].as_str().map(str::to_owned);
                    (event, sid)
                }
                Some("codex") => {
                    let [_, payload] = args.positionals(["provider", "notification JSON"])?;
                    let value: Value = input(payload.as_bytes())?;
                    if value["type"] != "agent-turn-complete" {
                        return Ok("ignored unrelated Codex notification".into());
                    }
                    let sid = value["thread-id"]
                        .as_str()
                        .or_else(|| value["thread_id"].as_str())
                        .or_else(|| value["session_id"].as_str())
                        .map(str::to_owned);
                    (HookEvent::CodexComplete, sid)
                }
                _ => return Err(usage("hook provider must be claude or codex")),
            };
            client::hook(
                &project()?,
                &HookRequest {
                    dispatch,
                    event,
                    provider_session_id,
                },
            )?;
            return Ok(String::new());
        }
        _ => return Err(usage("unknown daemon command; see mpw daemon --help")),
    };
    serde_json::to_string_pretty(&result).map_err(io_error)
}

fn run_pty(rest: &[String], project: &Path) -> Result<Value> {
    let Some((action, tail)) = rest.split_first() else {
        return Err(usage(
            "pty requires a subcommand: read, input, resize, close",
        ));
    };
    let mut args = Args::parse(tail)?;
    let _ = args.take("project");
    match action.as_str() {
        "read" => {
            let offset = args.take_number("offset")?.unwrap_or(0);
            let wait_ms = args.take_number("wait-ms")?.unwrap_or(0);
            let [dispatch] = args.positionals(["dispatch"])?;
            client::pty_read(project, &dispatch, offset, wait_ms)
        }
        "input" => {
            let [dispatch, data] = args.positionals(["dispatch", "text"])?;
            client::pty_input(
                project,
                &PtyInputRequest {
                    dispatch,
                    data: Some(data),
                    data_base64: None,
                },
            )
        }
        "resize" => {
            let cols = take_u16(&mut args, "cols")?.ok_or_else(|| usage("--cols is required"))?;
            let rows = take_u16(&mut args, "rows")?.ok_or_else(|| usage("--rows is required"))?;
            let [dispatch] = args.positionals(["dispatch"])?;
            client::pty_resize(
                project,
                &PtyResizeRequest {
                    dispatch,
                    cols,
                    rows,
                },
            )
        }
        "close" => {
            let [dispatch] = args.positionals(["dispatch"])?;
            client::pty_close(project, &PtyCloseRequest { dispatch })
        }
        _ => Err(usage(
            "unknown pty action; expected read, input, resize, or close",
        )),
    }
}

fn take_u16(args: &mut Args, name: &str) -> Result<Option<u16>> {
    args.take_number(name)?
        .map(|value| u16::try_from(value).map_err(|_| usage(format!("--{name} is out of range"))))
        .transpose()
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
