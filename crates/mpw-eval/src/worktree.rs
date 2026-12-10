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

    /// Checks `sha` out at `work/<name>`, first clearing what an earlier attempt of the same
    /// trial left there (a run that was interrupted never reached its cleanup). Nothing outside
    /// that one directory is touched: `name` must be a single path component, and the
    /// directory removed is exactly `work/<name>`.
    pub fn add_fresh(repo: &Path, sha: &str, work: &Path, name: &str) -> Result<Self> {
        let dir = own_dir(work, name)?;
        if dir.exists() {
            remove_leftover(repo, &dir)?;
        }
        Self::add(repo, sha, &dir)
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

    /// The agent's whole change against the base commit, new files included, as a patch that
    /// `git apply` takes. Ignored files (build output) are not in it.
    pub fn change_patch(&self) -> Result<String> {
        git(&self.dir, &["add", "--all", "--intent-to-add"])?;
        git(&self.dir, &["diff", "--binary", "HEAD"])
    }
}

/// `work/<name>`, refusing a name that could point anywhere else.
fn own_dir(work: &Path, name: &str) -> Result<PathBuf> {
    let mut parts = Path::new(name).components();
    let single = matches!(
        (parts.next(), parts.next()),
        (Some(std::path::Component::Normal(_)), None)
    );
    if !single || name.contains(['/', '\\', ':']) {
        return Err(MpwError::InvalidInput(format!(
            "'{name}' is not a plain directory name"
        )));
    }
    Ok(work.join(name))
}

/// Removes a leftover trial checkout: unregisters it from `repo` when it is one of its
/// worktrees, deletes the directory, and prunes stale worktree records.
fn remove_leftover(repo: &Path, dir: &Path) -> Result<()> {
    crate::stray::stop_under(dir);
    let target = dir.to_string_lossy().into_owned();
    let _ = git_ok(repo, &["worktree", "remove", "--force", &target]);
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(|err| {
            MpwError::Unavailable(format!(
                "remove leftover trial directory {}: {err}",
                dir.display()
            ))
        })?;
    }
    let _ = git_ok(repo, &["worktree", "prune"]);
    Ok(())
}

impl Drop for Worktree {
    fn drop(&mut self) {
        crate::stray::stop_under(&self.dir);
        let target = self.dir.to_string_lossy().into_owned();
        if !git_ok(&self.repo, &["worktree", "remove", "--force", &target]) {
            let _ = std::fs::remove_dir_all(&self.dir);
            let _ = git_ok(&self.repo, &["worktree", "prune"]);
        }
    }
}
