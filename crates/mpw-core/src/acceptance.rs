//! Explicit file checks for a managed dispatch, evaluated when it reports done.

use crate::{MpwError, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;

const MAX_CHECKS: usize = 32;
const MAX_TEXT_BYTES: usize = 8192;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceCheck {
    /// Forward-slash separated path in the task worktree.
    pub path: String,
    /// When present, the complete file must match these UTF-8 bytes.
    pub text: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AcceptanceGate {
    pub worktree: PathBuf,
    pub checks: Vec<AcceptanceCheck>,
}

impl AcceptanceGate {
    pub(crate) fn validate(&self) -> Result<()> {
        if !self.worktree.is_absolute() || !(1..=MAX_CHECKS).contains(&self.checks.len()) {
            return Err(MpwError::InvalidInput(
                "acceptance needs an absolute worktree and 1–32 checks".into(),
            ));
        }
        for check in &self.checks {
            if check.path.len() > 512
                || check.path.split('/').any(|part| {
                    part.is_empty()
                        || part == "."
                        || part == ".."
                        || part.ends_with(['.', ' '])
                        || part.eq_ignore_ascii_case(".git")
                        || part.eq_ignore_ascii_case(".mindplace")
                        || part.chars().any(|c| {
                            c.is_control()
                                || matches!(c, '\\' | ':' | '<' | '>' | '*' | '?' | '"' | '|')
                        })
                })
                || check
                    .text
                    .as_ref()
                    .is_some_and(|text| text.len() > MAX_TEXT_BYTES)
            {
                return Err(MpwError::InvalidInput(format!(
                    "invalid acceptance check path or text size: {:?}",
                    check.path
                )));
            }
        }
        Ok(())
    }

    pub fn verify(&self) -> Result<()> {
        self.validate()?;
        let root = self
            .worktree
            .canonicalize()
            .map_err(|_| MpwError::AcceptancePending("worktree is unavailable".into()))?;
        let parent = self
            .worktree
            .parent()
            .and_then(|parent| parent.canonicalize().ok());
        if root.parent() != parent.as_deref() || root.file_name() != self.worktree.file_name() {
            return Err(MpwError::AcceptancePending(
                "worktree path has changed".into(),
            ));
        }
        for check in &self.checks {
            let pending = || {
                MpwError::AcceptancePending(format!(
                    "{:?} must be a regular worktree file matching its check",
                    check.path
                ))
            };
            let mut path = root.clone();
            for part in check.path.split('/') {
                path.push(part);
                if fs::symlink_metadata(&path)
                    .map_err(|_| pending())?
                    .is_symlink()
                {
                    return Err(pending());
                }
            }
            let canonical = path.canonicalize().map_err(|_| pending())?;
            if !canonical.starts_with(&root) || !canonical.is_file() {
                return Err(pending());
            }
            if let Some(expected) = &check.text {
                let mut bytes = Vec::new();
                File::open(canonical)
                    .map_err(|_| pending())?
                    .take((expected.len() + 1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(|_| pending())?;
                if bytes != expected.as_bytes() {
                    return Err(pending());
                }
            }
        }
        Ok(())
    }
}
