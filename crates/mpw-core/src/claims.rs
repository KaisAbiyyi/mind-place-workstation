//! Claims, leases and fencing (`MPW-WP04`, `docs/design/tasks-and-board.md`).
//!
//! Claim state is volatile: it lives in a local SQLite file under `.mindplace/runtime/`,
//! which Git ignores, and is never written to the op log. It is kept apart from the index
//! of [`crate::store`] because the index may be deleted and rebuilt at any time.
//!
//! * **Atomic claim:** every write runs in a `BEGIN IMMEDIATE` transaction, so concurrent
//!   claimers are serialized by SQLite and only one can see the task as ready. A unique
//!   index also allows at most one open dispatch per task.
//! * **Fencing:** each claim creates a dispatch with a random id and a `fence` number that
//!   only grows. Every change made on behalf of a worker names its dispatch id, and is
//!   refused when that is no longer the task's current dispatch.
//! * **Lease:** a `claimed` or `in_progress` task must heartbeat before its lease ends. A
//!   lease has ended once `now >= lease_expires_at_ms`. The task then returns to `ready`
//!   with a reclaim note. An ended lease is never honoured, even before
//!   [`ClaimStore::expire_leases`] has swept it.
//! * **Rule pinning:** the hash of the effective ruleset (project and task) is stored with
//!   the dispatch at claim time and never changes.
//!
//! The index describes what the planner wrote; [`ClaimStore::board_tasks`] lays the local
//! claim state over it. Rebuild the index before claiming so it matches the log.

use crate::lanes::{self, LaneSet, TaskNode, TaskStatus};
use crate::record::NodeKind;
use crate::status::{holds_dispatch, holds_lease, Transition};
use crate::store::{self, SqliteStore};
use crate::{AcceptanceGate, MpwError, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Lease length used when the caller has no reason to choose another.
pub const DEFAULT_LEASE_TTL_MS: i64 = 15 * 60 * 1000;
/// Shortest lease a claim may ask for.
pub const MIN_LEASE_TTL_MS: i64 = 1_000;
/// Longest lease a claim may ask for.
pub const MAX_LEASE_TTL_MS: i64 = 24 * 60 * 60 * 1000;

const SCHEMA_VERSION: i32 = 1;
const CLAIMS_FILE: &str = ".mindplace/runtime/claims.sqlite3";
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MAX_OWNER_BYTES: usize = 500;
pub(crate) const MAX_NOTE_BYTES: usize = 2_000;
/// Actor recorded on transitions made by the engine itself.
const ENGINE_ACTOR: &str = "mpw";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS dispatches (
    fence           INTEGER PRIMARY KEY AUTOINCREMENT,
    id              TEXT NOT NULL UNIQUE,
    task            TEXT NOT NULL,
    owner           TEXT NOT NULL,
    ruleset_hash    TEXT NOT NULL,
    ttl_ms          INTEGER NOT NULL,
    claimed_at_ms   INTEGER NOT NULL,
    heartbeat_at_ms INTEGER NOT NULL,
    ended_at_ms     INTEGER,
    end_reason      TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS one_open_dispatch_per_task
    ON dispatches (task) WHERE ended_at_ms IS NULL;
CREATE TABLE IF NOT EXISTS dispatch_acceptance (
    dispatch_id TEXT PRIMARY KEY REFERENCES dispatches(id),
    gate        TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS task_state (
    task                TEXT PRIMARY KEY,
    status              TEXT NOT NULL,
    dispatch_id         TEXT,
    lease_expires_at_ms INTEGER,
    completed_at_ms     INTEGER,
    updated_at_ms       INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS task_events (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    task        TEXT NOT NULL,
    transition  TEXT NOT NULL,
    from_status TEXT NOT NULL,
    to_status   TEXT NOT NULL,
    dispatch_id TEXT,
    actor       TEXT NOT NULL,
    note        TEXT,
    at_ms       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS task_events_by_task ON task_events (task, seq);
";

/// Source of the current time, in Unix milliseconds.
pub trait Clock: Send {
    fn now_ms(&self) -> i64;
}

/// The wall clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as i64)
    }
}

/// The fencing token of one claim. Workers send it with every report.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DispatchId(String);

impl DispatchId {
    /// Wraps an id received from a worker. It is only honoured when it is current.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for DispatchId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A successful claim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Claim {
    pub task: String,
    pub owner: String,
    pub dispatch: DispatchId,
    /// Grows with every claim in this claim store; a later claim always has a larger one.
    pub fence: u64,
    /// Hash of the effective ruleset pinned by this claim.
    pub ruleset_hash: String,
    pub lease_expires_at_ms: i64,
}

/// One claim and how it ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dispatch {
    pub dispatch: DispatchId,
    pub fence: u64,
    pub task: String,
    pub owner: String,
    pub ruleset_hash: String,
    pub ttl_ms: i64,
    pub claimed_at_ms: i64,
    pub heartbeat_at_ms: i64,
    /// `None` while the dispatch is open.
    pub ended_at_ms: Option<i64>,
    /// Name of the transition that ended it.
    pub end_reason: Option<String>,
}

/// The local claim state of a task.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskState {
    pub task: String,
    pub status: TaskStatus,
    pub dispatch: Option<DispatchId>,
    pub lease_expires_at_ms: Option<i64>,
    pub completed_at_ms: Option<i64>,
    pub updated_at_ms: i64,
}

/// One recorded transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskEvent {
    pub seq: u64,
    pub task: String,
    pub transition: Transition,
    pub from: TaskStatus,
    pub to: TaskStatus,
    pub dispatch: Option<DispatchId>,
    pub actor: String,
    pub note: Option<String>,
    pub at_ms: i64,
}

