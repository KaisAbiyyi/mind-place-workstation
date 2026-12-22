//! Daemon-first runtime bootstrap for Mind Place Workstation (`ADR-001`).
//!
//! Loopback HTTP, managed worktrees, headless runners and the worker Stop-gate.

pub mod agents;
pub mod board;
mod chat;
pub mod client;
mod connections;
pub mod eval_api;
pub mod home;
pub mod http;
mod init;
mod operator;
pub mod orca;
mod process;
pub mod profiles;
pub mod pty;
pub mod registry;
mod rules;
pub mod runner;
pub mod runtime;
mod sessions;
mod templates;
pub mod workspace;
mod worktree;

use mpw_core::{bootstrap_manifest, MpwError, PortKind, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Crate version compiled from `Cargo.toml`.
pub const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Configuration for the local MPW daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonConfig {
    /// Loopback host:port binding for local UI, CLI, and hook clients.
    pub bind_addr: String,
    /// Directory storing runtime daemon discovery metadata and volatile state.
    pub state_dir: PathBuf,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:0".to_string(),
            state_dir: PathBuf::from(".mindplace/runtime"),
        }
    }
}

impl DaemonConfig {
    /// Validates daemon configuration before startup.
    pub fn validate(&self) -> Result<()> {
        validate_loopback_bind(&self.bind_addr)?;
        if self.state_dir.as_os_str().is_empty() {
            return Err(MpwError::InvalidInput(
                "daemon state_dir cannot be empty".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn validate_loopback_bind(addr: &str) -> Result<()> {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return Err(MpwError::InvalidInput(
            "daemon bind_addr cannot be empty".into(),
        ));
    }

    let (host, port_str) = trimmed.rsplit_once(':').ok_or_else(|| {
        MpwError::InvalidInput(format!("bind_addr '{trimmed}' must be in host:port form"))
    })?;

    if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
        return Err(MpwError::ContractViolation(format!(
            "daemon bind_addr '{trimmed}' must bind to loopback only (127.0.0.1, localhost, or [::1])"
        )));
    }

    port_str.parse::<u16>().map_err(|_| {
        MpwError::InvalidInput(format!(
            "invalid port '{port_str}' in bind_addr '{trimmed}'"
        ))
    })?;

    Ok(())
}

/// Health payload returned by the daemon bootstrap service and CLI status checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonHealth {
    pub status: String,
    pub mode: String,
    pub version: String,
    pub cnf_spec_version: String,
    pub cnf_dialect_version: String,
    pub bind_addr: String,
    pub state_dir: String,
    pub expected_ports: Vec<String>,
}

/// Bootstrap daemon service holding validated configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonService {
    config: DaemonConfig,
}

impl DaemonService {
    /// Creates a new validated daemon bootstrap instance.
    pub fn new(config: DaemonConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self { config })
    }

    /// Returns the validated daemon configuration.
    pub fn config(&self) -> &DaemonConfig {
        &self.config
    }

    /// Produces a deterministic health summary for daemon clients (`ui/`, `mpw`).
    pub fn health(&self) -> DaemonHealth {
        let manifest = bootstrap_manifest();
        DaemonHealth {
            status: "bootstrap".to_string(),
            mode: "daemon-first".to_string(),
            version: DAEMON_VERSION.to_string(),
            cnf_spec_version: manifest.format_pin.spec_version.to_string(),
            cnf_dialect_version: manifest.format_pin.dialect_version.to_string(),
            bind_addr: self.config.bind_addr.clone(),
            state_dir: self.config.state_dir.to_string_lossy().into_owned(),
            expected_ports: PortKind::ALL
                .iter()
                .map(|p| p.as_str().to_string())
                .collect(),
        }
    }
}

/// Executes daemon CLI flags for the bootstrap binary.
pub fn run_args<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    let _program = iter.next();
    let flag = iter.next();
    if iter.next().is_some() {
        return Err(MpwError::InvalidInput(
            "expected at most one flag (--version, --health-json, or --help)".into(),
        ));
    }

    let service = DaemonService::new(DaemonConfig::default())?;
    match flag.as_ref().map(|s| s.as_ref()) {
        None => Ok(format!(
            "mpw-daemon {} (use `serve --home <dir>` or `serve --project <dir>` to run the daemon)",
            DAEMON_VERSION
        )),
        Some("--version" | "-V") => Ok(format!("mpw-daemon {}", DAEMON_VERSION)),
        Some("--health-json") => serde_json::to_string_pretty(&service.health())
            .map_err(|err| MpwError::ContractViolation(err.to_string())),
        Some("--help" | "-h") => Ok(
            "Usage: mpw-daemon serve (--home <dir> | --project <dir>) [--bind <addr>] [--ui <dir>] [--eval-root <dir>]\n       mpw-daemon [--version | --health-json | --help]"
                .to_string(),
        ),
        Some(other) => Err(MpwError::InvalidInput(format!(
            "unknown option '{other}'; try --help"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid_and_loopback() {
        let service = DaemonService::new(DaemonConfig::default()).expect("default config valid");
        let health = service.health();
        assert_eq!(health.status, "bootstrap");
        assert_eq!(health.mode, "daemon-first");
        assert_eq!(health.cnf_spec_version, "cnf-v1");
        assert_eq!(health.expected_ports.len(), 6);
    }

    #[test]
    fn rejects_non_loopback_bind_addr() {
        let cfg = DaemonConfig {
            bind_addr: "0.0.0.0:7474".to_string(),
            ..DaemonConfig::default()
        };
        let err = DaemonService::new(cfg).expect_err("must reject 0.0.0.0");
        assert_eq!(err.code(), "MPW_CONTRACT_VIOLATION");
    }

    #[test]
    fn rejects_empty_state_dir() {
        let cfg = DaemonConfig {
            state_dir: PathBuf::new(),
            ..DaemonConfig::default()
        };
        let err = DaemonService::new(cfg).expect_err("must reject empty state_dir");
        assert_eq!(err.code(), "MPW_INVALID_INPUT");
    }

    #[test]
    fn health_json_flag_renders_valid_json() {
        let out = run_args(["mpw-daemon", "--health-json"]).expect("health json succeeds");
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid json");
        assert_eq!(parsed["status"], "bootstrap");
        assert_eq!(parsed["bind_addr"], "127.0.0.1:0");
    }
}
