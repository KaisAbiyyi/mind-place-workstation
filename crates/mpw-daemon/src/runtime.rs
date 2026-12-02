//! Managed dispatches, their local discovery file, and persisted session state.

use crate::runner::{self, Launch, RunnerKind};
use crate::worktree;
use mpw_core::claims::DispatchId;
use mpw_core::compiler::{compile, CompileOptions, Role};
use mpw_core::lanes::TaskStatus;
use mpw_core::materialize::materialize;
use mpw_core::record::NodeKind;
use mpw_core::{AcceptanceCheck, AcceptanceGate, ClaimStore, MpwError, Result, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Mutex, MutexGuard};

pub(crate) const STATE_DIR: &str = ".mindplace/daemon";
const DISCOVERY: &str = ".mindplace/daemon/endpoint.json";
// Git metadata cannot be staged with the task changes. Discovery is intentionally
// separate so provider hooks need neither the owner token nor access to this file.
const OWNER_TOKEN: &str = ".git/mpw-daemon-owner-token";
const SESSION_LIMIT: u64 = 4 * 1024 * 1024;
const OUTPUT_LIMIT: u64 = 1024 * 1024;
const LEASE_MS: i64 = 60 * 60 * 1000;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchRequest {
    pub task: String,
    pub owner: String,
    pub runner: RunnerKind,
    pub checks: Vec<AcceptanceCheck>,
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
}

#[derive(Deserialize, Serialize)]
struct Discovery {
    address: SocketAddr,
}

pub struct Runtime {
    project: PathBuf,
    cli: PathBuf,
    token: String,
    sessions: Mutex<BTreeMap<String, Session>>,
    _lock: File,
}

