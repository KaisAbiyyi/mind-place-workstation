//! The small local configuration: which project folder and which evaluation data root to use.
//!
//! It lives in one JSON file in the app's config folder, so the owner picks the folders once
//! with the native dialog and never types a path. Nothing secret is stored here.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "config.json";
const MAX_CONFIG_BYTES: u64 = 16 * 1024;

/// The owner's folder choices. Both are optional until chosen.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Config {
    /// The project folder the daemon serves (a git repository).
    pub project: Option<PathBuf>,
    /// Where evaluation experiments live. `None` leaves the daemon's default
    /// (`<project>/.mindplace/eval`).
    pub eval_root: Option<PathBuf>,
}

impl Config {
    /// Reads `config.json` from `dir`. A missing file is the empty configuration; a damaged one
    /// is an error the caller can show, never a reason to guess.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(FILE_NAME);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
        };
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(file, MAX_CONFIG_BYTES + 1),
            &mut bytes,
        )
        .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(format!("{} is too large", path.display()));
        }
        serde_json::from_slice(&bytes)
            .map_err(|err| format!("{} is not valid: {err}", path.display()))
    }

    /// Writes `config.json` into `dir`, creating the folder. The file is replaced whole.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        let text = serde_json::to_vec_pretty(self).map_err(|err| err.to_string())?;
        let target = dir.join(FILE_NAME);
        let staging = dir.join(format!("{FILE_NAME}.tmp"));
        fs::write(&staging, text)
            .map_err(|err| format!("cannot write {}: {err}", staging.display()))?;
        fs::rename(&staging, &target)
            .map_err(|err| format!("cannot replace {}: {err}", target.display()))
    }
}

/// Checks a project folder choice and returns it as an absolute path.
///
/// The daemon refuses a folder without `.mindplace/log`. It also writes the owner credential only
/// into a real `.git` folder, and the app needs that credential, so a folder without either cannot
/// work and is refused here with a clear reason.
pub fn validate_project(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("choose a project folder".into());
    }
    let absolute = absolute_dir(path, "project folder")?;
    if !absolute.join(".git").is_dir() {
        return Err(format!(
            "{} is not a git repository root (no .git folder); choose the project's own folder",
            absolute.display()
        ));
    }
    if !absolute.join(".mindplace").join("log").is_dir() {
        return Err(format!(
            "{} is not an MPW project (no .mindplace/log folder); choose the folder the daemon should serve",
            absolute.display()
        ));
    }
    Ok(absolute)
}

/// Checks an evaluation data root choice. It may not exist yet (the daemon creates it), but if
/// it does it must be a folder.
pub fn validate_eval_root(path: &Path) -> Result<PathBuf, String> {
    let absolute = std::path::absolute(path)
        .map_err(|err| format!("evaluation folder {}: {err}", path.display()))?;
    if absolute.exists() && !absolute.is_dir() {
        return Err(format!("{} is not a folder", absolute.display()));
    }
    Ok(clean(absolute))
}

fn absolute_dir(path: &Path, what: &str) -> Result<PathBuf, String> {
    let canonical =
        fs::canonicalize(path).map_err(|err| format!("{what} {}: {err}", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{what} {} is not a folder", path.display()));
    }
    Ok(clean(canonical))
}

/// Windows canonicalisation yields `\\?\C:\...`; the daemon and git want the plain form.
fn clean(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_config_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(Config::load(dir.path()), Ok(Config::default()));
    }

    #[test]
    fn config_round_trips_and_replaces() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("nested");
        let config = Config {
            project: Some(PathBuf::from("D:/work/project")),
            eval_root: Some(PathBuf::from("D:/work/eval")),
        };
        config.save(&nested).expect("save");
        assert_eq!(Config::load(&nested), Ok(config));
        let next = Config {
            project: Some(PathBuf::from("D:/other")),
            eval_root: None,
        };
        next.save(&nested).expect("save again");
        assert_eq!(Config::load(&nested), Ok(next));
        assert!(!nested.join("config.json.tmp").exists());
    }

    #[test]
    fn damaged_or_oversized_config_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join(FILE_NAME), b"{ not json").expect("write");
        assert!(Config::load(dir.path()).is_err());
        fs::write(
            dir.path().join(FILE_NAME),
            vec![b' '; MAX_CONFIG_BYTES as usize + 1],
        )
        .expect("write");
        assert!(Config::load(dir.path()).unwrap_err().contains("too large"));
    }

    #[test]
    fn project_must_be_a_git_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(validate_project(Path::new("")).is_err());
        assert!(validate_project(&dir.path().join("missing")).is_err());
        let err = validate_project(dir.path()).unwrap_err();
        assert!(err.contains("not a git repository"), "{err}");
        // A `.git` file (a linked worktree) does not carry the daemon's owner credential.
        fs::write(dir.path().join(".git"), b"gitdir: elsewhere").expect("write");
        assert!(validate_project(dir.path()).is_err());
        fs::remove_file(dir.path().join(".git")).expect("remove");
        fs::create_dir(dir.path().join(".git")).expect("mkdir");
        let err = validate_project(dir.path()).unwrap_err();
        assert!(err.contains("not an MPW project"), "{err}");
        fs::create_dir_all(dir.path().join(".mindplace/log")).expect("mkdir");
        let ok = validate_project(dir.path()).expect("git root");
        assert!(ok.is_absolute());
        assert!(!ok.to_string_lossy().starts_with(r"\\?\"));
    }

    #[test]
    fn eval_root_may_be_new_but_not_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(validate_eval_root(&dir.path().join("fresh")).is_ok());
        assert!(validate_eval_root(dir.path()).is_ok());
        let file = dir.path().join("file");
        fs::write(&file, b"x").expect("write");
        assert!(validate_eval_root(&file).is_err());
    }

    #[test]
    fn verbatim_prefix_is_dropped_but_unc_is_kept() {
        assert_eq!(
            clean(PathBuf::from(r"\\?\C:\a\b")),
            PathBuf::from(r"C:\a\b")
        );
        assert_eq!(
            clean(PathBuf::from(r"\\?\UNC\host\share")),
            PathBuf::from(r"\\?\UNC\host\share")
        );
        assert_eq!(clean(PathBuf::from("rel/path")), PathBuf::from("rel/path"));
    }
}
