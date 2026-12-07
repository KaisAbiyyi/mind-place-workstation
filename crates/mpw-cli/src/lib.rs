//! CLI frontend (`mpw`) for agents and human operators.
//!
//! Worker commands share the project's claim store with the daemon.

mod args;
mod compile;
mod context;
mod daemon;
mod eval_cmd;
mod ledger;
mod loop_cmd;
mod notify_cmd;
mod render;
mod rule;
mod skill;
mod task;

use mpw_core::{bootstrap_manifest, op_log, MpwError, Result};
use mpw_daemon::{DaemonConfig, DaemonService};
use std::path::Path;

/// Crate version compiled from `Cargo.toml`.
pub const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP_TEXT: &str = "\
mpw — Mind Place Workstation CLI

USAGE:
  mpw <COMMAND> [OPTIONS]

COMMANDS:
  version [--json]   Show CLI version and pinned CNF format metadata
  health  [--json]   Show local daemon bootstrap configuration and port readiness
  verify --base <commit> [--project <dir>]
                     Verify log prefixes, CNF records, references, and views
  views generate [--project <dir>]
                     Regenerate Markdown from validated operation logs
  task <command>     List, claim, checkpoint and report tasks (`mpw task --help`)
  rule <command>     Show effective rules and propose changes (`mpw rule --help`)
  ask <task> <question> --dispatch <id>
                     Ask a person a question (same as `mpw task ask`)
  context compile    Compile rules and a task into agent context (`mpw context --help`)
  daemon <command>   Run or call the local daemon (`mpw daemon --help`)
  ledger <command>   Inspect or ingest per-dispatch usage
  pace <command>     Inspect weekly pace or record an override
  loop <command>     Run planner, reviewer gate, or distiller (`mpw loop --help`)
  notify <command>   Push notifications to a phone (`mpw notify --help`)
  eval <command>     Replay merged PRs under several conditions and report (`mpw eval --help`)
  skill <command>    Manage project skills, skills.lock, per-task activation (`mpw skill --help`)
  guide              Show the worker contract for agents
  help               Show this help message
";

const GUIDE: &str = include_str!("guide.md");

/// Whether errors should be reported as JSON: `--json` before any `--` separator.
pub fn wants_json<S: AsRef<str>>(args: &[S]) -> bool {
    args.iter()
        .map(AsRef::as_ref)
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--json")
}

/// Renders an error for stderr, safe to print on a terminal.
pub fn error_report(err: &MpwError, json: bool) -> String {
    if json {
        serde_json::json!({ "error": { "code": err.code(), "message": err.to_string() } })
            .to_string()
    } else {
        format!("error [{}]: {}", err.code(), render::line(&err.to_string()))
    }
}

