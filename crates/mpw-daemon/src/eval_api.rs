//! The evaluation operator API (`MPW-WP22`): `/v1/operator/eval/*`.
//!
//! * **One root.** Experiments live in folders directly under the eval root. An experiment id
//!   or trial id is one plain name (letters, digits, `-`, `_`, `.`; never a separator, never a
//!   leading or trailing dot), so a request cannot reach outside the root.
//! * **Owner only.** The routes sit behind the same loopback, same-origin and owner credential
//!   checks as the other operator routes (`ADR-001`); this module does not repeat them.
//! * **Isolated checkouts.** `validate` and `run` need a `work_dir` outside the home folder,
//!   the replayed repository, the MPW projects and the eval root: an agent loads the rule files
//!   of every folder above its checkout.
//! * **Locks.** Once `meta.json` exists (a run started) the setup, the task set and the
//!   contracts are refused for change. Once `contracts.lock.json` exists (contracts frozen) the
//!   task set, the contracts and the settings the task set is built from are refused.
//! * **One job at a time.** `validate` and `run` run on a background thread. A second job, or a
//!   setup change or a report while one runs, is refused with `409`; so is a job while a setup
//!   change is still being written.
//! * **Only `run` spends quota,** and it refuses to start unless `confirm_name` names the
//!   experiment exactly.

use mpw_core::record::NodeKind;
use mpw_core::{MpwError, SqliteStore};
use mpw_eval::config::{self, Experiment};
use mpw_eval::contract_gaps;
use mpw_eval::contracts::{self, Contracts};
use mpw_eval::learning::{self, resolved};
use mpw_eval::report::{self, Inputs};
use mpw_eval::run::{self, Filter};
use mpw_eval::taskset::{self, Split, TaskSet};
use mpw_eval::trial::{self, Context, TrialResult};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{SystemTime, UNIX_EPOCH};

/// `(status, code, message)` as the HTTP layer reports it.
pub(crate) type ApiError = (u16, &'static str, String);
pub(crate) type EvalResult = std::result::Result<Value, ApiError>;

const LOG_LIMIT: usize = 500;
const LOG_TAIL: usize = 200;
const PREVIEW_BYTES: usize = 64 * 1024;
const REPORT_PREVIEW_BYTES: usize = 256 * 1024;
/// Bytes of one contract. The HTTP layer accepts bodies a little larger than this.
const TEXT_LIMIT: usize = 64 * 1024;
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

/// An error of [`run::lock`] or [`run::check_setup`]: a setup that differs from the recorded one
/// is a lock, everything else (a missing CLI, an unreadable file) keeps its own kind.
fn from_lock(err: MpwError) -> ApiError {
    match err {
        MpwError::InvalidInput(message) => locked(message),
        other => from_mpw(other),
    }
}

fn io_error(err: std::io::Error) -> ApiError {
    (503, "MPW_UNAVAILABLE", err.to_string())
}

fn encode<T: serde::Serialize>(value: &T) -> EvalResult {
    serde_json::to_value(value).map_err(|err| (500, "MPW_UNAVAILABLE", err.to_string()))
}

/// Accepts one plain name: it becomes exactly one path component under the eval root. A
/// trailing dot is refused because Windows drops it, which would give one folder two names.
pub(crate) fn plain_id(value: &str, what: &str) -> std::result::Result<(), ApiError> {
    let ok = !value.is_empty()
        && value.len() <= 96
        && !value.starts_with('.')
        && !value.ends_with('.')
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

/// A request that names only the experiment.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpRequest {
    exp: String,
}

/// Reads at most `limit` bytes of a text file, ending on a whole character; the flag says
/// whether the file was longer.
fn preview(path: &Path, limit: usize) -> std::result::Result<(String, bool), ApiError> {
    let file = fs::File::open(path).map_err(io_error)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    if truncated {
        // The last character starts at the last byte that is not a continuation byte.
        let start = (bytes.len().saturating_sub(4)..bytes.len())
            .rev()
            .find(|&at| bytes[at] & 0xC0 != 0x80);
        if let Some(start) = start {
            if matches!(std::str::from_utf8(&bytes[start..]), Err(err) if err.error_len().is_none())
            {
                bytes.truncate(start);
            }
        }
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// Whether `path` is `base` or lies below it. Both are already resolved; Windows ignores case.
fn within(path: &Path, base: &Path) -> bool {
    let fold = |part: Component| {
        let text = part.as_os_str().to_string_lossy();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text.into_owned()
        }
    };
    let mut parts = path.components();
    base.components()
        .all(|want| parts.next().is_some_and(|have| fold(have) == fold(want)))
}

/// A working folder must be an absolute local path with no `..`, outside every `forbidden`
/// folder. Returns it resolved: links followed, `\\?\` dropped.
fn check_work_dir(
    work: &str,
    forbidden: &[(&str, PathBuf)],
) -> std::result::Result<PathBuf, ApiError> {
    let path = Path::new(work);
    if !path.is_absolute() {
        return Err(invalid("work_dir must be an absolute path"));
    }
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(invalid("work_dir must not contain '..'"));
    }
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        // A network or device path can name a local folder under another spelling.
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return Err(invalid("work_dir must be on a local drive"));
        }
    }
    let dangling = path.ancestors().any(|dir| {
        dir.symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
            && dir.canonicalize().is_err()
    });
    if dangling {
        return Err(invalid("work_dir goes through a link that leads nowhere"));
    }
    let real = resolved(path);
    for (what, base) in forbidden {
        if within(&real, &resolved(base)) {
            return Err(invalid(format!(
                "work_dir must be outside {what} ({})",
                base.display()
            )));
        }
    }
    Ok(real)
}

