//! A throwaway checkout of one commit, so a trial never touches the owner's working tree.

use crate::proc::{git, git_ok};
use mpw_core::{MpwError, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Worktree {
    repo: PathBuf,
    dir: PathBuf,
}

/// What the harness itself left in the checkout before the agent started, so the agent's
/// change can be told apart from it.
pub struct Start {
    /// Untracked files (compiled context) and removed rule files, with a hash of each.
    files: BTreeMap<String, Option<[u8; 32]>>,
    removed: Vec<String>,
}

/// `Start` compared with the checkout after the agent finished.
#[derive(Default)]
pub struct Since {
    /// Compiled files the agent left alone: not part of its change.
    pub harness: Vec<String>,
    /// Removed rule files the agent did not write: the oracle gets the repository's back.
    pub restore: Vec<String>,
    /// Removed rule paths the agent wrote a file to.
    pub written: Vec<String>,
}

/// File names Claude Code and Codex load as standing instructions, at any depth.
const RULE_FILES: [&str; 3] = ["CLAUDE.md", "CLAUDE.local.md", "AGENTS.md"];

fn is_static_rule(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    RULE_FILES.contains(&name)
        || path.starts_with(".claude/rules/")
        || path.contains("/.claude/rules/")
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

    /// Removes the repository's own static rule files from this checkout and returns their
    /// paths. Only tracked files of this checkout are touched. Git is told to leave them out
    /// of the working tree, so the agent sees a clean tree at the same commit and history as
    /// in every other condition, with nothing listed as deleted.
    pub fn strip_static_rules(&self) -> Result<Vec<String>> {
        let listing = git(&self.dir, &["ls-files", "-z"])?;
        let rules: Vec<String> = listing
            .split('\0')
            .filter(|path| is_static_rule(path))
            .map(str::to_owned)
            .collect();
        self.hide("--skip-worktree", &rules)?;
        for path in &rules {
            let file = self.dir.join(path);
            std::fs::remove_file(&file).map_err(|err| {
                MpwError::Unavailable(format!("remove {}: {err}", file.display()))
            })?;
            let mut parent = file.parent();
            while let Some(dir) = parent.filter(|dir| *dir != self.dir) {
                if std::fs::remove_dir(dir).is_err() {
                    break;
                }
                parent = dir.parent();
            }
        }
        Ok(rules)
    }

    fn hide(&self, flag: &str, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["update-index", flag, "--"];
        args.extend(paths.iter().map(String::as_str));
        git(&self.dir, &args)?;
        Ok(())
    }

    fn digest(&self, path: &str) -> Option<[u8; 32]> {
        std::fs::read(self.dir.join(path))
            .ok()
            .map(|bytes| Sha256::digest(&bytes).into())
    }

    /// Call after `prepare`, before the agent starts.
    pub fn mark_start(&self, removed: Vec<String>) -> Result<Start> {
        // New files, and tracked files `prepare` rewrote.
        let written = git(
            &self.dir,
            &[
                "ls-files",
                "--others",
                "--modified",
                "--exclude-standard",
                "-z",
            ],
        )?;
        let files = written
            .split('\0')
            .filter(|path| !path.is_empty())
            .chain(removed.iter().map(String::as_str))
            .map(|path| (path.to_owned(), self.digest(path)))
            .collect();
        Ok(Start { files, removed })
    }

    /// Call after the agent finished, before reading its change. A rule file it wrote becomes
    /// visible to Git again, so it is part of the change.
    pub fn since(&self, start: &Start) -> Result<Since> {
        let mut since = Since::default();
        for (path, before) in &start.files {
            let same = self.digest(path) == *before;
            if start.removed.contains(path) {
                if same {
                    since.restore.push(path.clone());
                } else {
                    since.written.push(path.clone());
                }
            } else if same {
                since.harness.push(path.clone());
            }
        }
        self.hide("--no-skip-worktree", &since.written)?;
        Ok(since)
    }

    /// Puts the removed rule files back from `HEAD` before the oracle judges, so its tests see
    /// the same repository in every condition. A file the agent wrote is left as it is.
    pub fn restore(&self, since: &Since) -> Result<()> {
        if since.restore.is_empty() {
            return Ok(());
        }
        self.hide("--no-skip-worktree", &since.restore)?;
        let mut args = vec!["checkout", "HEAD", "--"];
        args.extend(since.restore.iter().map(String::as_str));
        git(&self.dir, &args)?;
        Ok(())
    }

    /// `git diff` against `HEAD` without the harness's own files.
    fn diff(&self, option: &str, since: &Since) -> Result<String> {
        git(&self.dir, &["add", "--all", "--intent-to-add"])?;
        let excluded: Vec<String> = since
            .harness
            .iter()
            .map(|path| format!(":(exclude,literal){path}"))
            .collect();
        let mut args = vec!["diff", option, "HEAD", "--", "."];
        args.extend(excluded.iter().map(String::as_str));
        git(&self.dir, &args)
    }

    /// One line describing what the agent changed, for the raw data.
    pub fn change_summary(&self, since: &Since) -> String {
        self.diff("--shortstat", since)
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    }

    /// The agent's whole change against the base commit, new files included, as a patch that
    /// `git apply` takes. Ignored files (build output) are not in it.
    pub fn change_patch(&self, since: &Since) -> Result<String> {
        self.diff("--binary", since)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_rule_files_are_recognised_by_name_and_folder() {
        for path in [
            "CLAUDE.md",
            "AGENTS.md",
            "CLAUDE.local.md",
            ".claude/CLAUDE.md",
            ".claude/rules/style.md",
            "ui/AGENTS.md",
            "ui/.claude/rules/a/b.md",
        ] {
            assert!(is_static_rule(path), "{path}");
        }
        for path in [
            "README.md",
            "docs/AGENTS.md.bak",
            "src/claude.rs",
            ".claude/settings.json",
            "docs/rules/style.md",
        ] {
            assert!(!is_static_rule(path), "{path}");
        }
    }
}
