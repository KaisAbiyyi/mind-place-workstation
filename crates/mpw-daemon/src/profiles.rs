//! The accounts MPW knows, in `MPW_HOME/profiles.json` (`MPW-WP26`).
//!
//! Every Claude account is a login folder of its own below `MPW_HOME`. The login folders the
//! terminal uses (`.claude`, `.claude-*` in the user's home) are only found and asked whether
//! they are signed in, so the owner can be offered a separate login for each. No session, plan,
//! login or logout ever runs on them. Antigravity has one login for the whole system.

use crate::agents::AgentProvider;
use crate::home::{Home, DEFAULT_PROFILE};
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const SYSTEM_PROFILE: &str = "system";
const FILE: &str = "profiles.json";
const VERSION: u32 = 1;
const MAX_PROFILES: usize = 16;
const MAX_LABEL: usize = 40;
/// How many terminal login folders are looked at (D1).
const MAX_FOLDERS: usize = 8;
const DEFAULT_LABEL: &str = "Claude (Mind Place)";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    /// A login folder of MPW's own.
    Isolated,
    /// The one login of the system (`agy`).
    System,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Profile {
    /// `default`, `system`, or a ULID in lower case. It never changes.
    pub id: String,
    pub provider: AgentProvider,
    pub kind: ProfileKind,
    pub label: String,
    /// Whether sessions may use it. A detached profile stays, so earlier sessions and the
    /// ledger keep its name.
    pub enabled: bool,
    /// Nobody was ever seen signed in to it; it is attached the first time it is ready.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    /// The owner detached a pending one, which stops it from waiting for its first login.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub detached: bool,
    /// The folder of the earlier setup while nothing claimed it; the first separate login does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unused: bool,
    /// Name of the terminal login folder this separate login was offered for. A name only:
    /// MPW cannot know which account was signed in to afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found_as: Option<String>,
}

impl Profile {
    /// Still waiting for its first login, so it has a login button and is attached once ready.
    pub(crate) fn waiting(&self) -> bool {
        self.pending && !self.detached
    }
}

/// The contents of `profiles.json`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Stored {
    version: u32,
    /// The owner chose "later" for the accounts that were found.
    #[serde(default)]
    pub setup_skipped: bool,
    pub profiles: Vec<Profile>,
}

/// The id recorded for a session, or the one of a session from before there were profiles.
pub(crate) fn recorded(id: Option<&str>, provider: AgentProvider) -> String {
    id.unwrap_or(match provider {
        AgentProvider::Claude => DEFAULT_PROFILE,
        AgentProvider::Agy => SYSTEM_PROFILE,
    })
    .to_owned()
}

pub(crate) fn label(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_LABEL || text.chars().any(char::is_control) {
        return Err(MpwError::InvalidInput(format!(
            "a name has 1 to {MAX_LABEL} characters and no control characters"
        )));
    }
    Ok(text.to_owned())
}

/// `Claude A`, `Claude B` …, skipping the names in `taken`.
pub(crate) fn next_label(taken: &[&str]) -> String {
    ('A'..='Z')
        .map(|letter| format!("Claude {letter}"))
        .find(|name| !taken.contains(&name.as_str()))
        .unwrap_or_else(|| DEFAULT_LABEL.to_owned())
}

/// Ids name folders, so anything else in the file is refused.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

fn valid(profiles: &[Profile]) -> bool {
    let mut ids = std::collections::BTreeSet::new();
    profiles.iter().all(|profile| {
        let shape = match profile.provider {
            AgentProvider::Claude => {
                profile.kind == ProfileKind::Isolated && profile.id != SYSTEM_PROFILE
            }
            AgentProvider::Agy => {
                profile.kind == ProfileKind::System && profile.id == SYSTEM_PROFILE
            }
        };
        shape && valid_id(&profile.id) && label(&profile.label).is_ok() && ids.insert(&profile.id)
    })
}

/// `None` when there is no file yet. A damaged or newer file is an error and is left as it is.
pub(crate) fn load(home: &Home) -> Result<Option<Stored>> {
    let broken = |why: &str| {
        MpwError::Unavailable(format!(
            "MPW_HOME {FILE} {why}; no account is used until it is repaired"
        ))
    };
    let bytes = match fs::read(home.root().join(FILE)) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(broken(&format!("cannot be read ({err})"))),
    };
    let version = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|value| value["version"].as_u64())
        .ok_or_else(|| broken("is damaged"))?;
    if version != u64::from(VERSION) {
        return Err(broken("was written by another version of MPW"));
    }
    let stored: Stored = serde_json::from_slice(&bytes).map_err(|_| broken("is damaged"))?;
    if !valid(&stored.profiles) {
        return Err(broken("is damaged"));
    }
    Ok(Some(stored))
}

