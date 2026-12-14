//! The evaluation operator API (`MPW-WP22`): `/v1/operator/eval/*`.
//!
//! * **One root.** Experiments live in folders directly under the eval root. An experiment id
//!   or trial id is one plain name (letters, digits, `-`, `_`, `.`; never a separator, never a
//!   leading dot), so a request cannot reach outside the root.
//! * **Owner only.** The routes sit behind the same loopback, same-origin and owner credential
//!   checks as the other operator routes (`ADR-001`); this module does not repeat them.
//! * **Locks.** Once `meta.json` exists (a run started) or `contracts.lock.json` exists (contracts
//!   frozen), the experiment setup and contracts are refused for change.
//! * **One job at a time.** `validate` and `run` run on a background thread. A second job, or a
//!   report or a setup change while one runs, is refused with `409`.
//! * **Only `run` spends quota,** and it refuses to start unless `confirm_name` names the
//!   experiment exactly.

use mpw_core::MpwError;
use mpw_eval::config::{self, Experiment};
use mpw_eval::contract_gaps;
use mpw_eval::contracts::{self, Contracts};
use mpw_eval::learning;
use mpw_eval::report::{self, Inputs};
use mpw_eval::run::{self, Filter};
use mpw_eval::taskset::{self, Split, TaskSet};
use mpw_eval::trial::{self, Context};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// `(status, code, message)` as the HTTP layer reports it.
pub(crate) type ApiError = (u16, &'static str, String);
pub(crate) type EvalResult = std::result::Result<Value, ApiError>;

const LOG_LIMIT: usize = 500;
const LOG_TAIL: usize = 200;
const PREVIEW_BYTES: usize = 64 * 1024;
const REPORT_PREVIEW_BYTES: usize = 256 * 1024;
const TEXT_LIMIT: usize = 64 * 1024;
const WORK_DIR: &str = ".work";
const OPERATOR_FILE: &str = "operator.json";
const LOCK_CODE: &str = "MPW_EVAL_LOCKED";
const BUSY_CODE: &str = "MPW_EVAL_BUSY";

fn invalid(message: impl Into<String>) -> ApiError {
    (400, "MPW_INVALID_INPUT", message.into())
}

fn locked(message: impl Into<String>) -> ApiError {
    (409, LOCK_CODE, message.into())
}

fn busy(message: impl Into<String>) -> ApiError {
    (409, BUSY_CODE, message.into())
}

fn from_mpw(err: MpwError) -> ApiError {
    match err {
        MpwError::InvalidInput(message) => invalid(message),
        MpwError::ContractViolation(message) => (403, "MPW_CONTRACT_VIOLATION", message),
        other => (503, "MPW_UNAVAILABLE", other.to_string()),
    }
}

fn io_error(err: std::io::Error) -> ApiError {
    (503, "MPW_UNAVAILABLE", err.to_string())
}

fn encode<T: serde::Serialize>(value: &T) -> EvalResult {
    serde_json::to_value(value).map_err(|err| (500, "MPW_UNAVAILABLE", err.to_string()))
}

/// Accepts one plain name: it becomes exactly one path component under the eval root.
pub(crate) fn plain_id(value: &str, what: &str) -> std::result::Result<(), ApiError> {
    let ok = !value.is_empty()
        && value.len() <= 96
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(invalid(format!(
            "{what} must be one plain name of letters, digits, '-', '_' or '.' (got {value:?})"
        )))
    }
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> std::result::Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|err| invalid(format!("request body: {err}")))
}