/// Parses and executes CLI arguments without performing process exit.
pub fn execute<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let items: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let tail: Vec<&str> = items.iter().skip(1).map(String::as_str).collect();

    match tail.as_slice() {
        [] | ["help"] | ["--help"] | ["-h"] => Ok(HELP_TEXT.trim_end().to_string()),
        ["--version"] | ["-V"] | ["version"] => {
            let manifest = bootstrap_manifest();
            Ok(format!(
                "mpw {} (cnf={}, dialect={})",
                CLI_VERSION, manifest.format_pin.spec_version, manifest.format_pin.dialect_version
            ))
        }
        ["version", "--json"] => {
            let manifest = bootstrap_manifest();
            serde_json::to_string_pretty(&manifest)
                .map_err(|err| MpwError::ContractViolation(err.to_string()))
        }
        ["health"] => {
            let service = DaemonService::new(DaemonConfig::default())?;
            let health = service.health();
            Ok(format!(
                "status={} mode={} bind={} cnf={}",
                health.status, health.mode, health.bind_addr, health.cnf_dialect_version
            ))
        }
        ["health", "--json"] => {
            let service = DaemonService::new(DaemonConfig::default())?;
            serde_json::to_string_pretty(&service.health())
                .map_err(|err| MpwError::ContractViolation(err.to_string()))
        }
        ["verify", "--help" | "-h"] => {
            Ok("Usage: mpw verify --base <commit> [--project <dir>]".into())
        }
        ["verify", "--base", base] | ["verify", "--base", base, "--project", _] => {
            let root = tail.get(4).copied().unwrap_or(".");
            let report = op_log::verify(Path::new(root), base)?;
            Ok(format!(
                "Verified {} sessions, {} records",
                report.sessions, report.records
            ))
        }
        ["verify", ..] => Err(MpwError::InvalidInput(
            "usage: mpw verify --base <commit> [--project <dir>]".into(),
        )),
        ["views", "generate"] | ["views", "generate", "--project", _] => {
            let root = tail.get(3).copied().unwrap_or(".");
            let report = op_log::generate_views(Path::new(root))?;
            Ok(format!(
                "Generated {} session views from {} records",
                report.sessions, report.records
            ))
        }
        ["views", "--help" | "-h"] => Ok("Usage: mpw views generate [--project <dir>]".into()),
        ["context", ..] => compile::run(&items[2..]),
        ["task", ..] => task::run(&items[2..]),
        ["rule", ..] => rule::run(&items[2..]),
        ["ask", ..] => {
            let mut args = args::Args::parse(&items[2..])?;
            if args.help {
                Ok(task::HELP.to_string())
            } else {
                task::ask(&mut args)
            }
        }
        ["guide"] => Ok(GUIDE.trim_end().to_string()),
        ["daemon", ..] => daemon::run(&items[2..]),
        ["notify", ..] => notify_cmd::run(&items[2..]),
        ["eval", ..] => eval_cmd::run(&items[2..]),
        [group @ ("ledger" | "pace"), ..] => ledger::run(group, &items[2..]),
        ["loop", ..] => loop_cmd::run(&items[2..]),
        ["skill", ..] => skill::run(&items[2..]),
        [cmd, ..] => Err(MpwError::InvalidInput(format!(
            "unrecognized command or arguments starting at '{cmd}'; run `mpw --help`"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_json_contains_pinned_cnf_metadata() {
        let out = execute(["mpw", "version", "--json"]).expect("version json succeeds");
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid json");
        assert_eq!(parsed["crate_version"], CLI_VERSION);
        assert_eq!(parsed["format_pin"]["spec_version"], "cnf-v1");
        assert_eq!(parsed["format_pin"]["dialect_version"], "mpw-cnf-v1-draft");
    }

    #[test]
    fn health_json_reports_daemon_bootstrap() {
        let out = execute(["mpw", "health", "--json"]).expect("health json succeeds");
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid json");
        assert_eq!(parsed["status"], "bootstrap");
        assert_eq!(parsed["expected_ports"].as_array().map(Vec::len), Some(6));
    }

    #[test]
    fn daemon_help_needs_no_project() {
        assert!(execute(["mpw", "daemon"])
            .unwrap()
            .contains("daemon dispatch"));
    }

    #[test]
    fn task_and_rule_help_need_no_project() {
        for command in [&["mpw", "task"][..], &["mpw", "ask", "--help"]] {
            assert!(execute(command.iter().copied())
                .unwrap()
                .contains("claim <task>"));
        }
        assert!(execute(["mpw", "rule", "--help"])
            .unwrap()
            .contains("propose"));
        assert!(execute(["mpw", "guide"]).unwrap().contains("exactly once"));
    }

    #[test]
    fn json_errors_are_requested_only_before_the_separator() {
        assert!(wants_json(&["mpw", "task", "list", "--json"]));
        assert!(!wants_json(&["mpw", "ask", "--", "--json"]));
        let err = MpwError::StaleDispatch("x\u{1b}".into());
        assert_eq!(
            error_report(&err, false),
            "error [MPW_STALE_DISPATCH]: stale dispatch: x "
        );
        let value: serde_json::Value = serde_json::from_str(&error_report(&err, true)).unwrap();
        assert_eq!(value["error"]["code"], "MPW_STALE_DISPATCH");
    }

    #[test]
    fn unknown_command_reports_invalid_input() {
        let err = execute(["mpw", "bogus"]).expect_err("unknown command rejected");
        assert_eq!(err.code(), "MPW_INVALID_INPUT");
    }
}
