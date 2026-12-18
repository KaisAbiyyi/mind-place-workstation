//! `MPW_HOME`: the one folder where the workstation keeps its own data (`MPW-WP25`).
//!
//! ```text
//! projects.json               registry of project folders
//! settings.json               owner preferences (default mode)
//! sessions.json, logs\        free agent sessions and their terminal output
//! plans\<project>\            what an agent proposed for an initialization
//! agents\<provider>\<profile> login folder of a provider; only the provider reads it
//! daemon\                     lock, endpoint and owner token of the workspace daemon
//! ```

use crate::runtime::{save, unavailable};
use crate::worktree;
use mpw_core::{MpwError, Result};
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};

/// Names the folder; it wins over the platform default.
pub const HOME_VARIABLE: &str = "MPW_HOME";
pub const DEFAULT_PROFILE: &str = "default";

/// The home folder, created on open.
#[derive(Clone, Debug)]
pub struct Home {
    root: PathBuf,
}

/// `MPW_HOME`, else `%LOCALAPPDATA%\MindPlaceWorkstation` (or the XDG data folder).
pub fn default_root() -> Result<PathBuf> {
    let variable = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if let Some(set) = std::env::var_os(HOME_VARIABLE).filter(|value| !value.is_empty()) {
        let path = PathBuf::from(set);
        return if path.is_absolute() {
            Ok(path)
        } else {
            Err(MpwError::InvalidInput(
                "MPW_HOME must be an absolute path".into(),
            ))
        };
    }
    if cfg!(windows) {
        variable("LOCALAPPDATA").map(|base| base.join("MindPlaceWorkstation"))
    } else {
        variable("XDG_DATA_HOME")
            .or_else(|| variable("HOME").map(|home| home.join(".local/share")))
            .map(|base| base.join("mindplace-workstation"))
    }
    .ok_or_else(|| MpwError::Unavailable("no folder for MPW_HOME; set MPW_HOME".into()))
}

/// A path without the `\\?\` prefix that `canonicalize` adds on Windows.
pub(crate) fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// The path with every link resolved, in its usual form.
pub(crate) fn resolved(path: &Path) -> Result<PathBuf> {
    path.canonicalize()
        .map(plain)
        .map_err(|err| MpwError::InvalidInput(format!("{}: {err}", path.display())))
}

/// Whether `path` is `base` or lies inside it. Letter case does not count on Windows.
pub(crate) fn within(path: &Path, base: &Path) -> bool {
    let parts = |path: &Path| -> Vec<String> {
        path.components()
            .filter(|part| !matches!(part, Component::CurDir))
            .map(|part| {
                let text = part.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) {
                    text.to_lowercase()
                } else {
                    text
                }
            })
            .collect()
    };
    parts(path).starts_with(&parts(base))
}

impl Home {
    /// Creates the folder when it is missing. It must not lie inside a project.
    pub fn open(root: &Path) -> Result<Self> {
        if !root.is_absolute() {
            return Err(MpwError::InvalidInput(
                "MPW_HOME must be an absolute path".into(),
            ));
        }
        if root
            .ancestors()
            .any(|dir| dir.join(".mindplace/log").is_dir())
        {
            return Err(MpwError::InvalidInput(
                "MPW_HOME must not be inside a project folder".into(),
            ));
        }
        fs::create_dir_all(root).map_err(|err| {
            MpwError::Unavailable(format!("create MPW_HOME {}: {err}", root.display()))
        })?;
        let home = Self {
            root: resolved(root)?,
        };
        for child in ["agents", "daemon", "logs", "plans"] {
            worktree::directory(&home.root.join(child))?;
        }
        Ok(home)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn daemon_dir(&self) -> PathBuf {
        self.root.join("daemon")
    }

    pub(crate) fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub(crate) fn plan_dir(&self, project: &str) -> PathBuf {
        self.root.join("plans").join(project)
    }

    /// The login folder of a provider profile. MPW creates it and hands its path to the
    /// provider; what the provider keeps there is not MPW's to read.
    pub(crate) fn profile(&self, provider: &str, profile: &str) -> Result<PathBuf> {
        let plain = |name: &str| {
            !name.is_empty()
                && name.len() <= 32
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        };
        if !plain(provider) || !plain(profile) {
            return Err(MpwError::InvalidInput("invalid provider profile".into()));
        }
        let provider = self.root.join("agents").join(provider);
        worktree::directory(&provider)?;
        let dir = provider.join(profile);
        worktree::directory(&dir)?;
        Ok(dir)
    }

    /// One workspace daemon per home.
    pub(crate) fn lock(&self) -> Result<File> {
        let path = self.daemon_dir().join("daemon.lock");
        if fs::symlink_metadata(&path).is_ok_and(|metadata| !metadata.is_file()) {
            return Err(MpwError::ContractViolation(
                "daemon lock must be a regular file".into(),
            ));
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(unavailable)?;
        lock.try_lock().map_err(|err| {
            MpwError::Unavailable(format!("daemon lock for {}: {err}", self.root.display()))
        })?;
        Ok(lock)
    }

    pub(crate) fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        save(&self.root.join(name), bytes)
    }

    /// Reads a JSON file of the home; a missing one is its default.
    pub(crate) fn read<T: serde::de::DeserializeOwned + Default>(&self, name: &str) -> Result<T> {
        match fs::read(self.root.join(name)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|err| MpwError::Unavailable(format!("MPW_HOME {name}: {err}"))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            Err(err) => Err(MpwError::Unavailable(format!("MPW_HOME {name}: {err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_creates_its_folders_and_refuses_a_project() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(&dir.path().join("home")).unwrap();
        assert!(home.root().join("agents").is_dir());
        let profile = home.profile("claude", DEFAULT_PROFILE).unwrap();
        assert!(profile.ends_with("agents/claude/default") && profile.is_dir());
        assert!(home.profile("claude", "../x").is_err());
        assert!(home.profile("Claude", "default").is_err());

        let project = dir.path().join("project");
        fs::create_dir_all(project.join(".mindplace/log")).unwrap();
        assert!(Home::open(&project.join("home")).is_err());
        assert!(Home::open(Path::new("relative")).is_err());
    }

    #[test]
    fn one_daemon_holds_the_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let held = home.lock().unwrap();
        assert!(home.lock().is_err());
        drop(held);
        home.lock().unwrap();
    }

    #[test]
    fn within_compares_whole_components() {
        let base = std::env::temp_dir().join("abc");
        assert!(within(&base, &base));
        assert!(within(&base.join("d"), &base));
        assert!(!within(&std::env::temp_dir().join("abcd"), &base));
    }
}
