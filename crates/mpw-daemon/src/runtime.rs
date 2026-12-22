//! Managed dispatches, their local discovery file, interactive PTYs, and persisted session state.

use crate::agents::AgentProvider;
use crate::home::{Home, DEFAULT_PROFILE};
use crate::process::Identity;
use crate::profiles;
use crate::pty::{self, PtyHandle, PtySizeSpec};
use crate::runner::{
    self, extract_provider_session_id, validate_provider_session_id, Launch, PermissionMode,
    ResumeLaunch, RunnerKind, SessionMode,
};
use crate::worktree;
use mpw_core::claims::{Clock, DispatchId, SystemClock};
use mpw_core::compiler::{compile, CompileOptions, Role, Target};
use mpw_core::lanes::TaskStatus;
use mpw_core::ledger::{self, Provider, Usage};
use mpw_core::materialize::{collect_assets, materialize};
use mpw_core::record::NodeKind;
use mpw_core::skills::{effective_task_skills, verify_installed_skill};
use mpw_core::{AcceptanceCheck, AcceptanceGate, ClaimStore, MpwError, Result, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub(crate) const STATE_DIR: &str = ".mindplace/daemon";
const DISCOVERY: &str = ".mindplace/daemon/endpoint.json";
// Git metadata cannot be staged with the task changes. Discovery is intentionally
// separate so provider hooks need neither the owner token nor access to this file.
const OWNER_TOKEN: &str = ".git/mpw-daemon-owner-token";
const FINISHED_SESSIONS: usize = 256;
const OUTPUT_LIMIT: u64 = 1024 * 1024;
const LEASE_MS: i64 = 60 * 60 * 1000;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchRequest {
    pub task: String,
    pub owner: String,
    pub runner: RunnerKind,
    pub checks: Vec<AcceptanceCheck>,
    #[serde(default)]
    pub lease_ms: Option<i64>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub template_version: Option<String>,
    #[serde(default)]
    pub mode: SessionMode,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    /// What the agent may do without asking. Without it the runner keeps its usual mode.
    #[serde(default)]
    pub permission: Option<PermissionMode>,
    #[serde(default)]
    pub confirm_full_access: bool,
    /// Id of the account to run as (`MPW-WP26`); without it the daemon picks by its rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeRequest {
    pub dispatch: String,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub mode: Option<SessionMode>,
    #[serde(default)]
    pub provider_session_id: Option<String>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    #[serde(default)]
    pub lease_ms: Option<i64>,
    #[serde(default)]
    pub confirm_full_access: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyInputRequest {
    pub dispatch: String,
    #[serde(default)]
    pub data: Option<String>,
    #[serde(default)]
    pub data_base64: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyResizeRequest {
    pub dispatch: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PtyCloseRequest {
    pub dispatch: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Starting,
    Working,
    Waiting,
    Done,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Session {
    task: String,
    runner: RunnerKind,
    worktree: PathBuf,
    state: State,
    last_event: String,
    note: Option<String>,
    #[serde(default)]
    process: Option<Identity>,
    #[serde(default)]
    awaiting_identity: bool,
    #[serde(default)]
    updated_at_ms: i64,
    #[serde(default)]
    quarantined: bool,
    #[serde(default)]
    context_hash: Option<String>,
    #[serde(default)]
    started_at_ms: Option<i64>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    mode: SessionMode,
    #[serde(default)]
    provider_session_id: Option<String>,
    #[serde(default)]
    resume_count: u32,
    #[serde(default)]
    cols: Option<u16>,
    #[serde(default)]
    rows: Option<u16>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    checks: Vec<AcceptanceCheck>,
    #[serde(default)]
    permission: Option<PermissionMode>,
    /// Id of the account, for runners that have accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
}

/// The provider whose accounts a runner uses.
pub(crate) fn account_provider(runner: RunnerKind) -> Option<AgentProvider> {
    match runner {
        RunnerKind::Claude => Some(AgentProvider::Claude),
        RunnerKind::Agy => Some(AgentProvider::Agy),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    ClaudeStart,
    ClaudeWaiting,
    ClaudeStop,
    CodexComplete,
    ManualStop,
}

impl HookEvent {
    fn runner(self) -> RunnerKind {
        match self {
            Self::ClaudeStart | Self::ClaudeWaiting | Self::ClaudeStop => RunnerKind::Claude,
            Self::CodexComplete => RunnerKind::Codex,
            Self::ManualStop => RunnerKind::CopyPrompt,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::ClaudeStart => "claude:SessionStart",
            Self::ClaudeWaiting => "claude:Notification",
            Self::ClaudeStop => "claude:Stop",
            Self::CodexComplete => "codex:agent-turn-complete",
            Self::ManualStop => "copy-prompt:stop",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HookRequest {
    pub dispatch: String,
    pub event: HookEvent,
    #[serde(default)]
    pub provider_session_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Discovery {
    address: SocketAddr,
}

pub struct Runtime {
    pub(crate) project: PathBuf,
    cli: PathBuf,
    /// Where provider logins live. The daemon of a single project opens it when it first
    /// starts an agent.
    home: OnceLock<Home>,
    token: String,
    sessions: Mutex<BTreeMap<String, Session>>,
    pub(crate) template_write: Mutex<()>,
    pub(crate) chat: Arc<crate::chat::ChatQueue>,
    ptys: Mutex<BTreeMap<String, Arc<PtyHandle>>>,
    _lock: File,
}

impl Runtime {
    pub(crate) fn open(
        project: &Path,
        cli: PathBuf,
        address: SocketAddr,
        home: Option<Home>,
    ) -> Result<Arc<Self>> {
        let project = std::path::absolute(project).map_err(unavailable)?;
        worktree::directory(&project.join(".mindplace"))?;
        worktree::directory(&project.join(".mindplace/runtime"))?;
        let state = project.join(STATE_DIR);
        worktree::directory(&state)?;
        let lock_path = state.join("daemon.lock");
        if fs::symlink_metadata(&lock_path).is_ok_and(|metadata| !metadata.is_file()) {
            return Err(MpwError::ContractViolation(
                "daemon lock must be a regular file".into(),
            ));
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(unavailable)?;
        lock.try_lock().map_err(|err| {
            MpwError::Unavailable(format!("daemon lock for {}: {err}", project.display()))
        })?;
        worktree::directory(&state.join("empty-hooks"))?;
        let sessions_path = state.join("daemon-sessions.json");
        let sessions = match File::open(&sessions_path) {
            Ok(file) => serde_json::from_reader(file).map_err(unavailable)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => return Err(unavailable(err)),
        };
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(unavailable)?;
        let token: String = raw.iter().map(|byte| format!("{byte:02x}")).collect();
        if project.join(".git").is_dir() {
            save(&project.join(OWNER_TOKEN), token.as_bytes())?;
        }
        let runtime = Arc::new(Self {
            project,
            cli,
            home: home.map(OnceLock::from).unwrap_or_default(),
            token,
            sessions: Mutex::new(sessions),
            template_write: Mutex::new(()),
            chat: Arc::default(),
            ptys: Mutex::new(BTreeMap::new()),
            _lock: lock,
        });
        runtime.reconcile()?;
        save(
            &runtime.project.join(DISCOVERY),
            &encode(&Discovery { address })?,
        )?;
        Ok(runtime)
    }

    fn home(&self) -> Result<&Home> {
        if let Some(home) = self.home.get() {
            return Ok(home);
        }
        let home = Home::open(&crate::home::default_root()?)?;
        Ok(self.home.get_or_init(|| home))
    }

    pub(crate) fn authorize_owner(&self, token: &str) -> bool {
        token.len() == self.token.len()
            && token
                .bytes()
                .zip(self.token.bytes())
                .fold(0, |diff, (a, b)| diff | (a ^ b))
                == 0
    }

    pub(crate) fn sessions(&self) -> Result<Value> {
        let sessions = self.lock()?.clone();
        let ptys = self.lock_ptys()?;
        Ok(json!(sessions
            .iter()
            .map(|(id, session)| {
                let pty = ptys.get(id);
                let pty_alive = pty.is_some_and(|handle| handle.is_alive());
                let output_offset = pty.map_or_else(
                    || pty::persisted_log_len(&self.pty_log_path(id)),
                    |handle| handle.total_bytes(),
                );
                let provider_session_id = session
                    .provider_session_id
                    .clone()
                    .or_else(|| pty.and_then(|handle| handle.provider_session_id()));
                let resumable = session.runner.supports_resume()
                    && session.state != State::Done
                    && !session.quarantined
                    && !pty_alive
                    && session.process.is_none();
                json!({
                    "dispatch": id,
                    "task": session.task,
                    "runner": session.runner,
                    "profile": account_provider(session.runner).map(|provider| {
                        profiles::recorded(session.profile.as_deref(), provider)
                    }),
                    "mode": session.mode,
                    "permission": session.permission,
                    "started_at_ms": session.started_at_ms,
                    "updated_at_ms": session.updated_at_ms,
                    "source": session.source,
                    "model": session.model,
                    "effort": session.effort,
                    "status": session.state,
                    "last_event": session.last_event,
                    "note": session.note,
                    "worktree": session.worktree,
                    "provider_session_id": provider_session_id,
                    "resume_count": session.resume_count,
                    "resumable": resumable,
                    "pty_alive": pty_alive,
                    "output_offset": output_offset,
                    "cols": session.cols,
                    "rows": session.rows
                })
            })
            .collect::<Vec<_>>()))
    }

    pub(crate) fn dispatch(self: &Arc<Self>, request: DispatchRequest) -> Result<Value> {
        let preferences = runner::preferences(
            request.runner,
            request.model.as_deref(),
            request.effort.as_deref(),
        )?;
        if request
            .source
            .as_ref()
            .is_some_and(|source| source.trim().is_empty() || source.len() > 128)
        {
            return Err(MpwError::InvalidInput(
                "source must contain 1 to 128 bytes".into(),
            ));
        }
        if request.mode == SessionMode::Pty && !request.runner.supports_pty() {
            return Err(MpwError::InvalidInput(
                "copy-prompt runner does not support interactive PTY mode".into(),
            ));
        }
        // A dispatch always works in the worktree of its task.
        runner::check_full_access(request.permission, true, request.confirm_full_access)?;
        if let Some(permission) = request.permission {
            permission.args(request.runner)?;
        }
        let pty_size = if request.mode == SessionMode::Pty {
            Some(PtySizeSpec::validated(request.cols, request.rows)?)
        } else {
            if request.cols.is_some() || request.rows.is_some() {
                let _ = PtySizeSpec::validated(request.cols, request.rows)?;
            }
            None
        };
        // Chosen before anything is claimed, so a refusal leaves the task as it was.
        let profile = match account_provider(request.runner) {
            Some(provider) => Some(profiles::for_dispatch(
                self.home()?,
                provider,
                request.profile.as_deref(),
            )?),
            None if request.profile.is_some() => {
                return Err(MpwError::InvalidInput("this runner has no accounts".into()))
            }
            None => None,
        };
        let mut claims = ClaimStore::open_project(&self.project)?;
        self.reap_waiting(&mut claims)?;
        let program = request.runner.program()?;
        if program.is_some() && !self.cli.is_file() {
            return Err(MpwError::Unavailable(
                "mpw CLI is required beside mpw-daemon or on PATH".into(),
            ));
        }
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild(&self.project)?;
        let task = index
            .node(&request.task)?
            .filter(|task| task.kind == NodeKind::Task && !task.retired)
            .ok_or_else(|| MpwError::InvalidInput("no live task with that key".into()))?;
        let ruleset = index.effective_ruleset(&task.project, Some(&task.key))?;
        let template = request
            .template_version
            .as_deref()
            .map(|version| self.prompt_template(&task.project, version))
            .transpose()?;
        let compiled = compile(
            &ruleset,
            Some(&task),
            &index.edges()?,
            CompileOptions {
                role: Role::Implementor,
                target: request.runner.target(),
                budget_tokens: None,
            },
        )?;
        let worktree = worktree::task_worktree(&self.project, &task.key);
        if self
            .lock()?
            .values()
            .any(|session| session.quarantined && session.worktree == worktree)
        {
            return Err(MpwError::NotClaimable("a previous daemon exited before recording the runner; verify it has stopped before clearing the quarantined session".into()));
        }
        let task_lock = self.reserve_worktree(&worktree)?;
        let saved_checks = request.checks.clone();
        let gate = AcceptanceGate {
            worktree: worktree.clone(),
            checks: request.checks,
        };
        let lease_ms = request.lease_ms.unwrap_or(LEASE_MS);
        let claim =
            claims.claim_with_acceptance(&index, &task.key, &request.owner, lease_ms, &gate)?;
        let id = claim.dispatch.as_str();
        let source = request.source.clone().or_else(|| {
            request
                .runner
                .provider()
                .map(|provider| provider.as_str().to_owned())
        });
        let setup = || -> Result<Value> {
            let runtime = self.project.join(STATE_DIR);
            worktree::ensure(&self.project, &worktree, &runtime.join("empty-hooks"))?;
            let active_skills = effective_task_skills(&self.project, &task.key, &compiled.skills)?;
            for name in &active_skills {
                verify_installed_skill(&self.project, name)?;
            }
            let mut to_write = compiled.files.clone();
            if !active_skills.is_empty() || !compiled.mcp.is_empty() {
                to_write.extend(collect_assets(
                    &self.project,
                    request.runner.target() == Target::Claude,
                    &active_skills,
                    &compiled.mcp,
                )?);
            }
            materialize(&worktree, &to_write)?;
            let mut prompt = format!(
                "Complete MPW task {} in this task worktree. Run mpw guide first. The task is already claimed with dispatch {}. Use this dispatch for checkpoint and done. Read the task with mpw task show {} and use the generated worktree context. Report done only after checking all acceptance items. If MPW returns MPW_ACCEPTANCE_PENDING, fix the unmet check and try again.\n\nAcceptance files and required contents (JSON):\n{}",
                task.key, id, task.key, serde_json::to_string(&gate.checks).map_err(unavailable)?
            );
            if let Some(template) = &template {
                prompt.push_str("\n\nAdditional operator instructions:\n");
                prompt.push_str(template);
            }
            if program.is_none() {
                for file in &compiled.files {
                    prompt.push_str(&format!(
                        "\n\n{}\n{}",
                        file.path,
                        String::from_utf8_lossy(&file.content)
                    ));
                }
            }
            let context_bytes = match &template {
                Some(template) => encode(&(&gate.checks, template))?,
                None => encode(&gate.checks)?,
            };
            let context_hash = ledger::context_hash(&compiled.files, &context_bytes);
            if request.runner == RunnerKind::CopyPrompt {
                save(&self.copy_prompt_path(id), prompt.as_bytes())?;
            }
            let session = Session {
                task: task.key.clone(),
                runner: request.runner,
                worktree: worktree.clone(),
                state: if program.is_some() {
                    State::Starting
                } else {
                    State::Waiting
                },
                last_event: "dispatch".into(),
                note: None,
                process: None,
                awaiting_identity: program.is_some(),
                updated_at_ms: 0,
                quarantined: false,
                context_hash: Some(context_hash),
                started_at_ms: None,
                source: source.clone(),
                model: request.model.clone(),
                effort: request.effort.clone(),
                mode: request.mode,
                provider_session_id: None,
                resume_count: 0,
                cols: pty_size.map(|size| size.cols),
                rows: pty_size.map(|size| size.rows),
                owner: Some(request.owner.clone()),
                checks: saved_checks,
                permission: request.permission,
                profile: profile.clone(),
            };
            self.record(id, session)?;
            let copy = if let Some(program) = program {
                let mut spec = runner::build_start_command(
                    request.runner,
                    &program,
                    request.mode,
                    &Launch {
                        home: self.home()?,
                        profile: profile.as_deref().unwrap_or(DEFAULT_PROFILE),
                        permission: request.permission,
                        project: &self.project,
                        worktree: &worktree,
                        cli: &self.cli,
                        task: &task.key,
                        dispatch: id,
                        prompt: &prompt,
                    },
                )?;
                spec.add_preferences(request.runner, false, preferences);
                self.launch_process(
                    id,
                    &task.key,
                    lease_ms,
                    request.runner,
                    request.mode,
                    pty_size,
                    &spec,
                    task_lock,
                )?;
                None
            } else {
                Some(prompt)
            };
            let warnings = self.pace_warnings(source.as_deref());
            Ok(json!({
                "task": task.key,
                "dispatch": id,
                "worktree": worktree,
                "runner": request.runner,
                "mode": request.mode,
                "prompt": copy,
                "pace_warnings": warnings
            }))
        };
        let result = setup();
        if let Err(err) = &result {
            let saved = if let Ok(mut session) = self.session(id) {
                session.state = State::Failed;
                session.awaiting_identity = false;
                session.last_event = "launch_failed".into();
                session.note = Some("runner could not start".into());
                self.record(id, session)
            } else {
                Ok(())
            };
            claims.release(
                &task.key,
                &claim.dispatch,
                Some("daemon dispatch could not start"),
            )?;
            saved?;
            return Err(err.clone());
        }
        result
    }

    /// The account a task session was started with, when its runner has accounts.
    pub(crate) fn account(&self, dispatch: &str) -> Result<Option<(AgentProvider, String)>> {
        let session = self.session(dispatch)?;
        Ok(account_provider(session.runner).map(|provider| {
            (
                provider,
                profiles::recorded(session.profile.as_deref(), provider),
            )
        }))
    }

    pub(crate) fn resume(self: &Arc<Self>, request: ResumeRequest) -> Result<Value> {
        if !valid_dispatch(&request.dispatch) {
            return Err(MpwError::InvalidInput("invalid dispatch id".into()));
        }
        let mut claims = ClaimStore::open_project(&self.project)?;
        self.reap_waiting(&mut claims)?;
        let prior = self.session(&request.dispatch)?;
        if !prior.runner.supports_resume() {
            return Err(MpwError::InvalidInput(format!(
                "{:?} runner does not support session resume",
                prior.runner
            )));
        }
        if prior.quarantined {
            return Err(MpwError::NotClaimable(
                "quarantined session cannot be resumed until cleared".into(),
            ));
        }
        if prior.state == State::Done {
            return Err(MpwError::IllegalTransition(
                "completed session cannot be resumed".into(),
            ));
        }
        if prior.process.is_some_and(Identity::is_alive)
            || self.lock_ptys()?.contains_key(&request.dispatch)
        {
            return Err(MpwError::NotClaimable(
                "session process is still running".into(),
            ));
        }
        runner::check_full_access(prior.permission, true, request.confirm_full_access)?;
        let mode = request.mode.unwrap_or(prior.mode);
        let pty_size = if mode == SessionMode::Pty {
            Some(PtySizeSpec::validated(
                request.cols.or(prior.cols),
                request.rows.or(prior.rows),
            )?)
        } else {
            None
        };
        let provider_session_id = request
            .provider_session_id
            .or(prior.provider_session_id.clone());
        if let Some(sid) = provider_session_id.as_deref() {
            validate_provider_session_id(sid)?;
        }
        let program = prior
            .runner
            .program()?
            .ok_or_else(|| MpwError::InvalidInput("runner has no executable".into()))?;
        if !self.cli.is_file() {
            return Err(MpwError::Unavailable(
                "mpw CLI is required beside mpw-daemon or on PATH".into(),
            ));
        }
        let worktree = prior.worktree.clone();
        let task_lock = self.reserve_worktree(&worktree)?;
        let lease_ms = request.lease_ms.unwrap_or(LEASE_MS);
        claims.expire_leases()?;
        let task_state = claims.state(&prior.task)?;
        let (active_dispatch, newly_claimed) = match task_state {
            Some(state)
                if state.dispatch.as_ref().map(DispatchId::as_str)
                    == Some(request.dispatch.as_str())
                    && matches!(state.status, TaskStatus::Claimed | TaskStatus::InProgress) =>
            {
                claims.heartbeat(&prior.task, &DispatchId::new(&request.dispatch))?;
                (request.dispatch.clone(), false)
            }
            None
            | Some(mpw_core::claims::TaskState {
                status: TaskStatus::Ready,
                ..
            }) => {
                let mut index = SqliteStore::open_in_memory()?;
                index.rebuild(&self.project)?;
                let owner = prior.owner.as_deref().unwrap_or("resume");
                let gate = AcceptanceGate {
                    worktree: worktree.clone(),
                    checks: prior.checks.clone(),
                };
                let claim =
                    claims.claim_with_acceptance(&index, &prior.task, owner, lease_ms, &gate)?;
                (claim.dispatch.as_str().to_owned(), true)
            }
            Some(_) => {
                return Err(MpwError::NotClaimable(
                    "task is not resumable in its current claim state".into(),
                ));
            }
        };

        let setup = || -> Result<Value> {
            let runtime_dir = self.project.join(STATE_DIR);
            worktree::ensure(&self.project, &worktree, &runtime_dir.join("empty-hooks"))?;
            let mut spec = runner::build_resume_command(
                prior.runner,
                &program,
                mode,
                &ResumeLaunch {
                    home: self.home()?,
                    profile: prior.profile.as_deref().unwrap_or(DEFAULT_PROFILE),
                    permission: prior.permission,
                    project: &self.project,
                    worktree: &worktree,
                    cli: &self.cli,
                    task: &prior.task,
                    dispatch: &active_dispatch,
                    provider_session_id: provider_session_id.as_deref(),
                    prompt: request.prompt.as_deref(),
                },
            )?;
            spec.add_preferences(
                prior.runner,
                true,
                runner::preferences(
                    prior.runner,
                    prior.model.as_deref(),
                    prior.effort.as_deref(),
                )?,
            );
            let next_resume_count = prior.resume_count.saturating_add(1);
            let mut next = prior.clone();
            next.state = State::Starting;
            next.last_event = "session_resume".into();
            next.note = None;
            next.process = None;
            next.awaiting_identity = true;
            next.mode = mode;
            next.provider_session_id = provider_session_id.clone();
            next.resume_count = next_resume_count;
            next.cols = pty_size.map(|size| size.cols);
            next.rows = pty_size.map(|size| size.rows);
            self.record(&active_dispatch, next)?;
            self.launch_process(
                &active_dispatch,
                &prior.task,
                lease_ms,
                prior.runner,
                mode,
                pty_size,
                &spec,
                task_lock,
            )?;
            Ok(json!({
                "task": prior.task,
                "dispatch": active_dispatch,
                "resumed_from": request.dispatch,
                "worktree": worktree,
                "runner": prior.runner,
                "mode": mode,
                "provider_session_id": provider_session_id,
                "resume_count": next_resume_count
            }))
        };
        let result = setup();
        if let Err(err) = &result {
            if let Ok(mut session) = self.session(&active_dispatch) {
                session.state = State::Failed;
                session.awaiting_identity = false;
                session.last_event = "resume_failed".into();
                session.note = Some("resumed runner could not start".into());
                let _ = self.record(&active_dispatch, session);
            }
            if newly_claimed {
                let _ = claims.release(
                    &prior.task,
                    &DispatchId::new(&active_dispatch),
                    Some("resumed dispatch could not start"),
                );
            }
            return Err(err.clone());
        }
        result
    }

    pub(crate) fn pty_read(&self, dispatch: &str, offset: u64, wait_ms: u64) -> Result<Value> {
        if !valid_dispatch(dispatch) {
            return Err(MpwError::InvalidInput("invalid dispatch id".into()));
        }
        let live = self.lock_ptys()?.get(dispatch).cloned();
        let chunk = if let Some(handle) = live {
            handle.read(offset, wait_ms)?
        } else {
            let session = self.session(dispatch)?;
            let size = PtySizeSpec {
                cols: session.cols.unwrap_or(pty::DEFAULT_COLS),
                rows: session.rows.unwrap_or(pty::DEFAULT_ROWS),
            };
            let pty_log = self.pty_log_path(dispatch);
            let path = if pty_log.is_file() {
                pty_log
            } else {
                self.project
                    .join(STATE_DIR)
                    .join(format!("{dispatch}.stdout.log"))
            };
            let mut chunk = pty::read_persisted_log(&path, dispatch, offset, size)?;
            chunk.alive = session.mode == SessionMode::Headless
                && (session.process.is_some() || session.awaiting_identity);
            chunk
        };
        serde_json::to_value(chunk).map_err(unavailable)
    }

    pub(crate) fn pty_input(&self, request: PtyInputRequest) -> Result<Value> {
        if !valid_dispatch(&request.dispatch) {
            return Err(MpwError::InvalidInput("invalid dispatch id".into()));
        }
        let bytes = match (request.data, request.data_base64) {
            (Some(text), None) => text.into_bytes(),
            (None, Some(encoded)) => pty::base64_decode(&encoded)?,
            _ => {
                return Err(MpwError::InvalidInput(
                    "provide exactly one of data or data_base64".into(),
                ))
            }
        };
        let handle = self
            .lock_ptys()?
            .get(&request.dispatch)
            .cloned()
            .ok_or_else(|| MpwError::StaleDispatch("no live PTY session for dispatch".into()))?;
        handle.write_input(&bytes)?;
        Ok(json!({
            "dispatch": request.dispatch,
            "written": bytes.len()
        }))
    }

    pub(crate) fn pty_resize(&self, request: PtyResizeRequest) -> Result<Value> {
        if !valid_dispatch(&request.dispatch) {
            return Err(MpwError::InvalidInput("invalid dispatch id".into()));
        }
        let size = PtySizeSpec::validated(Some(request.cols), Some(request.rows))?;
        let handle = self
            .lock_ptys()?
            .get(&request.dispatch)
            .cloned()
            .ok_or_else(|| MpwError::StaleDispatch("no live PTY session for dispatch".into()))?;
        handle.resize(size)?;
        let mut sessions = self.lock()?;
        if let Some(mut session) = sessions.get(&request.dispatch).cloned() {
            session.cols = Some(size.cols);
            session.rows = Some(size.rows);
            self.save_session(&mut sessions, &request.dispatch, session)?;
        }
        Ok(json!({
            "dispatch": request.dispatch,
            "cols": size.cols,
            "rows": size.rows
        }))
    }

    pub(crate) fn pty_close(&self, request: PtyCloseRequest) -> Result<Value> {
        if !valid_dispatch(&request.dispatch) {
            return Err(MpwError::InvalidInput("invalid dispatch id".into()));
        }
        let handle = self
            .lock_ptys()?
            .get(&request.dispatch)
            .cloned()
            .ok_or_else(|| MpwError::StaleDispatch("no live PTY session for dispatch".into()))?;
        handle.kill()?;
        Ok(json!({
            "dispatch": request.dispatch,
            "closed": true
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_process(
        self: &Arc<Self>,
        id: &str,
        task: &str,
        lease_ms: i64,
        runner: RunnerKind,
        mode: SessionMode,
        pty_size: Option<PtySizeSpec>,
        spec: &runner::CommandSpec,
        task_lock: File,
    ) -> Result<()> {
        match mode {
            SessionMode::Headless => {
                let mut child = runner::spawn_headless(spec)?;
                if let Err(err) = self.mark_working(id, Identity::observe(child.id())) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
                Arc::clone(self).monitor(
                    id.to_owned(),
                    task.to_owned(),
                    lease_ms,
                    runner.provider(),
                    child,
                    task_lock,
                );
            }
            SessionMode::Pty => {
                let size = pty_size.unwrap_or_default();
                let log_path = self.pty_log_path(id);
                let initial_offset = pty::persisted_log_len(&log_path);
                let spawned =
                    pty::spawn(id.to_owned(), spec, size, Some(log_path), initial_offset)?;
                {
                    self.lock_ptys()?
                        .insert(id.to_owned(), Arc::clone(&spawned.handle));
                }
                let identity = spawned.pid.and_then(Identity::observe);
                if let Err(err) = self.mark_working(id, identity) {
                    let _ = spawned.handle.kill();
                    if let Ok(mut ptys) = self.lock_ptys() {
                        ptys.remove(id);
                    }
                    return Err(err);
                }
                Arc::clone(self).monitor_pty(
                    id.to_owned(),
                    task.to_owned(),
                    lease_ms,
                    runner.provider(),
                    spawned,
                    task_lock,
                );
            }
        }
        Ok(())
    }

    pub(crate) fn knows(&self, dispatch: &str) -> bool {
        self.lock()
            .is_ok_and(|sessions| sessions.contains_key(dispatch))
    }

    /// Whether a runner of this project is still at work.
    pub(crate) fn busy(&self) -> Result<bool> {
        Ok(!self.lock_ptys()?.is_empty()
            || self
                .lock()?
                .values()
                .any(|session| session.process.is_some() || session.awaiting_identity))
    }

    fn pty_log_path(&self, id: &str) -> PathBuf {
        self.project.join(STATE_DIR).join(format!("{id}.pty.log"))
    }

    fn reserve_worktree(&self, path: &Path) -> Result<File> {
        let name = path
            .file_name()
            .expect("task worktree has a name")
            .to_string_lossy();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(
                self.project
                    .join(STATE_DIR)
                    .join(format!("task-{name}.lock")),
            )
            .map_err(unavailable)?;
        lock.try_lock()
            .map_err(|_| MpwError::NotClaimable("a runner still owns this task worktree".into()))?;
        Ok(lock)
    }

    fn copy_prompt_path(&self, dispatch: &str) -> PathBuf {
        self.project
            .join(STATE_DIR)
            .join(format!("{dispatch}.prompt.txt"))
    }

    pub(crate) fn copy_prompt(&self, dispatch: &str) -> Result<Option<String>> {
        if !valid_dispatch(dispatch) {
            return Err(MpwError::InvalidInput("invalid dispatch id".into()));
        }
        let path = self.copy_prompt_path(dispatch);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !meta.is_symlink() => {
                let bytes = read_bounded(File::open(path).map_err(unavailable)?, 1024 * 1024)?;
                String::from_utf8(bytes).map(Some).map_err(unavailable)
            }
            Ok(_) => Err(MpwError::ContractViolation(
                "expected a regular prompt file".into(),
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(unavailable(error)),
        }
    }

    pub(crate) fn hook(&self, token: &str, request: HookRequest) -> Result<Value> {
        if token != request.dispatch || !valid_dispatch(token) {
            return Err(MpwError::ContractViolation(
                "hook requires its dispatch credential".into(),
            ));
        }
        let mut sessions = self.lock()?;
        let mut session = sessions
            .get(token)
            .cloned()
            .ok_or_else(|| MpwError::StaleDispatch("unknown session".into()))?;
        if session.runner != request.event.runner() {
            return Err(MpwError::ContractViolation(
                "event does not match this runner".into(),
            ));
        }
        if let Some(sid) = request
            .provider_session_id
            .as_deref()
            .and_then(|raw| validate_provider_session_id(raw).ok())
        {
            session.provider_session_id = Some(sid.to_owned());
        }
        if session.state == State::Failed {
            return Err(MpwError::StaleDispatch("session has failed".into()));
        }
        if session.state == State::Done {
            if session.last_event == "runner_exit"
                && matches!(
                    request.event,
                    HookEvent::ClaudeStop | HookEvent::CodexComplete
                )
            {
                session.last_event = request.event.label().into();
                self.save_session(&mut sessions, token, session)?;
            }
            return Ok(json!({"status": State::Done}));
        }
        let result = match request.event {
            HookEvent::ClaudeStart | HookEvent::ClaudeWaiting => {
                let mut claims = ClaimStore::open_project(&self.project)?;
                let dispatch = DispatchId::new(token);
                let current = claims.state(&session.task)?;
                if current.as_ref().is_some_and(|state| {
                    state.status == TaskStatus::Claimed
                        && state.dispatch.as_ref() == Some(&dispatch)
                }) {
                    claims.start(&session.task, &dispatch)?;
                } else {
                    claims.heartbeat(&session.task, &dispatch)?;
                }
                session.state = match request.event {
                    HookEvent::ClaudeStart => State::Working,
                    _ => State::Waiting,
                };
                session.note = None;
                Ok(())
            }
            _ => self.stop(token, &mut session),
        };
        session.last_event = request.event.label().into();
        let status = session.state;
        self.save_session(&mut sessions, token, session)?;
        result?;
        Ok(json!({"status": status}))
    }

    fn stop(&self, id: &str, session: &mut Session) -> Result<()> {
        let mut claims = ClaimStore::open_project(&self.project)?;
        claims.expire_leases()?;
        let dispatch = DispatchId::new(id);
        let state = claims
            .state(&session.task)?
            .ok_or_else(|| MpwError::StaleDispatch("task has no current state".into()))?;
        if state.dispatch.as_ref() != Some(&dispatch) {
            return Err(MpwError::StaleDispatch("task dispatch changed".into()));
        }
        let checked = claims.verify_acceptance(&dispatch).and_then(|()| {
            if state.status == TaskStatus::Review {
                Ok(())
            } else {
                Err(MpwError::AcceptancePending(
                    "report mpw task done with this dispatch after verifying the checklist".into(),
                ))
            }
        });
        match &checked {
            Ok(()) => {
                session.state = State::Done;
                session.note = None;
            }
            Err(MpwError::AcceptancePending(message)) => {
                session.state = State::Waiting;
                session.note = Some(message.clone());
            }
            Err(_) => {}
        }
        checked
    }

    fn monitor(
        self: Arc<Self>,
        id: String,
        task: String,
        lease_ms: i64,
        provider: Option<Provider>,
        mut child: Child,
        task_lock: File,
    ) {
        let logs = self.project.join(STATE_DIR);
        let mut readers = Vec::new();
        for (name, pipe) in [
            (
                "stdout",
                child
                    .stdout
                    .take()
                    .map(|value| Box::new(value) as Box<dyn Read + Send>),
            ),
            (
                "stderr",
                child
                    .stderr
                    .take()
                    .map(|value| Box::new(value) as Box<dyn Read + Send>),
            ),
        ] {
            if let Some(pipe) = pipe {
                let log = logs.join(format!("{id}.{name}.log"));
                let provider = (name == "stdout").then_some(provider).flatten();
                let scan_sid = name == "stdout";
                readers.push(std::thread::spawn(move || {
                    capture(pipe, &log, provider, scan_sid)
                }));
            }
        }
        std::thread::spawn(move || {
            let cadence = heartbeat_interval(lease_ms);
            let mut next = Instant::now();
            let success = loop {
                match child.try_wait() {
                    Ok(Some(exit)) => break exit.success(),
                    Err(_) => break child.wait().is_ok_and(|exit| exit.success()),
                    Ok(None) => {}
                }
                if Instant::now() >= next {
                    self.renew(&task, &id);
                    next = Instant::now() + cadence;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            // The provider has exited. Drain any queued output before ingesting it.
            let finished_at_ms = SystemClock.now_ms();
            let mut usage = None;
            let mut session_id = None;
            let deadline = Instant::now() + Duration::from_secs(2);
            for reader in readers {
                while !reader.is_finished() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
                if reader.is_finished() {
                    if let Ok((found_usage, found_sid)) = reader.join() {
                        usage = usage.or(found_usage);
                        session_id = session_id.or(found_sid);
                    }
                }
            }
            if let Err(err) =
                self.runner_exit(&id, Some(success), usage, session_id, finished_at_ms)
            {
                eprintln!("runner state could not be recorded for {id}: {err}");
            }
            drop(task_lock);
        });
    }

    fn monitor_pty(
        self: Arc<Self>,
        id: String,
        task: String,
        lease_ms: i64,
        provider: Option<Provider>,
        mut spawned: pty::SpawnedPty,
        task_lock: File,
    ) {
        std::thread::spawn(move || {
            let cadence = heartbeat_interval(lease_ms);
            let mut next = Instant::now();
            let exit_status = loop {
                match spawned.child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Err(_) => break spawned.child.wait().ok(),
                    Ok(None) => {}
                }
                if Instant::now() >= next {
                    self.renew(&task, &id);
                    next = Instant::now() + cadence;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            let finished_at_ms = SystemClock.now_ms();
            let exit_code = exit_status.as_ref().map(|status| status.exit_code());
            let success = exit_status.as_ref().is_some_and(|status| status.success());
            // Give ConPTY a brief moment to emit final bytes before closing the master handle.
            std::thread::sleep(Duration::from_millis(50));
            spawned.handle.close_master();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !spawned.reader.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let session_id = if spawned.reader.is_finished() {
                spawned.reader.join().ok().flatten()
            } else {
                None
            }
            .or_else(|| spawned.handle.provider_session_id());
            spawned.handle.mark_exited(exit_code);
            let usage = provider.and_then(|provider| {
                File::open(self.pty_log_path(&id))
                    .ok()
                    .map(|file| ledger::parse(provider, file))
            });
            if let Ok(mut ptys) = self.lock_ptys() {
                ptys.remove(&id);
            }
            if let Err(err) =
                self.runner_exit(&id, Some(success), usage, session_id, finished_at_ms)
            {
                eprintln!("PTY runner state could not be recorded for {id}: {err}");
            }
            drop(task_lock);
        });
    }

    fn mark_working(&self, id: &str, identity: Option<Identity>) -> Result<()> {
        let mut sessions = self.lock()?;
        if let Some(mut session) = sessions.get(id).cloned() {
            session.process = identity;
            session.awaiting_identity = identity.is_none();
            session.started_at_ms = Some(SystemClock.now_ms());
            if session.state == State::Starting {
                session.state = State::Working;
                if session.last_event != "session_resume" {
                    session.last_event = "runner_start".into();
                }
            }
            self.save_session(&mut sessions, id, session)?;
        }
        Ok(())
    }

    fn renew(&self, task: &str, id: &str) {
        let result = ClaimStore::open_project(&self.project)
            .and_then(|mut claims| claims.heartbeat(task, &DispatchId::new(id)));
        if let Err(err) = result {
            if !matches!(
                err,
                MpwError::StaleDispatch(_) | MpwError::IllegalTransition(_)
            ) {
                eprintln!("runner heartbeat failed for {id}: {err}");
            }
        }
    }

    fn reconcile(self: &Arc<Self>) -> Result<()> {
        let known = self.lock()?.clone();
        let mut claims = ClaimStore::open_project(&self.project)?;
        claims.expire_leases()?;
        for (id, mut session) in known {
            match session.process {
                Some(process) if process.is_alive() => {
                    let task_lock = self
                        .reserve_worktree(&worktree::task_worktree(&self.project, &session.task))?;
                    let lease = claims
                        .dispatch(&DispatchId::new(&id))?
                        .map_or(LEASE_MS, |dispatch| dispatch.ttl_ms);
                    let runtime = Arc::clone(self);
                    std::thread::spawn(move || {
                        while process.is_alive() {
                            runtime.renew(&session.task, &id);
                            std::thread::sleep(heartbeat_interval(lease));
                        }
                        if let Err(err) =
                            runtime.runner_exit(&id, None, None, None, SystemClock.now_ms())
                        {
                            eprintln!("could not reconcile runner {id}: {err}");
                        }
                        drop(task_lock);
                    });
                }
                Some(_) => self.runner_exit(&id, None, None, None, SystemClock.now_ms())?,
                None if session.awaiting_identity
                    || (session.runner.is_process_backed()
                        && (matches!(session.state, State::Starting | State::Working)
                            || (session.state == State::Waiting
                                && session.started_at_ms.is_none()))) =>
                {
                    session.quarantined = true;
                    session.awaiting_identity = false;
                    session.state = State::Failed;
                    session.last_event = "restart_unknown_process".into();
                    session.note =
                        Some("no runner identity was saved; the worktree is quarantined".into());
                    self.record(&id, session)?;
                }
                None => {}
            }
        }
        self.reap_waiting(&mut claims)
    }

    fn reap_waiting(&self, claims: &mut ClaimStore) -> Result<()> {
        claims.expire_leases()?;
        let mut sessions = self.lock()?;
        let mut next = sessions.clone();
        let now = SystemClock.now_ms();
        let mut changed = false;
        for (id, session) in next.iter_mut() {
            if session.state != State::Waiting
                || session.process.is_some()
                || session.awaiting_identity
                || (session.runner.is_process_backed() && session.started_at_ms.is_none())
            {
                continue;
            }
            let current = claims
                .state(&session.task)?
                .and_then(|state| state.dispatch);
            if current.is_none_or(|dispatch| dispatch.as_str() != id) {
                session.state = State::Failed;
                session.last_event = "stale_dispatch".into();
                session.updated_at_ms = now;
                changed = true;
            }
        }
        let count = next.len();
        prune(&mut next);
        if changed || next.len() != count {
            save(
                &self.project.join(STATE_DIR).join("daemon-sessions.json"),
                &encode(&next)?,
            )?;
            *sessions = next;
        }
        Ok(())
    }

    fn runner_exit(
        &self,
        id: &str,
        success: Option<bool>,
        usage: Option<Usage>,
        provider_session_id: Option<String>,
        finished_at_ms: i64,
    ) -> Result<()> {
        if let Err(err) = self.ingest_runner(id, usage, finished_at_ms) {
            eprintln!("ledger intake failed for {id}: {err}");
        }
        let mut sessions = self.lock()?;
        let mut session = sessions
            .get(id)
            .cloned()
            .ok_or_else(|| MpwError::StaleDispatch("unknown session".into()))?;
        session.process = None;
        session.awaiting_identity = false;
        if let Some(sid) = provider_session_id {
            session.provider_session_id = Some(sid);
        }
        if session.state == State::Done {
            return self.save_session(&mut sessions, id, session);
        }
        if success != Some(false) {
            if let Err(err) = self.stop(id, &mut session) {
                if success.is_none() || !matches!(err, MpwError::AcceptancePending(_)) {
                    session.state = State::Failed;
                    session.note = Some(err.to_string());
                }
            }
        } else {
            session.state = State::Failed;
            session.note = Some("runner exited unsuccessfully; see local runner output".into());
            let mut claims = ClaimStore::open_project(&self.project)?;
            let _ = claims.release(&session.task, &DispatchId::new(id), Some("runner failed"));
        }
        if session.state == State::Done
            || session.state == State::Failed
            || matches!(
                session.last_event.as_str(),
                "dispatch" | "runner_start" | "session_resume"
            )
        {
            session.last_event = "runner_exit".into();
        }
        self.save_session(&mut sessions, id, session)
    }

    fn ingest_runner(&self, id: &str, usage: Option<Usage>, finished_at_ms: i64) -> Result<()> {
        let session = self.session(id)?;
        let Some(provider) = session.runner.provider() else {
            return Ok(());
        };
        let claims = ClaimStore::open_project(&self.project)?;
        let Some(dispatch) = claims.dispatch(&DispatchId::new(id))? else {
            return Ok(());
        };
        let started_at_ms = session.started_at_ms.unwrap_or(dispatch.claimed_at_ms);
        let finished_at_ms = finished_at_ms.max(started_at_ms);
        let usage = usage.unwrap_or_else(|| {
            File::open(
                self.project
                    .join(STATE_DIR)
                    .join(format!("{id}.stdout.log")),
            )
            .map_or_else(|_| Usage::default(), |file| ledger::parse(provider, file))
        });
        let estimated_cost_usd = ledger::Config::load(&self.project)
            .unwrap_or_default()
            .cost(provider, &usage);
        let rework_count = claims
            .events(&session.task)?
            .into_iter()
            .filter(|event| {
                event.dispatch.as_ref() == Some(&dispatch.dispatch)
                    && event.transition == mpw_core::status::Transition::Rework
            })
            .count() as u32;
        ledger::Store::open_project(&self.project)?.ingest(
            &ledger::Entry {
                dispatch_id: id.to_owned(),
                task_id: session.task,
                provider,
                source: session.source.unwrap_or_else(|| provider.as_str().into()),
                role: Role::Implementor.as_str().into(),
                started_at_ms,
                finished_at_ms,
                duration_ms: finished_at_ms.saturating_sub(started_at_ms) as u64,
                context_hash: session.context_hash,
                usage,
                estimated_cost_usd,
                review: ledger::ReviewMetrics {
                    rework_count,
                    ..Default::default()
                },
                mode: session.permission.map(|mode| mode.as_str().into()),
                place: Some("worktree".into()),
                profile: account_provider(session.runner)
                    .map(|provider| profiles::recorded(session.profile.as_deref(), provider)),
            },
            false,
        )
    }

    fn pace_warnings(&self, source: Option<&str>) -> Vec<ledger::Pace> {
        let Some(source) = source else {
            return Vec::new();
        };
        let result = ledger::Config::load(&self.project).and_then(|config| {
            if config.quotas.is_empty() {
                return Ok(Vec::new());
            }
            ledger::Store::open_project(&self.project)?.pace(&config, SystemClock.now_ms())
        });
        result
            .unwrap_or_default()
            .into_iter()
            .filter(|pace| pace.source == source && matches!(pace.level, "red" | "yellow"))
            .collect()
    }

    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<String, Session>>> {
        self.sessions
            .lock()
            .map_err(|_| MpwError::Unavailable("daemon session lock was poisoned".into()))
    }

    fn lock_ptys(&self) -> Result<MutexGuard<'_, BTreeMap<String, Arc<PtyHandle>>>> {
        self.ptys
            .lock()
            .map_err(|_| MpwError::Unavailable("daemon PTY map lock was poisoned".into()))
    }

    fn session(&self, id: &str) -> Result<Session> {
        self.lock()?
            .get(id)
            .cloned()
            .ok_or_else(|| MpwError::StaleDispatch("unknown session".into()))
    }

    fn record(&self, id: &str, session: Session) -> Result<()> {
        let mut sessions = self.lock()?;
        self.save_session(&mut sessions, id, session)
    }

    fn save_session(
        &self,
        sessions: &mut BTreeMap<String, Session>,
        id: &str,
        mut session: Session,
    ) -> Result<()> {
        let mut next = sessions.clone();
        session.updated_at_ms = SystemClock.now_ms();
        if let Some(note) = &mut session.note {
            *note = note.chars().take(512).collect();
        }
        next.insert(id.to_owned(), session);
        prune(&mut next);
        save(
            &self.project.join(STATE_DIR).join("daemon-sessions.json"),
            &encode(&next)?,
        )?;
        *sessions = next;
        Ok(())
    }
}

fn heartbeat_interval(lease_ms: i64) -> Duration {
    Duration::from_millis((lease_ms / 3).clamp(100, 5_000) as u64)
}

fn prune(sessions: &mut BTreeMap<String, Session>) {
    let mut finished: Vec<_> = sessions
        .iter()
        .filter(|(_, session)| {
            session.process.is_none()
                && !session.awaiting_identity
                && !session.quarantined
                && matches!(session.state, State::Done | State::Failed)
        })
        .map(|(id, session)| (session.updated_at_ms, id.clone()))
        .collect();
    finished.sort_unstable();
    let remove = finished.len().saturating_sub(FINISHED_SESSIONS);
    for (_, id) in finished.into_iter().take(remove) {
        sessions.remove(&id);
    }
}

pub(crate) fn valid_dispatch(id: &str) -> bool {
    id.len() == 36 && id.starts_with("dsp-") && id.as_bytes()[4..].iter().all(u8::is_ascii_hexdigit)
}

fn capture(
    input: impl Read,
    path: &Path,
    provider: Option<Provider>,
    scan_session_id: bool,
) -> (Option<Usage>, Option<String>) {
    let mut options = OpenOptions::new();
    options.write(true).create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut input = Capture {
        input,
        log: options.open(path).ok(),
        remaining: OUTPUT_LIMIT as usize,
        scan_session_id,
        tail: String::new(),
        session_id: None,
    };
    let usage = if let Some(provider) = provider {
        Some(ledger::parse(provider, &mut input))
    } else {
        let _ = std::io::copy(&mut input, &mut std::io::sink());
        None
    };
    if input.scan_session_id && input.session_id.is_none() && !input.tail.is_empty() {
        input.session_id = extract_provider_session_id(&input.tail);
    }
    (usage, input.session_id)
}

struct Capture<R> {
    input: R,
    log: Option<File>,
    remaining: usize,
    scan_session_id: bool,
    tail: String,
    session_id: Option<String>,
}

impl<R: Read> Read for Capture<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let count = self.input.read(buf)?;
        let retained = count.min(self.remaining);
        if let Some(log) = &mut self.log {
            if log.write_all(&buf[..retained]).is_err() {
                self.log = None;
            }
        }
        self.remaining -= retained;
        if self.scan_session_id && self.session_id.is_none() && count > 0 {
            self.tail.push_str(&String::from_utf8_lossy(&buf[..count]));
            if self.tail.len() > 16 * 1024 {
                let mut boundary = self.tail.len() - 8 * 1024;
                while boundary < self.tail.len() && !self.tail.is_char_boundary(boundary) {
                    boundary += 1;
                }
                self.tail.drain(..boundary);
            }
            while let Some(pos) = self.tail.find('\n') {
                let line = self.tail[..pos].trim().to_owned();
                self.tail.drain(..=pos);
                if let Some(sid) = extract_provider_session_id(&line) {
                    self.session_id = Some(sid);
                    break;
                }
            }
        }
        Ok(count)
    }
}

pub(crate) fn unavailable(err: impl std::fmt::Display) -> MpwError {
    MpwError::Unavailable(err.to_string())
}

pub(crate) fn read_bounded(file: impl Read, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    if bytes.len() as u64 > max {
        return Err(MpwError::InvalidInput(
            "payload exceeds its size limit".into(),
        ));
    }
    Ok(bytes)
}

pub(crate) fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(unavailable)
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|err| MpwError::InvalidInput(format!("JSON payload: {err}")))
}

pub(crate) fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().expect("runtime file has a parent");
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(unavailable)?;
    file.write_all(bytes).map_err(unavailable)?;
    file.as_file().sync_all().map_err(unavailable)?;
    file.persist(path).map_err(unavailable)?;
    Ok(())
}

pub(crate) fn endpoint(project: &Path) -> Result<SocketAddr> {
    let endpoint: Discovery = decode(&read_bounded(
        File::open(project.join(DISCOVERY)).map_err(unavailable)?,
        1024,
    )?)?;
    if !endpoint.address.ip().is_loopback() || endpoint.address.port() == 0 {
        return Err(MpwError::ContractViolation(
            "daemon discovery must name a loopback socket".into(),
        ));
    }
    Ok(endpoint.address)
}

pub(crate) fn owner_token(project: &Path) -> Result<String> {
    let bytes = read_bounded(
        File::open(project.join(OWNER_TOKEN)).map_err(unavailable)?,
        64,
    )?;
    let token = String::from_utf8(bytes).map_err(unavailable)?;
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(MpwError::ContractViolation(
            "invalid daemon dispatch token".into(),
        ));
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruning_keeps_recent_history_and_sessions_that_still_own_worktrees() {
        let mut sessions = BTreeMap::new();
        for n in 0..(FINISHED_SESSIONS * 2) {
            sessions.insert(
                format!("finished-{n}"),
                Session {
                    task: "test/task".into(),
                    runner: RunnerKind::CopyPrompt,
                    worktree: PathBuf::from("worktree"),
                    state: State::Done,
                    last_event: "copy-prompt:stop".into(),
                    note: None,
                    process: None,
                    awaiting_identity: false,
                    updated_at_ms: n as i64,
                    quarantined: false,
                    context_hash: None,
                    started_at_ms: None,
                    source: None,
                    model: None,
                    effort: None,
                    mode: SessionMode::Headless,
                    provider_session_id: None,
                    resume_count: 0,
                    cols: None,
                    rows: None,
                    owner: None,
                    checks: Vec::new(),
                    permission: None,
                    profile: None,
                },
            );
        }
        let mut session = sessions["finished-0"].clone();
        session.quarantined = true;
        sessions.insert("quarantined".into(), session.clone());
        session.quarantined = false;
        session.awaiting_identity = true;
        sessions.insert("starting".into(), session.clone());
        session.awaiting_identity = false;
        session.state = State::Waiting;
        sessions.insert("waiting".into(), session);
        prune(&mut sessions);
        assert_eq!(sessions.len(), FINISHED_SESSIONS + 3);
        assert!(!sessions.contains_key("finished-0"));
        assert!(sessions.contains_key(&format!("finished-{FINISHED_SESSIONS}")));
        for id in ["quarantined", "starting", "waiting"] {
            assert!(sessions.contains_key(id));
        }
    }
}