/// A task taken back because its lease ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reclaim {
    pub task: String,
    pub owner: String,
    pub dispatch: DispatchId,
    pub expired_at_ms: i64,
    pub last_heartbeat_ms: i64,
    pub note: String,
}

/// The local, volatile claim database of one project root.
pub struct ClaimStore {
    pub(crate) conn: Connection,
    pub(crate) clock: Box<dyn Clock>,
}

pub(crate) fn db_error(err: rusqlite::Error) -> MpwError {
    MpwError::Unavailable(format!("claims sqlite: {err}"))
}

pub(crate) fn immediate(conn: &mut Connection) -> Result<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)
}

impl ClaimStore {
    /// Opens (creating when needed) a claim database. Parent directories are created.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_clock(path, Box::new(SystemClock))
    }

    /// Like [`ClaimStore::open`] with a caller-supplied clock.
    pub fn open_with_clock(path: &Path, clock: Box<dyn Clock>) -> Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| MpwError::Unavailable(format!("{parent:?}: {err}")))?;
        }
        Self::init(Connection::open(path).map_err(db_error)?, clock)
    }

    /// Opens the claim database of a project root: `.mindplace/runtime/claims.sqlite3`.
    ///
    /// Every session of a project must pass the same root (the main checkout, not a task
    /// worktree), or claims are not exclusive.
    pub fn open_project(root: &Path) -> Result<Self> {
        Self::open(&Self::project_claims_path(root))
    }

    /// Path of the claim database of a project root.
    pub fn project_claims_path(root: &Path) -> PathBuf {
        root.join(CLAIMS_FILE)
    }

    fn init(mut conn: Connection, clock: Box<dyn Clock>) -> Result<Self> {
        conn.busy_timeout(BUSY_TIMEOUT).map_err(db_error)?;
        let tx = immediate(&mut conn)?;
        let version: i32 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_error)?;
        if version != 0 && version != SCHEMA_VERSION {
            return Err(MpwError::ContractViolation(format!(
                "claims schema version {version} is not {SCHEMA_VERSION}"
            )));
        }
        tx.execute_batch(SCHEMA).map_err(db_error)?;
        tx.execute_batch(crate::worker::SCHEMA).map_err(db_error)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(Self { conn, clock })
    }

    /// Atomically claims a ready task for `owner` and pins its effective ruleset.
    ///
    /// A task is ready when the local state (or, without one, the log) says `ready`, or the
    /// log says `blocked`, and every prerequisite is done. A task blocked through this
    /// store stays blocked until [`ClaimStore::unblock`].
    pub fn claim(
        &mut self,
        index: &SqliteStore,
        task: &str,
        owner: &str,
        ttl_ms: i64,
    ) -> Result<Claim> {
        self.claim_inner(index, task, owner, ttl_ms, None)
    }

    /// Claims and pins the daemon's acceptance gate in the same transaction.
    pub fn claim_with_acceptance(
        &mut self,
        index: &SqliteStore,
        task: &str,
        owner: &str,
        ttl_ms: i64,
        gate: &AcceptanceGate,
    ) -> Result<Claim> {
        gate.validate()?;
        let encoded = serde_json::to_string(gate)
            .map_err(|err| MpwError::InvalidInput(format!("acceptance gate: {err}")))?;
        self.claim_inner(index, task, owner, ttl_ms, Some(&encoded))
    }

    fn claim_inner(
        &mut self,
        index: &SqliteStore,
        task: &str,
        owner: &str,
        ttl_ms: i64,
        acceptance: Option<&str>,
    ) -> Result<Claim> {
        check_text("owner", owner, MAX_OWNER_BYTES)?;
        if !(MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(&ttl_ms) {
            return Err(MpwError::InvalidInput(format!(
                "lease ttl must be {MIN_LEASE_TTL_MS}..={MAX_LEASE_TTL_MS} ms"
            )));
        }
        let spec = index.snapshot(|| TaskSpec::read(index, task))?;

        let tx = immediate(&mut self.conn)?;
        // Read the clock only once the write lock is held.
        let now = self.clock.now_ms();
        expire_if_due(&tx, task, now)?;
        if let Err(refusal) = check_claimable(&tx, task, &spec) {
            // Keep a reclaim made above even though this claim is refused.
            tx.commit().map_err(db_error)?;
            return Err(refusal);
        }
        let lease_expires_at_ms = now.saturating_add(ttl_ms);
        tx.execute(
            "INSERT INTO dispatches
                 (id, task, owner, ruleset_hash, ttl_ms, claimed_at_ms, heartbeat_at_ms)
             VALUES ('dsp-' || lower(hex(randomblob(16))), ?1, ?2, ?3, ?4, ?5, ?5)",
            params![task, owner, spec.ruleset_hash, ttl_ms, now],
        )
        .map_err(db_error)?;
        let fence = tx.last_insert_rowid();
        let dispatch = DispatchId(
            tx.query_row(
                "SELECT id FROM dispatches WHERE fence = ?1",
                [fence],
                |row| row.get(0),
            )
            .map_err(db_error)?,
        );
        if let Some(acceptance) = acceptance {
            tx.execute(
                "INSERT INTO dispatch_acceptance (dispatch_id, gate) VALUES (?1, ?2)",
                params![dispatch.as_str(), acceptance],
            )
            .map_err(db_error)?;
        }
        let state = TaskState {
            task: task.to_owned(),
            status: Transition::Claim.apply(TaskStatus::Ready)?,
            dispatch: Some(dispatch.clone()),
            lease_expires_at_ms: Some(lease_expires_at_ms),
            completed_at_ms: None,
            updated_at_ms: now,
        };
        write_state(&tx, &state)?;
        write_event(
            &tx,
            &state,
            Transition::Claim,
            TaskStatus::Ready,
            Some(&dispatch),
            owner,
            None,
        )?;
        tx.commit().map_err(db_error)?;
        Ok(Claim {
            task: task.to_owned(),
            owner: owner.to_owned(),
            dispatch,
            fence: fence as u64,
            ruleset_hash: spec.ruleset_hash,
            lease_expires_at_ms,
        })
    }

    /// Extends the lease of the current dispatch. Returns the new expiry.
    pub fn heartbeat(&mut self, task: &str, dispatch: &DispatchId) -> Result<i64> {
        self.held_call(
            task,
            dispatch,
            |state| {
                if holds_lease(state.status) {
                    Ok(())
                } else {
                    Err(MpwError::IllegalTransition(format!(
                        "{task} holds no lease while {}",
                        state.status.as_str()
                    )))
                }
            },
            |conn, mut state, held, now| {
                renew_lease(conn, &mut state, held, now)?;
                Ok(now.saturating_add(held.ttl_ms))
            },
        )
    }

    /// `claimed → in_progress`: the session reports it is working.
    pub fn start(&mut self, task: &str, dispatch: &DispatchId) -> Result<TaskState> {
        self.fenced(task, dispatch, Transition::Start, None, None)
    }

    /// `in_progress → review`: the worker reports done. The lease ends; the dispatch stays.
    pub fn submit_for_review(&mut self, task: &str, dispatch: &DispatchId) -> Result<TaskState> {
        self.fenced(task, dispatch, Transition::SubmitForReview, None, None)
    }

    /// `review → in_progress`: `reviewer` requests changes. A new lease starts.
    pub fn rework(
        &mut self,
        task: &str,
        dispatch: &DispatchId,
        reviewer: &str,
        note: Option<&str>,
    ) -> Result<TaskState> {
        check_text("reviewer", reviewer, MAX_OWNER_BYTES)?;
        self.fenced(task, dispatch, Transition::Rework, Some(reviewer), note)
    }

    /// `review → done`, accepted by `reviewer`. `dispatch` names the work that was
    /// reviewed, so an older dispatch can never close the task.
    ///
    /// `reviewer` is recorded. Who may review or merge is not checked here.
    pub fn complete(
        &mut self,
        task: &str,
        dispatch: &DispatchId,
        reviewer: &str,
    ) -> Result<TaskState> {
        check_text("reviewer", reviewer, MAX_OWNER_BYTES)?;
        self.fenced(task, dispatch, Transition::Complete, Some(reviewer), None)
    }

    /// `claimed | in_progress → ready`: the holder gives the task back.
    pub fn release(
        &mut self,
        task: &str,
        dispatch: &DispatchId,
        note: Option<&str>,
    ) -> Result<TaskState> {
        self.fenced(task, dispatch, Transition::Release, None, note)
    }

    /// Blocks a task held by `dispatch` and ends that dispatch.
    pub fn block(&mut self, task: &str, dispatch: &DispatchId, reason: &str) -> Result<TaskState> {
        check_text("reason", reason, MAX_NOTE_BYTES)?;
        self.fenced(task, dispatch, Transition::Block, None, Some(reason))
    }

    /// Blocks a ready task that nobody holds.
    pub fn block_ready(
        &mut self,
        index: &SqliteStore,
        task: &str,
        actor: &str,
        reason: &str,
    ) -> Result<TaskState> {
        check_text("actor", actor, MAX_OWNER_BYTES)?;
        check_text("reason", reason, MAX_NOTE_BYTES)?;
        let spec = index.snapshot(|| TaskSpec::read(index, task))?;
        let tx = immediate(&mut self.conn)?;
        let now = self.clock.now_ms();
        expire_if_due(&tx, task, now)?;
        if let Err(refusal) = check_claimable(&tx, task, &spec) {
            tx.commit().map_err(db_error)?;
            return Err(refusal);
        }
        let state = TaskState {
            task: task.to_owned(),
            status: Transition::Block.apply(TaskStatus::Ready)?,
            dispatch: None,
            lease_expires_at_ms: None,
            completed_at_ms: None,
            updated_at_ms: now,
        };
        write_state(&tx, &state)?;
        write_event(
            &tx,
            &state,
            Transition::Block,
            TaskStatus::Ready,
            None,
            actor,
            Some(reason),
        )?;
        tx.commit().map_err(db_error)?;
        Ok(state)
    }

    /// `blocked → ready` for a task blocked through this store. A `blocked` status written
    /// in the log is the planner's and needs no unblock.
    pub fn unblock(&mut self, task: &str, actor: &str, note: Option<&str>) -> Result<TaskState> {
        check_text("actor", actor, MAX_OWNER_BYTES)?;
        check_note(note)?;
        let tx = immediate(&mut self.conn)?;
        let now = self.clock.now_ms();
        let Some(mut state) = load_state(&tx, task)? else {
            return Err(MpwError::IllegalTransition(format!(
                "{task} was not blocked through this claim store"
            )));
        };
        let from = state.status;
        state.status = Transition::Unblock.apply(from)?;
        state.updated_at_ms = now;
        write_state(&tx, &state)?;
        write_event(&tx, &state, Transition::Unblock, from, None, actor, note)?;
        tx.commit().map_err(db_error)?;
        Ok(state)
    }

    /// Returns every task whose lease has ended to `ready`, with a reclaim note.
    pub fn expire_leases(&mut self) -> Result<Vec<Reclaim>> {
        let tx = immediate(&mut self.conn)?;
        let now = self.clock.now_ms();
        let due: Vec<String> = {
            let mut statement = tx
                .prepare(
                    "SELECT task FROM task_state
                     WHERE lease_expires_at_ms IS NOT NULL AND lease_expires_at_ms <= ?1
                     ORDER BY task",
                )
                .map_err(db_error)?;
            let rows = statement
                .query_map([now], |row| row.get(0))
                .map_err(db_error)?;
            rows.collect::<std::result::Result<_, _>>()
                .map_err(db_error)?
        };
        let mut reclaims = Vec::new();
        for task in due {
            reclaims.extend(expire_if_due(&tx, &task, now)?);
        }
        tx.commit().map_err(db_error)?;
        Ok(reclaims)
    }

    /// The local state of a task, as last written. `None` when it was never claimed or
    /// blocked here. Run [`ClaimStore::expire_leases`] to apply ended leases.
    pub fn state(&self, task: &str) -> Result<Option<TaskState>> {
        load_state(&self.conn, task)
    }

    /// Looks up a dispatch, open or ended. A reviewer reads the pinned ruleset hash here.
    pub fn dispatch(&self, dispatch: &DispatchId) -> Result<Option<Dispatch>> {
        load_dispatch(&self.conn, dispatch)
    }

    /// Rechecks the immutable acceptance criteria of a managed dispatch.
    pub fn verify_acceptance(&self, dispatch: &DispatchId) -> Result<()> {
        verify_acceptance(&self.conn, dispatch)
    }

    /// The recorded transitions of a task, oldest first.
    pub fn events(&self, task: &str) -> Result<Vec<TaskEvent>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT seq, task, transition, from_status, to_status, dispatch_id, actor, note, at_ms
                 FROM task_events WHERE task = ?1 ORDER BY seq",
            )
            .map_err(db_error)?;
        let mut rows = statement.query([task]).map_err(db_error)?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            events.push(event_from_row(row)?);
        }
        Ok(events)
    }

    /// Transitions of every task after `after_seq`, oldest first, at most `limit`.
    pub fn events_after(&self, after_seq: u64, limit: usize) -> Result<Vec<TaskEvent>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT seq, task, transition, from_status, to_status, dispatch_id, actor, note, at_ms
                 FROM task_events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
            )
            .map_err(db_error)?;
        let mut rows = statement
            .query(params![after_seq as i64, limit as i64])
            .map_err(db_error)?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            events.push(event_from_row(row)?);
        }
        Ok(events)
    }

    /// The sequence number of the newest transition, or 0 when there is none.
    pub fn last_event_seq(&self) -> Result<u64> {
        let seq: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM task_events", [], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        Ok(seq as u64)
    }

    /// The local claim state of every task that has one.
    pub fn states(&self) -> Result<Vec<TaskState>> {
        Ok(load_states(&self.conn)?.into_values().collect())
    }

    /// All live tasks of the index with the local claim state laid over their log status.
    /// Also returns the keys of tasks ignored for lacking a valid `status` attr.
    pub fn board_tasks(&self, index: &SqliteStore) -> Result<(Vec<TaskNode>, Vec<String>)> {
        let (mut tasks, ignored) = index.snapshot(|| index.board_tasks())?;
        overlay(&mut tasks, &load_states(&self.conn)?);
        Ok((tasks, ignored))
    }

    /// Like [`SqliteStore::lanes`], including local claim state, so a task completed here
    /// unblocks its successors.
    pub fn lanes(&self, index: &SqliteStore, project: &str) -> Result<(LaneSet, Vec<String>)> {
        let (tasks, ignored) = self.board_tasks(index)?;
        Ok(store::project_lanes(
            project,
            &tasks,
            lanes::compute(&tasks),
            ignored,
        ))
    }

    /// Applies `transition` when `dispatch` is current. The event names `actor`, or the
    /// dispatch owner when the transition is the worker's own.
    fn fenced(
        &mut self,
        task: &str,
        dispatch: &DispatchId,
        transition: Transition,
        actor: Option<&str>,
        note: Option<&str>,
    ) -> Result<TaskState> {
        check_note(note)?;
        self.held_call(
            task,
            dispatch,
            |state| transition.apply(state.status).map(drop),
            |conn, state, held, now| {
                let actor = actor.unwrap_or(&held.owner);
                advance(conn, state, held, transition, actor, note, now)
            },
        )
    }

    /// Runs `apply` in one write transaction, only when `dispatch` is the current one and
    /// `allow` accepts the task's state. `allow` must not write.
    pub(crate) fn held_call<T>(
        &mut self,
        task: &str,
        dispatch: &DispatchId,
        allow: impl FnOnce(&TaskState) -> Result<()>,
        apply: impl FnOnce(&Connection, TaskState, &Dispatch, i64) -> Result<T>,
    ) -> Result<T> {
        let tx = immediate(&mut self.conn)?;
        // Read the clock only once the write lock is held.
        let now = self.clock.now_ms();
        expire_if_due(&tx, task, now)?;
        let checked = current_state(&tx, task, dispatch).and_then(|(state, held)| {
            allow(&state)?;
            Ok((state, held))
        });
        let (state, held) = match checked {
            Ok(current) => current,
            Err(refusal) => {
                // Keep a reclaim made above even though this request is refused.
                tx.commit().map_err(db_error)?;
                return Err(refusal);
            }
        };
        let value = apply(&tx, state, &held, now)?;
        tx.commit().map_err(db_error)?;
        Ok(value)
    }
}