/// The settings the task set is built from. They are fixed once contracts are frozen.
fn task_set_settings(experiment: &Experiment) -> impl PartialEq + '_ {
    (
        resolved(&experiment.repo),
        &experiment.branch,
        &experiment.seed,
        experiment.held_out_percent,
        &experiment.oracles,
    )
}

/// Points each task at its MPW task `mpw/task/<id>`, when the experiment's project has it, and
/// drops what an earlier project pointed it at. A key of another shape was set by hand and is
/// kept.
fn map_tasks(experiment: &Experiment, set: &mut TaskSet) -> mpw_core::Result<usize> {
    for task in &mut set.tasks {
        if task.mpw_task == Some(format!("mpw/task/{}", task.id)) {
            task.mpw_task = None;
        }
    }
    let Some(project) = &experiment.mpw_project else {
        return Ok(0);
    };
    if !project.join(".mindplace").join("log").is_dir() {
        return Ok(0);
    }
    let mut index = SqliteStore::open_in_memory()?;
    index.rebuild(project)?;
    let mut mapped = 0;
    for task in &mut set.tasks {
        let key = format!("mpw/task/{}", task.id);
        if index
            .node(&key)?
            .is_some_and(|node| node.kind == NodeKind::Task && !node.retired)
        {
            task.mpw_task = Some(key);
            mapped += 1;
        }
    }
    Ok(mapped)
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
    error_code: Option<&'static str>,
}

struct Job {
    kind: &'static str,
    exp: String,
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<JobState>>,
}

impl Job {
    fn running(&self) -> bool {
        unpoisoned(&self.state).status == "running"
    }
}

/// Every value behind these locks is written whole, so a panic elsewhere leaves it usable.
fn unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a background job writes its progress to.
#[derive(Clone)]
struct Sink(Arc<Mutex<JobState>>);

impl Sink {
    fn line(&self, text: &str) {
        let mut state = unpoisoned(&self.0);
        state.log.push(text.to_owned());
        if state.log.len() > LOG_LIMIT {
            let excess = state.log.len() - LOG_LIMIT;
            state.log.drain(..excess);
        }
    }
}

/// How a job that did not fail ended.
struct Done {
    value: Value,
    /// It stopped early because it was asked to.
    cancelled: bool,
}

type Work = Box<dyn FnOnce(&Arc<AtomicBool>, &Sink) -> std::result::Result<Done, ApiError> + Send>;

fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}

/// Owns the eval root and the single job slot. Cheap to share behind an `Arc`.
pub struct EvalService {
    root: PathBuf,
    /// The daemon's project: checkouts must not lie inside it.
    project: PathBuf,
    mpw: String,
    /// Held while a request changes files, and while a job reads its inputs and takes the slot.
    setup: Mutex<()>,
    job: Mutex<Option<Job>>,
}

