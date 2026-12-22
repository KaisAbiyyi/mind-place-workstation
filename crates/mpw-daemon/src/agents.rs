//! Provider logins as the owner sees them (`MPW-WP25` §4.2).
//!
//! MPW finds the official binary, asks it for its version and its login state, and opens its
//! own login command in a terminal. It never reads, copies or records a credential: from the
//! status answer only the fields in [`ClaudeStatus`] are parsed, and the output of a login
//! terminal stays in memory.
//!
//! Each account is a profile (`MPW-WP26`, [`crate::profiles`]). The login folders of the
//! terminal are only asked whether they are signed in.

use crate::home::{resolved, Home};
use crate::profiles::{self, Profile, ProfileKind};
use crate::runner::{self, CommandSpec, PermissionMode, RunnerKind};
use crate::runtime::unavailable;
use mpw_core::claims::{Clock, SystemClock};
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const STATUS_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_STATUS_BYTES: u64 = 64 * 1024;
/// How long the rest of the output is waited for once the program itself has ended.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// The first `agy` with `login`, `login --status` and `logout` (spike S1).
const AGY_LOGIN_SINCE: [u32; 3] = [1, 5, 28];

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentProvider {
    Claude,
    Agy,
}

impl AgentProvider {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Agy];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Agy => "agy",
        }
    }

    pub(crate) fn runner(self) -> RunnerKind {
        match self {
            Self::Claude => RunnerKind::Claude,
            Self::Agy => RunnerKind::Agy,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState {
    /// Not asked yet.
    Checking,
    /// The program is not installed.
    Missing,
    SignedOut,
    Ready,
    /// The provider gave no answer MPW can rely on.
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Isolation {
    Isolated,
    System,
    Unknown,
}

/// What the program said about one login.
#[derive(Clone, Debug, Serialize)]
struct Check {
    path: Option<String>,
    version: Option<String>,
    state: LoginState,
    /// `claude.ai`, `none` …, as the provider names it.
    auth_method: Option<String>,
    expires_at: Option<Value>,
    isolation: Isolation,
    /// A short code the UI turns into words.
    reason: Option<&'static str>,
    checked_at_ms: Option<i64>,
}

impl Check {
    fn waiting(provider: AgentProvider) -> Self {
        Self {
            path: None,
            version: None,
            state: LoginState::Checking,
            auth_method: None,
            expires_at: None,
            isolation: isolation(provider),
            reason: None,
            checked_at_ms: None,
        }
    }
}

/// An account as the owner sees it.
#[derive(Clone, Debug, Serialize)]
pub struct AgentStatus {
    pub id: String,
    pub provider: AgentProvider,
    pub kind: ProfileKind,
    pub label: String,
    pub enabled: bool,
    pub pending: bool,
    pub found_as: Option<String>,
    pub path: Option<String>,
    pub version: Option<String>,
    pub state: LoginState,
    pub auth_method: Option<String>,
    pub expires_at: Option<Value>,
    pub isolation: Isolation,
    pub reason: Option<&'static str>,
    pub modes: Vec<PermissionMode>,
    pub checked_at_ms: Option<i64>,
}

/// A terminal login folder that is signed in and has no separate login in MPW yet.
#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub folder: String,
    pub suggested_label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRequest {
    pub profile: String,
    /// Logging out of a system login reaches beyond MPW; the owner must have agreed to that.
    #[serde(default)]
    pub confirm_system: bool,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRequest {
    pub profile: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameRequest {
    pub profile: String,
    pub label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    pub provider: AgentProvider,
    #[serde(default)]
    pub label: Option<String>,
    /// The terminal login folder this separate login was offered for.
    #[serde(default)]
    pub found_as: Option<String>,
}

/// The only fields of `claude auth status` MPW looks at. Account details are skipped by the
/// parser and never held.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeStatus {
    logged_in: bool,
    #[serde(default)]
    auth_method: Option<String>,
    #[serde(default)]
    config_directory: Option<String>,
    #[serde(default)]
    login_expires_at: Option<Value>,
}

#[derive(Debug)]
pub struct Agents {
    home: Home,
    /// Read, or made from the earlier setup, when first needed.
    profiles: Mutex<Option<profiles::Stored>>,
    checks: Mutex<BTreeMap<String, Check>>,
}

fn missing_profile() -> MpwError {
    MpwError::InvalidInput("no account with that id".into())
}

fn isolation(provider: AgentProvider) -> Isolation {
    match provider {
        AgentProvider::Claude => Isolation::Isolated,
        AgentProvider::Agy => Isolation::System,
    }
}

fn version_of(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|word| word.starts_with(|ch: char| ch.is_ascii_digit()) && word.contains('.'))
        .map(|word| word.chars().take(32).collect())
}

fn at_least(version: &str, wanted: [u32; 3]) -> bool {
    let mut parts = version
        .split(|ch: char| !ch.is_ascii_digit())
        .map(|part| part.parse::<u32>().unwrap_or(0));
    let found = [(); 3].map(|()| parts.next().unwrap_or(0));
    found >= wanted
}

impl Agents {
    pub fn new(home: &Home) -> Self {
        Self {
            home: home.clone(),
            profiles: Mutex::default(),
            checks: Mutex::default(),
        }
    }

    /// Changes the profiles and writes them before anyone sees the change.
    fn update<T>(&self, change: impl FnOnce(&mut profiles::Stored) -> Result<T>) -> Result<T> {
        let mut held = self.profiles.lock().map_err(unavailable)?;
        let current = self.load(&mut held)?;
        let mut next = current.clone();
        let out = change(&mut next)?;
        profiles::save(&self.home, &next)?;
        *current = next;
        Ok(out)
    }

    /// The first time a home is opened without profiles, the one login of the earlier setup is
    /// taken over as it is (`MPW-WP26` §8). No folder is moved and nobody signs in again.
    fn load<'a>(&self, held: &'a mut Option<profiles::Stored>) -> Result<&'a mut profiles::Stored> {
        if held.is_none() {
            *held = Some(match profiles::load(&self.home)? {
                Some(found) => found,
                None => {
                    // Only a clear "not signed in" sets the folder aside. An answer that
                    // cannot be relied on keeps it in use.
                    let keep = if profiles::default_folder_used(&self.home) {
                        let default = &profiles::initial(Some(true)).profiles[0];
                        Some(self.inspect(default)?.state != LoginState::SignedOut)
                    } else {
                        None
                    };
                    let made = profiles::initial(keep);
                    profiles::save(&self.home, &made)?;
                    made
                }
            });
        }
        held.as_mut().ok_or_else(missing_profile)
    }

    pub(crate) fn profiles(&self) -> Result<Vec<Profile>> {
        let mut held = self.profiles.lock().map_err(unavailable)?;
        Ok(self.load(&mut held)?.profiles.clone())
    }

    pub(crate) fn setup_skipped(&self) -> Result<bool> {
        let mut held = self.profiles.lock().map_err(unavailable)?;
        Ok(self.load(&mut held)?.setup_skipped)
    }

    /// "Later", for the accounts that were found.
    pub(crate) fn skip_setup(&self) -> Result<()> {
        self.update(|stored| {
            stored.setup_skipped = true;
            Ok(())
        })
    }

    pub(crate) fn profile(&self, id: &str) -> Result<Profile> {
        self.profiles()?
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or_else(missing_profile)
    }

    fn check(&self, profile: &Profile) -> Result<Check> {
        Ok(self
            .checks
            .lock()
            .map_err(unavailable)?
            .get(&profile.id)
            .cloned()
            .unwrap_or_else(|| Check::waiting(profile.provider)))
    }

    fn status(&self, profile: Profile) -> Result<AgentStatus> {
        let check = self.check(&profile)?;
        let waiting = profile.waiting();
        Ok(AgentStatus {
            id: profile.id,
            provider: profile.provider,
            kind: profile.kind,
            label: profile.label,
            enabled: profile.enabled,
            pending: waiting,
            found_as: profile.found_as,
            path: check.path,
            version: check.version,
            state: check.state,
            auth_method: check.auth_method,
            expires_at: check.expires_at,
            isolation: check.isolation,
            reason: check.reason,
            modes: PermissionMode::ALL.to_vec(),
            checked_at_ms: check.checked_at_ms,
        })
    }

    pub fn list(&self) -> Result<Vec<AgentStatus>> {
        self.profiles()?
            .into_iter()
            .map(|profile| self.status(profile))
            .collect()
    }

    /// The account a request is for; see [`profiles::select`].
    pub(crate) fn select(
        &self,
        provider: AgentProvider,
        named: Option<&str>,
        last: Option<&str>,
    ) -> Result<String> {
        profiles::select(&self.profiles()?, provider, named, last)
    }

    /// Fails unless the account is attached and known to be signed in.
    pub(crate) fn require_ready(&self, id: &str) -> Result<()> {
        let profile = self.profile(id)?;
        if !profile.enabled && !profile.waiting() {
            return Err(MpwError::NotClaimable(format!(
                "{} is detached from Mind Place; enable it again in Settings",
                profile.label
            )));
        }
        let mut state = self.check(&profile)?.state;
        if state == LoginState::Checking {
            state = self.refresh(id)?.state;
        }
        if state == LoginState::Ready {
            Ok(())
        } else {
            Err(MpwError::NotClaimable(format!(
                "{} is not signed in; finish its setup in Settings first",
                profile.label
            )))
        }
    }

    /// Asks every account in the background.
    pub fn refresh_all(self: &Arc<Self>) {
        let agents = Arc::clone(self);
        std::thread::spawn(move || {
            let Ok(found) = agents.profiles() else {
                return;
            };
            for profile in found {
                let agents = Arc::clone(&agents);
                std::thread::spawn(move || {
                    let _ = agents.refresh(&profile.id);
                });
            }
        });
    }

    /// Asks the provider itself for its version and login state.
    pub fn refresh(&self, id: &str) -> Result<AgentStatus> {
        let profile = self.profile(id)?;
        let check = self.inspect(&profile)?;
        if profile.waiting() && check.state == LoginState::Ready {
            self.change(id, |profile| {
                profile.pending = false;
                profile.unused = false;
                profile.enabled = true;
            })?;
        }
        self.checks
            .lock()
            .map_err(unavailable)?
            .insert(profile.id.clone(), check);
        self.status(self.profile(id)?)
    }

    fn inspect(&self, profile: &Profile) -> Result<Check> {
        let provider = profile.provider;
        let mut check = Check {
            checked_at_ms: Some(SystemClock.now_ms()),
            state: LoginState::Unknown,
            ..Check::waiting(provider)
        };
        let Ok(Some(program)) = provider.runner().program() else {
            check.state = LoginState::Missing;
            check.reason = Some("not_installed");
            return Ok(check);
        };
        check.path = Some(program.display().to_string());
        let env = runner::profile_env(provider.runner(), &self.home, &profile.id)?;
        let answer = self.ask(&program, &["--version"], &env)?;
        check.version = answer.as_ref().and_then(|(_, text)| version_of(text));
        match provider {
            AgentProvider::Claude => {
                let Some(found) = self.claude_status(&program, &env)? else {
                    check.reason = Some("no_answer");
                    return Ok(check);
                };
                let wanted = resolved(&self.home.profile(provider.as_str(), &profile.id)?)?;
                if found
                    .config_directory
                    .and_then(|path| resolved(Path::new(&path)).ok())
                    .is_none_or(|path| path != wanted)
                {
                    // The login it speaks of is not the one MPW keeps apart.
                    check.isolation = Isolation::Unknown;
                    check.reason = Some("not_isolated");
                    return Ok(check);
                }
                check.auth_method = found
                    .auth_method
                    .map(|method| method.chars().take(64).collect());
                check.expires_at = found
                    .login_expires_at
                    .filter(|value| value.is_number() || value.is_string());
                check.state = if found.logged_in {
                    LoginState::Ready
                } else {
                    LoginState::SignedOut
                };
            }
            AgentProvider::Agy => {
                if !check
                    .version
                    .as_deref()
                    .is_some_and(|version| at_least(version, AGY_LOGIN_SINCE))
                {
                    check.reason = Some("version_has_no_status");
                    return Ok(check);
                }
                match self.ask(&program, &["login", "--status"], &env)? {
                    Some((Some(0), _)) => check.state = LoginState::Ready,
                    Some((Some(1), _)) => check.state = LoginState::SignedOut,
                    _ => check.reason = Some("no_answer"),
                }
            }
        }
        Ok(check)
    }

    fn claude_status(
        &self,
        program: &Path,
        env: &[(String, OsString)],
    ) -> Result<Option<ClaudeStatus>> {
        Ok(self
            .ask(program, &["auth", "status"], env)?
            .and_then(|(_, text)| serde_json::from_str(text.trim()).ok()))
    }

    /// Looks for terminal login folders that are signed in (D1, D2). The answer of the program
    /// is the only thing learned about them, and nothing is stored.
    pub(crate) fn detect(&self) -> Result<Vec<Candidate>> {
        let profiles = self.profiles()?;
        let (Ok(Some(program)), Some(home)) = (RunnerKind::Claude.program(), profiles::user_home())
        else {
            return Ok(Vec::new());
        };
        let folders: Vec<String> = profiles::terminal_folders(&home)
            .into_iter()
            .filter(|folder| profiles::may_be_asked(&home, folder))
            .collect();
        let signed_in: Vec<String> = std::thread::scope(|scope| {
            let asked: Vec<_> = folders
                .iter()
                .map(|folder| {
                    let (home, program) = (&home, &program);
                    scope.spawn(move || {
                        // D3: the terminal's own default is asked without the variable, which
                        // `ask` removes; setting it to that folder means something else.
                        let env = if folder == ".claude" {
                            Vec::new()
                        } else {
                            vec![(
                                "CLAUDE_CONFIG_DIR".to_owned(),
                                home.join(folder).into_os_string(),
                            )]
                        };
                        self.claude_status(program, &env)
                            .ok()
                            .flatten()
                            .is_some_and(|status| status.logged_in)
                    })
                })
                .collect();
            folders
                .iter()
                .zip(asked)
                .filter_map(|(folder, asked)| asked.join().unwrap_or(false).then(|| folder.clone()))
                .collect()
        });
        let mut taken: Vec<String> = profiles
            .iter()
            .map(|profile| profile.label.clone())
            .collect();
        let mut found = Vec::new();
        for folder in signed_in {
            if profiles
                .iter()
                .any(|profile| profile.found_as.as_deref() == Some(folder.as_str()))
            {
                continue;
            }
            let suggested =
                profiles::next_label(&taken.iter().map(String::as_str).collect::<Vec<_>>());
            taken.push(suggested.clone());
            found.push(Candidate {
                folder,
                suggested_label: suggested,
            });
        }
        Ok(found)
    }

    /// An empty login folder of MPW's own, for the owner to sign in to. Asking twice for the
    /// same terminal folder gives the same profile.
    pub(crate) fn create(&self, request: &CreateRequest) -> Result<AgentStatus> {
        if request.provider != AgentProvider::Claude {
            return Err(MpwError::InvalidInput(
                "only Claude Code can keep a separate login".into(),
            ));
        }
        let label = request.label.as_deref().map(profiles::label).transpose()?;
        if RunnerKind::Claude.program()?.is_none() {
            return Err(MpwError::Unavailable(
                "Claude Code is not installed; install it from code.claude.com/docs/en/setup"
                    .into(),
            ));
        }
        let folder = match request.found_as.as_deref() {
            None => None,
            Some(name) => {
                let found = profiles::user_home().is_some_and(|home| {
                    profiles::terminal_folders(&home)
                        .iter()
                        .any(|folder| folder == name)
                        && profiles::may_be_asked(&home, name)
                });
                if !found {
                    return Err(MpwError::InvalidInput(
                        "that login folder was not found".into(),
                    ));
                }
                Some(name.to_owned())
            }
        };
        let id = self.update(|stored| {
            let profiles = &mut stored.profiles;
            let taken: Vec<String> = profiles
                .iter()
                .map(|profile| profile.label.clone())
                .collect();
            let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
            if let Some(known) = profiles
                .iter()
                .find(|profile| folder.is_some() && profile.found_as == folder)
            {
                return Ok(known.id.clone());
            }
            if let Some(free) = profiles.iter_mut().find(|profile| profile.unused) {
                free.unused = false;
                free.found_as = folder;
                if let Some(label) = label {
                    free.label = label;
                }
                return Ok(free.id.clone());
            }
            let id = crate::registry::ulid(SystemClock.now_ms())?.to_ascii_lowercase();
            profiles.push(Profile {
                id: id.clone(),
                provider: AgentProvider::Claude,
                kind: ProfileKind::Isolated,
                label: label.unwrap_or_else(|| profiles::next_label(&taken)),
                enabled: false,
                pending: true,
                detached: false,
                unused: false,
                found_as: folder,
            });
            Ok(id)
        })?;
        self.status(self.profile(&id)?)
    }

    fn change(&self, id: &str, change: impl FnOnce(&mut Profile)) -> Result<AgentStatus> {
        self.update(|stored| {
            let profile = stored
                .profiles
                .iter_mut()
                .find(|profile| profile.id == id)
                .ok_or_else(missing_profile)?;
            change(profile);
            Ok(())
        })?;
        self.status(self.profile(id)?)
    }

    pub(crate) fn enable(&self, id: &str) -> Result<AgentStatus> {
        // One that was never ready goes back to waiting for its first login.
        self.change(id, |profile| {
            profile.detached = false;
            profile.enabled = !profile.pending;
        })
    }

    /// Takes the account off the lists. Its login and its folder stay as they are.
    pub(crate) fn disable(&self, id: &str) -> Result<AgentStatus> {
        self.change(id, |profile| {
            profile.enabled = false;
            profile.detached = profile.pending;
            profile.unused = false;
        })
    }

    pub(crate) fn rename(&self, id: &str, label: &str) -> Result<AgentStatus> {
        let label = profiles::label(label)?;
        self.change(id, |profile| profile.label = label)
    }

    /// Runs a short official command without a terminal. `None` when it does not end in time.
    fn ask(
        &self,
        program: &Path,
        args: &[&str],
        env: &[(String, OsString)],
    ) -> Result<Option<(Option<i32>, String)>> {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(self.home.root())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command.env_remove("CLAUDE_CONFIG_DIR");
        for name in runner::credential_variables() {
            command.env_remove(name);
        }
        for (name, value) in env {
            command.env(name, value);
        }
        crate::process::no_window(&mut command);
        let Ok(mut child) = command.spawn() else {
            return Ok(None);
        };
        let mut pipe = child
            .stdout
            .take()
            .expect("stdout is piped")
            .take(MAX_STATUS_BYTES);
        // A process the program left running keeps the pipe open, so the output is collected
        // as it comes and its end is not waited for without limit.
        let output = Arc::new(Mutex::new(Vec::new()));
        let (done, drained) = mpsc::channel();
        let shared = Arc::clone(&output);
        std::thread::spawn(move || {
            let mut part = [0u8; 4096];
            while let Ok(read @ 1..) = pipe.read(&mut part) {
                let Ok(mut bytes) = shared.lock() else { break };
                bytes.extend_from_slice(&part[..read]);
            }
            let _ = done.send(());
        });
        let deadline = Instant::now() + STATUS_TIMEOUT;
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(None);
                }
            }
        };
        let _ = drained.recv_timeout(DRAIN_TIMEOUT);
        let bytes = output.lock().map_err(unavailable)?;
        Ok(Some((code, String::from_utf8_lossy(&bytes).into_owned())))
    }

    /// The official login or logout command, to be run in a terminal the owner uses.
    pub(crate) fn terminal_command(
        &self,
        request: &AgentRequest,
        login: bool,
    ) -> Result<CommandSpec> {
        let profile = self.profile(&request.profile)?;
        if !profile.enabled && !profile.waiting() {
            return Err(MpwError::NotClaimable(
                "enable this account before using its login".into(),
            ));
        }
        let provider = profile.provider;
        let program = provider
            .runner()
            .program()?
            .ok_or_else(|| MpwError::Unavailable("provider has no program".into()))?;
        let modern = self
            .check(&profile)?
            .version
            .is_some_and(|version| at_least(&version, AGY_LOGIN_SINCE));
        let args: &[&str] = match (provider, login) {
            (AgentProvider::Claude, true) => &["auth", "login"],
            (AgentProvider::Claude, false) => &["auth", "logout"],
            // Older versions ask for the login in their own screen.
            (AgentProvider::Agy, true) if !modern => &[],
            (AgentProvider::Agy, true) => &["login"],
            (AgentProvider::Agy, false) => {
                if !request.confirm_system {
                    return Err(MpwError::ContractViolation(
                        "this logs the whole system out of Antigravity; confirm it first".into(),
                    ));
                }
                if !modern {
                    return Err(MpwError::InvalidInput(
                        "this agy version has no logout command; update it first".into(),
                    ));
                }
                &["logout"]
            }
        };
        Ok(CommandSpec {
            program,
            cwd: self.home.root().to_path_buf(),
            args: args.iter().map(Into::into).collect(),
            env_set: runner::profile_env(provider.runner(), &self.home, &profile.id)?,
            env_remove: runner::credential_variables(),
        })
    }

    pub(crate) fn view(&self) -> Result<Value> {
        Ok(json!(self.list()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_and_compared() {
        assert_eq!(
            version_of("2.1.345 (Claude Code)").as_deref(),
            Some("2.1.345")
        );
        assert_eq!(
            version_of("agy version 1.5.28\n").as_deref(),
            Some("1.5.28")
        );
        assert_eq!(version_of("no number"), None);
        assert!(at_least("1.5.28", AGY_LOGIN_SINCE));
        assert!(at_least("1.6.0", AGY_LOGIN_SINCE));
        assert!(!at_least("1.5.25", AGY_LOGIN_SINCE));
        assert!(!at_least("1", AGY_LOGIN_SINCE));
    }

    /// The program ends at once and leaves a child that holds its output open.
    #[test]
    fn a_child_that_keeps_the_output_open_does_not_hang_a_check() {
        let dir = tempfile::tempdir().unwrap();
        let agents = Agents::new(&Home::open(&dir.path().join("home")).unwrap());
        let (program, args): (&str, [&str; 2]) = if cfg!(windows) {
            ("cmd", ["/c", "echo 9.8.7& start /b ping -n 12 127.0.0.1"])
        } else {
            ("sh", ["-c", "echo 9.8.7; sleep 12 &"])
        };
        let started = Instant::now();
        let (code, text) = agents.ask(Path::new(program), &args, &[]).unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(8));
        assert_eq!(code, Some(0));
        assert_eq!(version_of(&text).as_deref(), Some("9.8.7"));
    }

    #[test]
    fn account_details_are_not_parsed() {
        let status: ClaudeStatus = serde_json::from_str(
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"x@example.test","orgId":"o"}"#,
        )
        .unwrap();
        assert!(status.logged_in);
    }
}