impl Runtime {
    pub(crate) fn open(project: &Path, cli: PathBuf, address: SocketAddr) -> Result<Self> {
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
            Ok(file) => decode(&read_bounded(file, SESSION_LIMIT)?)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => return Err(unavailable(err)),
        };
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(unavailable)?;
        let token: String = raw.iter().map(|byte| format!("{byte:02x}")).collect();
        if project.join(".git").is_dir() {
            save(&project.join(OWNER_TOKEN), token.as_bytes())?;
        }
        save(&project.join(DISCOVERY), &encode(&Discovery { address })?)?;
        Ok(Self {
            project,
            cli,
            token,
            sessions: Mutex::new(sessions),
            _lock: lock,
        })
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
        Ok(json!(self
            .lock()?
            .values()
            .map(|session| json!({
                "task": session.task, "runner": session.runner, "status": session.state,
                "last_event": session.last_event, "note": session.note
            }))
            .collect::<Vec<_>>()))
    }

    pub(crate) fn dispatch(self: &Arc<Self>, request: DispatchRequest) -> Result<Value> {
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
        let task_lock = self.reserve_worktree(&worktree)?;
        let gate = AcceptanceGate {
            worktree: worktree.clone(),
            checks: request.checks,
        };
        let mut claims = ClaimStore::open_project(&self.project)?;
        let claim =
            claims.claim_with_acceptance(&index, &task.key, &request.owner, LEASE_MS, &gate)?;
        let id = claim.dispatch.as_str();
        let setup = || -> Result<Value> {
            let runtime = self.project.join(STATE_DIR);
            worktree::ensure(&self.project, &worktree, &runtime.join("empty-hooks"))?;
            materialize(&worktree, &compiled.files)?;
            let mut prompt = format!(
                "Complete MPW task {} in this task worktree. Run mpw guide first. The task is already claimed with dispatch {}. Use this dispatch for checkpoint and done. Read the task with mpw task show {} and use the generated worktree context. Report done only after checking all acceptance items. If MPW returns MPW_ACCEPTANCE_PENDING, fix the unmet check and try again.\n\nAcceptance files and required contents (JSON):\n{}",
                task.key, id, task.key, serde_json::to_string(&gate.checks).map_err(unavailable)?
            );
            if program.is_none() {
                for file in &compiled.files {
                    prompt.push_str(&format!(
                        "\n\n{}\n{}",
                        file.path,
                        String::from_utf8_lossy(&file.content)
                    ));
                }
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
            };
            self.record(id, session)?;
            let copy = if let Some(program) = program {
                let child = runner::spawn(
                    request.runner,
                    &program,
                    &Launch {
                        project: &self.project,
                        worktree: &worktree,
                        cli: &self.cli,
                        dispatch: id,
                        prompt: &prompt,
                    },
                )?;
                Arc::clone(self).monitor(id.to_owned(), child, task_lock);
                None
            } else {
                Some(prompt)
            };
            Ok(
                json!({"task": task.key, "dispatch": id, "worktree": worktree, "runner": request.runner, "prompt": copy}),
            )
        };
        let result = setup();
        if let Err(err) = &result {
            let saved = if let Ok(mut session) = self.session(id) {
                session.state = State::Failed;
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

    fn monitor(self: Arc<Self>, id: String, mut child: Child, task_lock: File) {
        if let Err(err) = self.mark_working(&id) {
            eprintln!("runner start could not be recorded for {id}: {err}");
        }
        let logs = self.project.join(STATE_DIR);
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
                std::thread::spawn(move || capture(pipe, &log));
            }
        }
        std::thread::spawn(move || {
            let success = child.wait().is_ok_and(|exit| exit.success());
            if let Err(err) = self.runner_exit(&id, success) {
                eprintln!("runner state could not be recorded for {id}: {err}");
            }
            drop(task_lock);
        });
    }

    fn mark_working(&self, id: &str) -> Result<()> {
        let mut sessions = self.lock()?;
        if let Some(mut session) = sessions
            .get(id)
            .filter(|session| session.state == State::Starting)
            .cloned()
        {
            session.state = State::Working;
            session.last_event = "runner_start".into();
            self.save_session(&mut sessions, id, session)?;
        }
        Ok(())
    }

    fn runner_exit(&self, id: &str, success: bool) -> Result<()> {
        let mut sessions = self.lock()?;
        let mut session = sessions
            .get(id)
            .cloned()
            .ok_or_else(|| MpwError::StaleDispatch("unknown session".into()))?;
        if session.state == State::Done {
            return Ok(());
        }
        if success {
            if let Err(err) = self.stop(id, &mut session) {
                if !matches!(err, MpwError::AcceptancePending(_)) {
                    session.state = State::Failed;
                    session.note = Some(err.to_string());
                }
            }
        } else {
            session.state = State::Failed;
            session.note =
                Some("headless runner exited unsuccessfully; see local runner output".into());
            let mut claims = ClaimStore::open_project(&self.project)?;
            let _ = claims.release(
                &session.task,
                &DispatchId::new(id),
                Some("headless runner failed"),
            );
        }
        if session.state == State::Done
            || session.state == State::Failed
            || matches!(session.last_event.as_str(), "dispatch" | "runner_start")
        {
            session.last_event = "runner_exit".into();
        }
        self.save_session(&mut sessions, id, session)
    }

    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<String, Session>>> {
        self.sessions
            .lock()
            .map_err(|_| MpwError::Unavailable("daemon session lock was poisoned".into()))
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
        session: Session,
    ) -> Result<()> {
        let mut next = sessions.clone();
        next.insert(id.to_owned(), session);
        save(
            &self.project.join(STATE_DIR).join("daemon-sessions.json"),
            &encode(&next)?,
        )?;
        *sessions = next;
        Ok(())
    }
}

pub(crate) fn valid_dispatch(id: &str) -> bool {
    id.len() == 36 && id.starts_with("dsp-") && id.as_bytes()[4..].iter().all(u8::is_ascii_hexdigit)
}

fn capture(mut input: impl Read, path: &Path) {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Ok(mut output) = options.open(path) {
        let _ = std::io::copy(&mut input.by_ref().take(OUTPUT_LIMIT), &mut output);
    }
    let _ = std::io::copy(&mut input, &mut std::io::sink());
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

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(unavailable)
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|err| MpwError::InvalidInput(format!("JSON payload: {err}")))
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 > SESSION_LIMIT {
        return Err(MpwError::Unavailable(
            "daemon state exceeds its size limit".into(),
        ));
    }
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