/// Reads at most `limit` bytes of a text file; the flag says whether the file was longer.
fn preview(path: &Path, limit: usize) -> std::result::Result<(String, bool), ApiError> {
    let file = fs::File::open(path).map_err(io_error)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// The state of the single background job. The worker thread writes it; requests read it.
#[derive(Default)]
struct JobState {
    /// `running`, `done`, `cancelled` or `failed`.
    status: &'static str,
    started_at: i64,
    finished_at: Option<i64>,
    log: Vec<String>,
    result: Option<Value>,
    error: Option<String>,
}

struct Job {
    kind: &'static str,
    exp: String,
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<JobState>>,
}

/// What a background job writes its progress to.
#[derive(Clone)]
struct Sink(Arc<Mutex<JobState>>);

impl Sink {
    fn line(&self, text: &str) {
        if let Ok(mut state) = self.0.lock() {
            state.log.push(text.to_owned());
            if state.log.len() > LOG_LIMIT {
                let excess = state.log.len() - LOG_LIMIT;
                state.log.drain(..excess);
            }
        }
    }
}

type Work = Box<dyn FnOnce(&Arc<AtomicBool>, &Sink) -> mpw_core::Result<Value> + Send>;

/// Owns the eval root and the single job slot. Cheap to share behind an `Arc`.
pub struct EvalService {
    root: PathBuf,
    mpw: String,
    job: Mutex<Option<Job>>,
}

impl EvalService {
    /// `root` must be absolute; `mpw` is the CLI path recorded as `{mpw}` in agent commands.
    pub fn new(root: PathBuf, mpw: String) -> Self {
        Self {
            root,
            mpw,
            job: Mutex::new(None),
        }
    }

    fn exp_dir(&self, exp: &str) -> std::result::Result<PathBuf, ApiError> {
        plain_id(exp, "experiment id")?;
        Ok(self.root.join(exp))
    }

    /// The folder of an experiment that has an `experiment.json`.
    fn existing(&self, exp: &str) -> std::result::Result<PathBuf, ApiError> {
        let dir = self.exp_dir(exp)?;
        if !dir.join(config::FILE).is_file() {
            return Err((
                404,
                "MPW_INVALID_INPUT",
                format!("no experiment named {exp}"),
            ));
        }
        Ok(dir)
    }

    fn work_dir(&self, exp: &str, dir: &Path) -> PathBuf {
        let stored = fs::read(dir.join(OPERATOR_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| value["work_dir"].as_str().map(PathBuf::from));
        stored.unwrap_or_else(|| dir.join(WORK_DIR).join(exp))
    }

    /// Refuses when any background job is still running.
    fn ensure_idle(&self) -> std::result::Result<(), ApiError> {
        if self.running_job().is_some() {
            return Err(busy("an eval job is running; wait for it to finish"));
        }
        Ok(())
    }

    fn running_job(&self) -> Option<(&'static str, String)> {
        let job = self.job.lock().ok()?;
        let job = job.as_ref()?;
        let running = job.state.lock().ok()?.status == "running";
        running.then(|| (job.kind, job.exp.clone()))
    }

    /// Starts `work` on a thread unless another job is still running.
    fn start(&self, kind: &'static str, exp: &str, work: Work) -> EvalResult {
        let mut slot = self
            .job
            .lock()
            .map_err(|_| (503, "MPW_UNAVAILABLE", "job lock poisoned".to_owned()))?;
        if let Some(job) = slot.as_ref() {
            if job
                .state
                .lock()
                .map(|state| state.status == "running")
                .unwrap_or(true)
            {
                return Err(busy(format!(
                    "a {} job for {} is still running; one eval job runs at a time",
                    job.kind, job.exp
                )));
            }
        }
        let state = Arc::new(Mutex::new(JobState {
            status: "running",
            started_at: now_secs(),
            ..JobState::default()
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        *slot = Some(Job {
            kind,
            exp: exp.to_owned(),
            cancel: Arc::clone(&cancel),
            state: Arc::clone(&state),
        });
        let sink = Sink(Arc::clone(&state));
        std::thread::spawn(move || {
            let outcome = work(&cancel, &sink);
            if let Ok(mut state) = state.lock() {
                state.finished_at = Some(now_secs());
                match outcome {
                    Ok(value) => {
                        state.status = if cancel.load(Ordering::SeqCst) {
                            "cancelled"
                        } else {
                            "done"
                        };
                        state.result = Some(value);
                    }
                    Err(err) => {
                        state.status = "failed";
                        state.error = Some(err.to_string());
                    }
                }
            }
        });
        Ok(json!({ "started": true, "kind": kind, "experiment": exp }))
    }

    fn job_status(&self, exp: &str) -> Value {
        let Ok(slot) = self.job.lock() else {
            return Value::Null;
        };
        let Some(job) = slot.as_ref().filter(|job| job.exp == exp) else {
            return Value::Null;
        };
        let Ok(state) = job.state.lock() else {
            return Value::Null;
        };
        let tail = state.log.len().saturating_sub(LOG_TAIL);
        json!({
            "kind": job.kind,
            "status": state.status,
            "started_at": state.started_at,
            "finished_at": state.finished_at,
            "log": state.log[tail..],
            "result": state.result,
            "error": state.error,
        })
    }

    // ----- reads -------------------------------------------------------------------------

    pub fn experiments(&self) -> EvalResult {
        let mut found = Vec::new();
        if self.root.is_dir() {
            for entry in fs::read_dir(&self.root).map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                // Symbolic links and other non-folders are skipped: the root holds only real
                // experiment folders.
                if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if plain_id(&name, "experiment id").is_ok()
                    && entry.path().join(config::FILE).is_file()
                {
                    found.push(self.summary(&name, &entry.path()));
                }
            }
        }
        found.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        Ok(json!({ "experiments": found }))
    }

    fn summary(&self, exp: &str, dir: &Path) -> Value {
        let (name, model, effort) = match Experiment::load(dir) {
            Ok(experiment) => (
                Value::from(experiment.name),
                Value::from(experiment.model),
                Value::from(experiment.effort),
            ),
            Err(err) => (Value::Null, Value::Null, Value::from(err.to_string())),
        };
        json!({
            "id": exp,
            "name": name,
            "model": model,
            "effort": effort,
            "locked": dir.join(run::META).is_file(),
            "contracts_frozen": dir.join(contracts::LOCK).is_file(),
            "trials_recorded": run::read_results(dir).map(|rows| rows.len()).unwrap_or(0),
            "job": self.job_status(exp)["status"].clone(),
        })
    }

    pub fn state(&self, exp: &str) -> EvalResult {
        let dir = self.existing(exp)?;
        let experiment = Experiment::load(&dir).map_err(from_mpw)?;
        let set = if dir.join(taskset::FILE).is_file() {
            Some(TaskSet::load(&dir).map_err(from_mpw)?)
        } else {
            None
        };
        let drafts: Vec<String> = contracts::read_drafts(&dir)
            .map_err(from_mpw)?
            .into_keys()
            .collect();
        let lock: Value = match fs::read(dir.join(contracts::LOCK)) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            Err(_) => Value::Null,
        };
        let meta = run::Meta::load(&dir).map_err(from_mpw)?;
        let plan = match &set {
            Some(set) => {
                let loaded = contracts::load(&dir).ok().flatten();
                let work = self.work_dir(exp, &dir);
                let ctx = Context {
                    experiment: &experiment,
                    data: &dir,
                    work: &work,
                    mpw: self.mpw.clone(),
                    contracts: loaded.as_ref(),
                };
                let (blocked, planned) = run::gaps(&ctx, set);
                let done = run::finished(&run::read_results(&dir).map_err(from_mpw)?);
                json!({
                    "trials_done": done.len(),
                    "planned_per_condition": planned,
                    "blocked": blocked,
                })
            }
            None => Value::Null,
        };
        let (report_md, report_truncated) =
            match preview(&dir.join(report::REPORT), REPORT_PREVIEW_BYTES) {
                Ok((text, truncated)) => (Value::from(text), truncated),
                Err(_) => (Value::Null, false),
            };
        let summary: Value = fs::read(dir.join(report::SUMMARY))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        Ok(json!({
            "experiment": experiment,
            "taskset": set,
            "contracts": { "drafts": drafts, "frozen": lock, "frozen_flag": dir.join(contracts::LOCK).is_file() },
            "meta": meta,
            "plan": plan,
            "report": { "summary": summary, "markdown": report_md, "markdown_truncated": report_truncated },
            "job": self.job_status(exp),
        }))
    }

    pub fn trial(&self, exp: &str, trial: &str) -> EvalResult {
        let dir = self.existing(exp)?;
        plain_id(trial, "trial id")?;
        let raw = dir.join("raw").join(trial);
        if !raw.is_dir() {
            return Err((404, "MPW_INVALID_INPUT", format!("no trial named {trial}")));
        }
        let result = run::read_results(&dir)
            .map_err(from_mpw)?
            .into_iter()
            .find(|row| row.trial == trial);
        let lessons: Value = fs::read(raw.join(learning::LESSONS))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        let (patch, patch_truncated) = if raw.join("change.patch").is_file() {
            let (text, truncated) = preview(&raw.join("change.patch"), PREVIEW_BYTES)?;
            (Value::from(text), truncated)
        } else {
            (Value::Null, false)
        };
        let mut files: Vec<String> = fs::read_dir(&raw)
            .map_err(io_error)?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        Ok(json!({
            "trial": trial,
            "result": encode(&result)?,
            "lessons": lessons,
            "change_patch": { "preview": patch, "truncated": patch_truncated },
            "files": files,
        }))
    }

    // ----- setup (refused once locked) ------------------------------------------------------

    fn refuse_if_locked(&self, dir: &Path) -> std::result::Result<(), ApiError> {
        if dir.join(run::META).is_file() {
            return Err(locked(
                "the experiment is locked: a run already started under this setup",
            ));
        }
        if dir.join(contracts::LOCK).is_file() {
            return Err(locked(
                "the interface contracts are frozen; this setup cannot change",
            ));
        }
        Ok(())
    }

    /// `body`: `{ "exp", "repo"?, "experiment"?, "work_dir"? }`. `experiment` is the whole
    /// `experiment.json` object; without it a template is written for `repo`.
    pub fn init(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            exp: String,
            repo: Option<String>,
            experiment: Option<Experiment>,
            work_dir: Option<String>,
        }
        let request: Request = parse(body)?;
        let dir = self.exp_dir(&request.exp)?;
        self.refuse_if_locked(&dir)?;
        self.ensure_idle()?;
        let repo = match &request.repo {
            Some(repo) => Some(
                PathBuf::from(repo)
                    .canonicalize()
                    .map_err(|err| invalid(format!("repo {repo}: {err}")))?,
            ),
            None => None,
        };
        let mut experiment = match request.experiment {
            Some(experiment) => experiment,
            None => match Experiment::load(&dir) {
                Ok(existing) => existing,
                Err(_) => {
                    let repo = repo
                        .clone()
                        .ok_or_else(|| invalid("a new experiment needs `repo` or `experiment`"))?;
                    Experiment::template(&request.exp, &repo)
                }
            },
        };
        if experiment.name != request.exp {
            return Err(invalid(format!(
                "experiment name {:?} must equal the experiment id {:?}",
                experiment.name, request.exp
            )));
        }
        if let Some(repo) = repo {
            experiment.repo = repo;
        }
        if !experiment.repo.is_dir() {
            return Err(invalid("the experiment repo is not a folder"));
        }
        experiment.validate().map_err(from_mpw)?;
        if let Some(work) = &request.work_dir {
            check_work_dir(work)?;
        }
        fs::create_dir_all(&dir).map_err(io_error)?;
        experiment.save(&dir).map_err(from_mpw)?;
        if let Some(work) = &request.work_dir {
            let text = json!({ "work_dir": work }).to_string();
            fs::write(dir.join(OPERATOR_FILE), text).map_err(io_error)?;
        }
        Ok(json!({ "experiment": experiment, "work_dir": self.work_dir(&request.exp, &dir) }))
    }

    /// `body`: `{ "exp", "limit"? }`. Rebuilds `taskset.json` from the repository's merged PRs.
    pub fn build(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
            limit: Option<usize>,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        self.refuse_if_locked(&dir)?;
        self.ensure_idle()?;
        let experiment = Experiment::load(&dir).map_err(from_mpw)?;
        let set = taskset::build(&experiment, request.limit).map_err(from_mpw)?;
        set.save(&dir).map_err(from_mpw)?;
        Ok(json!({
            "tasks": set.tasks.len(),
            "train": set.tasks.iter().filter(|task| task.split == Split::Train).count(),
            "held_out": set.tasks.iter().filter(|task| task.split == Split::HeldOut).count(),
            "excluded": encode(&set.excluded)?,
            "task_ids": set.tasks.iter().map(|task| task.id.clone()).collect::<Vec<_>>(),
        }))
    }

    /// `body`: `{ "exp", "task", "text" }` saves one draft contract.
    pub fn contracts_save(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
            task: String,
            text: String,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        self.refuse_if_locked(&dir)?;
        self.ensure_idle()?;
        plain_id(&request.task, "task id")?;
        check_task_in_set(&dir, &request.task)?;
        check_text(&request.text)?;
        let folder = dir.join(contracts::DIR);
        fs::create_dir_all(&folder).map_err(io_error)?;
        fs::write(folder.join(format!("{}.md", request.task)), &request.text).map_err(io_error)?;
        Ok(json!({ "task": request.task, "bytes": request.text.len() }))
    }

    /// `body`: `{ "exp", "contracts": { "<task>": "<text>" } }` replaces every draft at once.
    pub fn contracts_import(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
            contracts: std::collections::BTreeMap<String, String>,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        self.refuse_if_locked(&dir)?;
        self.ensure_idle()?;
        for (task, text) in &request.contracts {
            plain_id(task, "task id")?;
            check_task_in_set(&dir, task)?;
            check_text(text)?;
        }
        let folder = dir.join(contracts::DIR);
        if folder.is_dir() {
            for entry in fs::read_dir(&folder).map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                if entry
                    .file_type()
                    .map(|kind| kind.is_file())
                    .unwrap_or(false)
                {
                    fs::remove_file(entry.path()).map_err(io_error)?;
                }
            }
        }
        fs::create_dir_all(&folder).map_err(io_error)?;
        for (task, text) in &request.contracts {
            fs::write(folder.join(format!("{task}.md")), text).map_err(io_error)?;
        }
        Ok(json!({ "imported": request.contracts.len() }))
    }

    /// `body`: `{ "exp" }`. Lists names the hidden tests use that a contract leaves out.
    pub fn contracts_check(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let experiment = Experiment::load(&dir).map_err(from_mpw)?;
        let set = TaskSet::load(&dir).map_err(from_mpw)?;
        let texts = contracts::read_drafts(&dir).map_err(from_mpw)?;
        let tasks: Vec<&taskset::Task> = set.runnable().collect();
        let gaps = contract_gaps::check(&experiment.repo, &tasks, &texts).map_err(from_mpw)?;
        let without: Vec<&str> = tasks
            .iter()
            .filter(|task| !texts.contains_key(&task.id))
            .map(|task| task.id.as_str())
            .collect();
        Ok(json!({ "gaps": encode(&gaps)?, "without_contract": without }))
    }

    /// `body`: `{ "exp" }`. Freezes the contracts; afterwards they cannot change.
    pub fn contracts_freeze(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        self.ensure_idle()?;
        let set = TaskSet::load(&dir).map_err(from_mpw)?;
        let lock = contracts::freeze(&dir, &set).map_err(from_mpw)?;
        Ok(json!({ "hash": lock.hash(), "files": lock.files }))
    }

    // ----- background jobs ------------------------------------------------------------------

    /// `body`: `{ "exp" }`. Replays every task without an agent, as a background job.
    pub fn validate(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let experiment = Experiment::load(&dir).map_err(from_mpw)?;
        let mut set = TaskSet::load(&dir).map_err(from_mpw)?;
        let work = self.work_dir(&request.exp, &dir);
        self.start(
            "validate",
            &request.exp,
            Box::new(move |_cancel, sink| {
                trial::validate(&experiment, &mut set, &dir, &work, &mut |line| {
                    sink.line(line)
                })?;
                set.save(&dir)?;
                let invalid: Vec<&str> = set
                    .tasks
                    .iter()
                    .filter(|task| task.validation.is_some_and(|v| !v.valid()))
                    .map(|task| task.id.as_str())
                    .collect();
                Ok(json!({ "invalid": invalid }))
            }),
        )
    }

    /// `body`: `{ "exp", "confirm_name", "max_trials"?, "conditions"?, "tasks"?, "replicates"? }`.
    /// Starts the agent. Nothing runs unless `confirm_name` is the experiment's name.
    pub fn run(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
            confirm_name: String,
            max_trials: Option<usize>,
            #[serde(default)]
            conditions: Vec<String>,
            #[serde(default)]
            tasks: Vec<String>,
            #[serde(default)]
            replicates: Vec<u32>,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let experiment = Experiment::load(&dir).map_err(from_mpw)?;
        if request.confirm_name != experiment.name {
            return Err(invalid(format!(
                "this starts the agent and spends model quota; confirm_name must be {:?}",
                experiment.name
            )));
        }
        let set = TaskSet::load(&dir).map_err(from_mpw)?;
        let contracts: Option<Contracts> = contracts::load(&dir).map_err(from_mpw)?;
        let meta = run::lock(&experiment, &set, &dir, contracts.as_ref())
            .map_err(|err| locked(err.to_string()))?;
        let filter = Filter {
            conditions: request.conditions,
            tasks: request.tasks,
            replicates: request.replicates,
        };
        let work = self.work_dir(&request.exp, &dir);
        let mpw = self.mpw.clone();
        let max_trials = request.max_trials;
        let locked_model = format!("{} / effort {}", meta.model, meta.effort);
        self.start(
            "run",
            &request.exp,
            Box::new(move |cancel, sink| {
                sink.line(&format!("locked: {locked_model}"));
                let ctx = Context {
                    experiment: &experiment,
                    data: &dir,
                    work: &work,
                    mpw,
                    contracts: contracts.as_ref(),
                };
                let summary = run::execute_cancellable(
                    &ctx,
                    &set,
                    &filter,
                    max_trials,
                    cancel,
                    &mut |line| sink.line(line),
                )?;
                Ok(json!({
                    "ran": summary.ran,
                    "passed": summary.passed,
                    "skipped_done": summary.skipped_done,
                    "blocked": summary.blocked,
                    "setup_errors": summary.setup_errors,
                    "stopped": summary.stopped,
                }))
            }),
        )
    }

    /// `body`: `{ "exp" }`. Asks the running `run` job to stop before its next trial.
    pub fn cancel(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
        }
        let request: Request = parse(body)?;
        plain_id(&request.exp, "experiment id")?;
        let slot = self
            .job
            .lock()
            .map_err(|_| (503, "MPW_UNAVAILABLE", "job lock poisoned".to_owned()))?;
        let Some(job) = slot.as_ref() else {
            return Err((409, BUSY_CODE, "no run is in progress".into()));
        };
        let running = job
            .state
            .lock()
            .map(|state| state.status == "running")
            .unwrap_or(false);
        if job.kind != "run" || job.exp != request.exp || !running {
            return Err((
                409,
                BUSY_CODE,
                "no run is in progress for this experiment".into(),
            ));
        }
        job.cancel.store(true, Ordering::SeqCst);
        Ok(json!({ "cancelling": true, "experiment": request.exp }))
    }

    /// `body`: `{ "exp", "baseline"? }`. Rebuilds `report.md` and `summary.json`.
    pub fn report(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        struct Request {
            exp: String,
            baseline: Option<String>,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        self.ensure_idle()?;
        let experiment = Experiment::load(&dir).map_err(from_mpw)?;
        let set = TaskSet::load(&dir).map_err(from_mpw)?;
        let baseline = request
            .baseline
            .or_else(|| experiment.conditions.keys().next().cloned())
            .unwrap_or_default();
        if !experiment.conditions.contains_key(&baseline) {
            return Err(invalid(format!("baseline {baseline:?} is not a condition")));
        }
        let mut results = run::read_results(&dir).map_err(from_mpw)?;
        run::fill_scores(&dir, &set, &mut results);
        let bytes = fs::read(dir.join(run::RESULTS)).unwrap_or_default();
        let contracts = contracts::load(&dir).map_err(from_mpw)?;
        let work = self.work_dir(&request.exp, &dir);
        let ctx = Context {
            experiment: &experiment,
            data: &dir,
            work: &work,
            mpw: self.mpw.clone(),
            contracts: contracts.as_ref(),
        };
        let (blocked, planned) = run::gaps(&ctx, &set);
        let meta = run::Meta::load(&dir).map_err(from_mpw)?;
        let report = report::build(&Inputs {
            experiment: &experiment,
            set: &set,
            meta: meta.as_ref(),
            results: &results,
            results_bytes: &bytes,
            blocked: &blocked,
            planned: &planned,
            baseline: &baseline,
        });
        let markdown = report::render(&report);
        fs::write(dir.join(report::REPORT), &markdown).map_err(io_error)?;
        let summary = serde_json::to_string_pretty(&report)
            .map_err(|err| (500, "MPW_UNAVAILABLE", err.to_string()))?
            + "\n";
        fs::write(dir.join(report::SUMMARY), &summary).map_err(io_error)?;
        Ok(json!({
            "trials": results.len(),
            "markdown": markdown,
            "summary": serde_json::from_str::<Value>(&summary).unwrap_or(Value::Null),
        }))
    }
}

/// A working folder must be absolute and must not sit under the user's home folder.
fn check_work_dir(work: &str) -> std::result::Result<(), ApiError> {
    let path = Path::new(work);
    if !path.is_absolute() {
        return Err(invalid("work_dir must be an absolute path"));
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    if let Some(home) = home.map(PathBuf::from) {
        if path.starts_with(&home) {
            return Err(invalid("work_dir must be outside the home folder"));
        }
    }
    Ok(())
}

fn check_text(text: &str) -> std::result::Result<(), ApiError> {
    if text.len() > TEXT_LIMIT {
        return Err(invalid(format!("a contract is at most {TEXT_LIMIT} bytes")));
    }
    Ok(())
}

fn check_task_in_set(dir: &Path, task: &str) -> std::result::Result<(), ApiError> {
    if !dir.join(taskset::FILE).is_file() {
        return Ok(());
    }
    let set = TaskSet::load(dir).map_err(from_mpw)?;
    let known: BTreeSet<&str> = set.tasks.iter().map(|task| task.id.as_str()).collect();
    if known.contains(task) {
        Ok(())
    } else {
        Err(invalid(format!("task {task} is not in the task set")))
    }
}

/// Routes `GET|POST /v1/operator/eval/<route>` to the service. `query` holds the URL parameters.
pub(crate) fn route(
    service: &EvalService,
    method: &str,
    route: &str,
    query: &[(String, String)],
    body: &[u8],
) -> EvalResult {
    let param = |name: &str| {
        query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .ok_or_else(|| invalid(format!("missing query parameter '{name}'")))
    };
    match (method, route) {
        ("GET", "experiments") => service.experiments(),
        ("GET", "state") => service.state(&param("exp")?),
        ("GET", "trial") => service.trial(&param("exp")?, &param("trial")?),
        ("POST", "init") => service.init(body),
        ("POST", "build") => service.build(body),
        ("POST", "contracts/save") => service.contracts_save(body),
        ("POST", "contracts/import") => service.contracts_import(body),
        ("POST", "contracts/check") => service.contracts_check(body),
        ("POST", "contracts/freeze") => service.contracts_freeze(body),
        ("POST", "validate") => service.validate(body),
        ("POST", "run") => service.run(body),
        ("POST", "cancel") => service.cancel(body),
        ("POST", "report") => service.report(body),
        _ => Err((404, "MPW_INVALID_INPUT", "not found".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn ids_are_one_plain_name() {
        for good in ["pilot", "pr-2.A.r1", "exp_01"] {
            assert!(plain_id(good, "id").is_ok(), "{good}");
        }
        for bad in [
            "", ".", "..", ".hidden", "a/b", "a\\b", "../x", "C:x", "a b", "a\0b",
        ] {
            assert!(plain_id(bad, "id").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn work_dir_must_be_absolute_and_outside_home() {
        assert!(check_work_dir("relative/work").is_err());
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        if let Some(home) = home {
            assert!(check_work_dir(&home.join("work").to_string_lossy()).is_err());
        }
    }

    #[test]
    fn a_second_job_is_refused_while_one_runs() {
        let dir = tempfile::tempdir().unwrap();
        let service = EvalService::new(dir.path().to_path_buf(), "mpw".into());
        let (release, gate) = mpsc::channel::<()>();
        let (started_tx, started) = mpsc::channel::<()>();
        service
            .start(
                "validate",
                "pilot",
                Box::new(move |_cancel, _sink| {
                    started_tx.send(()).unwrap();
                    gate.recv().unwrap();
                    Ok(json!({}))
                }),
            )
            .unwrap();
        started.recv().unwrap();
        let refused = service
            .start("run", "pilot", Box::new(|_c, _s| Ok(json!({}))))
            .unwrap_err();
        assert_eq!(refused.0, 409);
        assert_eq!(refused.1, BUSY_CODE);
        assert!(service.ensure_idle().is_err());
        release.send(()).unwrap();
        // Wait for the worker to record its end, then the slot is free again.
        for _ in 0..200 {
            if service.ensure_idle().is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        service.ensure_idle().unwrap();
        assert_eq!(service.job_status("pilot")["status"], "done");
    }

    #[test]
    fn cancel_without_a_run_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let service = EvalService::new(dir.path().to_path_buf(), "mpw".into());
        let refused = service.cancel(br#"{"exp":"pilot"}"#).unwrap_err();
        assert_eq!(refused.0, 409);
    }
}