pub(crate) fn save(home: &Home, stored: &Stored) -> Result<()> {
    if stored.profiles.len() > MAX_PROFILES {
        return Err(MpwError::InvalidInput(format!(
            "at most {MAX_PROFILES} accounts can be kept"
        )));
    }
    home.write(FILE, &crate::runtime::encode(stored)?)
}

/// Whether the login folder of the single-account setup (`MPW-WP25`) was ever used.
pub(crate) fn default_folder_used(home: &Home) -> bool {
    fs::read_dir(home.root().join("agents/claude").join(DEFAULT_PROFILE))
        .is_ok_and(|mut entries| entries.next().is_some())
}

/// What a home that has no `profiles.json` yet starts with (`MPW-WP26` §8). `default` says
/// whether the login folder of the earlier setup exists, and if so whether to keep it in use.
pub(crate) fn initial(default: Option<bool>) -> Stored {
    let claude = default.map(|keep| Profile {
        id: DEFAULT_PROFILE.into(),
        provider: AgentProvider::Claude,
        kind: ProfileKind::Isolated,
        label: DEFAULT_LABEL.into(),
        enabled: keep,
        pending: !keep,
        detached: false,
        unused: !keep,
        found_as: None,
    });
    let agy = Profile {
        id: SYSTEM_PROFILE.into(),
        provider: AgentProvider::Agy,
        kind: ProfileKind::System,
        label: "Antigravity".into(),
        enabled: true,
        pending: false,
        detached: false,
        unused: false,
        found_as: None,
    };
    Stored {
        version: VERSION,
        setup_skipped: false,
        profiles: claude.into_iter().chain([agy]).collect(),
    }
}

/// The account a request is for (`MPW-WP26` §6): the one it names, else the one the project used
/// last, else the only one of that provider. MPW never moves on to another account by itself.
pub(crate) fn select(
    profiles: &[Profile],
    provider: AgentProvider,
    named: Option<&str>,
    last: Option<&str>,
) -> Result<String> {
    let usable = |profile: &&Profile| profile.enabled && profile.provider == provider;
    if let Some(id) = named {
        let profile = profiles
            .iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| MpwError::InvalidInput("no account with that id".into()))?;
        if profile.provider != provider {
            return Err(MpwError::InvalidInput(
                "that account belongs to another provider".into(),
            ));
        }
        if profile.waiting() {
            return Err(MpwError::NotClaimable(format!(
                "{} is not signed in; finish its setup in Settings first",
                profile.label
            )));
        }
        if !profile.enabled {
            return Err(MpwError::NotClaimable(format!(
                "{} is detached from Mind Place; enable it again in Settings",
                profile.label
            )));
        }
        return Ok(profile.id.clone());
    }
    if let Some(profile) = last.and_then(|id| {
        profiles
            .iter()
            .filter(usable)
            .find(|profile| profile.id == id)
    }) {
        return Ok(profile.id.clone());
    }
    let mut found = profiles.iter().filter(usable);
    match (found.next(), found.next()) {
        (Some(only), None) => Ok(only.id.clone()),
        (None, _) => Err(MpwError::NotClaimable(format!(
            "{} is not signed in; finish its setup in Settings first",
            provider.as_str()
        ))),
        _ => Err(MpwError::NotClaimable(
            "profile_required: choose which account to use".into(),
        )),
    }
}

/// The account of a task session dispatched by a daemon without a workspace, which has no
/// screen to manage accounts: the folder of `MPW-WP25` unless the home says otherwise.
pub(crate) fn for_dispatch(
    home: &Home,
    provider: AgentProvider,
    named: Option<&str>,
) -> Result<String> {
    let Some(Stored { profiles, .. }) = load(home)? else {
        let only = recorded(None, provider);
        return match named {
            Some(id) if id != only => Err(MpwError::InvalidInput("no account with that id".into())),
            _ => Ok(only),
        };
    };
    if named.is_none()
        && !profiles
            .iter()
            .any(|profile| profile.enabled && profile.provider == provider)
    {
        return Ok(recorded(None, provider));
    }
    select(&profiles, provider, named, None)
}

/// The user's home folder, where the terminal keeps its login folders.
pub(crate) fn user_home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// A real folder, not a link or junction.
fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

/// D1: the names of the direct children of `home` called `.claude` or `.claude-*` that are real
/// folders, `.claude` first, at most eight. Nothing inside them is listed.
pub(crate) fn terminal_folders(home: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(home) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name == ".claude"
                || name
                    .strip_prefix(".claude-")
                    .is_some_and(|rest| !rest.is_empty())
        })
        .filter(|name| real_dir(&home.join(name)))
        .collect();
    // `.claude` sorts before `.claude-…`.
    found.sort();
    found.truncate(MAX_FOLDERS);
    found
}

