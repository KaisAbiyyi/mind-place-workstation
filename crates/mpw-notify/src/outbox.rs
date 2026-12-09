//! The outbox: what was noticed, what was sent where, and what still has to be.
//!
//! Notifications are delivered at least once. An event gets one row per adapter, keyed by the
//! event id, so noticing the same event again (after a restart, or a CI check seen red twice)
//! does not queue it twice, and one adapter failing never holds back the other. A failed send
//! is retried with growing waits; after [`MAX_ATTEMPTS`], or at once for an error that retrying
//! cannot fix, the row is `dead` and stays for people to read in `mpw notify status`.
//!
//! Only the event, the one-word detail and the task id are stored, the same as is sent.

use mpw_core::claims::{Clock, SystemClock};
use mpw_core::notify::{Detail, EventKind, Notification};
use mpw_core::{MpwError, Result};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SCHEMA_VERSION: i32 = 1;
const OUTBOX_FILE: &str = ".mindplace/runtime/notify.sqlite3";
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);
/// Attempts before a notification is given up on.
pub const MAX_ATTEMPTS: u32 = 8;
const FIRST_WAIT_MS: i64 = 30_000;
const MAX_WAIT_MS: i64 = 60 * 60 * 1000;
const MAX_ERROR_CHARS: usize = 200;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
    name  TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS deliveries (
    event_id        TEXT NOT NULL,
    adapter         TEXT NOT NULL,
    event           TEXT NOT NULL,
    detail          TEXT NOT NULL,
    task            TEXT NOT NULL,
    created_ms      INTEGER NOT NULL,
    state           TEXT NOT NULL,
    attempts        INTEGER NOT NULL,
    next_attempt_ms INTEGER NOT NULL,
    sent_ms         INTEGER,
    last_error      TEXT,
    PRIMARY KEY (event_id, adapter)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS deliveries_due ON deliveries (state, next_attempt_ms);
";

fn db_error(err: rusqlite::Error) -> MpwError {
    MpwError::Unavailable(format!("notify sqlite: {err}"))
}

/// A notification noticed by the collector, with the id that makes it count once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Noticed {
    pub id: String,
    pub notification: Notification,
}

/// One notification waiting to go to one adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Due {
    pub event_id: String,
    pub adapter: String,
    pub notification: Notification,
    pub attempts: u32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Counts {
    pub pending: usize,
    pub sent: usize,
    pub dead: usize,
    /// Noticed on the first run and deliberately not sent.
    pub skipped: usize,
}

/// A delivery that failed, for `mpw notify status`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Failure {
    pub event_id: String,
    pub adapter: String,
    pub state: String,
    pub attempts: u32,
    pub error: String,
}

pub struct Outbox {
    conn: Connection,
    clock: Box<dyn Clock>,
}

/// The wait before attempt number `attempts + 1`.
pub fn backoff_ms(attempts: u32) -> i64 {
    FIRST_WAIT_MS
        .saturating_mul(1i64 << attempts.min(20))
        .min(MAX_WAIT_MS)
}

