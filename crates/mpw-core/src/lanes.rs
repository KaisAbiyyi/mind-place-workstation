//! Board lane engine (`MPW-WP03`, `docs/design/tasks-and-board.md`).
//!
//! Lanes are computed from the `depends_on` DAG and task status, following the board rules
//! in `AGENTS.md` §4:
//!
//! * **Now**: every task that can be acted on now: it is not done or parked, and every
//!   prerequisite is done. A `blocked` task whose prerequisites are all done counts as ready.
//! * **Up Next**: only `blocked` tasks that are direct successors of at least one task in
//!   Now, where every other prerequisite is already done or in Now.
//! * **Last Done**: the [`LAST_DONE_LIMIT`] most recently completed tasks.
//!
//! Now and Up Next sort by importance (highest first), then oldest creation date. Pages are
//! requested with an offset and limit so the UI can offer "load more".
//!
//! Prerequisites that are not in the input (retired tasks) do not block.

use crate::projection::{attr_f64, attr_str, parse_timestamp, Node};
use std::collections::{BTreeMap, BTreeSet};

/// Board rule: Last Done shows at most this many tasks.
pub const LAST_DONE_LIMIT: usize = 5;
/// Default page size of a lane, as shown on the board.
pub const DEFAULT_PAGE_SIZE: usize = 5;
/// Largest page a caller may request.
pub const MAX_PAGE_SIZE: usize = 100;

/// Task status as stored in the task node's `status` attr.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum TaskStatus {
    Backlog,
    Blocked,
    Ready,
    LocalGate,
    OwnerGate,
    Claimed,
    InProgress,
    Review,
    Done,
}

impl TaskStatus {
    /// Parses `ready`, `in_progress`, `In Progress`, `local-gate`, and the like.
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        Some(match normalized.as_str() {
            "backlog" => Self::Backlog,
            "blocked" => Self::Blocked,
            "ready" => Self::Ready,
            "local_gate" => Self::LocalGate,
            "owner_gate" => Self::OwnerGate,
            "claimed" => Self::Claimed,
            "in_progress" => Self::InProgress,
            "review" => Self::Review,
            "done" => Self::Done,
            _ => return None,
        })
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::Blocked => "blocked",
            Self::Ready => "ready",
            Self::LocalGate => "local_gate",
            Self::OwnerGate => "owner_gate",
            Self::Claimed => "claimed",
            Self::InProgress => "in_progress",
            Self::Review => "review",
            Self::Done => "done",
        }
    }
}

/// A board lane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lane {
    LastDone,
    Now,
    UpNext,
}

/// A task as the lane engine sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskNode {
    pub key: String,
    pub project: String,
    pub title: String,
    pub status: TaskStatus,
    /// Planner importance; higher first. Missing means 0.
    pub importance: f64,
    /// `attrs.created` when it parses, otherwise the creating session's ULID time.
    pub created_at_ms: i64,
    /// `attrs.completed` when it parses, otherwise the time of the creating session.
    pub completed_at_ms: Option<i64>,
    pub created_seq: u64,
    pub updated_seq: u64,
    /// Keys of the tasks this one depends on.
    pub depends_on: Vec<String>,
}

impl TaskNode {
    /// Builds a task from a projected node. Returns `None` when `attrs.status` is missing or
    /// unknown; callers report such tasks as ignored.
    pub fn from_node(node: &Node, depends_on: Vec<String>) -> Option<Self> {
        let status = TaskStatus::parse(attr_str(&node.attrs, "status")?)?;
        let created_at_ms = attr_str(&node.attrs, "created")
            .and_then(parse_timestamp)
            .unwrap_or(node.created_at_ms);
        let completed_at_ms = (status == TaskStatus::Done).then(|| {
            attr_str(&node.attrs, "completed")
                .and_then(parse_timestamp)
                .unwrap_or(node.created_at_ms)
        });
        Some(Self {
            key: node.key.clone(),
            project: node.project.clone(),
            title: node.title.clone(),
            status,
            importance: attr_f64(&node.attrs, "importance").unwrap_or(0.0),
            created_at_ms,
            completed_at_ms,
            created_seq: node.created_seq,
            updated_seq: node.updated_seq,
            depends_on,
        })
    }
}