/// What a claim needs to know from the index, read in one snapshot.
struct TaskSpec {
    tasks: Vec<TaskNode>,
    /// Live tasks without a valid status.
    ignored: BTreeSet<String>,
    ruleset_hash: String,
}

impl TaskSpec {
    fn read(index: &SqliteStore, task: &str) -> Result<Self> {
        let node = match index.node(task)? {
            Some(node) if node.kind == NodeKind::Task && !node.retired => node,
            _ => {
                return Err(MpwError::InvalidInput(format!(
                    "{task:?} is not a live task"
                )))
            }
        };
        let (tasks, ignored) = index.board_tasks()?;
        let ruleset_hash = index.effective_ruleset(&node.project, Some(task))?.hash;
        Ok(Self {
            tasks,
            ignored: ignored.into_iter().collect(),
            ruleset_hash,
        })
    }
}

/// Fails unless the task is ready to be taken. Prerequisites fail closed: a live
/// prerequisite without a valid status counts as unfinished. Retired ones do not block.
fn check_claimable(conn: &Connection, task: &str, spec: &TaskSpec) -> Result<()> {
    let states = load_states(conn)?;
    let refuse =
        |why: String| -> Result<()> { Err(MpwError::NotClaimable(format!("{task} {why}"))) };
    if states
        .get(task)
        .is_some_and(|state| state.status == TaskStatus::Blocked)
    {
        return refuse("is blocked until it is unblocked".into());
    }
    let mut tasks = spec.tasks.clone();
    overlay(&mut tasks, &states);
    let by_key: BTreeMap<&str, &TaskNode> =
        tasks.iter().map(|task| (task.key.as_str(), task)).collect();
    let Some(target) = by_key.get(task) else {
        return refuse("has no valid status".into());
    };
    if !matches!(target.status, TaskStatus::Ready | TaskStatus::Blocked) {
        return refuse(format!("is {}, not ready", target.status.as_str()));
    }
    let unmet: Vec<&str> = target
        .depends_on
        .iter()
        .map(String::as_str)
        .filter(|key| match by_key.get(key) {
            Some(prerequisite) => prerequisite.status != TaskStatus::Done,
            None => spec.ignored.contains(*key),
        })
        .collect();
    if unmet.is_empty() {
        Ok(())
    } else {
        refuse(format!(
            "waits for unfinished prerequisites: {}",
            unmet.join(", ")
        ))
    }
}

