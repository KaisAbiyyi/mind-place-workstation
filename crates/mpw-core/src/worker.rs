//! Worker contract (`MPW-WP06`, `docs/design/runners-and-sessions.md`).
//!
//! What an agent reports while it holds a task: checkpoints, done, questions and rule
//! proposals. Every report names the task and the dispatch id and is fenced like any other
//! claim write. All of it is volatile and lives in the claim database.
//!
//! * **Done exactly once:** [`ClaimStore::report_done`] moves the task to `review` in one
//!   transaction. A second report is refused until a reviewer asks for rework.
//! * **Questions** go to a local inbox that a person answers; nothing waits on a TUI prompt.
//! * **Rule proposals** are not rules. They never enter the op log or the effective
//!   ruleset; a maintainer decides what becomes a rule.
//! * Any report is a sign of life and renews the lease, when the status holds one.

use crate::claims::{
    advance, check_text, db_error, immediate, renew_lease, ClaimStore, DispatchId, TaskState,
    MAX_NOTE_BYTES, MAX_OWNER_BYTES,
};
use crate::lanes::TaskStatus;
use crate::status::{holds_lease, Transition};
use crate::{MpwError, Result};
use rusqlite::{params, OptionalExtension, Row};
use std::collections::BTreeMap;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS checkpoints (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    task        TEXT NOT NULL,
    dispatch_id TEXT NOT NULL,
    note        TEXT NOT NULL,
    at_ms       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS checkpoints_by_task ON checkpoints (task, seq);
CREATE TABLE IF NOT EXISTS questions (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    task           TEXT NOT NULL,
    dispatch_id    TEXT NOT NULL,
    asked_by       TEXT NOT NULL,
    question       TEXT NOT NULL,
    asked_at_ms    INTEGER NOT NULL,
    answer         TEXT,
    answered_by    TEXT,
    answered_at_ms INTEGER
);
CREATE INDEX IF NOT EXISTS questions_by_task ON questions (task, id);
CREATE TABLE IF NOT EXISTS rule_proposals (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    task           TEXT NOT NULL,
    dispatch_id    TEXT NOT NULL,
    proposed_by    TEXT NOT NULL,
    clause         TEXT,
    rule           TEXT NOT NULL,
    reason         TEXT NOT NULL,
    ruleset_hash   TEXT NOT NULL,
    proposed_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS rule_proposals_by_task ON rule_proposals (task, id);
";

const MAX_CLAUSE_BYTES: usize = 64;

/// A progress note from the worker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checkpoint {
    pub seq: u64,
    pub task: String,
    pub note: String,
    pub at_ms: i64,
}

/// A question from a worker, with its answer once a person gives one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Question {
    pub id: u64,
    pub task: String,
    pub asked_by: String,
    pub question: String,
    pub asked_at_ms: i64,
    pub answer: Option<Answer>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answer {
    pub text: String,
    pub answered_by: String,
    pub answered_at_ms: i64,
}

/// A rule a worker suggests. It has no effect until a maintainer writes a rule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuleProposal {
    pub id: u64,
    pub task: String,
    pub proposed_by: String,
    /// The clause it would amend, when it is not a new clause.
    pub clause: Option<String>,
    pub rule: String,
    pub reason: String,
    /// The ruleset pinned by the proposing dispatch.
    pub ruleset_hash: String,
    pub proposed_at_ms: i64,
}

impl ClaimStore {
    /// Saves a progress note. The first one moves a `claimed` task to `in_progress`.
    pub fn checkpoint(
        &mut self,
        task: &str,
        dispatch: &DispatchId,
        note: &str,
    ) -> Result<TaskState> {
        check_text("note", note, MAX_NOTE_BYTES)?;
        self.held_call(
            task,
            dispatch,
            |state| {
                if holds_lease(state.status) {
                    Ok(())
                } else {
                    Err(MpwError::IllegalTransition(format!(
                        "{task} takes no checkpoint while {}",
                        state.status.as_str()
                    )))
                }
            },
            |conn, mut state, held, now| {
                if state.status == TaskStatus::Claimed {
                    state = advance(conn, state, held, Transition::Start, &held.owner, None, now)?;
                } else {
                    renew_lease(conn, &mut state, held, now)?;
                }
                conn.execute(
                    "INSERT INTO checkpoints (task, dispatch_id, note, at_ms)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![task, held.dispatch.as_str(), note, now],
                )
                .map_err(db_error)?;
                Ok(state)
            },
        )
    }

