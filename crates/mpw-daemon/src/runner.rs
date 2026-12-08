use crate::orca::OrcaAdapter;
use mpw_core::compiler::Target;
use mpw_core::ledger::Provider;
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunnerKind {
    CopyPrompt,
    Claude,
    Codex,
    Agy,
    Orca,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionMode {
    #[default]
    Headless,
    Pty,
}

impl RunnerKind {
    pub(crate) fn provider(self) -> Option<Provider> {
        match self {
            Self::CopyPrompt | Self::Orca => None,
            Self::Claude => Some(Provider::Claude),
            Self::Codex => Some(Provider::Codex),
            Self::Agy => Some(Provider::Agy),
        }
    }

    pub(crate) fn is_process_backed(self) -> bool {
        self != Self::CopyPrompt
    }

    pub(crate) fn supports_pty(self) -> bool {
        self != Self::CopyPrompt
    }

    pub(crate) fn supports_resume(self) -> bool {
        matches!(self, Self::Claude | Self::Codex | Self::Orca)
    }

    pub(crate) fn target(self) -> Target {
        match self {
            Self::Claude => Target::Claude,
            Self::CopyPrompt | Self::Codex | Self::Agy | Self::Orca => Target::Codex,
        }
    }

    pub(crate) fn program(self) -> Result<Option<PathBuf>> {
        match self {
            Self::CopyPrompt => Ok(None),
            Self::Claude => executable("claude", Some("MPW_CLAUDE")).map(Some),
            Self::Codex => executable("codex", Some("MPW_CODEX")).map(Some),
            Self::Agy => executable("agy", Some("MPW_AGY")).map(Some),
            Self::Orca => OrcaAdapter::discover().program().map(Some),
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
    pub task: &'a str,
    pub dispatch: &'a str,
    pub prompt: &'a str,
}

pub(crate) struct ResumeLaunch<'a> {
    pub project: &'a Path,
    pub worktree: &'a Path,
    pub cli: &'a Path,
    pub task: &'a str,
    pub dispatch: &'a str,
    pub provider_session_id: Option<&'a str>,
    pub prompt: Option<&'a str>,
}

/// Process invocation blueprint shared by headless pipes and interactive PTYs.
#[derive(Clone, Debug)]
pub(crate) struct CommandSpec {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub args: Vec<OsString>,
    pub env_set: Vec<(String, OsString)>,
    pub env_remove: Vec<OsString>,
}

pub(crate) fn preferences(
    kind: RunnerKind,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Vec<OsString>> {
    if model.is_none() && effort.is_none() {
        return Ok(Vec::new());
    }
    if !matches!(kind, RunnerKind::Claude | RunnerKind::Codex) {
        return Err(MpwError::InvalidInput(
            "model and effort are supported for Claude and Codex".into(),
        ));
    }
    let mut args = Vec::new();
    if let Some(model) = model {
        if model.len() > 128
            || !model.starts_with(|ch: char| ch.is_ascii_alphanumeric())
            || !model
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._:/".contains(&byte))
        {
            return Err(MpwError::InvalidInput("invalid model identifier".into()));
        }
        args.extend(["--model".into(), model.into()]);
    }
    if let Some(effort) = effort {
        if !matches!(effort, "low" | "medium" | "high") {
            return Err(MpwError::InvalidInput(
                "effort must be low, medium or high".into(),
            ));
        }
        if kind == RunnerKind::Claude {
            args.extend(["--effort".into(), effort.into()]);
        } else {
            args.extend([
                "-c".into(),
                format!("model_reasoning_effort={effort:?}").into(),
            ]);
        }
    }
    Ok(args)
}

impl CommandSpec {
    pub(crate) fn add_preferences(
        &mut self,
        kind: RunnerKind,
        resume: bool,
        arguments: Vec<OsString>,
    ) {
        let command_words = if kind == RunnerKind::Codex {
            usize::from(resume) + usize::from(self.args.first().is_some_and(|arg| arg == "exec"))
        } else {
            0
        };
        self.args.splice(command_words..command_words, arguments);
    }
}
/// Validates a provider session identifier before passing it as a CLI argument.
pub(crate) fn validate_provider_session_id(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(MpwError::InvalidInput(
            "provider session id must be 1 to 128 ASCII characters".into(),
        ));
    }
    if trimmed.starts_with('-')
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return Err(MpwError::InvalidInput(
            "provider session id contains unsupported characters".into(),
        ));
    }
    Ok(trimmed)
}

/// Extracts a validated Claude (`session_id`) or Codex (`thread_id`) session id from an output line.
pub(crate) fn extract_provider_session_id(line: &str) -> Option<String> {
    let clean = strip_ansi(line);
    let trimmed = clean.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end < start {
        return None;
    }
    let value: Value = serde_json::from_str(&trimmed[start..=end]).ok()?;
    for candidate in [
        value.get("session_id").and_then(Value::as_str),
        value.get("sessionId").and_then(Value::as_str),
        value.get("thread_id").and_then(Value::as_str),
        value.get("thread-id").and_then(Value::as_str),
        value
            .get("session")
            .and_then(|s| s.get("id"))
            .and_then(Value::as_str),
    ] {
        if let Some(id) = candidate.and_then(|s| validate_provider_session_id(s).ok()) {
            return Some(id.to_owned());
        }
    }
    None
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if !ch.is_control() || ch == '\t' {
            out.push(ch);
        }
    }
    out
}