/// Replaces log statuses with local ones.
///
/// * `done` in the log is committed truth and always wins.
/// * A task returned to `ready` here still follows the log when the planner parked it
///   (`backlog` or a gate), or marks it `blocked` while a prerequisite is unfinished.
/// * Any other local status wins over the log.
fn overlay(tasks: &mut [TaskNode], states: &BTreeMap<String, TaskState>) {
    let mut waiting_if_blocked = Vec::new();
    for (position, task) in tasks.iter_mut().enumerate() {
        let Some(state) = states.get(&task.key) else {
            continue;
        };
        match (task.status, state.status) {
            (TaskStatus::Done, _)
            | (
                TaskStatus::Backlog | TaskStatus::LocalGate | TaskStatus::OwnerGate,
                TaskStatus::Ready,
            ) => {}
            (TaskStatus::Blocked, TaskStatus::Ready) => waiting_if_blocked.push(position),
            (_, local) => {
                task.status = local;
                if local == TaskStatus::Done {
                    task.completed_at_ms = state.completed_at_ms;
                }
            }
        }
    }
    let unfinished: BTreeSet<String> = tasks
        .iter()
        .filter(|task| task.status != TaskStatus::Done)
        .map(|task| task.key.clone())
        .collect();
    for position in waiting_if_blocked {
        let task = &mut tasks[position];
        if !task.depends_on.iter().any(|key| unfinished.contains(key)) {
            task.status = TaskStatus::Ready;
        }
    }
}

