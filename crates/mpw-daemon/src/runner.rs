use mpw_core::compiler::Target;
use mpw_core::ledger::Provider;
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunnerKind {
    CopyPrompt,
    Claude,
    Codex,
    Agy,
}

impl RunnerKind {
    pub(crate) fn provider(self) -> Option<Provider> {
        match self {
            Self::CopyPrompt => None,
            Self::Claude => Some(Provider::Claude),
            Self::Codex => Some(Provider::Codex),
            Self::Agy => Some(Provider::Agy),
        }
    }
    pub(crate) fn is_headless(self) -> bool {
        self != Self::CopyPrompt
    }
    pub(crate) fn target(self) -> Target {
        match self {
            Self::Claude => Target::Claude,
            Self::CopyPrompt | Self::Codex | Self::Agy => Target::Codex,
        }
    }

    pub(crate) fn program(self) -> Result<Option<PathBuf>> {
        match self {
            Self::CopyPrompt => Ok(None),
            Self::Claude => executable("claude", Some("MPW_CLAUDE")).map(Some),
            Self::Codex => executable("codex", Some("MPW_CODEX")).map(Some),
            Self::Agy => executable("agy", Some("MPW_AGY")).map(Some),
        }
    }
}

pub(crate) fn executable(name: &str, override_variable: Option<&str>) -> Result<PathBuf> {
    if let Some(path) = override_variable
        .and_then(std::env::var_os)
        .map(PathBuf::from)
    {
        if path.is_absolute()
            && path.is_file()
            && (!cfg!(windows)
                || path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
        {
            return Ok(path);
        }
        return Err(MpwError::Unavailable(format!(
            "{name} override must be an absolute executable path"
        )));
    }
    let mut filename = name.to_owned();
    filename.push_str(std::env::consts::EXE_SUFFIX);
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| path.is_absolute())
        .map(|path| path.join(&filename))
        .find(|path| path.is_file())
        .ok_or_else(|| MpwError::Unavailable(format!("{filename} was not found on PATH")))
}

pub(crate) struct Launch<'a> {
    pub project: &'a Path,
    pub worktree: &'a Path,
    pub cli: &'a Path,
    pub dispatch: &'a str,
    pub prompt: &'a str,
}

pub(crate) fn spawn(kind: RunnerKind, executable: &Path, launch: &Launch<'_>) -> Result<Child> {
    let mut command = Command::new(executable);
    let cli_dir = launch
        .cli
        .parent()
        .ok_or_else(|| MpwError::Unavailable("mpw CLI has no parent directory".into()))?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(cli_dir.to_path_buf()).chain(std::env::split_paths(&path)),
    )
    .map_err(|err| MpwError::Unavailable(format!("runner PATH: {err}")))?;
    command
        .current_dir(launch.worktree)
        .env("PATH", path)
        .env("MPW_PROJECT", launch.project)
        .env("MPW_DISPATCH", launch.dispatch)
        .env_remove("CODEX_APP_TOOLS_PIPE_PATH")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match kind {
        RunnerKind::Claude => {
            for (key, _) in std::env::vars_os() {
                let name = key.to_string_lossy().to_ascii_uppercase();
                let credentials = matches!(
                    name.as_str(),
                    "CLAUDE_CODE_OAUTH_TOKEN"
                        | "CLAUDE_CODE_OAUTH_TOKEN_FILE"
                        | "CLAUDE_CODE_OAUTH_TOKEN_FD"
                        | "CLAUDE_CODE_API_KEY"
                        | "CLAUDE_CODE_API_KEY_FD"
                        | "CLAUDE_CODE_AUTH_TOKEN"
                        | "CLAUDE_CODE_CONFIG_DIR"
                );
                if name == "CLAUDECODE" || (name.starts_with("CLAUDE_CODE_") && !credentials) {
                    command.env_remove(key);
                }
            }
            // No task data is interpolated into the hook shell command.
            let hook = json!([{ "hooks": [{ "type": "command", "command": "mpw daemon hook claude", "timeout": 15 }] }]);
            let settings =
                json!({ "hooks": { "SessionStart": hook, "Notification": hook, "Stop": hook } });
            command.args([
                "-p",
                launch.prompt,
                "--settings",
                &settings.to_string(),
                "--output-format",
                "stream-json",
                "--verbose",
                "--permission-mode",
                "acceptEdits",
                "--allowedTools",
                "Bash(mpw:*)",
            ]);
        }
        RunnerKind::Codex => {
            // An exec runner uses its own sandbox. Desktop host-routing variables
            // describe the parent chat and cannot be reused from a task worktree.
            for key in [
                "CODEX_APP_RUNTIME_CLI_PATH",
                "CODEX_WINDOWS_REGISTERED_CORE",
                "CODEX_WINDOWS_SANDBOX_PACKAGE_FAMILY",
                "CODEX_PERMISSION_PROFILE",
                "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
            ] {
                command.env_remove(key);
            }
            let notify = json!([
                launch.cli,
                "daemon",
                "hook",
                "codex",
                "--project",
                launch.project,
                "--dispatch",
                launch.dispatch
            ]);
            command
                .args([
                    "exec",
                    "--json",
                    "--sandbox",
                    "workspace-write",
                    "--add-dir",
                ])
                .arg(launch.project.join(".mindplace/runtime"))
                .arg("-c")
                .arg(format!("notify={notify}"))
                .arg("--")
                .arg(launch.prompt);
        }
        RunnerKind::Agy => {
            command.args(["-p", launch.prompt]);
        }
        RunnerKind::CopyPrompt => {
            return Err(MpwError::InvalidInput("copy-prompt has no process".into()))
        }
    }
    command
        .spawn()
        .map_err(|err| MpwError::Unavailable(format!("launch {executable:?}: {err}")))
}