fn base_spec(
    kind: RunnerKind,
    executable: &Path,
    project: &Path,
    worktree: &Path,
    cli: &Path,
    task: &str,
    dispatch: &str,
) -> Result<CommandSpec> {
    let cli_dir = cli
        .parent()
        .ok_or_else(|| MpwError::Unavailable("mpw CLI has no parent directory".into()))?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(cli_dir.to_path_buf()).chain(std::env::split_paths(&path)),
    )
    .map_err(|err| MpwError::Unavailable(format!("runner PATH: {err}")))?;

    let mut env_remove: Vec<OsString> = vec![
        OsString::from("CODEX_APP_TOOLS_PIPE_PATH"),
        OsString::from("GITHUB_TOKEN"),
        OsString::from("GH_TOKEN"),
        OsString::from("MPW_CHAT_ANTHROPIC_API_KEY"),
        OsString::from("MPW_CHAT_OPENAI_API_KEY"),
        OsString::from("ANTHROPIC_API_KEY"),
        OsString::from("OPENAI_API_KEY"),
    ];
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
                    env_remove.push(key);
                }
            }
        }
        RunnerKind::Codex => {
            // An exec or PTY runner uses its own sandbox. Desktop host-routing variables
            // describe the parent chat and cannot be reused from a task worktree.
            for key in [
                "CODEX_APP_RUNTIME_CLI_PATH",
                "CODEX_WINDOWS_REGISTERED_CORE",
                "CODEX_WINDOWS_SANDBOX_PACKAGE_FAMILY",
                "CODEX_PERMISSION_PROFILE",
                "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
            ] {
                env_remove.push(OsString::from(key));
            }
        }
        RunnerKind::Agy | RunnerKind::Orca | RunnerKind::CopyPrompt => {}
    }

    Ok(CommandSpec {
        program: executable.to_path_buf(),
        cwd: worktree.to_path_buf(),
        args: Vec::new(),
        env_set: vec![
            ("PATH".to_owned(), path),
            ("MPW_PROJECT".to_owned(), project.as_os_str().to_os_string()),
            ("MPW_DISPATCH".to_owned(), OsString::from(dispatch)),
            ("MPW_TASK".to_owned(), OsString::from(task)),
        ],
        env_remove,
    })
}

fn claude_settings_json() -> String {
    // No task data is interpolated into the hook shell command.
    let hook = json!([{ "hooks": [{ "type": "command", "command": "mpw daemon hook claude", "timeout": 15 }] }]);
    json!({ "hooks": { "SessionStart": hook, "Notification": hook, "Stop": hook } }).to_string()
}

fn codex_notify_arg(cli: &Path, project: &Path, dispatch: &str) -> String {
    let notify = json!([
        cli,
        "daemon",
        "hook",
        "codex",
        "--project",
        project,
        "--dispatch",
        dispatch
    ]);
    format!("notify={notify}")
}