/// D2: a folder other than `.claude` is asked only when it holds Claude Code's own settings
/// file, which is looked for and never opened. Asking writes into the folder.
pub(crate) fn may_be_asked(home: &Path, folder: &str) -> bool {
    folder == ".claude"
        || fs::symlink_metadata(home.join(folder).join(".claude.json"))
            .is_ok_and(|metadata| metadata.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude(id: &str, enabled: bool) -> Profile {
        Profile {
            id: id.into(),
            enabled,
            ..initial(Some(true)).profiles[0].clone()
        }
    }

    #[test]
    fn an_account_is_named_remembered_or_the_only_one() {
        let claude_provider = AgentProvider::Claude;
        let two = [claude("a", true), claude("b", true), claude("c", false)];
        let pick = |named, last| select(&two, claude_provider, named, last);
        assert_eq!(pick(Some("b"), Some("a")).unwrap(), "b");
        assert_eq!(pick(None, Some("b")).unwrap(), "b");
        let asked = pick(None, None).unwrap_err().to_string();
        assert!(asked.contains("profile_required"), "{asked}");
        // A detached account is not remembered, and two others stay a choice for the owner.
        assert!(pick(None, Some("c")).is_err());
        assert!(pick(Some("c"), None).is_err());
        assert!(pick(Some("nobody"), None).is_err());
        assert!(select(&two, AgentProvider::Agy, Some("a"), None).is_err());
        let one = [claude("a", true), claude("b", false)];
        assert_eq!(select(&one, claude_provider, None, Some("b")).unwrap(), "a");
        assert!(select(&one[1..], claude_provider, None, None).is_err());
    }

    #[test]
    fn a_damaged_or_newer_file_is_reported_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(&dir.path().join("home")).unwrap();
        assert!(load(&home).unwrap().is_none());
        save(&home, &initial(Some(false))).unwrap();
        let profiles = load(&home).unwrap().unwrap().profiles;
        assert!(profiles[0].pending && !profiles[0].enabled && profiles[1].enabled);
        assert_eq!(initial(None).profiles.len(), 1);
        for text in [
            "{",
            r#"{"version":2,"profiles":[]}"#,
            r#"{"version":1,"profiles":[{"id":"../x","provider":"claude","kind":"isolated","label":"x","enabled":true}]}"#,
        ] {
            fs::write(home.root().join(FILE), text).unwrap();
            assert!(load(&home).is_err(), "{text}");
            assert!(for_dispatch(&home, AgentProvider::Claude, None).is_err());
            assert_eq!(fs::read_to_string(home.root().join(FILE)).unwrap(), text);
        }
    }

    #[test]
    fn a_single_project_daemon_keeps_the_folder_it_had() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(&dir.path().join("home")).unwrap();
        let pick = || for_dispatch(&home, AgentProvider::Claude, None);
        assert_eq!(pick().unwrap(), DEFAULT_PROFILE);
        save(&home, &initial(Some(false))).unwrap();
        assert_eq!(pick().unwrap(), DEFAULT_PROFILE);
        let mut two = initial(Some(true));
        two.profiles.push(claude("b", true));
        save(&home, &two).unwrap();
        assert!(pick().is_err());
    }

    #[test]
    fn only_real_terminal_folders_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        for name in [
            ".claude",
            ".claude-b",
            ".claude-empty",
            ".claudex",
            ".claude-",
        ] {
            fs::create_dir(home.join(name)).unwrap();
        }
        fs::write(home.join(".claude.json"), "{}").unwrap();
        fs::write(home.join(".claude-file"), "").unwrap();
        fs::write(home.join(".claude-b/.claude.json"), "{}").unwrap();
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(home.join(".claude-link"))
            .arg(home.join(".claude-b"))
            .output()
            .unwrap()
            .status
            .success();
        #[cfg(unix)]
        let linked =
            std::os::unix::fs::symlink(home.join(".claude-b"), home.join(".claude-link")).is_ok();
        assert!(linked);
        let found = terminal_folders(home);
        assert_eq!(found, [".claude", ".claude-b", ".claude-empty"]);
        let asked: Vec<_> = found
            .iter()
            .filter(|folder| may_be_asked(home, folder))
            .collect();
        assert_eq!(asked, [".claude", ".claude-b"]);

        for number in 0..12 {
            fs::create_dir(home.join(format!(".claude-{number:02}"))).unwrap();
        }
        let found = terminal_folders(home);
        assert_eq!(found.len(), MAX_FOLDERS);
        assert_eq!(found[0], ".claude");
    }

    #[test]
    fn names_are_checked_and_suggested() {
        assert_eq!(label("  Kantor ").unwrap(), "Kantor");
        assert!(label(" ").is_err() && label("a\nb").is_err() && label(&"x".repeat(41)).is_err());
        assert_eq!(next_label(&["Claude A", "Claude C"]), "Claude B");
    }
}