impl Outbox {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_clock(path, Box::new(SystemClock))
    }

    pub fn open_with_clock(path: &Path, clock: Box<dyn Clock>) -> Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| MpwError::Unavailable(format!("{parent:?}: {err}")))?;
        }
        let mut conn = Connection::open(path).map_err(db_error)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(db_error)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let version: i32 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_error)?;
        if version != 0 && version != SCHEMA_VERSION {
            return Err(MpwError::ContractViolation(format!(
                "notify schema version {version} is not {SCHEMA_VERSION}"
            )));
        }
        tx.execute_batch(SCHEMA).map_err(db_error)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(Self { conn, clock })
    }

    /// `.mindplace/runtime/notify.sqlite3` of a project root.
    pub fn open_project(root: &Path) -> Result<Self> {
        Self::open(&Self::project_path(root))
    }

    pub fn project_path(root: &Path) -> PathBuf {
        root.join(OUTBOX_FILE)
    }

    /// A stored position (`events`, `questions`), or `None` before the first run.
    pub fn cursor(&self, name: &str) -> Result<Option<u64>> {
        let value: Option<String> = self
            .conn
            .query_row("SELECT value FROM meta WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .map(Some)
            .or_else(|err| match err {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })
            .map_err(db_error)?;
        Ok(value.and_then(|text| text.parse().ok()))
    }

    /// Queues `noticed` for every adapter and moves the cursors, in one transaction. A cursor
    /// only ever moves forward. Returns how many deliveries were new.
    pub fn enqueue(
        &mut self,
        noticed: &[Noticed],
        adapters: &[&str],
        cursors: &[(&str, u64)],
    ) -> Result<usize> {
        let now = self.clock.now_ms();
        let tx = self.conn.transaction().map_err(db_error)?;
        let mut added = 0;
        for item in noticed {
            for adapter in adapters {
                added += tx
                    .execute(
                        "INSERT OR IGNORE INTO deliveries
                             (event_id, adapter, event, detail, task, created_ms, state,
                              attempts, next_attempt_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', 0, ?6)",
                        params![
                            item.id,
                            adapter,
                            item.notification.event().as_str(),
                            item.notification.detail().as_str(),
                            item.notification.task(),
                            now
                        ],
                    )
                    .map_err(db_error)?;
            }
        }
        for (name, value) in cursors {
            tx.execute(
                "INSERT INTO meta (name, value) VALUES (?1, ?2)
                 ON CONFLICT (name) DO UPDATE SET value = MAX(CAST(value AS INTEGER), CAST(excluded.value AS INTEGER))",
                params![name, value.to_string()],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        Ok(added)
    }

    /// Records `noticed` as already known without sending it: state that was true before the
    /// notifier first ran is not news.
    pub fn baseline(&mut self, noticed: &[Noticed], adapters: &[&str]) -> Result<()> {
        let now = self.clock.now_ms();
        let tx = self.conn.transaction().map_err(db_error)?;
        for item in noticed {
            for adapter in adapters {
                tx.execute(
                    "INSERT OR IGNORE INTO deliveries
                         (event_id, adapter, event, detail, task, created_ms, state,
                          attempts, next_attempt_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'skipped', 0, ?6)",
                    params![
                        item.id,
                        adapter,
                        item.notification.event().as_str(),
                        item.notification.detail().as_str(),
                        item.notification.task(),
                        now
                    ],
                )
                .map_err(db_error)?;
            }
        }
        tx.commit().map_err(db_error)
    }

    /// Pending deliveries whose time has come, oldest first, at most `limit`.
    pub fn due(&self, limit: usize) -> Result<Vec<Due>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT event_id, adapter, event, detail, task, attempts FROM deliveries
                 WHERE state = 'pending' AND next_attempt_ms <= ?1
                 ORDER BY created_ms, event_id, adapter LIMIT ?2",
            )
            .map_err(db_error)?;
        let rows = statement
            .query_map(params![self.clock.now_ms(), limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(db_error)?;
        let mut due = Vec::new();
        for row in rows {
            let (event_id, adapter, event, detail, task, attempts) = row.map_err(db_error)?;
            let (Some(event), Some(detail)) = (EventKind::parse(&event), Detail::parse(&detail))
            else {
                return Err(MpwError::ContractViolation(
                    "corrupt notify outbox: unknown event".into(),
                ));
            };
            due.push(Due {
                event_id,
                adapter,
                notification: Notification::new(event, detail, &task)?,
                attempts: attempts as u32,
            });
        }
        Ok(due)
    }

    pub fn mark_sent(&mut self, event_id: &str, adapter: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE deliveries SET state = 'sent', sent_ms = ?3, attempts = attempts + 1,
                        last_error = NULL
                 WHERE event_id = ?1 AND adapter = ?2",
                params![event_id, adapter, self.clock.now_ms()],
            )
            .map_err(db_error)?;
        Ok(())
    }

    /// Records a failed attempt. `permanent` (or the attempt limit) makes the row `dead`;
    /// otherwise it is tried again after a growing wait. Returns whether it is now dead.
    pub fn mark_failed(
        &mut self,
        event_id: &str,
        adapter: &str,
        error: &str,
        permanent: bool,
    ) -> Result<bool> {
        let now = self.clock.now_ms();
        let attempts: i64 = self
            .conn
            .query_row(
                "SELECT attempts FROM deliveries WHERE event_id = ?1 AND adapter = ?2",
                params![event_id, adapter],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        let attempts = attempts as u32 + 1;
        let dead = permanent || attempts >= MAX_ATTEMPTS;
        let error: String = error
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_ERROR_CHARS)
            .collect();
        self.conn
            .execute(
                "UPDATE deliveries SET state = ?3, attempts = ?4, next_attempt_ms = ?5, last_error = ?6
                 WHERE event_id = ?1 AND adapter = ?2",
                params![
                    event_id,
                    adapter,
                    if dead { "dead" } else { "pending" },
                    attempts,
                    now + backoff_ms(attempts - 1),
                    error
                ],
            )
            .map_err(db_error)?;
        Ok(dead)
    }

    pub fn counts(&self) -> Result<Counts> {
        let mut counts = Counts::default();
        let mut statement = self
            .conn
            .prepare("SELECT state, COUNT(*) FROM deliveries GROUP BY state")
            .map_err(db_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
            })
            .map_err(db_error)?;
        for row in rows {
            let (state, count) = row.map_err(db_error)?;
            match state.as_str() {
                "pending" => counts.pending = count,
                "sent" => counts.sent = count,
                "skipped" => counts.skipped = count,
                _ => counts.dead += count,
            }
        }
        Ok(counts)
    }

    /// Deliveries that failed at least once and are not sent, newest first.
    pub fn failures(&self, limit: usize) -> Result<Vec<Failure>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT event_id, adapter, state, attempts, COALESCE(last_error, '') FROM deliveries
                 WHERE last_error IS NOT NULL AND state != 'sent'
                 ORDER BY created_ms DESC, event_id LIMIT ?1",
            )
            .map_err(db_error)?;
        let rows = statement
            .query_map([limit as i64], |row| {
                Ok(Failure {
                    event_id: row.get(0)?,
                    adapter: row.get(1)?,
                    state: row.get(2)?,
                    attempts: row.get::<_, i64>(3)? as u32,
                    error: row.get(4)?,
                })
            })
            .map_err(db_error)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(db_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_and_stop_growing() {
        assert_eq!(backoff_ms(0), 30_000);
        assert_eq!(backoff_ms(1), 60_000);
        assert_eq!(backoff_ms(2), 120_000);
        assert_eq!(backoff_ms(30), MAX_WAIT_MS);
        assert!(backoff_ms(MAX_ATTEMPTS) <= MAX_WAIT_MS);
    }
}
