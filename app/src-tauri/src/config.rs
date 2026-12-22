//! The small local configuration: which data folder (`MPW_HOME`) and which evaluation data root
//! to use. The projects themselves are on the daemon's own list in the data folder.
//!
//! It lives in one JSON file in the app's config folder, so the owner picks the folders once
//! with the native dialog and never types a path. Nothing secret is stored here.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "config.json";
/// The name of the data folder, where this app makes one.
const HOME_NAME: &str = "MindPlaceWorkstation";
const MAX_CONFIG_BYTES: u64 = 16 * 1024;

/// The owner's folder choices. All are optional.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Config {
    /// The one project of a WP24 setup. It goes to the daemon's list once and is then dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<PathBuf>,
    /// Where evaluation experiments live. `None` leaves the daemon's default (`<home>/eval`).
    #[serde(default)]
    pub eval_root: Option<PathBuf>,
    /// The data folder (`MPW_HOME`). `None` is [`default_home`].
    #[serde(default)]
    pub home: Option<PathBuf>,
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

impl Config {
    /// The project of a WP24 setup that the daemon should put on its list, if its folder is
    /// there. Experiments kept inside that project stay where they are: their folder becomes
    /// an explicit choice.
    pub fn take_over(&mut self) -> Option<PathBuf> {
        let project = self.project.clone().filter(|path| path.is_dir())?;
        if self.eval_root.is_none() {
            self.eval_root =
                Some(project.join(".mindplace").join("eval")).filter(|path| path.is_dir());
        }
        Some(project)
    }
}

/// Whether the daemon of the data folder `home` has `project` on its list. A daemon that could
/// not add it only says so in its log, so the list itself is asked.
pub fn on_daemon_list(home: &Path, project: &Path) -> bool {
    #[derive(Deserialize)]
    struct Listed {
        path: PathBuf,
    }
    let listed = fs::read(home.join("projects.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<Listed>>(&bytes).ok())
        .unwrap_or_default();
    let Ok(wanted) = fs::canonicalize(project) else {
        return false;
    };
    listed
        .iter()
        .any(|entry| fs::canonicalize(&entry.path).is_ok_and(|path| path == wanted))
}

/// `%LOCALAPPDATA%\MindPlaceWorkstation`, or the XDG data folder: the daemon's own default.
pub fn default_home() -> Result<PathBuf, String> {
    let variable = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if cfg!(windows) {
        variable("LOCALAPPDATA").map(|base| base.join(HOME_NAME))
    } else {
        variable("XDG_DATA_HOME")
            .or_else(|| variable("HOME").map(|home| home.join(".local").join("share")))
            .map(|base| base.join("mindplace-workstation"))
    }
    .ok_or_else(|| "no folder for the data of Mind Place Workstation".into())
}

/// Checks a data folder choice. It may not exist yet, and it must not be inside a project.
pub fn validate_home(path: &Path) -> Result<PathBuf, String> {
    let absolute = validate_folder(path, "data folder")?;
    if absolute
        .ancestors()
        .any(|dir| dir.join(".git").exists() || dir.join(".mindplace").join("log").is_dir())
    {
        return Err(format!(
            "{} is inside a project or repository; choose a folder outside it",
            absolute.display()
        ));
    }
    Ok(absolute)
}

/// The data folder for a folder picked in the dialog: the folder itself when it is empty or
/// already holds this app's data, else a new folder in it, so nothing is mixed with other files.
pub fn home_in(picked: &Path) -> Result<PathBuf, String> {
    let absolute = absolute_dir(picked, "data folder")?;
    let ours = absolute.join("daemon").is_dir() && absolute.join("agents").is_dir();
    let empty = fs::read_dir(&absolute).is_ok_and(|mut entries| entries.next().is_none());
    validate_home(&if ours || empty {
        absolute
    } else {
        absolute.join(HOME_NAME)
    })
}

/// Checks an evaluation data root choice. It may not exist yet (the daemon creates it), but if
/// it does it must be a folder.
pub fn validate_eval_root(path: &Path) -> Result<PathBuf, String> {
    validate_folder(path, "evaluation folder")
}

fn validate_folder(path: &Path, what: &str) -> Result<PathBuf, String> {
    let absolute =
        std::path::absolute(path).map_err(|err| format!("{what} {}: {err}", path.display()))?;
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
            home: Some(PathBuf::from("D:/work/home")),
        };
        config.save(&nested).expect("save");
        assert_eq!(Config::load(&nested), Ok(config));
        let next = Config {
            home: Some(PathBuf::from("D:/other")),
            ..Config::default()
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
    fn a_wp24_config_hands_its_project_over_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let project = dir.path().join("project");
        // The file exactly as WP24 wrote it.
        let old = serde_json::json!({ "project": project, "eval_root": null });
        fs::write(dir.path().join(FILE_NAME), old.to_string()).expect("write");
        let mut config = Config::load(dir.path()).expect("an old file still loads");
        assert_eq!(config.home, None);
        // A folder that is not there now is kept for later, not lost.
        assert_eq!(config.take_over(), None);
        assert!(config.project.is_some());
        fs::create_dir_all(project.join(".mindplace/eval")).expect("mkdir");
        assert_eq!(config.take_over(), Some(project.clone()));
        assert_eq!(config.eval_root, Some(project.join(".mindplace/eval")));
        config.project = None;
        config.save(dir.path()).expect("save");
        let text = fs::read_to_string(dir.path().join(FILE_NAME)).expect("read");
        assert!(!text.contains("\"project\""), "{text}");
    }

    #[test]
    fn a_project_counts_as_handed_over_only_once_it_is_on_the_list() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (home, project, other) = (
            dir.path().join("home"),
            dir.path().join("project"),
            dir.path().join("other"),
        );
        for folder in [&home, &project, &other] {
            fs::create_dir_all(folder).expect("mkdir");
        }
        // No list yet, and a list without it: the daemon did not take the project.
        assert!(!on_daemon_list(&home, &project));
        let list = |path: &Path| {
            let text = serde_json::json!([{ "id": "a", "path": path, "name": "a" }]);
            fs::write(home.join("projects.json"), text.to_string()).expect("write");
        };
        list(&other);
        assert!(!on_daemon_list(&home, &project));
        list(&project);
        assert!(on_daemon_list(&home, &project));
        assert!(on_daemon_list(&home, &project.join(".")));
    }

    #[test]
    fn the_data_folder_is_never_mixed_with_other_files_or_put_in_a_project() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = clean(fs::canonicalize(dir.path()).expect("canonical"));
        assert_eq!(home_in(dir.path()), Ok(root.clone()), "an empty folder");
        fs::write(dir.path().join("letter.txt"), b"mine").expect("write");
        assert_eq!(home_in(dir.path()), Ok(root.join(HOME_NAME)));
        let ours = dir.path().join("ours");
        fs::create_dir_all(ours.join("daemon")).expect("mkdir");
        fs::create_dir_all(ours.join("agents")).expect("mkdir");
        assert_eq!(home_in(&ours), Ok(root.join("ours")));
        fs::create_dir_all(dir.path().join("repo/.git")).expect("mkdir");
        fs::create_dir_all(dir.path().join("repo/sub")).expect("mkdir");
        assert!(home_in(&dir.path().join("repo/sub")).is_err());
        assert!(home_in(&dir.path().join("missing")).is_err());
        assert!(default_home().expect("a default").is_absolute());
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