    /// The worker reports its work done: the task moves to `review`, starting it first
    /// when it was only `claimed`. Accepted once per round of work.
    pub fn report_done(
        &mut self,
        task: &str,
        dispatch: &DispatchId,
        summary: &str,
    ) -> Result<TaskState> {
        check_text("summary", summary, MAX_NOTE_BYTES)?;
        self.held_call(
            task,
            dispatch,
            |state| {
                if state.status == TaskStatus::Review {
                    Err(MpwError::IllegalTransition(format!(
                        "done was already reported for {task}"
                    )))
                } else {
                    Ok(())
                }
            },
            |conn, mut state, held, now| {
                if state.status == TaskStatus::Claimed {
                    state = advance(conn, state, held, Transition::Start, &held.owner, None, now)?;
                }
                advance(
                    conn,
                    state,
                    held,
                    Transition::SubmitForReview,
                    &held.owner,
                    Some(summary),
                    now,
                )
            },
        )
    }

    /// Records a question for a person. Returns its id. The task status does not change.
    pub fn ask(&mut self, task: &str, dispatch: &DispatchId, question: &str) -> Result<u64> {
        check_text("question", question, MAX_NOTE_BYTES)?;
        self.held_call(
            task,
            dispatch,
            |_| Ok(()),
            |conn, mut state, held, now| {
                renew_lease(conn, &mut state, held, now)?;
                conn.execute(
                    "INSERT INTO questions (task, dispatch_id, asked_by, question, asked_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![task, held.dispatch.as_str(), held.owner, question, now],
                )
                .map_err(db_error)?;
                Ok(conn.last_insert_rowid() as u64)
            },
        )
    }

    /// Answers a question, once. This is an operator action and needs no dispatch.
    pub fn answer(&mut self, question: u64, answered_by: &str, text: &str) -> Result<Question> {
        check_text("answered_by", answered_by, MAX_OWNER_BYTES)?;
        check_text("answer", text, MAX_NOTE_BYTES)?;
        let missing = || MpwError::InvalidInput(format!("no question {question}"));
        let id = i64::try_from(question).map_err(|_| missing())?;
        let tx = immediate(&mut self.conn)?;
        let now = self.clock.now_ms();
        let changed = tx
            .execute(
                "UPDATE questions SET answer = ?2, answered_by = ?3, answered_at_ms = ?4
                 WHERE id = ?1 AND answer IS NULL",
                params![id, text, answered_by, now],
            )
            .map_err(db_error)?;
        let stored = tx
            .query_row(
                &format!("SELECT {QUESTION_COLUMNS} FROM questions WHERE id = ?1"),
                [id],
                question_from_row,
            )
            .optional()
            .map_err(db_error)?
            .ok_or_else(missing)?;
        if changed == 0 {
            return Err(MpwError::IllegalTransition(format!(
                "question {question} was already answered"
            )));
        }
        tx.commit().map_err(db_error)?;
        Ok(stored)
    }

    /// Records a rule proposal for a maintainer to review. Returns its id.
    pub fn propose_rule(
        &mut self,
        task: &str,
        dispatch: &DispatchId,
        clause: Option<&str>,
        rule: &str,
        reason: &str,
    ) -> Result<u64> {
        if let Some(clause) = clause {
            check_text("clause", clause, MAX_CLAUSE_BYTES)?;
        }
        check_text("rule", rule, MAX_NOTE_BYTES)?;
        check_text("reason", reason, MAX_NOTE_BYTES)?;
        self.held_call(
            task,
            dispatch,
            |_| Ok(()),
            |conn, mut state, held, now| {
                renew_lease(conn, &mut state, held, now)?;
                conn.execute(
                    "INSERT INTO rule_proposals
                         (task, dispatch_id, proposed_by, clause, rule, reason, ruleset_hash,
                          proposed_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        task,
                        held.dispatch.as_str(),
                        held.owner,
                        clause,
                        rule,
                        reason,
                        held.ruleset_hash,
                        now
                    ],
                )
                .map_err(db_error)?;
                Ok(conn.last_insert_rowid() as u64)
            },
        )
    }

