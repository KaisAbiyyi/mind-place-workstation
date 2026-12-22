//! One daemon for many projects (`MPW-WP25` §4.3).
//!
//! The workspace owns `MPW_HOME`: the project registry, the provider logins, the sessions the
//! owner starts, and one [`Runtime`] per ready project, opened when it is first needed.
//! Requests name a project by its registry id or by the topic its keys start with, and a
//! session by its dispatch id, so every existing route keeps its form.

use crate::agents::{
    AgentProvider, AgentRequest, Agents, CreateRequest, ProfileRequest, RenameRequest,
};
use crate::board::Board;
use crate::connections;
use crate::home::Home;
use crate::init::{self, ApplyRequest};
use crate::pty::{self, PtySizeSpec};
use crate::registry::{Entry, ProjectState, Registry};
use crate::runner::PermissionMode;
use crate::runtime::{
    encode, save, unavailable, DispatchRequest, HookRequest, PtyCloseRequest, PtyInputRequest,
    PtyResizeRequest, ResumeRequest, Runtime,
};
use crate::sessions::{Place, SessionKind, Sessions, Start};
use mpw_core::claims::{Clock, SystemClock};
use mpw_core::{ledger, AcceptanceCheck, MpwError, Result, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SETTINGS: &str = "settings.json";
pub(crate) const OWNER_TOKEN: &str = "daemon/owner-token";
pub(crate) const ENDPOINT: &str = "daemon/endpoint.json";
const MAX_LEDGER: usize = 200;

/// A ready project with its store open.
pub(crate) struct Open {
    pub entry: Entry,
    pub board: Board,
    pub runtime: Arc<Runtime>,
}

pub struct Workspace {
    home: Home,
    cli: PathBuf,
    address: SocketAddr,
    token: String,
    registry: Registry,
    open: Mutex<BTreeMap<String, Arc<Open>>>,
    agents: Arc<Agents>,
    sessions: Arc<Sessions>,
    settings: Mutex<Settings>,
    /// Held while a project is added, applied or removed.
    setup: Mutex<()>,
    _lock: File,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
struct Settings {
    default_mode: PermissionMode,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_mode: PermissionMode::Ask,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddProject {
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectId {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SurveyRequest {
    id: String,
    /// An edited `.gitignore`, to see which files the first commit would then hold.
    #[serde(default)]
    gitignore: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanRequest {
    id: String,
    provider: AgentProvider,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    cols: Option<u16>,
    #[serde(default)]
    rows: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartRequest {
    project: String,
    provider: AgentProvider,
    #[serde(default)]
    profile: Option<String>,
    mode: PermissionMode,
    #[serde(default)]
    model: Option<String>,
    place: Place,
    #[serde(default)]
    confirm_full_access: bool,
    #[serde(default)]
    prompt: Option<String>,
    /// With a task this is a WP12 dispatch: claimed, in the worktree of the task, checked.
    #[serde(default)]
    task: Option<String>,
    #[serde(default)]
    checks: Vec<AcceptanceCheck>,
    #[serde(default)]
    cols: Option<u16>,
    #[serde(default)]
    rows: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeSession {
    id: String,
    #[serde(default)]
    confirm_full_access: bool,
    #[serde(default)]
    cols: Option<u16>,
    #[serde(default)]
    rows: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsRequest {
    default_mode: PermissionMode,
}

fn not_found() -> MpwError {
    MpwError::InvalidInput("no project with that id".into())
}

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    crate::runtime::decode(body)
}

impl Workspace {
    /// Takes the home for this daemon. `import` is the project of an older single-project
    /// setup; it joins the registry once.
    pub fn open(
        root: &Path,
        cli: PathBuf,
        address: SocketAddr,
        import: Option<&Path>,
    ) -> Result<Arc<Self>> {
        let home = Home::open(root)?;
        let lock = home.lock()?;
        let registry = Registry::open(&home)?;
        if let Some(project) = import {
            if let Err(err) = import_project(&home, &registry, project) {
                eprintln!("project of the earlier setup was not added: {err}");
            }
        }
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(unavailable)?;
        let token: String = raw.iter().map(|byte| format!("{byte:02x}")).collect();
        save(&home.root().join(OWNER_TOKEN), token.as_bytes())?;
        let workspace = Arc::new(Self {
            agents: Arc::new(Agents::new(&home)),
            sessions: Arc::new(Sessions::open(&home, cli.clone())?),
            settings: Mutex::new(home.read(SETTINGS)?),
            home: home.clone(),
            cli,
            address,
            token,
            registry,
            open: Mutex::default(),
            setup: Mutex::new(()),
            _lock: lock,
        });
        workspace.agents.refresh_all();
        save(
            &home.root().join(ENDPOINT),
            &encode(&json!({ "address": address }))?,
        )?;
        Ok(workspace)
    }

    pub(crate) fn state_dir(&self) -> PathBuf {
        self.home.daemon_dir()
    }

    pub(crate) fn root(&self) -> &Path {
        self.home.root()
    }

    pub(crate) fn authorize_owner(&self, token: &str) -> bool {
        token.len() == self.token.len()
            && token
                .bytes()
                .zip(self.token.bytes())
                .fold(0, |diff, (a, b)| diff | (a ^ b))
                == 0
    }

    /// Opens the store of a ready project, or returns it when it is open already.
    fn open_entry(&self, entry: &Entry) -> Result<Arc<Open>> {
        if entry.state != ProjectState::Ready {
            return Err(MpwError::NotClaimable(
                "the project is not initialized yet".into(),
            ));
        }
        let mut open = self.open.lock().map_err(unavailable)?;
        if let Some(found) = open.get(&entry.id) {
            return Ok(Arc::clone(found));
        }
        let opened = Arc::new(Open {
            entry: entry.clone(),
            board: Board::open(&entry.path)?,
            runtime: Runtime::open(
                &entry.path,
                self.cli.clone(),
                self.address,
                Some(self.home.clone()),
            )?,
        });
        open.insert(entry.id.clone(), Arc::clone(&opened));
        Ok(opened)
    }

    /// Every ready project that opens. One that does not is reported by [`Self::projects`].
    pub(crate) fn opened(&self) -> Result<Vec<Arc<Open>>> {
        Ok(self
            .registry
            .entries()?
            .iter()
            .filter(|entry| entry.state == ProjectState::Ready)
            .filter_map(|entry| self.open_entry(entry).ok())
            .collect())
    }

    /// A ready project by its registry id or by a topic in its log.
    pub(crate) fn project(&self, id: &str) -> Result<Arc<Open>> {
        if let Ok(entry) = self.registry.get(id) {
            return self.open_entry(&entry);
        }
        for open in self.opened()? {
            // One broken log must not hide the other projects.
            if topics(&open.entry.path).is_ok_and(|topics| topics.contains(id)) {
                return Ok(open);
            }
        }
        Err(not_found())
    }

    /// The topic to use with a project's store when the caller gave the registry id.
    pub(crate) fn topic(&self, open: &Open, id: &str) -> Result<String> {
        let topics = topics(&open.entry.path)?;
        if topics.contains(id) {
            return Ok(id.to_owned());
        }
        topics.into_iter().next().ok_or_else(not_found)
    }

    fn by_task(&self, task: &str) -> Result<Arc<Open>> {
        self.project(task.split('/').next().unwrap_or_default())
    }

    /// The project whose task session has this dispatch id.
    pub(crate) fn by_dispatch(&self, dispatch: &str) -> Result<Arc<Open>> {
        self.opened()?
            .into_iter()
            .find(|open| open.runtime.knows(dispatch))
            .ok_or_else(|| MpwError::StaleDispatch("unknown session".into()))
    }

    /// The project whose own CLI token this is. It opens nothing but that project.
    pub(crate) fn by_token(&self, token: &str) -> Result<Option<Arc<Open>>> {
        Ok(self
            .opened()?
            .into_iter()
            .find(|open| open.runtime.authorize_owner(token)))
    }

    /// Id, name and state for any local client. Paths are for the owner only.
    pub(crate) fn projects(&self, paths: bool) -> Result<Value> {
        let mut found = Vec::new();
        for entry in self.registry.entries()? {
            let mut state = entry.state;
            let mut error = entry.error.clone();
            let mut ids = BTreeSet::new();
            if state == ProjectState::Ready {
                match self
                    .open_entry(&entry)
                    .and_then(|open| topics(&open.entry.path))
                {
                    Ok(topics) => ids = topics,
                    Err(err) => {
                        state = ProjectState::Error;
                        error = Some(err.to_string());
                    }
                }
            }
            let mut view = json!({
                "id": entry.id,
                "name": entry.name,
                "state": state,
                "topics": ids,
            });
            if paths {
                view["path"] = json!(entry.path);
                view["added_at_ms"] = json!(entry.added_at_ms);
                view["error"] = json!(error);
                view["steps"] = json!(entry.steps);
                view["last_profile"] = json!(entry.last_profile);
            }
            found.push(view);
        }
        Ok(json!(found))
    }

    /// The home view of every ready project in one.
    pub(crate) fn home_view(&self, now_ms: i64) -> Result<Value> {
        let mut merged = json!({
            "generated_at_ms": now_ms,
            "projects": [],
            "needs_you": [],
            "in_progress": [],
            "running_long": [],
            "notifications": { "active": false, "ntfy": false, "telegram": false, "misconfigured": false },
            "thresholds": {
                "stale_heartbeat_ms": crate::board::STALE_HEARTBEAT_MS,
                "max_review_loops": crate::board::MAX_REVIEW_LOOPS,
            },
        });
        for open in self.opened()? {
            // One broken log must not hide the other projects.
            let Ok(mut view) = open.board.home(now_ms) else {
                continue;
            };
            for field in ["projects", "needs_you", "in_progress", "running_long"] {
                if let (Some(all), Some(some)) =
                    (merged[field].as_array_mut(), view[field].as_array_mut())
                {
                    all.append(some);
                }
            }
            merged["notifications"] = view["notifications"].take();
        }
        for session in self.all_sessions()? {
            if session["status"] != "waiting" || session["alive"] != true {
                continue;
            }
            if let Some(needs) = merged["needs_you"].as_array_mut() {
                needs.push(json!({
                    "kind": "session_waiting",
                    "task": session["task"],
                    "session": session["id"],
                    "project": session["project"],
                    "title": session["project_name"],
                    "text": "",
                    "by": session["profile"]["label"]
                        .as_str()
                        .map_or_else(|| session["provider"].clone(), |label| json!(label)),
                    "since_ms": session["updated_at_ms"]
                        .as_i64()
                        .or_else(|| session["started_at_ms"].as_i64())
                        .unwrap_or(now_ms),
                }));
            }
        }
        if let Some(needs) = merged["needs_you"].as_array_mut() {
            needs.sort_by_key(|item| item["since_ms"].as_i64().unwrap_or(now_ms));
        }
        Ok(merged)
    }

    /// Free sessions and task sessions of every project, the newest first.
    fn all_sessions(&self) -> Result<Vec<Value>> {
        let mut found = self.sessions.list()?;
        for open in self.opened()? {
            for session in open.runtime.sessions()?.as_array().into_iter().flatten() {
                let alive = session["pty_alive"] == true
                    || matches!(session["status"].as_str(), Some("starting" | "working"));
                found.push(json!({
                    "id": session["dispatch"],
                    "kind": "task",
                    "project": open.entry.id,
                    "project_name": open.entry.name,
                    "provider": session["runner"],
                    "profile": session["profile"],
                    "mode": session["permission"],
                    "model": session["model"],
                    "place": "worktree",
                    "task": session["task"],
                    "status": session["status"],
                    "started_at_ms": session["started_at_ms"],
                    "updated_at_ms": session["updated_at_ms"],
                    "finished_at_ms": if alive { &Value::Null } else { &session["updated_at_ms"] },
                    "exit_code": null,
                    "resume_count": session["resume_count"],
                    "resumable": session["resumable"],
                    "alive": alive,
                    "terminal": session["mode"] == "pty",
                    "note": session["note"],
                }));
            }
        }
        found.sort_by_key(|session| {
            std::cmp::Reverse(session["started_at_ms"].as_i64().unwrap_or_default())
        });
        let names = self.names();
        for session in &mut found {
            session["profile"] = named(&names, session["profile"].as_str());
        }
        Ok(found)
    }

    /// Sessions in the form the CLI knows, for every open project.
    pub(crate) fn cli_sessions(&self) -> Result<Value> {
        let mut found = Vec::new();
        for open in self.opened()? {
            if let Some(sessions) = open.runtime.sessions()?.as_array_mut() {
                found.append(sessions);
            }
        }
        Ok(json!(found))
    }

    /// Output of a task session for clients without the owner token. Sessions the owner
    /// started, and login terminals above all, are not served here.
    pub(crate) fn public_read(&self, id: &str, offset: u64, wait_ms: u64) -> Result<Value> {
        self.by_dispatch(id)?.runtime.pty_read(id, offset, wait_ms)
    }

    pub(crate) fn terminal(&self, id: &str, offset: u64, wait_ms: u64) -> Result<Value> {
        if self.sessions.has(id) {
            self.sessions.read(id, offset, wait_ms)
        } else {
            self.public_read(id, offset, wait_ms)
        }
    }

    pub(crate) fn input(&self, request: PtyInputRequest) -> Result<Value> {
        if !self.sessions.has(&request.dispatch) {
            return self
                .by_dispatch(&request.dispatch)?
                .runtime
                .pty_input(request);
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
        self.sessions.input(&request.dispatch, &bytes)
    }

    fn resize(&self, request: PtyResizeRequest) -> Result<Value> {
        if self.sessions.has(&request.dispatch) {
            let size = PtySizeSpec::validated(Some(request.cols), Some(request.rows))?;
            self.sessions.resize(&request.dispatch, size)
        } else {
            self.by_dispatch(&request.dispatch)?
                .runtime
                .pty_resize(request)
        }
    }

    fn close(&self, request: PtyCloseRequest) -> Result<Value> {
        if self.sessions.has(&request.dispatch) {
            self.sessions.close(&request.dispatch)
        } else {
            self.by_dispatch(&request.dispatch)?
                .runtime
                .pty_close(request)
        }
    }

    pub(crate) fn hook(&self, token: &str, request: HookRequest) -> Result<Value> {
        if self.sessions.has(&request.dispatch) {
            self.sessions.hook(token, &request)
        } else {
            self.by_dispatch(&request.dispatch)?
                .runtime
                .hook(token, request)
        }
    }

    pub(crate) fn task_project(&self, task: &str) -> Result<Arc<Open>> {
        self.by_task(task)
    }

    /// Pace of every project, each account once at its worst.
    pub(crate) fn pace(&self) -> Result<Value> {
        let mut worst: BTreeMap<String, Value> = BTreeMap::new();
        let rank = |pace: &Value| match pace["level"].as_str() {
            Some("red") => 2,
            Some("yellow") => 1,
            _ => 0,
        };
        for open in self.opened()? {
            let Ok(found) = open.runtime.operator_pace() else {
                continue;
            };
            for pace in found.as_array().into_iter().flatten() {
                let source = pace["source"].as_str().unwrap_or_default().to_owned();
                if worst
                    .get(&source)
                    .is_none_or(|known| rank(known) < rank(pace))
                {
                    worst.insert(source, pace.clone());
                }
            }
        }
        Ok(json!(worst.into_values().collect::<Vec<_>>()))
    }

    fn ledger(&self) -> Result<Value> {
        let mut entries = Vec::new();
        let mut pace = Vec::new();
        let names = self.names();
        for open in self.opened()? {
            let file = open.entry.path.join(".mindplace/runtime/ledger.sqlite3");
            if !file.is_file() {
                continue;
            }
            for entry in ledger::Store::open_project(&open.entry.path)?.list(MAX_LEDGER, None)? {
                entries.push(json!({
                    "id": entry.dispatch_id,
                    "project": open.entry.id,
                    "project_name": open.entry.name,
                    "task": entry.task_id,
                    "free": entry.role == "session",
                    "provider": entry.provider,
                    "profile": named(&names, entry.profile.as_deref()),
                    "source": entry.source,
                    "mode": entry.mode,
                    "place": entry.place,
                    "started_at_ms": entry.started_at_ms,
                    "finished_at_ms": entry.finished_at_ms,
                    "duration_ms": entry.duration_ms,
                    "tokens": entry.usage.tokens,
                    "cost_usd": entry.estimated_cost_usd,
                }));
            }
            if let Ok(found) = open.runtime.operator_pace() {
                for item in found.as_array().into_iter().flatten() {
                    if matches!(item["level"].as_str(), Some("red" | "yellow")) {
                        pace.push(json!({
                            "project": open.entry.id,
                            "project_name": open.entry.name,
                            "source": item["source"],
                            "level": item["level"],
                            "pace": item,
                        }));
                    }
                }
            }
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry["started_at_ms"].as_i64()));
        entries.truncate(MAX_LEDGER);
        // A session that still runs was filed when it started and has no duration yet.
        let running: BTreeSet<String> = self
            .all_sessions()?
            .iter()
            .filter(|session| session["alive"] == true)
            .filter_map(|session| session["id"].as_str().map(str::to_owned))
            .collect();
        for entry in &mut entries {
            entry["running"] = json!(entry["id"].as_str().is_some_and(|id| running.contains(id)));
        }
        Ok(json!({ "entries": entries, "pace": pace }))
    }

    pub(crate) fn connections(&self, id: &str) -> Result<Value> {
        self.connections_of(&self.project(id)?.entry.path)
    }

    fn connections_of(&self, root: &Path) -> Result<Value> {
        // A damaged profile file must not hide what the project itself declares.
        let accounts = self
            .agents
            .profiles()
            .unwrap_or_default()
            .into_iter()
            .filter(|profile| profile.enabled && profile.provider == AgentProvider::Claude)
            .map(|profile| (profile.id, profile.label))
            .collect::<Vec<_>>();
        connections::view(root, Some((&self.home, &accounts)))
    }

    /// The name of every account, for showing what a session ran as.
    fn names(&self) -> BTreeMap<String, String> {
        self.agents
            .profiles()
            .unwrap_or_default()
            .into_iter()
            .map(|profile| (profile.id, profile.label))
            .collect()
    }

    /// Owner routes that exist only with a workspace. `None` when the path is not one.
    pub(crate) fn get(&self, path: &[&str]) -> Option<Result<Value>> {
        Some(match path {
            ["workspace", "projects"] => self.projects(true),
            ["workspace", "settings"] => self.settings(),
            ["workspace", "projects", "init", "plan", id] => self
                .registry
                .get(id)
                .and_then(|entry| init::plan(&self.home, &entry)),
            ["agents"] => self.agents.view(),
            ["sessions"] => self.all_sessions().map(|sessions| json!(sessions)),
            ["ledger"] => self.ledger(),
            _ => return None,
        })
    }

    pub(crate) fn post(self: &Arc<Self>, path: &[&str], body: &[u8]) -> Option<Result<Value>> {
        Some(match path {
            ["workspace", "projects", "add"] => parse(body).and_then(|body| self.add(&body)),
            ["workspace", "projects", "remove"] => parse(body).and_then(|body| self.remove(&body)),
            ["workspace", "projects", "init", "survey"] => {
                parse(body).and_then(|body| self.survey(&body))
            }
            ["workspace", "projects", "init", "plan"] => {
                parse(body).and_then(|body| self.plan(&body))
            }
            ["workspace", "projects", "init", "apply"] => {
                parse(body).and_then(|body| self.apply(&body))
            }
            ["workspace", "settings"] => parse(body).and_then(|body| self.save_settings(&body)),
            ["agents", "login"] => parse(body).and_then(|body| self.login(&body, true)),
            ["agents", "logout"] => parse(body).and_then(|body| self.login(&body, false)),
            ["agents", "refresh"] => parse::<ProfileRequest>(body)
                .and_then(|body| self.agents.refresh(&body.profile))
                .map(|status| json!(status)),
            ["agents", "detect"] => self.agents.detect().map(|found| json!(found)),
            ["agents", "create"] => parse::<CreateRequest>(body)
                .and_then(|body| self.agents.create(&body))
                .and_then(|made| self.agents.refresh(&made.id))
                .map(|status| json!(status)),
            ["agents", "setup", "skip"] => self.agents.skip_setup().map(|()| json!({})),
            ["agents", "enable"] => parse::<ProfileRequest>(body)
                .and_then(|body| self.idle(&body.profile).map(|()| body))
                .and_then(|body| self.agents.enable(&body.profile))
                .and_then(|status| self.agents.refresh(&status.id))
                .map(|status| json!(status)),
            ["agents", "disable"] => parse::<ProfileRequest>(body)
                .and_then(|body| self.idle(&body.profile).map(|()| body))
                .and_then(|body| self.agents.disable(&body.profile))
                .map(|status| json!(status)),
            ["agents", "rename"] => parse::<RenameRequest>(body)
                .and_then(|body| self.agents.rename(&body.profile, &body.label))
                .map(|status| json!(status)),
            ["sessions", "start"] => parse(body).and_then(|body| self.start(body)),
            ["sessions", "resume"] => parse(body).and_then(|body| self.resume(&body)),
            ["resize"] => parse(body).and_then(|body| self.resize(body)),
            ["close"] => parse(body).and_then(|body| self.close(body)),
            ["projects", id, "rules", "create"] => parse(body).and_then(|body| {
                let open = self.project(id)?;
                open.runtime.create_rule(&self.topic(&open, id)?, body)
            }),
            ["projects", id, "rules", "update"] => parse(body).and_then(|body| {
                let open = self.project(id)?;
                open.runtime.update_rule(&self.topic(&open, id)?, body)
            }),
            ["projects", id, "mcp", "add"] => parse(body).and_then(|body| {
                let root = self.project(id)?.entry.path.clone();
                connections::add(&root, &body)?;
                self.connections_of(&root)
            }),
            ["projects", id, "mcp", "remove"] => parse(body).and_then(|body| {
                let root = self.project(id)?.entry.path.clone();
                connections::remove(&root, &body)?;
                self.connections_of(&root)
            }),
            _ => return None,
        })
    }

    fn settings(&self) -> Result<Value> {
        let settings = self.settings.lock().map_err(unavailable)?.clone();
        Ok(json!({
            "default_mode": settings.default_mode,
            "home": self.home.root(),
            "version": crate::DAEMON_VERSION,
            "daemon": std::env::current_exe().ok(),
            "setup_skipped": self.agents.setup_skipped().unwrap_or(false),
            "claude_missing": matches!(crate::runner::RunnerKind::Claude.program(), Ok(None)),
        }))
    }

    fn save_settings(&self, request: &SettingsRequest) -> Result<Value> {
        if request.default_mode == PermissionMode::Full {
            return Err(MpwError::ContractViolation(
                "full access cannot be the default; it is confirmed per session".into(),
            ));
        }
        {
            let mut settings = self.settings.lock().map_err(unavailable)?;
            settings.default_mode = request.default_mode;
            self.home.write(SETTINGS, &encode(&*settings)?)?;
        }
        self.settings()
    }

    fn add(&self, request: &AddProject) -> Result<Value> {
        let _setup = self.setup.lock().map_err(unavailable)?;
        let entry = self.registry.add(
            &request.path,
            ProjectState::Registered,
            SystemClock.now_ms(),
        )?;
        Ok(json!({ "id": entry.id, "name": entry.name, "state": entry.state }))
    }

    fn remove(&self, request: &ProjectId) -> Result<Value> {
        let _setup = self.setup.lock().map_err(unavailable)?;
        let entry = self.registry.get(&request.id)?;
        let mut open = self.open.lock().map_err(unavailable)?;
        let running = match open.get(&entry.id) {
            Some(open) => open.runtime.busy()?,
            None => false,
        };
        if running || self.sessions.busy(&entry.id)? {
            return Err(MpwError::NotClaimable(
                "a session is still running in this project; close it first".into(),
            ));
        }
        self.registry.remove(&entry.id)?;
        open.remove(&entry.id);
        Ok(json!({ "id": entry.id, "removed": true }))
    }

    fn pending(&self, id: &str) -> Result<Entry> {
        let entry = self.registry.get(id)?;
        if entry.state == ProjectState::Ready {
            return Err(MpwError::IllegalTransition(
                "the project is already initialized".into(),
            ));
        }
        Ok(entry)
    }

    fn survey(&self, request: &SurveyRequest) -> Result<Value> {
        init::survey(
            &self.home,
            &self.pending(&request.id)?,
            request.gitignore.as_deref(),
        )
    }

    /// Opens the agent that proposes the plan, always in the mode that asks first.
    fn plan(&self, request: &PlanRequest) -> Result<Value> {
        let entry = self.pending(&request.id)?;
        let profile = self.choose(&entry, request.provider, request.profile.as_deref())?;
        if self.sessions.busy(&entry.id)? {
            return Err(MpwError::NotClaimable(
                "an agent is already planning this project".into(),
            ));
        }
        let size = PtySizeSpec::validated(request.cols, request.rows)?;
        let survey = init::survey(&self.home, &entry, None)?;
        let dir = init::prepare_plan(&self.home, &entry.id)?;
        let started = self.sessions.start(&Start {
            kind: SessionKind::Plan,
            project: &entry.id,
            project_name: &entry.name,
            root: &entry.path,
            topic: "",
            provider: request.provider,
            profile: &profile,
            permission: PermissionMode::Ask,
            confirmed: false,
            model: None,
            place: Place::Project,
            prompt: Some(&init::prompt(&dir, &survey)),
            add_dir: Some(&dir),
            size,
        })?;
        self.registry
            .set_state(&entry.id, ProjectState::Initializing, None, entry.steps)?;
        self.remember(&entry.id, &profile);
        Ok(started)
    }

    fn apply(&self, request: &ApplyRequest) -> Result<Value> {
        let _setup = self.setup.lock().map_err(unavailable)?;
        let entry = self.pending(&request.id)?;
        if self.sessions.busy(&entry.id)? {
            return Err(MpwError::NotClaimable(
                "close the planning terminal before applying".into(),
            ));
        }
        let mut taken = BTreeSet::new();
        // Ids a damaged log may hold, which its folder name is the best guess for.
        let mut guessed = BTreeSet::new();
        for other in self.registry.entries()? {
            if other.id == entry.id || other.state != ProjectState::Ready {
                continue;
            }
            // A project whose log cannot be read does not stop the others being set up, but
            // its ids stay its own for the day the log is repaired.
            match topics(&other.path) {
                Ok(found) => taken.extend(found),
                Err(_) => {
                    taken.extend(readable_topics(&other.path));
                    guessed.insert(init::free_topic(&other.name, &BTreeSet::new()));
                }
            }
        }
        if let Some(clash) = topics(&entry.path)
            .unwrap_or_default()
            .intersection(&taken)
            .next()
        {
            return Err(MpwError::InvalidInput(format!(
                "another project on the list already uses the id {clash}"
            )));
        }
        taken.extend(guessed);
        let prepared = init::prepare(&self.home, &entry, request)?;
        let applied = init::apply(&self.home, &entry, request, &prepared, &taken);
        let ready = Entry {
            state: ProjectState::Ready,
            ..entry.clone()
        };
        let outcome = applied
            .result
            .and_then(|()| self.open_entry(&ready).map(|_| ()));
        match outcome {
            Ok(()) => {
                self.registry
                    .set_state(&entry.id, ProjectState::Ready, None, Vec::new())?;
                Ok(json!({ "id": entry.id, "state": "ready", "steps": applied.steps }))
            }
            Err(err) => {
                self.registry.set_state(
                    &entry.id,
                    ProjectState::Error,
                    Some(err.to_string()),
                    applied.steps,
                )?;
                Err(err)
            }
        }
    }

    fn login(self: &Arc<Self>, request: &AgentRequest, login: bool) -> Result<Value> {
        // A login that changes under a running session would change whose account it uses.
        self.idle(&request.profile)?;
        let spec = self.agents.terminal_command(request, login)?;
        let size = PtySizeSpec::validated(request.cols, request.rows)?;
        let agents = Arc::clone(&self.agents);
        let profile = request.profile.clone();
        self.sessions.login(
            &request.profile,
            &spec,
            size,
            Box::new(move || {
                let _ = agents.refresh(&profile);
            }),
        )
    }

    /// Fails while a session of MPW runs on this account.
    fn idle(&self, profile: &str) -> Result<()> {
        if self
            .all_sessions()?
            .iter()
            .any(|session| session["alive"] == true && session["profile"]["id"] == profile)
        {
            return Err(MpwError::NotClaimable(
                "a session is still running on this account; close it first".into(),
            ));
        }
        Ok(())
    }

    /// The account a new session or plan of `entry` runs as, once it is known to be signed in.
    fn choose(
        &self,
        entry: &Entry,
        provider: AgentProvider,
        named: Option<&str>,
    ) -> Result<String> {
        let profile = self
            .agents
            .select(provider, named, entry.last_profile.as_deref())?;
        self.agents.require_ready(&profile)?;
        Ok(profile)
    }

    /// Only after a start that worked. The session runs whether or not this is written.
    fn remember(&self, project: &str, profile: &str) {
        if let Err(err) = self.registry.set_last_profile(project, profile) {
            eprintln!("the account of the project could not be remembered: {err}");
        }
    }

    /// A dispatch of a task session, from the screen or from the CLI.
    pub(crate) fn dispatch(&self, open: &Open, mut request: DispatchRequest) -> Result<Value> {
        let Some(provider) = crate::runtime::account_provider(request.runner) else {
            return open.runtime.dispatch(request);
        };
        let entry = self.registry.get(&open.entry.id)?;
        let profile = self.choose(&entry, provider, request.profile.as_deref())?;
        request.profile = Some(profile.clone());
        let started = open.runtime.dispatch(request)?;
        self.remember(&entry.id, &profile);
        Ok(started)
    }

    /// A task session goes on as the account it was started with, and only as that one.
    pub(crate) fn resume_task(&self, open: &Open, request: ResumeRequest) -> Result<Value> {
        if let Some((_, profile)) = open.runtime.account(&request.dispatch)? {
            self.agents.require_ready(&profile)?;
        }
        open.runtime.resume(request)
    }

    fn start(self: &Arc<Self>, request: StartRequest) -> Result<Value> {
        let open = self.project(&request.project)?;
        let entry = self.registry.get(&open.entry.id)?;
        let profile = self.choose(&entry, request.provider, request.profile.as_deref())?;
        if let Some(task) = request.task.filter(|task| !task.trim().is_empty()) {
            let project = self.by_task(&task)?;
            if project.entry.id != open.entry.id {
                return Err(MpwError::InvalidInput(
                    "the task belongs to another project".into(),
                ));
            }
            if request.place != Place::Worktree {
                return Err(MpwError::InvalidInput(
                    "a session for a task works in the worktree of that task".into(),
                ));
            }
            let started = open.runtime.dispatch(DispatchRequest {
                owner: crate::rules::author(&open.entry.path),
                task,
                runner: request.provider.runner(),
                checks: request.checks,
                lease_ms: None,
                source: None,
                model: request.model,
                effort: None,
                template_version: None,
                mode: crate::runner::SessionMode::Pty,
                cols: request.cols,
                rows: request.rows,
                permission: Some(request.mode),
                confirm_full_access: request.confirm_full_access,
                profile: Some(profile.clone()),
            })?;
            self.remember(&entry.id, &profile);
            return Ok(json!({
                "id": started["dispatch"],
                "mode": request.mode,
                "place": Place::Worktree,
            }));
        }
        let topic = self.topic(&open, &request.project)?;
        let started = self.sessions.start(&Start {
            kind: SessionKind::Session,
            project: &open.entry.id,
            project_name: &open.entry.name,
            root: &open.entry.path,
            topic: &topic,
            provider: request.provider,
            profile: &profile,
            permission: request.mode,
            confirmed: request.confirm_full_access,
            model: request
                .model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty()),
            place: request.place,
            prompt: request.prompt.as_deref(),
            add_dir: None,
            size: PtySizeSpec::validated(request.cols, request.rows)?,
        })?;
        self.remember(&entry.id, &profile);
        Ok(started)
    }

    fn resume(&self, request: &ResumeSession) -> Result<Value> {
        if self.sessions.has(&request.id) {
            let size = match (request.cols, request.rows) {
                (None, None) => None,
                (cols, rows) => Some(PtySizeSpec::validated(cols, rows)?),
            };
            let (_, profile) = self.sessions.account(&request.id)?;
            self.agents.require_ready(&profile)?;
            return self
                .sessions
                .resume(&request.id, request.confirm_full_access, size);
        }
        let resumed = self.resume_task(
            &*self.by_dispatch(&request.id)?,
            ResumeRequest {
                dispatch: request.id.clone(),
                prompt: None,
                mode: Some(crate::runner::SessionMode::Pty),
                provider_session_id: None,
                cols: request.cols,
                rows: request.rows,
                lease_ms: None,
                confirm_full_access: request.confirm_full_access,
            },
        )?;
        Ok(json!({ "id": resumed["dispatch"] }))
    }
}

/// `{id, label}` of an account, or `null` when none was recorded.
fn named(names: &BTreeMap<String, String>, id: Option<&str>) -> Value {
    id.map_or(Value::Null, |id| {
        // An id the file no longer holds still says which account it was.
        json!({ "id": id, "label": names.get(id).map_or(id, String::as_str) })
    })
}

/// Project ids in the log of a folder.
fn topics(root: &Path) -> Result<BTreeSet<String>> {
    let mut index = SqliteStore::open_in_memory()?;
    index.rebuild(root)?;
    Ok(index
        .projects()?
        .into_iter()
        .map(|project| project.id)
        .collect())
}

/// The ids named by the lines of a damaged log that still read as records.
fn readable_topics(root: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let Ok(logs) = std::fs::read_dir(root.join(".mindplace/log")) else {
        return found;
    };
    for log in logs.flatten() {
        let Ok(bytes) = std::fs::read(log.path()) else {
            continue;
        };
        for line in String::from_utf8_lossy(&bytes).lines() {
            let key = serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|record| record["key"].as_str().map(str::to_owned));
            if let Some((topic, _)) = key.as_deref().and_then(|key| key.split_once('/')) {
                found.insert(topic.to_owned());
            }
        }
    }
    found
}

/// Puts the one project of a WP24 setup on the list. It is ready as it is when it was in use,
/// which its log shows.
fn import_project(home: &Home, registry: &Registry, project: &Path) -> Result<()> {
    let path = crate::home::resolved(project)?;
    if registry.entries()?.iter().any(|entry| entry.path == path) {
        return Ok(());
    }
    if home.root().join("migrated").is_file() {
        // It was added before and the owner took it off the list.
        return Ok(());
    }
    let in_use = topics(&path).is_ok_and(|topics| !topics.is_empty());
    let state = if path.join(".git").is_dir() && in_use {
        ProjectState::Ready
    } else {
        ProjectState::Registered
    };
    registry.add(&path, state, SystemClock.now_ms())?;
    home.write("migrated", b"")
}