impl EvalService {
    /// `root` and `project` must be absolute; `mpw` is the CLI path recorded as `{mpw}` in
    /// agent commands.
    pub fn new(root: PathBuf, project: PathBuf, mpw: String) -> Self {
        Self {
            root,
            project,
            mpw,
            setup: Mutex::new(()),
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

    // ----- the work folder -------------------------------------------------------------------

    fn stored_work_dir(dir: &Path) -> Option<String> {
        let bytes = fs::read(dir.join(OPERATOR_FILE)).ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        value["work_dir"].as_str().map(str::to_owned)
    }

    /// The folders a checkout must not lie in, each with what it is.
    fn forbidden(&self, experiment: &Experiment) -> Vec<(&'static str, PathBuf)> {
        let mut found: Vec<(&'static str, PathBuf)> = ["USERPROFILE", "HOME"]
            .iter()
            .filter_map(std::env::var_os)
            .filter(|home| !home.is_empty())
            .map(|home| ("the home folder", PathBuf::from(home)))
            .collect();
        found.push(("the replayed repository", experiment.repo.clone()));
        found.push(("the daemon's project", self.project.clone()));
        found.push(("the eval root", self.root.clone()));
        if let Some(project) = &experiment.mpw_project {
            found.push(("the experiment's MPW project", project.clone()));
        }
        found
    }

    /// The stored work folder, checked again against the setup as it is now.
    fn work_dir(
        &self,
        dir: &Path,
        experiment: &Experiment,
    ) -> std::result::Result<PathBuf, ApiError> {
        let Some(work) = Self::stored_work_dir(dir) else {
            return Err(invalid(
                "work_dir is not set: send it with init, as an absolute folder outside the home \
                 folder and the repository",
            ));
        };
        check_work_dir(&work, &self.forbidden(experiment))
    }

    // ----- the job slot ----------------------------------------------------------------------

    fn running_job(&self) -> Option<(&'static str, String)> {
        let slot = unpoisoned(&self.job);
        let job = slot.as_ref().filter(|job| job.running())?;
        Some((job.kind, job.exp.clone()))
    }

    /// Refuses when a job runs or another request is changing files; otherwise holds off both
    /// until the guard is dropped.
    fn idle(&self) -> std::result::Result<MutexGuard<'_, ()>, ApiError> {
        let guard = match self.setup.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return Err(busy("another eval request is in progress; try again"))
            }
        };
        if let Some((kind, exp)) = self.running_job() {
            return Err(busy(format!(
                "a {kind} job for {exp} is still running; one eval job runs at a time"
            )));
        }
        Ok(guard)
    }