pub(crate) fn check_text(name: &str, value: &str, max_bytes: usize) -> Result<()> {
    if value.trim().is_empty() || value.len() > max_bytes {
        return Err(MpwError::InvalidInput(format!(
            "{name} must be 1..={max_bytes} bytes and not blank"
        )));
    }
    Ok(())
}

fn check_note(note: Option<&str>) -> Result<()> {
    match note {
        Some(note) => check_text("note", note, MAX_NOTE_BYTES),
        None => Ok(()),
    }
}

/// The state and open dispatch of `task`, only when `dispatch` is the current one.
fn current_state(
    conn: &Connection,
    task: &str,
    dispatch: &DispatchId,
) -> Result<(TaskState, Dispatch)> {
    let state = load_state(conn, task)?;
    let known = load_dispatch(conn, dispatch)?;
    match (state, known) {
        (Some(state), Some(known))
            if state.dispatch.as_ref() == Some(dispatch)
                && known.task == task
                && known.ended_at_ms.is_none()
                && holds_dispatch(state.status) =>
        {
            Ok((state, known))
        }
        (_, known) => {
            let ended = known
                .filter(|known| known.task == task)
                .and_then(|known| known.end_reason)
                .map_or_else(String::new, |reason| format!(" (ended by {reason})"));
            Err(MpwError::StaleDispatch(format!(
                "{dispatch} is not the current dispatch of {task}{ended}"
            )))
        }
    }
}