    /// The checkpoints of a task, oldest first.
    pub fn checkpoints(&self, task: &str) -> Result<Vec<Checkpoint>> {
        let mut statement = self
            .conn
            .prepare("SELECT seq, task, note, at_ms FROM checkpoints WHERE task = ?1 ORDER BY seq")
            .map_err(db_error)?;
        let rows = statement
            .query_map([task], |row| {
                Ok(Checkpoint {
                    seq: row.get::<_, i64>(0)? as u64,
                    task: row.get(1)?,
                    note: row.get(2)?,
                    at_ms: row.get(3)?,
                })
            })
            .map_err(db_error)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(db_error)
    }

    /// The questions of a task, oldest first.
    pub fn questions(&self, task: &str) -> Result<Vec<Question>> {
        let mut statement = self
            .conn
            .prepare(&format!(
                "SELECT {QUESTION_COLUMNS} FROM questions WHERE task = ?1 ORDER BY id"
            ))
            .map_err(db_error)?;
        let rows = statement
            .query_map([task], question_from_row)
            .map_err(db_error)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(db_error)
    }

    /// Questions after `after_id`, oldest first, at most `limit`.
    pub fn questions_after(&self, after_id: u64, limit: usize) -> Result<Vec<Question>> {
        let mut statement = self
            .conn
            .prepare(&format!(
                "SELECT {QUESTION_COLUMNS} FROM questions WHERE id > ?1 ORDER BY id LIMIT ?2"
            ))
            .map_err(db_error)?;
        let rows = statement
            .query_map(params![after_id as i64, limit as i64], question_from_row)
            .map_err(db_error)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(db_error)
    }

    /// The id of the newest question, or 0 when there is none.
    pub fn last_question_id(&self) -> Result<u64> {
        let id: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM questions", [], |row| {
                row.get(0)
            })
            .map_err(db_error)?;
        Ok(id as u64)
    }

    /// The number of unanswered questions of every task that has any.
    pub fn open_question_counts(&self) -> Result<BTreeMap<String, usize>> {
        let mut statement = self
            .conn
            .prepare("SELECT task, COUNT(*) FROM questions WHERE answer IS NULL GROUP BY task")
            .map_err(db_error)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as usize)))
            .map_err(db_error)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(db_error)
    }

    /// Rule proposals of one task, or of all tasks, oldest first.
    pub fn rule_proposals(&self, task: Option<&str>) -> Result<Vec<RuleProposal>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, task, proposed_by, clause, rule, reason, ruleset_hash, proposed_at_ms
                 FROM rule_proposals WHERE ?1 IS NULL OR task = ?1 ORDER BY id",
            )
            .map_err(db_error)?;
        let rows = statement
            .query_map([task], |row| {
                Ok(RuleProposal {
                    id: row.get::<_, i64>(0)? as u64,
                    task: row.get(1)?,
                    proposed_by: row.get(2)?,
                    clause: row.get(3)?,
                    rule: row.get(4)?,
                    reason: row.get(5)?,
                    ruleset_hash: row.get(6)?,
                    proposed_at_ms: row.get(7)?,
                })
            })
            .map_err(db_error)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(db_error)
    }
}

const QUESTION_COLUMNS: &str =
    "id, task, asked_by, question, asked_at_ms, answer, answered_by, answered_at_ms";

fn question_from_row(row: &Row<'_>) -> rusqlite::Result<Question> {
    let answer = match row.get::<_, Option<String>>(5)? {
        Some(text) => Some(Answer {
            text,
            answered_by: row.get(6)?,
            answered_at_ms: row.get(7)?,
        }),
        None => None,
    };
    Ok(Question {
        id: row.get::<_, i64>(0)? as u64,
        task: row.get(1)?,
        asked_by: row.get(2)?,
        question: row.get(3)?,
        asked_at_ms: row.get(4)?,
        answer,
    })
}
