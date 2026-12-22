//! Provider logins as the owner sees them (`MPW-WP25` §4.2).
//!
//! MPW finds the official binary, asks it for its version and its login state, and opens its
//! own login command in a terminal. It never reads, copies or records a credential: from the
//! status answer only the fields in [`ClaudeStatus`] are parsed, and the output of a login
//! terminal stays in memory.

use crate::home::{resolved, Home, DEFAULT_PROFILE};
use crate::runner::{self, CommandSpec, PermissionMode, RunnerKind};
use crate::runtime::unavailable;
use mpw_core::claims::{Clock, SystemClock};
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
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

#[derive(Clone, Debug, Serialize)]
pub struct AgentStatus {
    pub provider: AgentProvider,
    pub profile: String,
    pub path: Option<String>,
    pub version: Option<String>,
    pub state: LoginState,
    /// `claude.ai`, `none` …, as the provider names it.
    pub auth_method: Option<String>,
    pub expires_at: Option<Value>,
    pub isolation: Isolation,
    /// A short code the UI turns into words.
    pub reason: Option<&'static str>,
    pub modes: Vec<PermissionMode>,
    pub checked_at_ms: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRequest {
    pub provider: AgentProvider,
    #[serde(default = "default_profile")]
    pub profile: String,
    /// Logging out of a system login reaches beyond MPW; the owner must have agreed to that.
    #[serde(default)]
    pub confirm_system: bool,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
}

fn default_profile() -> String {
    DEFAULT_PROFILE.to_owned()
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
    known: Mutex<BTreeMap<AgentProvider, AgentStatus>>,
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
        let known = AgentProvider::ALL
            .into_iter()
            .map(|provider| {
                (
                    provider,
                    AgentStatus {
                        provider,
                        profile: default_profile(),
                        path: None,
                        version: None,
                        state: LoginState::Checking,
                        auth_method: None,
                        expires_at: None,
                        isolation: isolation(provider),
                        reason: None,
                        modes: PermissionMode::ALL.to_vec(),
                        checked_at_ms: None,
                    },
                )
            })
            .collect();
        Self {
            home: home.clone(),
            known: Mutex::new(known),
        }
    }

    pub fn list(&self) -> Result<Vec<AgentStatus>> {
        Ok(self
            .known
            .lock()
            .map_err(unavailable)?
            .values()
            .cloned()
            .collect())
    }

    /// Fails unless the provider is known to be signed in.
    pub(crate) fn require_ready(&self, provider: AgentProvider) -> Result<()> {
        let state = self.status(provider)?.state;
        let state = if state == LoginState::Checking {
            self.refresh(provider)?.state
        } else {
            state
        };
        if state == LoginState::Ready {
            Ok(())
        } else {
            Err(MpwError::NotClaimable(format!(
                "{} is not signed in; finish its setup in Settings first",
                provider.as_str()
            )))
        }
    }

    fn status(&self, provider: AgentProvider) -> Result<AgentStatus> {
        self.known
            .lock()
            .map_err(unavailable)?
            .get(&provider)
            .cloned()
            .ok_or_else(|| MpwError::InvalidInput("unknown provider".into()))
    }

    /// Asks every provider in the background.
    pub fn refresh_all(self: &Arc<Self>) {
        for provider in AgentProvider::ALL {
            let agents = Arc::clone(self);
            std::thread::spawn(move || {
                let _ = agents.refresh(provider);
            });
        }
    }

    /// Asks the provider itself for its version and login state.
    pub fn refresh(&self, provider: AgentProvider) -> Result<AgentStatus> {
        let status = self.inspect(provider)?;
        self.known
            .lock()
            .map_err(unavailable)?
            .insert(provider, status.clone());
        Ok(status)
    }

    fn inspect(&self, provider: AgentProvider) -> Result<AgentStatus> {
        let mut status = AgentStatus {
            checked_at_ms: Some(SystemClock.now_ms()),
            state: LoginState::Unknown,
            path: None,
            version: None,
            auth_method: None,
            expires_at: None,
            reason: None,
            // An earlier check may have found it elsewhere; this one decides again.
            isolation: isolation(provider),
            ..self.status(provider)?
        };
        let Ok(Some(program)) = provider.runner().program() else {
            status.state = LoginState::Missing;
            status.reason = Some("not_installed");
            return Ok(status);
        };
        status.path = Some(program.display().to_string());
        let answer = self.ask(provider, &program, &["--version"])?;
        status.version = answer.as_ref().and_then(|(_, text)| version_of(text));
        match provider {
            AgentProvider::Claude => {
                let Some((_, text)) = self.ask(provider, &program, &["auth", "status"])? else {
                    status.reason = Some("no_answer");
                    return Ok(status);
                };
                let Ok(found) = serde_json::from_str::<ClaudeStatus>(text.trim()) else {
                    status.reason = Some("no_answer");
                    return Ok(status);
                };
                let wanted = resolved(&self.home.profile(provider.as_str(), DEFAULT_PROFILE)?)?;
                if found
                    .config_directory
                    .and_then(|path| resolved(Path::new(&path)).ok())
                    .is_none_or(|path| path != wanted)
                {
                    // The login it speaks of is not the one MPW keeps apart.
                    status.isolation = Isolation::Unknown;
                    status.reason = Some("not_isolated");
                    return Ok(status);
                }
                status.auth_method = found
                    .auth_method
                    .map(|method| method.chars().take(64).collect());
                status.expires_at = found
                    .login_expires_at
                    .filter(|value| value.is_number() || value.is_string());
                status.state = if found.logged_in {
                    LoginState::Ready
                } else {
                    LoginState::SignedOut
                };
            }
            AgentProvider::Agy => {
                if !status
                    .version
                    .as_deref()
                    .is_some_and(|version| at_least(version, AGY_LOGIN_SINCE))
                {
                    status.reason = Some("version_has_no_status");
                    return Ok(status);
                }
                match self.ask(provider, &program, &["login", "--status"])? {
                    Some((Some(0), _)) => status.state = LoginState::Ready,
                    Some((Some(1), _)) => status.state = LoginState::SignedOut,
                    _ => status.reason = Some("no_answer"),
                }
            }
        }
        Ok(status)
    }

    /// Runs a short official command without a terminal. `None` when it does not end in time.
    fn ask(
        &self,
        provider: AgentProvider,
        program: &Path,
        args: &[&str],
    ) -> Result<Option<(Option<i32>, String)>> {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(self.home.root())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for name in runner::credential_variables() {
            command.env_remove(name);
        }
        for (name, value) in runner::profile_env(provider.runner(), &self.home)? {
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
        let provider = request.provider;
        if request.profile != DEFAULT_PROFILE {
            return Err(MpwError::InvalidInput(
                "only the default profile exists for now".into(),
            ));
        }
        let program = provider
            .runner()
            .program()?
            .ok_or_else(|| MpwError::Unavailable("provider has no program".into()))?;
        let modern = self
            .status(provider)?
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
            env_set: runner::profile_env(provider.runner(), &self.home)?,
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
        let (code, text) = agents
            .ask(AgentProvider::Agy, Path::new(program), &args)
            .unwrap()
            .unwrap();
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