pub(crate) fn build_start_command(
    kind: RunnerKind,
    executable: &Path,
    mode: SessionMode,
    launch: &Launch<'_>,
) -> Result<CommandSpec> {
    if kind == RunnerKind::CopyPrompt {
        return Err(MpwError::InvalidInput("copy-prompt has no process".into()));
    }
    let mut spec = base_spec(
        kind,
        executable,
        launch.project,
        launch.worktree,
        launch.cli,
        launch.task,
        launch.dispatch,
    )?;
    match (kind, mode) {
        (RunnerKind::Claude, SessionMode::Headless) => {
            spec.args = vec![
                "-p".into(),
                launch.prompt.into(),
                "--settings".into(),
                claude_settings_json().into(),
                "--output-format".into(),
                "stream-json".into(),
                "--verbose".into(),
                "--permission-mode".into(),
                "acceptEdits".into(),
                "--allowedTools".into(),
                "Bash(mpw:*)".into(),
            ];
        }
        (RunnerKind::Claude, SessionMode::Pty) => {
            spec.args = vec![
                "--settings".into(),
                claude_settings_json().into(),
                "--permission-mode".into(),
                "acceptEdits".into(),
                "--allowedTools".into(),
                "Bash(mpw:*)".into(),
                launch.prompt.into(),
            ];
        }
        (RunnerKind::Codex, SessionMode::Headless) => {
            spec.args = vec![
                "exec".into(),
                "--json".into(),
                "--sandbox".into(),
                "workspace-write".into(),
                "--add-dir".into(),
                launch.project.join(".mindplace/runtime").into_os_string(),
                "-c".into(),
                codex_notify_arg(launch.cli, launch.project, launch.dispatch).into(),
                "--".into(),
                launch.prompt.into(),
            ];
        }
        (RunnerKind::Codex, SessionMode::Pty) => {
            spec.args = vec![
                "--sandbox".into(),
                "workspace-write".into(),
                "--add-dir".into(),
                launch.project.join(".mindplace/runtime").into_os_string(),
                "-c".into(),
                codex_notify_arg(launch.cli, launch.project, launch.dispatch).into(),
                "--".into(),
                launch.prompt.into(),
            ];
        }
        (RunnerKind::Agy, SessionMode::Headless) => {
            spec.args = vec!["-p".into(), launch.prompt.into()];
        }
        (RunnerKind::Agy, SessionMode::Pty) => {
            spec.args = vec![launch.prompt.into()];
        }
        (RunnerKind::Orca, _) => {
            spec.args = OrcaAdapter::start_args(
                launch.worktree,
                launch.task,
                launch.dispatch,
                launch.prompt,
            );
        }
        (RunnerKind::CopyPrompt, _) => unreachable!("handled above"),
    }
    Ok(spec)
}

pub(crate) fn build_resume_command(
    kind: RunnerKind,
    executable: &Path,
    mode: SessionMode,
    launch: &ResumeLaunch<'_>,
) -> Result<CommandSpec> {
    if !kind.supports_resume() {
        return Err(MpwError::InvalidInput(format!(
            "{kind:?} runner does not support session resume"
        )));
    }
    let session_id = launch
        .provider_session_id
        .map(validate_provider_session_id)
        .transpose()?;
    if mode == SessionMode::Headless && session_id.is_none() {
        return Err(MpwError::InvalidInput(
            "headless resume requires a captured or explicit --session id".into(),
        ));
    }
    let mut spec = base_spec(
        kind,
        executable,
        launch.project,
        launch.worktree,
        launch.cli,
        launch.task,
        launch.dispatch,
    )?;
    let prompt = launch.prompt.filter(|text| !text.trim().is_empty());
    match (kind, mode) {
        (RunnerKind::Claude, SessionMode::Headless) => {
            let sid = session_id.expect("checked above");
            let prompt = prompt.unwrap_or("Continue the MPW task in this worktree and report mpw task done once all acceptance checks pass.");
            spec.args = vec![
                "--resume".into(),
                sid.into(),
                "-p".into(),
                prompt.into(),
                "--settings".into(),
                claude_settings_json().into(),
                "--output-format".into(),
                "stream-json".into(),
                "--verbose".into(),
                "--permission-mode".into(),
                "acceptEdits".into(),
                "--allowedTools".into(),
                "Bash(mpw:*)".into(),
            ];
        }
        (RunnerKind::Claude, SessionMode::Pty) => {
            let mut args: Vec<OsString> = vec!["--resume".into()];
            if let Some(sid) = session_id {
                args.push(sid.into());
            }
            args.extend([
                "--settings".into(),
                claude_settings_json().into(),
                "--permission-mode".into(),
                "acceptEdits".into(),
                "--allowedTools".into(),
                "Bash(mpw:*)".into(),
            ]);
            if let Some(prompt) = prompt {
                args.push(prompt.into());
            }
            spec.args = args;
        }
        (RunnerKind::Codex, SessionMode::Headless) => {
            let sid = session_id.expect("checked above");
            let prompt = prompt.unwrap_or("Continue the MPW task in this worktree and report mpw task done once all acceptance checks pass.");
            spec.args = vec![
                "exec".into(),
                "resume".into(),
                "--json".into(),
                "-c".into(),
                codex_notify_arg(launch.cli, launch.project, launch.dispatch).into(),
                sid.into(),
                prompt.into(),
            ];
        }
        (RunnerKind::Codex, SessionMode::Pty) => {
            let mut args: Vec<OsString> = vec!["resume".into()];
            match session_id {
                Some(sid) => args.push(sid.into()),
                None => args.push("--last".into()),
            }
            args.extend([
                "-c".into(),
                codex_notify_arg(launch.cli, launch.project, launch.dispatch).into(),
            ]);
            if let Some(prompt) = prompt {
                args.push("--".into());
                args.push(prompt.into());
            }
            spec.args = args;
        }
        (RunnerKind::Orca, _) => {
            spec.args = OrcaAdapter::resume_args(
                launch.worktree,
                launch.task,
                launch.dispatch,
                session_id,
                prompt,
            )?;
        }
        (RunnerKind::CopyPrompt | RunnerKind::Agy, _) => unreachable!("checked above"),
    }
    Ok(spec)
}

