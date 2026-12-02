//! Finding the project and opening its state.
//!
//! Claims are exclusive only when every session uses the same root, so a linked Git
//! worktree (one per task) always resolves to the main checkout. Task and rule specs are
//! read from that same root: a rule added on a task branch has no effect until it is
//! merged and the main checkout has it.

use crate::args::{usage, Args};
use mpw_core::{ClaimStore, MpwError, Result, SqliteStore};
use std::path::{Path, PathBuf};
use std::process::Command;

const PROJECT_ENV: &str = "MPW_PROJECT";
const LOG_DIR: &str = ".mindplace/log";

/// A project opened for one command.
pub struct Session {
    /// The main checkout the claims and specs belong to.
    pub root: PathBuf,
    pub index: SqliteStore,
    pub claims: ClaimStore,
    /// The `--project` value, repeated in suggested commands.
    pub project_flag: Option<String>,
}

impl Session {
    /// Opens the project named by `--project`, `MPW_PROJECT` or the current directory.
    ///
    /// The index is rebuilt from the op log in memory on every command, so a claim is
    /// never decided on a stale index.
    pub fn open(args: &mut Args) -> Result<Self> {
        let project_flag = args.take("project");
        let given = project_flag.clone().or_else(|| {
            std::env::var(PROJECT_ENV)
                .ok()
                .filter(|value| !value.is_empty())
        });
        let current = std::env::current_dir()
            .map_err(|err| MpwError::Unavailable(format!("current directory: {err}")))?;
        let root = locate(given.as_deref().map(Path::new), &current)?;
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild(&root)?;
        let claims = ClaimStore::open_project(&root)?;
        Ok(Self {
            root,
            index,
            claims,
            project_flag,
        })
    }
}

pub(crate) fn locate(given: Option<&Path>, current: &Path) -> Result<PathBuf> {
    let start = given.unwrap_or(current);
    if !start.is_dir() {
        return Err(usage(format!("{} is not a directory", start.display())));
    }
    let root = match git_layout(start) {
        Some(layout) if layout.git_dir != layout.common_dir => main_checkout(&layout)?,
        Some(layout) => given.map_or(layout.top_level, Path::to_path_buf),
        None => match given {
            Some(given) => given.to_path_buf(),
            None => start
                .ancestors()
                .find(|dir| dir.join(LOG_DIR).is_dir())
                .unwrap_or(start)
                .to_path_buf(),
        },
    };
    if !root.join(LOG_DIR).is_dir() {
        return Err(usage(format!(
            "{} has no {LOG_DIR}; run inside an MPW project or pass --project <dir>",
            root.display()
        )));
    }
    Ok(root)
}

struct GitLayout {
    git_dir: PathBuf,
    common_dir: PathBuf,
    top_level: PathBuf,
}

/// `None` outside a Git working tree or without Git.
fn git_layout(dir: &Path) -> Option<GitLayout> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
            "--show-toplevel",
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8(output.stdout).ok()?;
    let mut lines = text.lines().map(PathBuf::from);
    Some(GitLayout {
        git_dir: lines.next()?,
        common_dir: lines.next()?,
        top_level: lines.next()?,
    })
}

fn main_checkout(layout: &GitLayout) -> Result<PathBuf> {
    layout
        .common_dir
        .parent()
        .filter(|_| {
            layout
                .common_dir
                .file_name()
                .is_some_and(|name| name == ".git")
        })
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            usage(format!(
                "cannot find the main checkout of worktree {}",
                layout.top_level.display()
            ))
        })
}
