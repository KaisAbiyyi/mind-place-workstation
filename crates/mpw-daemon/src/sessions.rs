//! Agent sessions the owner starts without a task, and login terminals (`MPW-WP25` §4.6).
//!
//! Both are raw PTYs around the official program: MPW passes keys and bytes and does not read
//! the provider's screen or answer its questions. A session keeps its output in
//! `MPW_HOME/logs`; a login keeps nothing.

use crate::agents::AgentProvider;
use crate::home::Home;
use crate::profiles;
use crate::pty::{self, PtyHandle, PtySizeSpec, SpawnedPty};
use crate::runner::{self, validate_provider_session_id, CommandSpec, FreeLaunch, PermissionMode};
use crate::runtime::{encode, unavailable, valid_dispatch, HookEvent, HookRequest};
use crate::worktree;
use mpw_core::claims::{Clock, SystemClock};
use mpw_core::ledger::{self, Provider};
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const FILE: &str = "sessions.json";
const KEPT: usize = 256;
/// How long a finished login terminal can still be read.
const LOGIN_LINGER: Duration = Duration::from_secs(120);
const MAX_PROMPT: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Worktree,
    Project,
}

impl Place {
    fn as_str(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Project => "project",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Working,
    /// The agent told MPW it waits for the owner.
    Waiting,
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Session,
    /// Proposes an initialization plan for a folder that is not ready yet.
    Plan,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Session {
    kind: SessionKind,
    /// Registry id.
    project: String,
    project_name: String,
    /// The folder of the project, for the ledger and for resuming.
    root: PathBuf,
    /// Topic the ledger entry is filed under.
    topic: String,
    provider: AgentProvider,
    /// Id of the account; absent on sessions from before there were profiles.
    #[serde(default)]
    profile: Option<String>,
    permission: PermissionMode,
    model: Option<String>,
    place: Place,
    cwd: PathBuf,
    state: SessionState,
    started_at_ms: i64,
    /// When the state last changed.
    #[serde(default)]
    updated_at_ms: Option<i64>,
    #[serde(default)]
    finished_at_ms: Option<i64>,
    #[serde(default)]
    exit_code: Option<u32>,
    #[serde(default)]
    provider_session_id: Option<String>,
    #[serde(default)]
    resume_count: u32,
    cols: u16,
    rows: u16,
    #[serde(default)]
    note: Option<String>,
}

/// What `sessions/start` needs once the project is known.
pub(crate) struct Start<'a> {
    pub kind: SessionKind,
    pub project: &'a str,
    pub project_name: &'a str,
    pub root: &'a Path,
    pub topic: &'a str,
    pub provider: AgentProvider,
    pub profile: &'a str,
    pub permission: PermissionMode,
    pub confirmed: bool,
    pub model: Option<&'a str>,
    pub place: Place,
    pub prompt: Option<&'a str>,
    pub add_dir: Option<&'a Path>,
    pub size: PtySizeSpec,
}

struct Login {
    profile: String,
    handle: Arc<PtyHandle>,
}

type Ended = Box<dyn FnOnce() + Send>;

pub(crate) struct Sessions {
    home: Home,
    cli: PathBuf,
    known: Mutex<BTreeMap<String, Session>>,
    ptys: Mutex<BTreeMap<String, Arc<PtyHandle>>>,
    logins: Mutex<BTreeMap<String, Login>>,
}

pub(crate) fn new_id() -> Result<String> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(unavailable)?;
    Ok(format!(
        "dsp-{}",
        raw.iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

/// Waits for the program to end and its output to drain, then closes the terminal.
fn finish(mut spawned: SpawnedPty) -> Option<u32> {
    let status = loop {
        match spawned.child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Err(_) => break spawned.child.wait().ok(),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    std::thread::sleep(Duration::from_millis(50));
    spawned.handle.close_master();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !spawned.reader.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let code = status.map(|status| status.exit_code());
    spawned.handle.mark_exited(code);
    code
}

/// When the program of a session that lost its daemon was last known to run: its last state
/// change or its last output. The time since then, with the app closed, is not work.
fn last_seen(session: &Session, log: &Path) -> i64 {
    let output = std::fs::metadata(log)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX));
    session
        .updated_at_ms
        .max(output)
        .unwrap_or(session.started_at_ms)
        .min(SystemClock.now_ms())
        .max(session.started_at_ms)
}

impl Sessions {
    pub(crate) fn open(home: &Home, cli: PathBuf) -> Result<Self> {
        let mut known: BTreeMap<String, Session> = home.read(FILE)?;
        // Terminals end with the daemon that held them.
        let mut lost = Vec::new();
        for (id, session) in &mut known {
            if session.finished_at_ms.is_none() {
                let log = home.logs().join(format!("{id}.pty.log"));
                session.state = SessionState::Failed;
                session.finished_at_ms = Some(last_seen(session, &log));
                session.note = Some("daemon_stopped".into());
                lost.push((id.clone(), session.clone()));
            }
        }
        let sessions = Self {
            home: home.clone(),
            cli,
            known: Mutex::new(known),
            ptys: Mutex::default(),
            logins: Mutex::default(),
        };
        {
            let all = sessions.lock()?;
            sessions.save(&all)?;
        }
        for (id, session) in lost {
            if let Err(err) = sessions.record(&id, &session, true) {
                eprintln!("ledger intake failed for {id}: {err}");
            }
        }
        Ok(sessions)
    }

    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<String, Session>>> {
        self.known.lock().map_err(unavailable)
    }

    fn save(&self, sessions: &BTreeMap<String, Session>) -> Result<()> {
        self.home.write(FILE, &encode(sessions)?)
    }

    fn log_path(&self, id: &str) -> PathBuf {
        self.home.logs().join(format!("{id}.pty.log"))
    }

    fn session(&self, id: &str) -> Result<Session> {
        self.lock()?
            .get(id)
            .cloned()
            .ok_or_else(|| MpwError::StaleDispatch("unknown session".into()))
    }

    pub(crate) fn has(&self, id: &str) -> bool {
        self.lock().is_ok_and(|known| known.contains_key(id))
            || self
                .logins
                .lock()
                .is_ok_and(|logins| logins.contains_key(id))
    }

    fn handle(&self, id: &str) -> Option<Arc<PtyHandle>> {
        let live = self.ptys.lock().ok()?.get(id).cloned();
        live.or_else(|| {
            self.logins
                .lock()
                .ok()?
                .get(id)
                .map(|login| Arc::clone(&login.handle))
        })
    }

    /// Whether a project still has a session running.
    pub(crate) fn busy(&self, project: &str) -> Result<bool> {
        Ok(self
            .lock()?
            .values()
            .any(|session| session.project == project && session.finished_at_ms.is_none()))
    }

    pub(crate) fn list(&self) -> Result<Vec<Value>> {
        let known = self.lock()?.clone();
        Ok(known
            .iter()
            .map(|(id, session)| {
                let alive = session.finished_at_ms.is_none();
                let resumable = !alive
                    && session.kind == SessionKind::Session
                    && session.provider_session_id.is_some()
                    && session.cwd.is_dir();
                json!({
                    "id": id,
                    "kind": session.kind,
                    "project": session.project,
                    "project_name": session.project_name,
                    "provider": session.provider,
                    "profile": profiles::recorded(session.profile.as_deref(), session.provider),
                    "mode": session.permission,
                    "model": session.model,
                    "place": session.place,
                    "task": null,
                    "status": session.state,
                    "started_at_ms": session.started_at_ms,
                    "updated_at_ms": session.updated_at_ms.unwrap_or(session.started_at_ms),
                    "finished_at_ms": session.finished_at_ms,
                    "exit_code": session.exit_code,
                    "resume_count": session.resume_count,
                    "resumable": resumable,
                    "alive": alive,
                    "note": session.note,
                })
            })
            .collect())
    }

    pub(crate) fn start(self: &Arc<Self>, start: &Start<'_>) -> Result<Value> {
        let worktree = start.place == Place::Worktree;
        runner::check_full_access(Some(start.permission), worktree, start.confirmed)?;
        if start.prompt.is_some_and(|text| text.len() > MAX_PROMPT) {
            return Err(MpwError::InvalidInput(format!(
                "the first prompt must not exceed {MAX_PROMPT} bytes"
            )));
        }
        let id = new_id()?;
        let cwd = match start.place {
            Place::Worktree => worktree::task_worktree(start.root, &format!("session/{id}")),
            Place::Project => start.root.to_path_buf(),
        };
        let session = Session {
            kind: start.kind,
            project: start.project.to_owned(),
            project_name: start.project_name.to_owned(),
            root: start.root.to_path_buf(),
            topic: start.topic.to_owned(),
            provider: start.provider,
            profile: Some(start.profile.to_owned()),
            permission: start.permission,
            model: start.model.map(str::to_owned),
            place: start.place,
            cwd,
            state: SessionState::Working,
            started_at_ms: SystemClock.now_ms(),
            updated_at_ms: None,
            finished_at_ms: None,
            exit_code: None,
            provider_session_id: None,
            resume_count: 0,
            cols: start.size.cols,
            rows: start.size.rows,
            note: None,
        };
        // Build the command first: a refused mode or model must leave no worktree behind.
        let spec = self.command(&id, &session, start.prompt, None, start.add_dir)?;
        if worktree {
            worktree::ensure_session(start.root, &session.cwd, &empty_hooks(start.root)?)?;
        }
        self.launch(&id, session, &spec)
    }

    fn command(
        &self,
        id: &str,
        session: &Session,
        prompt: Option<&str>,
        resume: Option<&str>,
        add_dir: Option<&Path>,
    ) -> Result<CommandSpec> {
        let kind = session.provider.runner();
        let program = kind
            .program()?
            .ok_or_else(|| MpwError::Unavailable("provider has no program".into()))?;
        let hooks = session.kind == SessionKind::Session;
        if hooks && !self.cli.is_file() {
            return Err(MpwError::Unavailable(
                "mpw CLI is required beside mpw-daemon or on PATH".into(),
            ));
        }
        runner::build_free_command(&FreeLaunch {
            home: &self.home,
            profile: &profiles::recorded(session.profile.as_deref(), session.provider),
            kind,
            executable: &program,
            project: &session.root,
            cwd: &session.cwd,
            cli: &self.cli,
            dispatch: id,
            permission: session.permission,
            model: session.model.as_deref(),
            prompt,
            resume,
            add_dir,
            hooks,
        })
    }

    fn launch(self: &Arc<Self>, id: &str, session: Session, spec: &CommandSpec) -> Result<Value> {
        let log = self.log_path(id);
        let offset = pty::persisted_log_len(&log);
        let size = PtySizeSpec {
            cols: session.cols,
            rows: session.rows,
        };
        self.update(id, |slot| *slot = Some(session.clone()))?;
        let spawned = match pty::spawn(id.to_owned(), spec, size, Some(log), offset) {
            Ok(spawned) => spawned,
            Err(err) => {
                let _ = self.ended(id, None, Some("could_not_start"));
                return Err(err);
            }
        };
        self.ptys
            .lock()
            .map_err(unavailable)?
            .insert(id.to_owned(), Arc::clone(&spawned.handle));
        // Filed at the start, so full access is on record while it is in use.
        if let Err(err) = self.record(id, &session, false) {
            eprintln!("ledger intake failed for {id}: {err}");
        }
        let sessions = Arc::clone(self);
        let key = id.to_owned();
        std::thread::spawn(move || {
            let code = finish(spawned);
            if let Ok(mut ptys) = sessions.ptys.lock() {
                ptys.remove(&key);
            }
            if let Err(err) = sessions.ended(&key, code, None) {
                eprintln!("session state could not be recorded for {key}: {err}");
            }
        });
        Ok(json!({ "id": id, "mode": session.permission, "place": session.place }))
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut Option<Session>)) -> Result<()> {
        let mut known = self.lock()?;
        let mut next = known.clone();
        let mut slot = next.remove(id);
        change(&mut slot);
        if let Some(session) = slot {
            next.insert(id.to_owned(), session);
        }
        let mut finished: Vec<_> = next
            .iter()
            .filter_map(|(id, session)| Some((session.finished_at_ms?, id.clone())))
            .collect();
        finished.sort_unstable();
        let excess = finished.len().saturating_sub(KEPT);
        for (_, old) in finished.into_iter().take(excess) {
            next.remove(&old);
            let _ = std::fs::remove_file(self.log_path(&old));
        }
        self.save(&next)?;
        *known = next;
        Ok(())
    }

    fn ended(&self, id: &str, code: Option<u32>, note: Option<&str>) -> Result<()> {
        self.update(id, |slot| {
            if let Some(session) = slot {
                session.state = if code == Some(0) || session.note.as_deref() == Some("closed") {
                    SessionState::Done
                } else {
                    SessionState::Failed
                };
                session.exit_code = code;
                let now = SystemClock.now_ms().max(session.started_at_ms);
                session.updated_at_ms = Some(now);
                session.finished_at_ms = Some(now);
                if let Some(note) = note {
                    session.note = Some(note.into());
                }
            }
        })?;
        let session = self.session(id)?;
        self.record(id, &session, true)
    }

    fn record(&self, id: &str, session: &Session, replace: bool) -> Result<()> {
        if session.kind != SessionKind::Session {
            return Ok(());
        }
        let finished = session.finished_at_ms.unwrap_or(session.started_at_ms);
        let provider = match session.provider {
            AgentProvider::Claude => Provider::Claude,
            AgentProvider::Agy => Provider::Agy,
        };
        ledger::Store::open_project(&session.root)?.ingest(
            &ledger::Entry {
                dispatch_id: id.to_owned(),
                task_id: format!("{}/session/{}", session.topic, &id[4..]),
                provider,
                source: provider.as_str().into(),
                role: "session".into(),
                started_at_ms: session.started_at_ms,
                finished_at_ms: finished,
                duration_ms: finished.saturating_sub(session.started_at_ms) as u64,
                context_hash: None,
                usage: ledger::Usage::default(),
                estimated_cost_usd: None,
                review: ledger::ReviewMetrics::default(),
                mode: Some(session.permission.as_str().into()),
                place: Some(session.place.as_str().into()),
                profile: Some(profiles::recorded(
                    session.profile.as_deref(),
                    session.provider,
                )),
            },
            replace,
        )
    }

    /// The account a session was started with, and its provider.
    pub(crate) fn account(&self, id: &str) -> Result<(AgentProvider, String)> {
        let session = self.session(id)?;
        Ok((
            session.provider,
            profiles::recorded(session.profile.as_deref(), session.provider),
        ))
    }

    pub(crate) fn resume(
        self: &Arc<Self>,
        id: &str,
        confirmed: bool,
        size: Option<PtySizeSpec>,
    ) -> Result<Value> {
        let mut session = self.session(id)?;
        if session.finished_at_ms.is_none() {
            return Err(MpwError::NotClaimable(
                "the session is still running".into(),
            ));
        }
        if session.kind != SessionKind::Session || !session.cwd.is_dir() {
            return Err(MpwError::NotClaimable(
                "the session cannot be resumed".into(),
            ));
        }
        runner::check_full_access(
            Some(session.permission),
            session.place == Place::Worktree,
            confirmed,
        )?;
        let provider_id = session.provider_session_id.clone().ok_or_else(|| {
            MpwError::NotClaimable("the provider reported no session to resume".into())
        })?;
        let spec = self.command(id, &session, None, Some(&provider_id), None)?;
        session.state = SessionState::Working;
        session.updated_at_ms = Some(SystemClock.now_ms());
        session.finished_at_ms = None;
        session.exit_code = None;
        session.note = None;
        session.resume_count = session.resume_count.saturating_add(1);
        if let Some(size) = size {
            session.cols = size.cols;
            session.rows = size.rows;
        }
        self.launch(id, session, &spec)
    }

    /// Opens a login or logout terminal. Its output is kept in memory until shortly after it
    /// ends and is never written down.
    pub(crate) fn login(
        self: &Arc<Self>,
        profile: &str,
        spec: &CommandSpec,
        size: PtySizeSpec,
        after: Ended,
    ) -> Result<Value> {
        let mut logins = self.logins.lock().map_err(unavailable)?;
        // One at a time. The new one takes the place of an open one, which may belong to a
        // page that was reloaded or closed and can no longer be reached from a screen.
        for old in logins
            .values()
            .filter(|login| login.profile == profile && login.handle.is_alive())
        {
            old.handle.kill()?;
        }
        let id = new_id()?;
        let spawned = pty::spawn(id.clone(), spec, size, None, 0)?;
        logins.insert(
            id.clone(),
            Login {
                profile: profile.to_owned(),
                handle: Arc::clone(&spawned.handle),
            },
        );
        drop(logins);
        let sessions = Arc::clone(self);
        let key = id.clone();
        std::thread::spawn(move || {
            finish(spawned);
            after();
            std::thread::sleep(LOGIN_LINGER);
            if let Ok(mut logins) = sessions.logins.lock() {
                logins.remove(&key);
            }
        });
        Ok(json!({ "id": id }))
    }

    pub(crate) fn read(&self, id: &str, offset: u64, wait_ms: u64) -> Result<Value> {
        if !valid_dispatch(id) {
            return Err(MpwError::InvalidInput("invalid session id".into()));
        }
        let chunk = if let Some(handle) = self.handle(id) {
            handle.read(offset, wait_ms)?
        } else {
            let session = self.session(id)?;
            let size = PtySizeSpec {
                cols: session.cols,
                rows: session.rows,
            };
            let mut chunk = pty::read_persisted_log(&self.log_path(id), id, offset, size)?;
            chunk.exit_code = session.exit_code;
            chunk
        };
        serde_json::to_value(chunk).map_err(unavailable)
    }

    fn live(&self, id: &str) -> Result<Arc<PtyHandle>> {
        self.handle(id)
            .filter(|handle| handle.is_alive())
            .ok_or_else(|| MpwError::StaleDispatch("the terminal has ended".into()))
    }

    pub(crate) fn input(&self, id: &str, bytes: &[u8]) -> Result<Value> {
        self.live(id)?.write_input(bytes)?;
        // The owner answered; the next hook says when the agent waits again.
        if self
            .lock()?
            .get(id)
            .is_some_and(|session| session.state == SessionState::Waiting)
        {
            self.update(id, |slot| {
                if let Some(session) = slot {
                    session.state = SessionState::Working;
                    session.updated_at_ms = Some(SystemClock.now_ms());
                }
            })?;
        }
        Ok(json!({ "dispatch": id, "written": bytes.len() }))
    }

    pub(crate) fn resize(&self, id: &str, size: PtySizeSpec) -> Result<Value> {
        self.live(id)?.resize(size)?;
        self.update(id, |slot| {
            if let Some(session) = slot {
                session.cols = size.cols;
                session.rows = size.rows;
            }
        })?;
        Ok(json!({ "dispatch": id, "cols": size.cols, "rows": size.rows }))
    }

    pub(crate) fn close(&self, id: &str) -> Result<Value> {
        let handle = self.live(id)?;
        self.update(id, |slot| {
            if let Some(session) = slot {
                session.note = Some("closed".into());
            }
        })?;
        handle.kill()?;
        Ok(json!({ "dispatch": id, "closed": true }))
    }

    /// Reports from the provider's hooks. There is no task, so there is no Stop-gate to pass.
    pub(crate) fn hook(&self, token: &str, request: &HookRequest) -> Result<Value> {
        if token != request.dispatch || !valid_dispatch(token) {
            return Err(MpwError::ContractViolation(
                "hook requires its dispatch credential".into(),
            ));
        }
        let sid = request
            .provider_session_id
            .as_deref()
            .and_then(|raw| validate_provider_session_id(raw).ok())
            .map(str::to_owned);
        let state = match request.event {
            HookEvent::ClaudeStart => SessionState::Working,
            HookEvent::ClaudeWaiting | HookEvent::ClaudeStop => SessionState::Waiting,
            _ => {
                return Err(MpwError::ContractViolation(
                    "event does not match this session".into(),
                ))
            }
        };
        self.session(token)?;
        self.update(token, |slot| {
            if let Some(session) = slot {
                // A second report of the same state does not restart its clock.
                if session.finished_at_ms.is_none() && session.state != state {
                    session.state = state;
                    session.updated_at_ms = Some(SystemClock.now_ms());
                }
                if sid.is_some() {
                    session.provider_session_id = sid;
                }
            }
        })?;
        Ok(json!({ "status": state }))
    }
}

/// The empty folder that keeps a project's own git hooks from running for MPW.
fn empty_hooks(root: &Path) -> Result<PathBuf> {
    let state = root.join(crate::runtime::STATE_DIR);
    worktree::directory(&root.join(".mindplace"))?;
    worktree::directory(&state)?;
    let hooks = state.join("empty-hooks");
    worktree::directory(&hooks)?;
    Ok(hooks)
}
