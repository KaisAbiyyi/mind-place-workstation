//! CLI frontend (`mpw`) for agents and human operators.
//!
//! Task and daemon operations are reserved for WP06 and WP08.

use mpw_core::{bootstrap_manifest, op_log, MpwError, Result};
use mpw_daemon::{DaemonConfig, DaemonService};
use std::path::Path;

/// Crate version compiled from `Cargo.toml`.
pub const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP_TEXT: &str = "\
mpw — Mind Place Workstation CLI (bootstrap)

USAGE:
  mpw <COMMAND> [OPTIONS]

COMMANDS:
  version [--json]   Show CLI version and pinned CNF format metadata
  health  [--json]   Show local daemon bootstrap configuration and port readiness
  verify --base <commit> [--project <dir>]
                     Verify log prefixes, CNF records, references, and views
  views generate [--project <dir>]
                     Regenerate Markdown from validated operation logs
  help               Show this help message

PLANNED COMMANDS:
  task               Claim, checkpoint, and complete tasks (MPW-WP06)
  rule               Inspect and propose rule-chain clauses (MPW-WP06)
  ask                Send an agent question via daemon inbox (MPW-WP06)
  daemon             Run the local workstation daemon (MPW-WP08)
";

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
        ["task", ..] | ["rule", ..] | ["ask", ..] => Err(MpwError::NotImplemented(format!(
            "`mpw {}` will be implemented in MPW-WP06",
            tail[0]
        ))),
        ["daemon", ..] => Err(MpwError::NotImplemented(
            "`mpw daemon` will be implemented in MPW-WP08".into(),
        )),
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
    fn planned_commands_report_not_implemented() {
        let err = execute(["mpw", "task"]).expect_err("task is planned for WP06");
        assert_eq!(err.code(), "MPW_NOT_IMPLEMENTED");
    }

    #[test]
    fn unknown_command_reports_invalid_input() {
        let err = execute(["mpw", "bogus"]).expect_err("unknown command rejected");
        assert_eq!(err.code(), "MPW_INVALID_INPUT");
    }
}
