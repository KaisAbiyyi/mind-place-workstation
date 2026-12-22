//! The registry of project folders in `MPW_HOME/projects.json` (`MPW-WP25`).
//!
//! Adding a folder changes nothing in it, and removing an entry never touches it. Clients
//! address a project by its registry id; the path stays in the daemon.

use crate::home::{resolved, within, Home};
use crate::runtime::unavailable;
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const FILE: &str = "projects.json";
const MAX_PROJECTS: usize = 200;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectState {
    /// On the list only; the folder has no store yet.
    Registered,
    /// An initialization plan is being made or reviewed.
    Initializing,
    Ready,
    Error,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    /// ULID in lower case.
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub state: ProjectState,
    pub added_at_ms: i64,
    /// Why the state is `error`, in words for the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Steps that ran before an initialization failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
    /// Id of the account a session or plan of this project ran as last (`MPW-WP26`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_profile: Option<String>,
}

#[derive(Debug)]
pub struct Registry {
    home: Home,
    entries: Mutex<Vec<Entry>>,
}

/// A ULID for `timestamp`, in the upper-case form the op log uses.
pub(crate) fn ulid(timestamp: i64) -> Result<String> {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes[6..]).map_err(unavailable)?;
    bytes[..6].copy_from_slice(&(timestamp as u64).to_be_bytes()[2..]);
    let mut value = u128::from_be_bytes(bytes);
    let mut output = ['0'; 26];
    for digit in output.iter_mut().rev() {
        *digit = char::from(ALPHABET[(value & 31) as usize]);
        value >>= 5;
    }
    Ok(output.into_iter().collect())
}

fn refuse(message: &str) -> MpwError {
    MpwError::InvalidInput(message.into())
}

/// Folders that hold the system or a whole user, each with whether its inside counts too.
fn reserved() -> Vec<(PathBuf, bool)> {
    let mut found = Vec::new();
    for (name, inside) in [
        ("SystemRoot", true),
        ("ProgramFiles", true),
        ("ProgramFiles(x86)", true),
        ("ProgramW6432", true),
        ("ProgramData", true),
        ("USERPROFILE", false),
        ("HOME", false),
    ] {
        if let Some(path) = std::env::var_os(name).filter(|value| !value.is_empty()) {
            found.push((PathBuf::from(path), inside));
        }
    }
    if cfg!(unix) {
        for path in [
            "/bin", "/boot", "/dev", "/etc", "/lib", "/proc", "/sbin", "/sys", "/usr",
        ] {
            found.push((PathBuf::from(path), true));
        }
    }
    found
}

/// Checks a folder the owner picked and returns its real path (§4.4).
pub(crate) fn validate_folder(path: &Path, home: &Home, entries: &[Entry]) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(refuse("the project folder must be an absolute path"));
    }
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|err| refuse(&format!("the folder cannot be read: {err}")))?;
    // Junctions count as links here too. A linked folder could move under the daemon's feet.
    for part in path.ancestors() {
        if std::fs::symlink_metadata(part).is_ok_and(|metadata| metadata.is_symlink()) {
            return Err(refuse(
                "the path goes through a symlink or junction; choose the real folder",
            ));
        }
    }
    if !metadata.is_dir() {
        return Err(refuse("the path is not a folder"));
    }
    let path = resolved(path)?;
    if path.parent().is_none() {
        return Err(refuse("a whole drive cannot be a project"));
    }
    for (folder, inside) in reserved() {
        let folder = resolved(&folder).unwrap_or(folder);
        if within(&folder, &path) || (inside && within(&path, &folder)) {
            return Err(refuse("system and user profile folders cannot be projects"));
        }
    }
    if within(&path, home.root()) || within(home.root(), &path) {
        return Err(refuse("MPW_HOME and folders around it cannot be projects"));
    }
    for entry in entries {
        if within(&path, &entry.path) && within(&entry.path, &path) {
            return Err(refuse("this folder is already on the list"));
        }
        if within(&path, &entry.path) {
            return Err(refuse("the folder is inside a project on the list"));
        }
        if within(&entry.path, &path) {
            return Err(refuse("the folder holds a project that is on the list"));
        }
    }
    Ok(path)
}