/// Applies a transition to a held task and records it.
pub(crate) fn advance(
    conn: &Connection,
    mut state: TaskState,
    held: &Dispatch,
    transition: Transition,
    actor: &str,
    note: Option<&str>,
    now: i64,
) -> Result<TaskState> {
    let from = state.status;
    let to = transition.apply(from)?;
    if transition == Transition::SubmitForReview {
        verify_acceptance(conn, &held.dispatch)?;
    }
    state.status = to;
    state.updated_at_ms = now;
    state.lease_expires_at_ms = holds_lease(to).then(|| now.saturating_add(held.ttl_ms));
    state.completed_at_ms = (to == TaskStatus::Done).then_some(now);
    if holds_dispatch(to) {
        // Expiry never reaches here, so this is a sign of life from the worker.
        touch_dispatch(conn, &held.dispatch, now)?;
    } else {
        state.dispatch = None;
        conn.execute(
            "UPDATE dispatches SET ended_at_ms = ?2, end_reason = ?3 WHERE id = ?1",
            params![held.dispatch.as_str(), now, transition.as_str()],
        )
        .map_err(db_error)?;
    }
    write_state(conn, &state)?;
    write_event(
        conn,
        &state,
        transition,
        from,
        Some(&held.dispatch),
        actor,
        note,
    )?;
    Ok(state)
}

