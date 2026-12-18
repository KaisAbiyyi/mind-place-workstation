use mpw_core::{MpwError, Result};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub(crate) fn task_worktree(root: &Path, task: &str) -> PathBuf {
    root.join(".mindplace/worktrees")
        .join(format!("{:x}", Sha256::digest(task.as_bytes())))
}

pub(crate) fn directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.is_symlink())
                && path
                    .canonicalize()
                    .ok()
                    .zip(path.parent().and_then(|p| p.canonicalize().ok()))
                    .is_some_and(|(actual, parent)| {
                        actual.parent() == Some(&parent) && actual.file_name() == path.file_name()
                    })
            {
                Ok(())
            } else {
                Err(MpwError::ContractViolation(format!(
                    "expected a local directory at {path:?}"
                )))
            }
        }
        Err(err) => Err(MpwError::Unavailable(format!("{path:?}: {err}"))),
    }
}

pub(crate) fn ensure(root: &Path, path: &Path, no_hooks: &Path) -> Result<()> {
    ensure_branch(root, path, no_hooks, "task")
}

/// The worktree of one free session, on its own `mpw/session/*` branch.
pub(crate) fn ensure_session(root: &Path, path: &Path, no_hooks: &Path) -> Result<()> {
    ensure_branch(root, path, no_hooks, "session")
}

fn ensure_branch(root: &Path, path: &Path, no_hooks: &Path, kind: &str) -> Result<()> {
    let root_git = git_path(root, "--git-dir", no_hooks)?;
    if root_git.canonicalize().ok() != root.join(".git").canonicalize().ok()
        || !root.join(".git").is_dir()
    {
        return Err(MpwError::InvalidInput(
            "daemon dispatch needs the main Git checkout".into(),
        ));
    }
    let parent = path.parent().expect("task worktree has a parent");
    directory(parent)?;
    let hash = path
        .file_name()
        .and_then(OsStr::to_str)
        .expect("hashed filename");
    let branch = format!("mpw/{kind}/{hash}");
    if fs::symlink_metadata(path).is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound) {
        let branch_ref = format!("refs/heads/{branch}");
        let existing = git(root, no_hooks)?
            .args(["show-ref", "--verify", "--quiet", &branch_ref])
            .output()
            .map_err(|err| MpwError::Unavailable(format!("git show-ref: {err}")))?;
        let mut add = git(root, no_hooks)?;
        add.args(["worktree", "add"]);
        if existing.status.success() {
            add.arg(path).arg(&branch);
        } else if existing.status.code() == Some(1) {
            add.args(["-b", &branch]).arg(path).arg("HEAD");
        } else {
            checked(existing, "show-ref")?;
        }
        checked(
            add.output()
                .map_err(|err| MpwError::Unavailable(format!("git worktree: {err}")))?,
            "worktree add",
        )?;
    }
    directory(path)?;
    let top = git_path(path, "--show-toplevel", no_hooks)?;
    let common = git_path(path, "--git-common-dir", no_hooks)?;
    let head = checked(
        git(path, no_hooks)?
            .args(["symbolic-ref", "--short", "HEAD"])
            .output()
            .map_err(|err| MpwError::Unavailable(format!("git symbolic-ref: {err}")))?,
        "symbolic-ref",
    )?;
    if top.canonicalize().ok() != path.canonicalize().ok()
        || common.canonicalize().ok() != root_git.canonicalize().ok()
        || head.trim_end() != branch
    {
        return Err(MpwError::ContractViolation(
            "existing path is not the expected task worktree".into(),
        ));
    }
    Ok(())
}

fn git_path(root: &Path, flag: &str, no_hooks: &Path) -> Result<PathBuf> {
    let out = git(root, no_hooks)?
        .args(["rev-parse", "--path-format=absolute", flag])
        .output()
        .map_err(|err| MpwError::Unavailable(format!("git rev-parse: {err}")))?;
    Ok(PathBuf::from(
        checked(out, flag)?.trim_end_matches(['\r', '\n']),
    ))
}

pub(crate) fn git(root: &Path, no_hooks: &Path) -> Result<Command> {
    let mut command = Command::new(crate::runner::executable("git", None)?);
    command
        .current_dir(root)
        .arg("-c")
        .arg(format!("core.hooksPath={}", no_hooks.display()))
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null());
    Ok(command)
}

pub(crate) fn checked(output: Output, action: &str) -> Result<String> {
    if !output.status.success() {
        return Err(MpwError::Unavailable(format!(
            "git {action}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout)
        .map_err(|err| MpwError::Unavailable(format!("git {action}: {err}")))
}