pub(crate) fn spawn_headless(spec: &CommandSpec) -> Result<Child> {
    let mut command = Command::new(&spec.program);
    command
        .current_dir(&spec.cwd)
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in &spec.env_remove {
        command.env_remove(key);
    }
    for (key, value) in &spec.env_set {
        command.env(key, value);
    }
    command
        .spawn()
        .map_err(|err| MpwError::Unavailable(format!("launch {:?}: {err}", spec.program)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_claude_and_codex_resume_commands() {
        let project = Path::new("/tmp/project");
        let worktree = Path::new("/tmp/project/.mindplace/worktrees/task");
        let cli = Path::new("/tmp/bin/mpw");
        let launch = ResumeLaunch {
            project,
            worktree,
            cli,
            task: "demo/task/1",
            dispatch: "dsp-00112233445566778899aabbccddeeff",
            provider_session_id: Some("sess-abc-123"),
            prompt: Some("keep going"),
        };

        let claude_pty = build_resume_command(
            RunnerKind::Claude,
            Path::new("claude"),
            SessionMode::Pty,
            &launch,
        )
        .unwrap();
        assert_eq!(claude_pty.args[0], "--resume");
        assert_eq!(claude_pty.args[1], "sess-abc-123");
        assert!(!claude_pty.args.iter().any(|arg| arg == "-p"));

        let claude_headless = build_resume_command(
            RunnerKind::Claude,
            Path::new("claude"),
            SessionMode::Headless,
            &launch,
        )
        .unwrap();
        assert_eq!(claude_headless.args[0], "--resume");
        assert_eq!(claude_headless.args[1], "sess-abc-123");
        assert_eq!(claude_headless.args[2], "-p");

        let codex_pty = build_resume_command(
            RunnerKind::Codex,
            Path::new("codex"),
            SessionMode::Pty,
            &launch,
        )
        .unwrap();
        assert_eq!(codex_pty.args[0], "resume");
        assert_eq!(codex_pty.args[1], "sess-abc-123");

        let codex_headless = build_resume_command(
            RunnerKind::Codex,
            Path::new("codex"),
            SessionMode::Headless,
            &launch,
        )
        .unwrap();
        assert_eq!(codex_headless.args[0], "exec");
        assert_eq!(codex_headless.args[1], "resume");
        assert!(codex_headless.args.iter().any(|arg| arg == "sess-abc-123"));
    }

    #[test]
    fn inserts_model_and_effort_before_positional_arguments() {
        let launch = Launch {
            project: Path::new("/tmp/project"),
            worktree: Path::new("/tmp/project/task"),
            cli: Path::new("/tmp/bin/mpw"),
            task: "demo/task/1",
            dispatch: "dsp-00112233445566778899aabbccddeeff",
            prompt: "test prompt",
        };
        for (kind, expected) in [
            (
                RunnerKind::Claude,
                vec!["--model", "test-model", "--effort", "high"],
            ),
            (
                RunnerKind::Codex,
                vec![
                    "exec",
                    "--model",
                    "test-model",
                    "-c",
                    "model_reasoning_effort=\"high\"",
                ],
            ),
        ] {
            let mut spec =
                build_start_command(kind, Path::new("agent"), SessionMode::Headless, &launch)
                    .unwrap();
            spec.add_preferences(
                kind,
                false,
                preferences(kind, Some("test-model"), Some("high")).unwrap(),
            );
            assert_eq!(
                spec.args[..expected.len()]
                    .iter()
                    .map(|arg| arg.to_str().unwrap())
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                spec.args.last().unwrap(),
                if kind == RunnerKind::Claude {
                    "Bash(mpw:*)"
                } else {
                    "test prompt"
                }
            );
        }
        assert!(preferences(RunnerKind::Codex, Some("--bad"), None).is_err());
    }

    #[test]
    fn validates_and_extracts_provider_session_ids() {
        assert_eq!(
            extract_provider_session_id(
                "\x1b[32m{\"type\":\"system\",\"session_id\":\"claude-sess_42\"}\x1b[0m"
            )
            .as_deref(),
            Some("claude-sess_42")
        );
        assert_eq!(
            extract_provider_session_id(r#"{"type":"thread.started","thread_id":"thr-99"}"#)
                .as_deref(),
            Some("thr-99")
        );
        assert!(validate_provider_session_id("--injected").is_err());
        assert!(validate_provider_session_id("has space").is_err());
        assert!(validate_provider_session_id("").is_err());
    }
}