fn verify_acceptance(conn: &Connection, dispatch: &DispatchId) -> Result<()> {
    let gate: Option<String> = conn
        .query_row(
            "SELECT gate FROM dispatch_acceptance WHERE dispatch_id = ?1",
            [dispatch.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error)?;
    if let Some(gate) = gate {
        serde_json::from_str::<AcceptanceGate>(&gate)
            .map_err(|err| MpwError::ContractViolation(format!("stored acceptance gate: {err}")))?
            .verify()?;
    }
    Ok(())
}

/// Reclaims `task` when its lease has ended.
fn expire_if_due(conn: &Connection, task: &str, now: i64) -> Result<Option<Reclaim>> {
    let Some(state) = load_state(conn, task)? else {
        return Ok(None);
    };
    let (Some(expired_at_ms), Some(dispatch)) = (state.lease_expires_at_ms, state.dispatch.clone())
    else {
        return Ok(None);
    };
    if now < expired_at_ms {
        return Ok(None);
    }
    let held = load_dispatch(conn, &dispatch)?.ok_or_else(|| {
        MpwError::ContractViolation(format!("{task} names unknown dispatch {dispatch}"))
    })?;
    let note = format!(
        "reclaimed: lease of {} ended at {expired_at_ms} ms (last heartbeat {} ms)",
        held.owner, held.heartbeat_at_ms
    );
    advance(
        conn,
        state,
        &held,
        Transition::Expire,
        ENGINE_ACTOR,
        Some(&note),
        now,
    )?;
    Ok(Some(Reclaim {
        task: task.to_owned(),
        owner: held.owner,
        dispatch,
        expired_at_ms,
        last_heartbeat_ms: held.heartbeat_at_ms,
        note,
    }))
}

/// Records a sign of life: extends the lease when the status holds one.
pub(crate) fn renew_lease(
    conn: &Connection,
    state: &mut TaskState,
    held: &Dispatch,
    now: i64,
) -> Result<()> {
    if holds_lease(state.status) {
        state.lease_expires_at_ms = Some(now.saturating_add(held.ttl_ms));
        state.updated_at_ms = now;
        write_state(conn, state)?;
    }
    touch_dispatch(conn, &held.dispatch, now)
}

fn touch_dispatch(conn: &Connection, dispatch: &DispatchId, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE dispatches SET heartbeat_at_ms = ?2 WHERE id = ?1",
        params![dispatch.as_str(), now],
    )
    .map_err(db_error)?;
    Ok(())
}