/// The three ordered lanes. Each holds task keys.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LaneSet {
    pub now: Vec<String>,
    pub up_next: Vec<String>,
    pub last_done: Vec<String>,
}

/// One page of a lane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanePage {
    pub keys: Vec<String>,
    pub total: usize,
    pub offset: usize,
    pub has_more: bool,
}

impl LaneSet {
    /// Returns a page of a lane. `limit` is clamped to `1..=`[`MAX_PAGE_SIZE`].
    pub fn page(&self, lane: Lane, offset: usize, limit: usize) -> LanePage {
        let keys = match lane {
            Lane::Now => &self.now,
            Lane::UpNext => &self.up_next,
            Lane::LastDone => &self.last_done,
        };
        let limit = limit.clamp(1, MAX_PAGE_SIZE);
        let start = offset.min(keys.len());
        let end = start.saturating_add(limit).min(keys.len());
        LanePage {
            keys: keys[start..end].to_vec(),
            total: keys.len(),
            offset: start,
            has_more: end < keys.len(),
        }
    }

    /// Keeps only keys accepted by `keep`, preserving order.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        for lane in [&mut self.now, &mut self.up_next, &mut self.last_done] {
            lane.retain(|key| keep(key));
        }
    }
}

/// Computes the lanes for every task in `tasks`.
pub fn compute(tasks: &[TaskNode]) -> LaneSet {
    let by_key: BTreeMap<&str, &TaskNode> =
        tasks.iter().map(|task| (task.key.as_str(), task)).collect();
    let done: BTreeSet<&str> = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Done)
        .map(|task| task.key.as_str())
        .collect();
    // A prerequisite blocks only while it is a known task that is not done.
    fn unmet_of<'a>(
        task: &'a TaskNode,
        by_key: &BTreeMap<&str, &TaskNode>,
        done: &BTreeSet<&str>,
    ) -> Vec<&'a str> {
        task.depends_on
            .iter()
            .map(String::as_str)
            .filter(|key| by_key.contains_key(key) && !done.contains(key))
            .collect()
    }

    let mut now: Vec<&TaskNode> = tasks
        .iter()
        .filter(|task| actionable(task.status) && unmet_of(task, &by_key, &done).is_empty())
        .collect();
    let now_keys: BTreeSet<&str> = now.iter().map(|task| task.key.as_str()).collect();

    let mut up_next: Vec<&TaskNode> = tasks
        .iter()
        .filter(|task| {
            if task.status != TaskStatus::Blocked || now_keys.contains(task.key.as_str()) {
                return false;
            }
            // Done prerequisites are already filtered out of `pending`.
            let pending = unmet_of(task, &by_key, &done);
            !pending.is_empty() && pending.iter().all(|key| now_keys.contains(key))
        })
        .collect();

    let mut last_done: Vec<&TaskNode> = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Done)
        .collect();

    now.sort_by(|a, b| queue_order(a, b));
    up_next.sort_by(|a, b| queue_order(a, b));
    last_done.sort_by(|a, b| {
        b.completed_at_ms
            .cmp(&a.completed_at_ms)
            .then(b.updated_seq.cmp(&a.updated_seq))
            .then(a.key.cmp(&b.key))
    });
    last_done.truncate(LAST_DONE_LIMIT);

    let keys = |lane: Vec<&TaskNode>| lane.into_iter().map(|task| task.key.clone()).collect();
    LaneSet {
        now: keys(now),
        up_next: keys(up_next),
        last_done: keys(last_done),
    }
}

/// Statuses that can be acted on once prerequisites are done. A `blocked` task whose
/// prerequisites are all done is ready; `backlog` is parked and `done` is finished.
const fn actionable(status: TaskStatus) -> bool {
    !matches!(status, TaskStatus::Backlog | TaskStatus::Done)
}

