//! Optional Orca CLI runner adapter (`MPW-WP09`, `docs/design/runners-and-sessions.md`).
//!
//! Delegates task execution or session resume to an installed `orca` CLI binary
//! (or an absolute executable path specified in `MPW_ORCA`). When Orca is not
//! installed, `health()` reports `ready: false` cleanly without affecting other runners.

use crate::runner::executable;
use mpw_core::ports::{PortHealth, PortKind, Runner};
use mpw_core::{MpwError, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Optional `Runner` port adapter backed by the Orca CLI.
#[derive(Clone, Debug, Default)]
pub struct OrcaAdapter {
    program: Option<PathBuf>,
}

impl OrcaAdapter {
    /// Probes for `MPW_ORCA` or `orca` on `PATH`.
    pub fn discover() -> Self {
        Self {
            program: executable("orca", Some("MPW_ORCA")).ok(),
        }
    }

    /// Creates an adapter bound to a specific Orca CLI binary path.
    pub fn with_program(program: PathBuf) -> Self {
        Self {
            program: Some(program),
        }
    }

    /// Returns the discovered executable path, or an `Unavailable` error if Orca is absent.
    pub fn program(&self) -> Result<PathBuf> {
        match &self.program {
            Some(path) if path.is_file() => Ok(path.clone()),
            _ => executable("orca", Some("MPW_ORCA")),
        }
    }

    /// Builds CLI arguments for starting a fresh Orca-managed session in `worktree`.
    pub fn start_args(worktree: &Path, task: &str, dispatch: &str, prompt: &str) -> Vec<OsString> {
        vec![
            OsString::from("run"),
            OsString::from("--worktree"),
            worktree.as_os_str().to_os_string(),
            OsString::from("--task"),
            OsString::from(task),
            OsString::from("--dispatch"),
            OsString::from(dispatch),
            OsString::from("--"),
            OsString::from(prompt),
        ]
    }

    /// Builds CLI arguments for resuming an existing Orca-managed session.
    pub fn resume_args(
        worktree: &Path,
        task: &str,
        dispatch: &str,
        provider_session_id: Option<&str>,
        prompt: Option<&str>,
    ) -> Result<Vec<OsString>> {
        let mut args = vec![OsString::from("resume")];
        match provider_session_id {
            Some(id) => args.push(OsString::from(id)),
            None => args.push(OsString::from("--last")),
        }
        args.extend([
            OsString::from("--worktree"),
            worktree.as_os_str().to_os_string(),
            OsString::from("--task"),
            OsString::from(task),
            OsString::from("--dispatch"),
            OsString::from(dispatch),
        ]);
        if let Some(prompt) = prompt.filter(|text| !text.trim().is_empty()) {
            args.push(OsString::from("--"));
            args.push(OsString::from(prompt));
        }
        if args.is_empty() {
            return Err(MpwError::InvalidInput("invalid orca resume args".into()));
        }
        Ok(args)
    }
}

impl Runner for OrcaAdapter {
    fn adapter_name(&self) -> &'static str {
        "orca"
    }

    fn health(&self) -> Result<PortHealth> {
        match self.program() {
            Ok(path) => Ok(PortHealth {
                port: PortKind::Runner,
                adapter: self.adapter_name().to_owned(),
                ready: true,
                detail: Some(format!("orca CLI at {}", path.display())),
            }),
            Err(_) => Ok(PortHealth {
                port: PortKind::Runner,
                adapter: self.adapter_name().to_owned(),
                ready: false,
                detail: Some("orca CLI not found on PATH or MPW_ORCA (optional adapter)".into()),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_start_and_resume_arguments_safely() {
        let worktree = Path::new("wt/demo");
        let start = OrcaAdapter::start_args(worktree, "demo/task/1", "dsp-123", "do work");
        assert_eq!(start[0], "run");
        assert_eq!(start[1], "--worktree");
        assert_eq!(start[2], "wt/demo");
        assert_eq!(start[7], "--");
        assert_eq!(start[8], "do work");

        let resume = OrcaAdapter::resume_args(
            worktree,
            "demo/task/1",
            "dsp-123",
            Some("orca-sess-42"),
            Some("continue"),
        )
        .unwrap();
        assert_eq!(resume[0], "resume");
        assert_eq!(resume[1], "orca-sess-42");
        assert_eq!(resume[8], "--");
        assert_eq!(resume[9], "continue");

        let resume_last =
            OrcaAdapter::resume_args(worktree, "demo/task/1", "dsp-123", None, None).unwrap();
        assert_eq!(resume_last[0], "resume");
        assert_eq!(resume_last[1], "--last");
        assert_eq!(resume_last.len(), 8);
    }

    #[test]
    fn missing_orca_binary_reports_optional_unready_health() {
        let adapter = OrcaAdapter {
            program: Some(PathBuf::from("nonexistent-orca-binary-for-test")),
        };
        assert_eq!(adapter.adapter_name(), "orca");
        if executable("orca", Some("MPW_ORCA")).is_err() {
            let health = adapter.health().unwrap();
            assert_eq!(health.port, PortKind::Runner);
            assert!(!health.ready);
        }
    }
}