    /// Starts `work` on a thread unless another job is still running.
    fn start(&self, kind: &'static str, exp: &str, work: Work) -> EvalResult {
        let mut slot = unpoisoned(&self.job);
        if let Some(job) = slot.as_ref().filter(|job| job.running()) {
            return Err(busy(format!(
                "a {} job for {} is still running; one eval job runs at a time",
                job.kind, job.exp
            )));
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
            // A panic must still end the job, or the slot stays taken for good.
            let outcome =
                catch_unwind(AssertUnwindSafe(|| work(&cancel, &sink))).unwrap_or_else(|payload| {
                    Err((
                        500,
                        "MPW_UNAVAILABLE",
                        format!("the job panicked: {}", panic_message(payload.as_ref())),
                    ))
                });
            let mut state = unpoisoned(&state);
            state.finished_at = Some(now_secs());
            match outcome {
                Ok(done) => {
                    state.status = if done.cancelled { "cancelled" } else { "done" };
                    state.result = Some(done.value);
                }
                Err((_, code, message)) => {
                    state.status = "failed";
                    state.error = Some(message);
                    state.error_code = Some(code);
                }
            }
        });
        Ok(json!({ "started": true, "kind": kind, "experiment": exp }))
    }

    fn job_status(&self, exp: &str) -> Value {
        let slot = unpoisoned(&self.job);
        let Some(job) = slot.as_ref().filter(|job| job.exp == exp) else {
            return Value::Null;
        };
        let state = unpoisoned(&job.state);
        let tail = state.log.len().saturating_sub(LOG_TAIL);
        json!({
            "kind": job.kind,
            "status": state.status,
            "started_at": state.started_at,
            "finished_at": state.finished_at,
            "log": state.log[tail..],
            "result": state.result,
            "error": state.error,
            "error_code": state.error_code,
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
        // Before the files, as in `state`.
        let job = self.job_status(exp)["status"].clone();
        let (name, model, effort, ready, error) = match Experiment::load_draft(dir) {
            Ok(experiment) => {
                let problem = experiment.validate().err().map(|err| err.to_string());
                (
                    Value::from(experiment.name),
                    Value::from(experiment.model),
                    Value::from(experiment.effort),
                    problem.is_none(),
                    problem,
                )
            }
            Err(err) => (
                Value::Null,
                Value::Null,
                Value::Null,
                false,
                Some(err.to_string()),
            ),
        };
        let finished = run::read_results(dir).map(|rows| run::finished(&rows).len());
        json!({
            "id": exp,
            "name": name,
            "model": model,
            "effort": effort,
            "ready": ready,
            "error": error,
            "locked": dir.join(run::META).is_file(),
            "contracts_frozen": dir.join(contracts::LOCK).is_file(),
            "trials_recorded": finished.unwrap_or(0),
            "job": job,
        })
    }

    pub fn state(&self, exp: &str) -> EvalResult {
        let dir = self.existing(exp)?;
        // The job is looked at before any file: an answer that says it ended then holds
        // everything it wrote.
        let job = self.job_status(exp);
        let active = self
            .running_job()
            .map(|(kind, exp)| json!({ "kind": kind, "experiment": exp }));
        let experiment = Experiment::load_draft(&dir).map_err(from_mpw)?;
        let not_ready = experiment.validate().err().map(|err| err.to_string());
        let set = if dir.join(taskset::FILE).is_file() {
            Some(TaskSet::load(&dir).map_err(from_mpw)?)
        } else {
            None
        };
        // A problem with the contracts is shown, not swallowed: `run` would refuse it.
        let (drafts, loaded, contract_error) = match contracts::read_drafts(&dir) {
            Ok(drafts) => {
                let drafts: Vec<String> = drafts.into_keys().collect();
                match contracts::load(&dir) {
                    Ok(loaded) => (drafts, loaded, None),
                    Err(err) => (drafts, None, Some(err.to_string())),
                }
            }
            Err(err) => (Vec::new(), None, Some(err.to_string())),
        };
        let lock: Value = fs::read(dir.join(contracts::LOCK))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        let meta = run::Meta::load(&dir).map_err(from_mpw)?;
        let plan = match &set {
            Some(set) => self.plan(&dir, &experiment, set, loaded.as_ref())?,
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
        let work_dir = Self::stored_work_dir(&dir);
        let work_dir_error = self.work_dir(&dir, &experiment).err().map(|err| err.2);
        Ok(json!({
            "experiment": experiment,
            "ready": not_ready.is_none(),
            "not_ready": not_ready,
            "work_dir": work_dir,
            "work_dir_error": work_dir_error,
            "taskset": set,
            "contracts": {
                "drafts": drafts,
                "frozen": lock,
                "frozen_flag": dir.join(contracts::LOCK).is_file(),
                "verified": loaded.is_some(),
                "error": contract_error,
            },
            "meta": meta,
            "plan": plan,
            "report": { "summary": summary, "markdown": report_md, "markdown_truncated": report_truncated },
            "job": job,
            "active_job": active,
        }))
    }

    /// Every planned trial with its newest recorded result, then recorded trials the plan no
    /// longer holds.
    fn plan(
        &self,
        dir: &Path,
        experiment: &Experiment,
        set: &TaskSet,
        contracts: Option<&Contracts>,
    ) -> EvalResult {
        let context = Context {
            experiment,
            data: dir,
            // Planning checks nothing out.
            work: Path::new(""),
            mpw: self.mpw.clone(),
            contracts,
        };
        let results = run::read_results(dir).map_err(from_mpw)?;
        let done = run::finished(&results);
        let (blocked, planned_per) = run::gaps(&context, set);
        // Later rows are later attempts.
        let mut latest: BTreeMap<String, &TrialResult> =
            results.iter().map(|row| (row.trial.clone(), row)).collect();
        let row = |trial: &str, result: Option<&TrialResult>| {
            json!({
                "trial": trial,
                "status": result.map(|r| r.status),
                "passed": result.map(|r| r.passed),
                "api_error": result.and_then(|r| r.api_error.as_ref()),
                "note": result.and_then(|r| r.note.as_deref()),
                "finished_at": result.map(|r| r.finished_at),
                "has_raw": dir.join("raw").join(trial).is_dir(),
            })
        };
        let mut trials = Vec::new();
        for item in run::plan(&context, set, &done, &Filter::default()) {
            let id = item.key.id();
            let mut value = row(&id, latest.remove(&id));
            value["task"] = json!(item.key.task);
            value["condition"] = json!(item.key.condition);
            value["replicate"] = json!(item.key.replicate);
            value["split"] = json!(item.split);
            value["done"] = json!(item.done);
            value["blocked"] = json!(item.blocked);
            trials.push(value);
        }
        for (id, result) in latest {
            let mut value = row(&id, Some(result));
            value["task"] = json!(result.task);
            value["condition"] = json!(result.condition);
            value["replicate"] = json!(result.replicate);
            value["split"] = json!(result.split);
            value["done"] = json!(done.contains(&result.key()));
            value["blocked"] = Value::Null;
            trials.push(value);
        }
        Ok(json!({
            "trials_done": done.len(),
            "planned_per_condition": planned_per,
            "blocked": blocked,
            "trials": trials,
        }))
    }

    /// The text of every draft contract, and the lock when they are frozen.
    pub fn contract_texts(&self, exp: &str) -> EvalResult {
        let dir = self.existing(exp)?;
        let texts = contracts::read_drafts(&dir).map_err(from_mpw)?;
        let lock: Value = fs::read(dir.join(contracts::LOCK))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        Ok(json!({ "contracts": texts, "frozen": lock }))
    }

    pub fn trial(&self, exp: &str, trial: &str) -> EvalResult {
        let dir = self.existing(exp)?;
        plain_id(trial, "trial id")?;
        let raw = dir.join("raw").join(trial);
        if !raw.is_dir() {
            return Err((404, "MPW_INVALID_INPUT", format!("no trial named {trial}")));
        }
        // A retried trial appends a row; `raw/<trial>` holds the files of the newest one.
        let result = run::read_results(&dir)
            .map_err(from_mpw)?
            .into_iter()
            .rev()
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

    /// For the task set and the contracts, which freezing fixes.
    fn refuse_if_locked(&self, dir: &Path) -> std::result::Result<(), ApiError> {
        Self::refuse_if_started(dir)?;
        if dir.join(contracts::LOCK).is_file() {
            return Err(locked(
                "the interface contracts are frozen; this setup cannot change",
            ));
        }
        Ok(())
    }

    fn refuse_if_started(dir: &Path) -> std::result::Result<(), ApiError> {
        if dir.join(run::META).is_file() {
            return Err(locked(
                "the experiment is locked: a run already started under this setup",
            ));
        }
        Ok(())
    }

    /// `body`: `{ "exp", "repo"?, "experiment"?, "work_dir"? }`. `experiment` is the whole
    /// `experiment.json` object; without it the stored one is updated, or a template is written
    /// for `repo`. The model and effort may stay empty until `validate` or `run`.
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
        let _idle = self.idle()?;
        Self::refuse_if_started(&dir)?;
        let repo = match &request.repo {
            Some(repo) => {
                let real = resolved(Path::new(repo));
                if !real.is_dir() {
                    return Err(invalid(format!("repo {repo} is not a folder")));
                }
                Some(real)
            }
            None => None,
        };
        let stored = dir
            .join(config::FILE)
            .is_file()
            .then(|| Experiment::load_draft(&dir));
        let mut experiment = match (request.experiment, &stored) {
            (Some(experiment), _) => experiment,
            (None, Some(Ok(existing))) => existing.clone(),
            // A file that cannot be read is left for its owner to fix, never written over.
            (None, Some(Err(err))) => {
                return Err(invalid(format!(
                    "the stored experiment.json cannot be read ({err}); fix it, or send the \
                     whole `experiment` to replace it"
                )))
            }
            (None, None) => {
                let repo = repo
                    .as_ref()
                    .ok_or_else(|| invalid("a new experiment needs `repo` or `experiment`"))?;
                Experiment::template(&request.exp, repo)
            }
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
        experiment.validate_draft().map_err(from_mpw)?;
        if dir.join(contracts::LOCK).is_file() {
            let unchanged = matches!(
                &stored,
                Some(Ok(old)) if task_set_settings(old) == task_set_settings(&experiment)
            );
            if !unchanged {
                return Err(locked(
                    "the interface contracts are frozen: repo, branch, seed, held_out_percent \
                     and oracles cannot change",
                ));
            }
        }
        let work_dir = match &request.work_dir {
            Some(work) => Some(check_work_dir(work, &self.forbidden(&experiment))?),
            None => None,
        };
        // Another MPW project holds other tasks. Mapped here because a frozen setup cannot
        // build again.
        let remapped = match &stored {
            Some(Ok(old))
                if old.mpw_project != experiment.mpw_project
                    && dir.join(taskset::FILE).is_file() =>
            {
                let mut set = TaskSet::load(&dir).map_err(from_mpw)?;
                map_tasks(&experiment, &mut set).map_err(from_mpw)?;
                Some(set)
            }
            _ => None,
        };
        experiment.save(&dir).map_err(from_mpw)?;
        if let Some(set) = remapped {
            set.save(&dir).map_err(from_mpw)?;
        }
        if let Some(work) = &work_dir {
            let text = json!({ "work_dir": work }).to_string();
            fs::write(dir.join(OPERATOR_FILE), text).map_err(io_error)?;
        }
        let not_ready = experiment.validate().err().map(|err| err.to_string());
        Ok(json!({
            "experiment": experiment,
            "work_dir": Self::stored_work_dir(&dir),
            "ready": not_ready.is_none(),
            "not_ready": not_ready,
        }))
    }

    /// `body`: `{ "exp", "limit"? }`. Rebuilds `taskset.json` from the repository's merged PRs.
    pub fn build(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            exp: String,
            limit: Option<usize>,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let _idle = self.idle()?;
        self.refuse_if_locked(&dir)?;
        let experiment = Experiment::load_draft(&dir).map_err(from_mpw)?;
        let mut set = taskset::build(&experiment, request.limit).map_err(from_mpw)?;
        let mapped = map_tasks(&experiment, &mut set).map_err(from_mpw)?;
        set.save(&dir).map_err(from_mpw)?;
        Ok(json!({
            "tasks": set.tasks.len(),
            "train": set.tasks.iter().filter(|task| task.split == Split::Train).count(),
            "held_out": set.tasks.iter().filter(|task| task.split == Split::HeldOut).count(),
            "excluded": encode(&set.excluded)?,
            "task_ids": set.tasks.iter().map(|task| task.id.clone()).collect::<Vec<_>>(),
            "mpw_tasks": mapped,
        }))
    }

    /// `body`: `{ "exp", "task", "text" }` saves one draft contract.
    pub fn contracts_save(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            exp: String,
            task: String,
            text: String,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let _idle = self.idle()?;
        self.refuse_if_locked(&dir)?;
        check_contract(known_tasks(&dir)?.as_ref(), &request.task, &request.text)?;
        let folder = dir.join(contracts::DIR);
        fs::create_dir_all(&folder).map_err(io_error)?;
        fs::write(folder.join(format!("{}.md", request.task)), &request.text).map_err(io_error)?;
        Ok(json!({ "task": request.task, "bytes": request.text.len() }))
    }

    /// `body`: `{ "exp", "contracts": { "<task>": "<text>" } }` replaces every draft at once.
    pub fn contracts_import(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            exp: String,
            contracts: BTreeMap<String, String>,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let _idle = self.idle()?;
        self.refuse_if_locked(&dir)?;
        let known = known_tasks(&dir)?;
        for (task, text) in &request.contracts {
            check_contract(known.as_ref(), task, text)?;
        }
        // Written aside and swapped in, so a failed write leaves the old drafts.
        let folder = dir.join(contracts::DIR);
        let staging = dir.join("contracts.new");
        let old = dir.join("contracts.old");
        for leftover in [&staging, &old] {
            if leftover.exists() {
                fs::remove_dir_all(leftover).map_err(io_error)?;
            }
        }
        fs::create_dir_all(&staging).map_err(io_error)?;
        for (task, text) in &request.contracts {
            fs::write(staging.join(format!("{task}.md")), text).map_err(io_error)?;
        }
        if folder.exists() {
            fs::rename(&folder, &old).map_err(io_error)?;
        }
        if let Err(err) = fs::rename(&staging, &folder) {
            if old.exists() {
                let _ = fs::rename(&old, &folder);
            }
            return Err(io_error(err));
        }
        if old.exists() {
            fs::remove_dir_all(&old).map_err(io_error)?;
        }
        Ok(json!({ "imported": request.contracts.len() }))
    }

    /// `body`: `{ "exp" }`. Lists names the hidden tests use that a contract leaves out.
    pub fn contracts_check(&self, body: &[u8]) -> EvalResult {
        let request: ExpRequest = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let _idle = self.idle()?;
        let experiment = Experiment::load_draft(&dir).map_err(from_mpw)?;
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
        let request: ExpRequest = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let _idle = self.idle()?;
        self.refuse_if_locked(&dir)?;
        let set = TaskSet::load(&dir).map_err(from_mpw)?;
        let lock = contracts::freeze(&dir, &set).map_err(from_mpw)?;
        Ok(json!({ "hash": lock.hash(), "files": lock.files }))
    }

    // ----- background jobs ------------------------------------------------------------------

    /// `body`: `{ "exp" }`. Replays every task without an agent, as a background job.
    pub fn validate(&self, body: &[u8]) -> EvalResult {
        let request: ExpRequest = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let _idle = self.idle()?;
        // It rewrites the task set, which a started run depends on.
        Self::refuse_if_started(&dir)?;
        let experiment = Experiment::load(&dir).map_err(from_mpw)?;
        let mut set = TaskSet::load(&dir).map_err(from_mpw)?;
        let work = self.work_dir(&dir, &experiment)?;
        self.start(
            "validate",
            &request.exp,
            Box::new(move |_cancel, sink| {
                trial::validate(&experiment, &mut set, &dir, &work, &mut |line| {
                    sink.line(line)
                })
                .map_err(from_mpw)?;
                set.save(&dir).map_err(from_mpw)?;
                let invalid: Vec<&str> = set
                    .tasks
                    .iter()
                    .filter(|task| task.validation.is_some_and(|v| !v.valid()))
                    .map(|task| task.id.as_str())
                    .collect();
                Ok(Done {
                    value: json!({ "invalid": invalid }),
                    cancelled: false,
                })
            }),
        )
    }

    /// `body`: `{ "exp", "confirm_name", "max_trials"?, "conditions"?, "tasks"?, "replicates"? }`.
    /// Starts the agent. Nothing runs unless `confirm_name` is the experiment's name.
    pub fn run(&self, body: &[u8]) -> EvalResult {
        // An unknown field is refused: a misspelt `max_trials` would otherwise spend the whole
        // experiment's quota.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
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
        let _idle = self.idle()?;
        let experiment = Experiment::load(&dir).map_err(from_mpw)?;
        if request.confirm_name != experiment.name {
            return Err(invalid(format!(
                "this starts the agent and spends model quota; confirm_name must be {:?}",
                experiment.name
            )));
        }
        let set = TaskSet::load(&dir).map_err(from_mpw)?;
        let contracts: Option<Contracts> = contracts::load(&dir).map_err(from_mpw)?;
        run::check_setup(&experiment, &dir, contracts.as_ref()).map_err(from_lock)?;
        let work = self.work_dir(&dir, &experiment)?;
        let filter = Filter {
            conditions: request.conditions,
            tasks: request.tasks,
            replicates: request.replicates,
        };
        let mpw = self.mpw.clone();
        let max_trials = request.max_trials;
        self.start(
            "run",
            &request.exp,
            Box::new(move |cancel, sink| {
                if cancel.load(Ordering::SeqCst) {
                    return Ok(Done {
                        value: json!({ "ran": 0, "stopped": "cancelled before the first trial" }),
                        cancelled: true,
                    });
                }
                // Runs the version commands, so it belongs here and not in the request.
                let meta =
                    run::lock(&experiment, &set, &dir, contracts.as_ref()).map_err(from_lock)?;
                sink.line(&format!("locked: {} / effort {}", meta.model, meta.effort));
                let context = Context {
                    experiment: &experiment,
                    data: &dir,
                    work: &work,
                    mpw,
                    contracts: contracts.as_ref(),
                };
                let summary = run::execute_cancellable(
                    &context,
                    &set,
                    &filter,
                    max_trials,
                    cancel,
                    &mut |line| sink.line(line),
                )
                .map_err(from_mpw)?;
                Ok(Done {
                    value: json!({
                        "ran": summary.ran,
                        "passed": summary.passed,
                        "skipped_done": summary.skipped_done,
                        "blocked": summary.blocked,
                        "setup_errors": summary.setup_errors,
                        "stopped": summary.stopped,
                    }),
                    cancelled: summary.cancelled,
                })
            }),
        )
    }

    /// `body`: `{ "exp" }`. Asks the running `run` job to stop before its next trial.
    pub fn cancel(&self, body: &[u8]) -> EvalResult {
        let request: ExpRequest = parse(body)?;
        plain_id(&request.exp, "experiment id")?;
        let slot = unpoisoned(&self.job);
        let job = slot
            .as_ref()
            .filter(|job| job.kind == "run" && job.exp == request.exp && job.running());
        let Some(job) = job else {
            return Err(busy("no run is in progress for this experiment"));
        };
        job.cancel.store(true, Ordering::SeqCst);
        Ok(json!({ "cancelling": true, "experiment": request.exp }))
    }

    /// `body`: `{ "exp", "baseline"? }`. Rebuilds `report.md` and `summary.json`.
    pub fn report(&self, body: &[u8]) -> EvalResult {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            exp: String,
            baseline: Option<String>,
        }
        let request: Request = parse(body)?;
        let dir = self.existing(&request.exp)?;
        let _idle = self.idle()?;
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
        let context = Context {
            experiment: &experiment,
            data: &dir,
            work: Path::new(""),
            mpw: self.mpw.clone(),
            contracts: contracts.as_ref(),
        };
        let (blocked, planned) = run::gaps(&context, &set);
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

/// The task ids of the built task set, or `None` before it is built.
fn known_tasks(dir: &Path) -> std::result::Result<Option<BTreeSet<String>>, ApiError> {
    if !dir.join(taskset::FILE).is_file() {
        return Ok(None);
    }
    let set = TaskSet::load(dir).map_err(from_mpw)?;
    Ok(Some(set.tasks.into_iter().map(|task| task.id).collect()))
}

fn check_contract(
    known: Option<&BTreeSet<String>>,
    task: &str,
    text: &str,
) -> std::result::Result<(), ApiError> {
    plain_id(task, "task id")?;
    if known.is_some_and(|known| !known.contains(task)) {
        return Err(invalid(format!("task {task} is not in the task set")));
    }
    if text.len() > TEXT_LIMIT {
        return Err(invalid(format!("a contract is at most {TEXT_LIMIT} bytes")));
    }
    Ok(())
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
        ("GET", "contracts") => service.contract_texts(&param("exp")?),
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
    use std::time::{Duration, Instant};

    fn service(dir: &Path) -> EvalService {
        EvalService::new(dir.to_path_buf(), dir.join("project"), "mpw".into())
    }

    fn done(cancelled: bool) -> std::result::Result<Done, ApiError> {
        Ok(Done {
            value: json!({}),
            cancelled,
        })
    }

    fn wait(service: &EvalService) {
        let started = Instant::now();
        while service.running_job().is_some() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "job still runs"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn ids_are_one_plain_name() {
        for good in ["pilot", "pr-2.A.r1", "exp_01"] {
            assert!(plain_id(good, "id").is_ok(), "{good}");
        }
        for bad in [
            "", ".", "..", ".hidden", "pilot.", "a/b", "a\\b", "../x", "C:x", "a b", "a\0b",
        ] {
            assert!(plain_id(bad, "id").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn work_dir_must_be_absolute_plain_and_outside_the_forbidden_folders() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("Home");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&repo).unwrap();
        let forbidden = [("home", home.clone()), ("repo", repo.clone())];
        let check = |path: &Path| check_work_dir(&path.to_string_lossy(), &forbidden);

        assert!(check_work_dir("relative/work", &forbidden).is_err());
        assert!(check(&home).is_err());
        assert!(check(&home.join("work")).is_err());
        assert!(check(&repo.join("deep").join("work")).is_err());
        // `..` is refused outright, even where it would lead somewhere allowed.
        assert!(check(&dir.path().join("work").join("..").join("Home")).is_err());
        assert!(check(&dir.path().join("repo-work")).is_ok());
        assert!(check(&dir.path().join("work")).is_ok());
        if cfg!(windows) {
            let other_case = home.join("work").to_string_lossy().to_lowercase();
            assert!(check_work_dir(&other_case, &forbidden).is_err());
            let verbatim = format!(r"\\?\{}", home.join("work").display());
            assert!(check_work_dir(&verbatim, &forbidden).is_err());
            assert!(check_work_dir(r"\\localhost\c$\work", &forbidden).is_err());
        }
    }

    #[test]
    fn a_preview_ends_on_a_whole_character() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("text");
        fs::write(&file, "ab✖cd").unwrap();
        assert_eq!(preview(&file, 4).unwrap(), ("ab".to_owned(), true));
        assert_eq!(preview(&file, 5).unwrap(), ("ab✖".to_owned(), true));
        assert_eq!(preview(&file, 99).unwrap(), ("ab✖cd".to_owned(), false));
    }

    #[test]
    fn a_second_job_and_a_setup_change_are_refused_while_one_runs() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let (release, gate) = mpsc::channel::<()>();
        service
            .start(
                "validate",
                "pilot",
                Box::new(move |_cancel, _sink| {
                    gate.recv().unwrap();
                    done(false)
                }),
            )
            .unwrap();
        let refused = service
            .start("run", "pilot", Box::new(|_c, _s| done(false)))
            .unwrap_err();
        assert_eq!((refused.0, refused.1), (409, BUSY_CODE));
        assert_eq!(service.idle().unwrap_err().1, BUSY_CODE);
        release.send(()).unwrap();
        wait(&service);
        assert_eq!(service.job_status("pilot")["status"], "done");
        // One setup change at a time, and a job cannot start in the middle of it.
        let held = service.idle().unwrap();
        assert_eq!(service.idle().unwrap_err().1, BUSY_CODE);
        drop(held);
        assert!(service.idle().is_ok());
    }

    #[test]
    fn a_panicking_job_fails_and_frees_the_slot() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        service
            .start("run", "pilot", Box::new(|_c, _s| panic!("boom")))
            .unwrap();
        wait(&service);
        let status = service.job_status("pilot");
        assert_eq!(status["status"], "failed");
        assert!(status["error"].as_str().unwrap().contains("boom"));
        service
            .start("run", "pilot", Box::new(|_c, _s| done(false)))
            .unwrap();
        wait(&service);
    }

    #[test]
    fn a_job_is_cancelled_only_when_it_stopped_for_the_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        for (stopped_for_it, status) in [(false, "done"), (true, "cancelled")] {
            let (release, gate) = mpsc::channel::<()>();
            service
                .start(
                    "run",
                    "pilot",
                    Box::new(move |_cancel, _sink| {
                        gate.recv().unwrap();
                        done(stopped_for_it)
                    }),
                )
                .unwrap();
            // The cancel arrives in both cases; only what the work did decides.
            service.cancel(br#"{"exp":"pilot"}"#).unwrap();
            release.send(()).unwrap();
            wait(&service);
            assert_eq!(service.job_status("pilot")["status"], status);
        }
    }

    #[test]
    fn cancel_without_a_run_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let refused = service(dir.path())
            .cancel(br#"{"exp":"pilot"}"#)
            .unwrap_err();
        assert_eq!(refused.0, 409);
    }
}
