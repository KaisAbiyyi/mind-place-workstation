//! A throwaway checkout of one commit, so a trial never touches the owner's working tree.

use crate::proc::{git, git_ok};
use mpw_core::{MpwError, Result};
use std::path::{Path, PathBuf};

pub struct Worktree {
    repo: PathBuf,
    dir: PathBuf,
}

impl Worktree {
    /// Checks `sha` out, detached, at `dir` (which must not exist yet).
    pub fn add(repo: &Path, sha: &str, dir: &Path) -> Result<Self> {
        if dir.exists() {
            return Err(MpwError::InvalidInput(format!(
                "{} already exists; remove it or pick another work directory",
                dir.display()
            )));
        }
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                MpwError::Unavailable(format!("create {}: {err}", parent.display()))
            })?;
        }
        let target = dir.to_string_lossy().into_owned();
        git(
            repo,
            &["worktree", "add", "--detach", "--force", &target, sha],
        )?;
        Ok(Self {
            repo: repo.to_path_buf(),
            dir: dir.to_path_buf(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Puts the test files of the merged change in place and drops the ones it deleted, so the
    /// oracle always runs the owner's tests, whatever the agent did to them.
    pub fn apply_tests(
        &self,
        merge_sha: &str,
        present: &[String],
        removed: &[String],
    ) -> Result<()> {
        if !present.is_empty() {
            let mut args = vec!["checkout", merge_sha, "--"];
            args.extend(present.iter().map(String::as_str));
            git(&self.dir, &args)?;
        }
        for path in removed {
            let file = self.dir.join(path);
            if file.exists() {
                std::fs::remove_file(&file).map_err(|err| {
                    MpwError::Unavailable(format!("remove {}: {err}", file.display()))
                })?;
            }
        }
        Ok(())
    }

    /// One line describing what the agent changed, for the raw data.
    pub fn change_summary(&self) -> String {
        git(&self.dir, &["add", "--all", "--intent-to-add"])
            .and_then(|_| git(&self.dir, &["diff", "--shortstat", "HEAD"]))
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        let target = self.dir.to_string_lossy().into_owned();
        if !git_ok(&self.repo, &["worktree", "remove", "--force", &target]) {
            let _ = std::fs::remove_dir_all(&self.dir);
            let _ = git_ok(&self.repo, &["worktree", "prune"]);
        }
    }
}