/// Importance descending, then oldest creation date, then creation order, then key.
fn queue_order(a: &TaskNode, b: &TaskNode) -> std::cmp::Ordering {
    b.importance
        .total_cmp(&a.importance)
        .then(a.created_at_ms.cmp(&b.created_at_ms))
        .then(a.created_seq.cmp(&b.created_seq))
        .then(a.key.cmp(&b.key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(key: &str, status: TaskStatus, depends_on: &[&str]) -> TaskNode {
        TaskNode {
            key: key.into(),
            project: "p".into(),
            title: key.into(),
            status,
            importance: 0.0,
            created_at_ms: 0,
            completed_at_ms: None,
            created_seq: 0,
            updated_seq: 0,
            depends_on: depends_on.iter().map(|key| (*key).into()).collect(),
        }
    }

    #[test]
    fn parses_status_spellings() {
        assert_eq!(
            TaskStatus::parse("In Progress"),
            Some(TaskStatus::InProgress)
        );
        assert_eq!(TaskStatus::parse("local-gate"), Some(TaskStatus::LocalGate));
        assert_eq!(TaskStatus::parse("DONE"), Some(TaskStatus::Done));
        assert_eq!(TaskStatus::parse("finished"), None);
    }

    #[test]
    fn up_next_needs_every_other_prerequisite_done_or_now() {
        let tasks = [
            task("a", TaskStatus::Claimed, &[]),
            task("b", TaskStatus::Blocked, &["a"]),
            task("c", TaskStatus::Blocked, &["a", "b"]),
            task("d", TaskStatus::Blocked, &["c"]),
        ];
        let lanes = compute(&tasks);
        assert_eq!(lanes.now, ["a"]);
        assert_eq!(lanes.up_next, ["b"]);
    }

    #[test]
    fn blocked_task_with_all_prerequisites_done_is_now() {
        let mut finished = task("a", TaskStatus::Done, &[]);
        finished.completed_at_ms = Some(1);
        let lanes = compute(&[finished, task("b", TaskStatus::Blocked, &["a"])]);
        assert_eq!(lanes.now, ["b"]);
        assert!(lanes.up_next.is_empty());
    }

    #[test]
    fn claimed_task_with_open_prerequisite_is_not_now() {
        let lanes = compute(&[
            task("a", TaskStatus::Ready, &[]),
            task("b", TaskStatus::Claimed, &["a"]),
        ]);
        assert_eq!(lanes.now, ["a"]);
        assert!(lanes.up_next.is_empty());
    }

    #[test]
    fn backlog_is_parked() {
        let lanes = compute(&[
            task("a", TaskStatus::Ready, &[]),
            task("b", TaskStatus::Backlog, &["a"]),
            task("c", TaskStatus::Backlog, &[]),
        ]);
        assert_eq!(lanes.now, ["a"]);
        assert!(lanes.up_next.is_empty());
    }

    #[test]
    fn unknown_prerequisite_does_not_block() {
        let lanes = compute(&[task("a", TaskStatus::Ready, &["retired"])]);
        assert_eq!(lanes.now, ["a"]);
    }

    #[test]
    fn orders_by_importance_then_oldest() {
        let mut high = task("high", TaskStatus::Ready, &[]);
        high.importance = 5.0;
        high.created_at_ms = 300;
        let mut old = task("old", TaskStatus::Ready, &[]);
        old.created_at_ms = 100;
        let mut new = task("new", TaskStatus::Ready, &[]);
        new.created_at_ms = 200;
        let lanes = compute(&[new, old, high]);
        assert_eq!(lanes.now, ["high", "old", "new"]);
    }

    #[test]
    fn last_done_keeps_the_five_most_recent() {
        let tasks: Vec<TaskNode> = (0..8)
            .map(|index| {
                let mut done = task(&format!("t{index}"), TaskStatus::Done, &[]);
                done.completed_at_ms = Some(index);
                done
            })
            .collect();
        let lanes = compute(&tasks);
        assert_eq!(lanes.last_done, ["t7", "t6", "t5", "t4", "t3"]);
    }

    #[test]
    fn pages_with_load_more() {
        let lanes = LaneSet {
            now: (0..7).map(|index| format!("t{index}")).collect(),
            ..LaneSet::default()
        };
        let first = lanes.page(Lane::Now, 0, DEFAULT_PAGE_SIZE);
        assert_eq!(first.keys.len(), 5);
        assert!(first.has_more);
        assert_eq!(first.total, 7);
        let second = lanes.page(Lane::Now, 5, DEFAULT_PAGE_SIZE);
        assert_eq!(second.keys, ["t5", "t6"]);
        assert!(!second.has_more);
        let past_end = lanes.page(Lane::Now, 50, 5);
        assert!(past_end.keys.is_empty());
        assert_eq!(past_end.offset, 7);
        assert_eq!(lanes.page(Lane::Now, 0, 0).keys.len(), 1);
    }
}