fn write_state(conn: &Connection, state: &TaskState) -> Result<()> {
    conn.execute(
        "INSERT INTO task_state
             (task, status, dispatch_id, lease_expires_at_ms, completed_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (task) DO UPDATE SET
             status = excluded.status,
             dispatch_id = excluded.dispatch_id,
             lease_expires_at_ms = excluded.lease_expires_at_ms,
             completed_at_ms = excluded.completed_at_ms,
             updated_at_ms = excluded.updated_at_ms",
        params![
            state.task,
            state.status.as_str(),
            state.dispatch.as_ref().map(DispatchId::as_str),
            state.lease_expires_at_ms,
            state.completed_at_ms,
            state.updated_at_ms,
        ],
    )
    .map_err(db_error)?;
    Ok(())
}

/// Records a transition into `state`, at the time of that state.
fn write_event(
    conn: &Connection,
    state: &TaskState,
    transition: Transition,
    from: TaskStatus,
    dispatch: Option<&DispatchId>,
    actor: &str,
    note: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO task_events
             (task, transition, from_status, to_status, dispatch_id, actor, note, at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            state.task,
            transition.as_str(),
            from.as_str(),
            state.status.as_str(),
            dispatch.map(DispatchId::as_str),
            actor,
            note,
            state.updated_at_ms,
        ],
    )
    .map_err(db_error)?;
    Ok(())
}

fn corrupt(what: &str, value: &str) -> MpwError {
    MpwError::ContractViolation(format!("corrupt claims database: unknown {what} {value:?}"))
}

fn parse_status(value: &str) -> Result<TaskStatus> {
    TaskStatus::parse(value).ok_or_else(|| corrupt("status", value))
}

const STATE_COLUMNS: &str =
    "task, status, dispatch_id, lease_expires_at_ms, completed_at_ms, updated_at_ms";

fn state_from_row(row: &Row<'_>) -> Result<TaskState> {
    let status: String = row.get(1).map_err(db_error)?;
    let dispatch: Option<String> = row.get(2).map_err(db_error)?;
    Ok(TaskState {
        task: row.get(0).map_err(db_error)?,
        status: parse_status(&status)?,
        dispatch: dispatch.map(DispatchId),
        lease_expires_at_ms: row.get(3).map_err(db_error)?,
        completed_at_ms: row.get(4).map_err(db_error)?,
        updated_at_ms: row.get(5).map_err(db_error)?,
    })
}

fn load_state(conn: &Connection, task: &str) -> Result<Option<TaskState>> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT {STATE_COLUMNS} FROM task_state WHERE task = ?1"
        ))
        .map_err(db_error)?;
    let mut rows = statement.query([task]).map_err(db_error)?;
    match rows.next().map_err(db_error)? {
        Some(row) => Ok(Some(state_from_row(row)?)),
        None => Ok(None),
    }
}

fn load_states(conn: &Connection) -> Result<BTreeMap<String, TaskState>> {
    let mut statement = conn
        .prepare(&format!("SELECT {STATE_COLUMNS} FROM task_state"))
        .map_err(db_error)?;
    let mut rows = statement.query([]).map_err(db_error)?;
    let mut states = BTreeMap::new();
    while let Some(row) = rows.next().map_err(db_error)? {
        let state = state_from_row(row)?;
        states.insert(state.task.clone(), state);
    }
    Ok(states)
}

fn load_dispatch(conn: &Connection, dispatch: &DispatchId) -> Result<Option<Dispatch>> {
    conn.query_row(
        "SELECT id, fence, task, owner, ruleset_hash, ttl_ms, claimed_at_ms, heartbeat_at_ms,
                ended_at_ms, end_reason
         FROM dispatches WHERE id = ?1",
        [dispatch.as_str()],
        |row| {
            Ok(Dispatch {
                dispatch: DispatchId(row.get(0)?),
                fence: row.get::<_, i64>(1)? as u64,
                task: row.get(2)?,
                owner: row.get(3)?,
                ruleset_hash: row.get(4)?,
                ttl_ms: row.get(5)?,
                claimed_at_ms: row.get(6)?,
                heartbeat_at_ms: row.get(7)?,
                ended_at_ms: row.get(8)?,
                end_reason: row.get(9)?,
            })
        },
    )
    .optional()
    .map_err(db_error)
}

fn event_from_row(row: &Row<'_>) -> Result<TaskEvent> {
    let transition: String = row.get(2).map_err(db_error)?;
    let from: String = row.get(3).map_err(db_error)?;
    let to: String = row.get(4).map_err(db_error)?;
    let dispatch: Option<String> = row.get(5).map_err(db_error)?;
    Ok(TaskEvent {
        seq: row.get::<_, i64>(0).map_err(db_error)? as u64,
        task: row.get(1).map_err(db_error)?,
        transition: Transition::parse(&transition)
            .ok_or_else(|| corrupt("transition", &transition))?,
        from: parse_status(&from)?,
        to: parse_status(&to)?,
        dispatch: dispatch.map(DispatchId),
        actor: row.get(6).map_err(db_error)?,
        note: row.get(7).map_err(db_error)?,
        at_ms: row.get(8).map_err(db_error)?,
    })
}