impl Registry {
    pub fn open(home: &Home) -> Result<Self> {
        let entries: Vec<Entry> = home.read(FILE)?;
        if entries
            .iter()
            .any(|entry| within(home.root(), &entry.path) && !entry.path.as_os_str().is_empty())
        {
            return Err(refuse("MPW_HOME must not be inside a project folder"));
        }
        Ok(Self {
            home: home.clone(),
            entries: Mutex::new(entries),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Vec<Entry>>> {
        self.entries
            .lock()
            .map_err(|_| MpwError::Unavailable("project registry lock was poisoned".into()))
    }

    pub fn entries(&self) -> Result<Vec<Entry>> {
        Ok(self.lock()?.clone())
    }

    pub fn get(&self, id: &str) -> Result<Entry> {
        self.lock()?
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
            .ok_or_else(|| refuse("no project with that id"))
    }

    pub fn add(&self, path: &Path, state: ProjectState, now_ms: i64) -> Result<Entry> {
        let mut entries = self.lock()?;
        if entries.len() >= MAX_PROJECTS {
            return Err(refuse("the project list is full"));
        }
        let path = validate_folder(path, &self.home, &entries)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let entry = Entry {
            id: ulid(now_ms)?.to_ascii_lowercase(),
            path,
            name,
            state,
            added_at_ms: now_ms,
            error: None,
            steps: Vec::new(),
            last_profile: None,
        };
        let mut next = entries.clone();
        next.push(entry.clone());
        self.save(&next)?;
        *entries = next;
        Ok(entry)
    }

    pub(crate) fn set_last_profile(&self, id: &str, profile: &str) -> Result<()> {
        let mut entries = self.lock()?;
        let mut next = entries.clone();
        let Some(entry) = next.iter_mut().find(|entry| entry.id == id) else {
            return Ok(());
        };
        if entry.last_profile.as_deref() != Some(profile) {
            entry.last_profile = Some(profile.to_owned());
            self.save(&next)?;
            *entries = next;
        }
        Ok(())
    }

    /// Takes the entry off the list. The folder is left as it is.
    pub fn remove(&self, id: &str) -> Result<Entry> {
        let mut entries = self.lock()?;
        let mut next = entries.clone();
        let index = next
            .iter()
            .position(|entry| entry.id == id)
            .ok_or_else(|| refuse("no project with that id"))?;
        let removed = next.remove(index);
        self.save(&next)?;
        *entries = next;
        Ok(removed)
    }

    pub fn set_state(
        &self,
        id: &str,
        state: ProjectState,
        error: Option<String>,
        steps: Vec<String>,
    ) -> Result<Entry> {
        let mut entries = self.lock()?;
        let mut next = entries.clone();
        let entry = next
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or_else(|| refuse("no project with that id"))?;
        entry.state = state;
        entry.error = error;
        entry.steps = steps;
        let changed = entry.clone();
        self.save(&next)?;
        *entries = next;
        Ok(changed)
    }

    fn save(&self, entries: &[Entry]) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(entries).map_err(unavailable)?;
        self.home.write(FILE, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn folders_are_added_once_and_survive_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let root = resolved(dir.path()).unwrap();
        let home = Home::open(&root.join("home")).unwrap();
        let registry = Registry::open(&home).unwrap();
        let project = root.join("project");
        fs::create_dir_all(project.join("inner")).unwrap();
        let entry = registry
            .add(&project, ProjectState::Registered, 1_760_000_000_000)
            .unwrap();
        assert_eq!(entry.name, "project");
        assert_eq!(entry.id.len(), 26);
        assert_eq!(fs::read_dir(&project).unwrap().count(), 1);

        for bad in [
            project.clone(),
            project.join("inner"),
            root.clone(),
            home.root().to_path_buf(),
            home.root().join("agents"),
            root.join("missing"),
            PathBuf::from("relative"),
            root.ancestors().last().unwrap().to_path_buf(),
        ] {
            assert!(
                registry.add(&bad, ProjectState::Registered, 2).is_err(),
                "{bad:?}"
            );
        }
        for name in ["USERPROFILE", "HOME", "SystemRoot", "ProgramFiles"] {
            if let Some(path) = std::env::var_os(name).map(PathBuf::from) {
                assert!(registry.add(&path, ProjectState::Registered, 2).is_err());
            }
        }
        let file = root.join("file.txt");
        fs::write(&file, "x").unwrap();
        assert!(registry.add(&file, ProjectState::Registered, 2).is_err());

        let again = Registry::open(&home).unwrap();
        assert_eq!(again.entries().unwrap().len(), 1);
        again.remove(&entry.id).unwrap();
        assert!(project.join("inner").is_dir());
        assert!(again.get(&entry.id).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = resolved(dir.path()).unwrap();
        let home = Home::open(&root.join("home")).unwrap();
        let real = root.join("real");
        fs::create_dir_all(real.join("child")).unwrap();
        let link = root.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        for path in [link.clone(), link.join("child")] {
            let error = validate_folder(&path, &home, &[]).unwrap_err();
            assert!(error.to_string().contains("junction"), "{error}");
        }
    }
}
