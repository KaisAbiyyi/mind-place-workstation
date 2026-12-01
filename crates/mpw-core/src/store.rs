//! SQLite index of the op log (`MPW-WP03`).
//!
//! The index is a cache, never authority: [`SqliteStore::rebuild`] drops its rows and
//! re-projects the whole op log in one transaction, so a rebuild always yields the same
//! state ([`SqliteStore::state_digest`] proves it). The default file lives under
//! `.mindplace/index/`, which Git ignores.

use crate::lanes::{self, Lane, LanePage, LaneSet, TaskNode};
use crate::op_log::{self, LoggedRecord};
use crate::projection::{self, Conflict, Edge, Node, Projection};
use crate::record::{Attrs, NodeKind, Relation};
use crate::ruleset::{self, ChainEntry, EffectiveRuleset};
use crate::{MpwError, PortHealth, PortKind, Result, Store};
use rusqlite::{params, Connection, Row};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SCHEMA_VERSION: i32 = 1;
const INDEX_FILE: &str = ".mindplace/index/mpw.sqlite3";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects (
    id   TEXT PRIMARY KEY,
    name TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS nodes (
    key           TEXT PRIMARY KEY,
    project       TEXT NOT NULL,
    kind          TEXT NOT NULL,
    title         TEXT NOT NULL,
    summary       TEXT NOT NULL,
    body          TEXT,
    attrs         TEXT NOT NULL,
    aliases       TEXT NOT NULL,
    confidence    REAL,
    rev           INTEGER NOT NULL,
    retired       INTEGER NOT NULL,
    retire_reason TEXT,
    created_seq   INTEGER NOT NULL,
    updated_seq   INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS nodes_by_project_kind ON nodes (project, kind);
CREATE TABLE IF NOT EXISTS edges (
    from_key TEXT NOT NULL,
    rel      TEXT NOT NULL,
    to_key   TEXT NOT NULL,
    PRIMARY KEY (from_key, rel, to_key)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS edges_by_target ON edges (to_key, rel);
CREATE TABLE IF NOT EXISTS conflicts (
    seq         INTEGER PRIMARY KEY,
    session     TEXT NOT NULL,
    line        INTEGER NOT NULL,
    key         TEXT NOT NULL,
    op          TEXT NOT NULL,
    base_rev    INTEGER NOT NULL,
    current_rev INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (
    name  TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
";

/// Tables in digest order, each with its columns and sort key.
const DIGEST_TABLES: &[(&str, &str, &str)] = &[
    ("meta", "name, value", "name"),
    ("projects", "id, name", "id"),
    (
        "nodes",
        "key, project, kind, title, summary, body, attrs, aliases, confidence, rev, retired, \
         retire_reason, created_seq, updated_seq, created_at_ms",
        "key",
    ),
    ("edges", "from_key, rel, to_key", "from_key, rel, to_key"),
    (
        "conflicts",
        "seq, session, line, key, op, base_rev, current_rev",
        "seq",
    ),
];

/// Counts of what a rebuild projected.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebuildReport {
    pub records: usize,
    pub projects: usize,
    pub nodes: usize,
    pub edges: usize,
    pub conflicts: usize,
    /// Digest of the resulting state; equal logs always give equal digests.
    pub digest: String,
}

/// A project known to the index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub tasks: usize,
    pub rules: usize,
}

/// A task shown on a board lane.
#[derive(Clone, Debug, PartialEq)]
pub struct LaneTask {
    pub key: String,
    pub title: String,
    pub status: lanes::TaskStatus,
    pub importance: f64,
    pub depends_on: Vec<String>,
}

/// One page of a lane with the tasks resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct LaneView {
    pub tasks: Vec<LaneTask>,
    pub total: usize,
    pub offset: usize,
    pub has_more: bool,
}

/// SQLite-backed adapter for the [`Store`] port.
pub struct SqliteStore {
    conn: Connection,
}

fn db_error(err: rusqlite::Error) -> MpwError {
    MpwError::Unavailable(format!("sqlite: {err}"))
}

impl SqliteStore {
    /// Opens (creating when needed) an index file. Parent directories are created.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| MpwError::Unavailable(format!("{parent:?}: {err}")))?;
        }
        Self::init(Connection::open(path).map_err(db_error)?)
    }

    /// Opens the default index of a project root: `.mindplace/index/mpw.sqlite3`.
    pub fn open_project(root: &Path) -> Result<Self> {
        Self::open(&Self::project_index_path(root))
    }

    /// Path of the default index of a project root.
    pub fn project_index_path(root: &Path) -> PathBuf {
        root.join(INDEX_FILE)
    }

    /// Opens a throwaway in-memory index.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().map_err(db_error)?)
    }

    fn init(conn: Connection) -> Result<Self> {
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_error)?;
        if version != 0 && version != SCHEMA_VERSION {
            return Err(MpwError::ContractViolation(format!(
                "index schema version {version} is not {SCHEMA_VERSION}; delete the index and rebuild it"
            )));
        }
        conn.execute_batch(SCHEMA).map_err(db_error)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(db_error)?;
        Ok(Self { conn })
    }

    /// Rebuilds the index from every session log under `root`.
    pub fn rebuild(&mut self, root: &Path) -> Result<RebuildReport> {
        self.rebuild_from_records(&op_log::read_records(root)?)
    }

    /// Rebuilds the index from records in canonical order. Atomic: on error the previous
    /// state is kept.
    pub fn rebuild_from_records(&mut self, records: &[LoggedRecord]) -> Result<RebuildReport> {
        let projection = projection::project(records)?;
        let tx = self.conn.transaction().map_err(db_error)?;
        for table in ["meta", "projects", "nodes", "edges", "conflicts"] {
            tx.execute(&format!("DELETE FROM {table}"), [])
                .map_err(db_error)?;
        }
        let projects = project_names(&projection);
        write_projection(&tx, &projection, &projects).map_err(db_error)?;
        tx.execute(
            "INSERT INTO meta (name, value) VALUES ('schema_version', ?1), ('records', ?2)",
            params![
                SCHEMA_VERSION.to_string(),
                projection.record_count.to_string()
            ],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(RebuildReport {
            records: projection.record_count,
            projects: projects.len(),
            nodes: projection.nodes.len(),
            edges: projection.edges.len(),
            conflicts: projection.conflicts.len(),
            digest: self.state_digest()?,
        })
    }

    /// SHA-256 over every row of every table in a fixed order. Two indexes with the same
    /// digest hold identical state.
    pub fn state_digest(&self) -> Result<String> {
        let mut hasher = Sha256::new();
        for (table, columns, order) in DIGEST_TABLES {
            hasher.update(table.as_bytes());
            let sql = format!("SELECT {columns} FROM {table} ORDER BY {order}");
            let mut statement = self.conn.prepare(&sql).map_err(db_error)?;
            let width = statement.column_count();
            let mut rows = statement.query([]).map_err(db_error)?;
            while let Some(row) = rows.next().map_err(db_error)? {
                for column in 0..width {
                    let value: rusqlite::types::Value = row.get(column).map_err(db_error)?;
                    let text = format!("{value:?}");
                    hasher.update((text.len() as u64).to_le_bytes());
                    hasher.update(text.as_bytes());
                }
            }
        }
        Ok(format!("sha256:{:x}", hasher.finalize()))
    }

    /// Lists projects with their live task and rule counts.
    pub fn projects(&self) -> Result<Vec<ProjectSummary>> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT p.id, p.name,
                    (SELECT COUNT(*) FROM nodes n WHERE n.project = p.id AND n.kind = 'task' AND n.retired = 0),
                    (SELECT COUNT(*) FROM nodes n WHERE n.project = p.id AND n.kind = 'rule' AND n.retired = 0)
                 FROM projects p ORDER BY p.id",
            )
            .map_err(db_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok(ProjectSummary {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    tasks: row.get::<_, i64>(2)? as usize,
                    rules: row.get::<_, i64>(3)? as usize,
                })
            })
            .map_err(db_error)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(db_error)
    }

    /// Returns one node, retired or not.
    pub fn node(&self, key: &str) -> Result<Option<Node>> {
        let mut statement = self
            .conn
            .prepare(&format!("SELECT {NODE_COLUMNS} FROM nodes WHERE key = ?1"))
            .map_err(db_error)?;
        let mut rows = statement.query([key]).map_err(db_error)?;
        match rows.next().map_err(db_error)? {
            Some(row) => Ok(Some(node_from_row(row)?)),
            None => Ok(None),
        }
    }

    /// Returns the nodes of a project, optionally of one kind, ordered by key.
    pub fn nodes(&self, project: &str, kind: Option<NodeKind>) -> Result<Vec<Node>> {
        let mut statement = self
            .conn
            .prepare(&format!(
                "SELECT {NODE_COLUMNS} FROM nodes
                 WHERE project = ?1 AND (?2 IS NULL OR kind = ?2) ORDER BY key"
            ))
            .map_err(db_error)?;
        let mut rows = statement
            .query(params![project, kind.map(NodeKind::as_str)])
            .map_err(db_error)?;
        let mut nodes = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            nodes.push(node_from_row(row)?);
        }
        Ok(nodes)
    }

    /// Returns every edge, ordered by `(from, rel, to)`.
    pub fn edges(&self) -> Result<Vec<Edge>> {
        let mut statement = self
            .conn
            .prepare("SELECT from_key, rel, to_key FROM edges ORDER BY from_key, rel, to_key")
            .map_err(db_error)?;
        let mut rows = statement.query([]).map_err(db_error)?;
        let mut edges = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            let rel: String = row.get(1).map_err(db_error)?;
            edges.push(Edge {
                from: row.get(0).map_err(db_error)?,
                rel: Relation::parse(&rel).ok_or_else(|| {
                    MpwError::ContractViolation(format!("unknown relation {rel}"))
                })?,
                to: row.get(2).map_err(db_error)?,
            });
        }
        Ok(edges)
    }

    /// Writes that were rejected because their `base_rev` was stale, in log order.
    pub fn conflicts(&self) -> Result<Vec<Conflict>> {
        let mut statement = self
            .conn
            .prepare("SELECT seq, session, line, key, op, base_rev, current_rev FROM conflicts ORDER BY seq")
            .map_err(db_error)?;
        let mut rows = statement.query([]).map_err(db_error)?;
        let mut conflicts = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            let op: String = row.get(4).map_err(db_error)?;
            conflicts.push(Conflict {
                seq: row.get::<_, i64>(0).map_err(db_error)? as u64,
                session: row.get(1).map_err(db_error)?,
                line: row.get::<_, i64>(2).map_err(db_error)? as usize,
                key: row.get(3).map_err(db_error)?,
                op: match op.as_str() {
                    "upsert" => "upsert",
                    "supersede" => "supersede",
                    "patch" => "patch",
                    _ => "retire",
                },
                base_rev: row.get::<_, i64>(5).map_err(db_error)? as u64,
                current_rev: row.get::<_, i64>(6).map_err(db_error)? as u64,
            });
        }
        Ok(conflicts)
    }

    /// Compiles the effective ruleset of a project, with the rules of `task` when given.
    pub fn effective_ruleset(&self, project: &str, task: Option<&str>) -> Result<EffectiveRuleset> {
        if let Some(task) = task {
            match self.node(task)? {
                Some(node) if node.kind == NodeKind::Task && node.project == project => {}
                _ => {
                    return Err(MpwError::InvalidInput(format!(
                        "{task:?} is not a task of project {project:?}"
                    )))
                }
            }
        }
        let rules = self.nodes(project, Some(NodeKind::Rule))?;
        Ok(ruleset::effective_ruleset(
            project,
            task,
            &rules,
            &self.edges()?,
        ))
    }

    /// The rule chain of a project (and task), newest created first.
    pub fn rule_chain(&self, project: &str, task: Option<&str>) -> Result<Vec<ChainEntry>> {
        let rules = self.nodes(project, Some(NodeKind::Rule))?;
        Ok(ruleset::rule_chain(project, task, &rules, &self.edges()?))
    }

    /// Computes the lanes of a project from the `depends_on` DAG.
    ///
    /// Tasks of all projects take part in the computation, so a prerequisite in another
    /// project is respected; only the result is filtered to `project`. Returns the lanes and
    /// the keys of tasks ignored for lacking a valid `status` attr.
    pub fn lanes(&self, project: &str) -> Result<(LaneSet, Vec<String>)> {
        let (tasks, ignored) = self.board_tasks()?;
        Ok(project_lanes(
            project,
            &tasks,
            lanes::compute(&tasks),
            ignored,
        ))
    }

    /// Runs several reads against one snapshot of the index.
    pub(crate) fn snapshot<T>(&self, read: impl FnOnce() -> Result<T>) -> Result<T> {
        let tx = self.conn.unchecked_transaction().map_err(db_error)?;
        let value = read()?;
        tx.commit().map_err(db_error)?;
        Ok(value)
    }

    /// One page of one lane, with task details. Use `offset` for "load more".
    pub fn lane_page(
        &self,
        project: &str,
        lane: Lane,
        offset: usize,
        limit: usize,
    ) -> Result<LaneView> {
        let (lanes, _) = self.lanes(project)?;
        let LanePage {
            keys,
            total,
            offset,
            has_more,
        } = lanes.page(lane, offset, limit);
        let (tasks, _) = self.board_tasks()?;
        let by_key: BTreeMap<&str, &TaskNode> =
            tasks.iter().map(|task| (task.key.as_str(), task)).collect();
        let tasks = keys
            .iter()
            .filter_map(|key| by_key.get(key.as_str()))
            .map(|task| LaneTask {
                key: task.key.clone(),
                title: task.title.clone(),
                status: task.status,
                importance: task.importance,
                depends_on: task.depends_on.clone(),
            })
            .collect();
        Ok(LaneView {
            tasks,
            total,
            offset,
            has_more,
        })
    }

    /// All live tasks with their prerequisites, plus keys ignored for a missing status.
    pub(crate) fn board_tasks(&self) -> Result<(Vec<TaskNode>, Vec<String>)> {
        let mut statement = self
            .conn
            .prepare(&format!(
                "SELECT {NODE_COLUMNS} FROM nodes WHERE kind = 'task' AND retired = 0 ORDER BY key"
            ))
            .map_err(db_error)?;
        let mut rows = statement.query([]).map_err(db_error)?;
        let mut nodes = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            nodes.push(node_from_row(row)?);
        }
        let mut prerequisites: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for edge in self.edges()? {
            if edge.rel == Relation::DependsOn {
                prerequisites.entry(edge.from).or_default().push(edge.to);
            }
        }
        let mut tasks = Vec::new();
        let mut ignored = Vec::new();
        for node in &nodes {
            let depends_on = prerequisites.remove(&node.key).unwrap_or_default();
            match TaskNode::from_node(node, depends_on) {
                Some(task) => tasks.push(task),
                None => ignored.push(node.key.clone()),
            }
        }
        Ok((tasks, ignored))
    }
}

impl Store for SqliteStore {
    fn adapter_name(&self) -> &'static str {
        "sqlite"
    }

    fn health(&self) -> Result<PortHealth> {
        self.conn
            .query_row("SELECT COUNT(*) FROM nodes", [], |row| row.get::<_, i64>(0))
            .map_err(db_error)?;
        Ok(PortHealth::ready(PortKind::Store, self.adapter_name()))
    }
}

/// Narrows lanes computed over all tasks, and the ignored keys, to one project.
pub(crate) fn project_lanes(
    project: &str,
    tasks: &[TaskNode],
    mut lanes: LaneSet,
    ignored: Vec<String>,
) -> (LaneSet, Vec<String>) {
    let in_project: BTreeMap<&str, bool> = tasks
        .iter()
        .map(|task| (task.key.as_str(), task.project == project))
        .collect();
    lanes.retain(|key| in_project.get(key).copied().unwrap_or(false));
    let ignored = ignored
        .into_iter()
        .filter(|key| projection::project_of(key) == project)
        .collect();
    (lanes, ignored)
}

const NODE_COLUMNS: &str = "key, project, kind, title, summary, body, attrs, aliases, confidence, \
     rev, retired, retire_reason, created_seq, updated_seq, created_at_ms";

fn node_from_row(row: &Row<'_>) -> Result<Node> {
    let kind: String = row.get(2).map_err(db_error)?;
    let attrs: String = row.get(6).map_err(db_error)?;
    let aliases: String = row.get(7).map_err(db_error)?;
    let corrupt = |what: &str, err: serde_json::Error| {
        MpwError::ContractViolation(format!("corrupt index {what}: {err}; rebuild the index"))
    };
    Ok(Node {
        key: row.get(0).map_err(db_error)?,
        project: row.get(1).map_err(db_error)?,
        kind: serde_json::from_value(serde_json::Value::String(kind.clone()))
            .map_err(|err| corrupt(&format!("kind {kind:?}"), err))?,
        title: row.get(3).map_err(db_error)?,
        summary: row.get(4).map_err(db_error)?,
        body: row.get(5).map_err(db_error)?,
        attrs: serde_json::from_str::<Attrs>(&attrs).map_err(|err| corrupt("attrs", err))?,
        aliases: serde_json::from_str(&aliases).map_err(|err| corrupt("aliases", err))?,
        confidence: row.get(8).map_err(db_error)?,
        rev: row.get::<_, i64>(9).map_err(db_error)? as u64,
        retired: row.get::<_, i64>(10).map_err(db_error)? != 0,
        retire_reason: row.get(11).map_err(db_error)?,
        created_seq: row.get::<_, i64>(12).map_err(db_error)? as u64,
        updated_seq: row.get::<_, i64>(13).map_err(db_error)? as u64,
        created_at_ms: row.get(14).map_err(db_error)?,
    })
}

/// Project id to display name: the title of `<project>/topic/<project>` when it exists.
fn project_names(projection: &Projection) -> BTreeMap<String, String> {
    let mut names: BTreeMap<String, String> = projection
        .nodes
        .values()
        .map(|node| (node.project.clone(), node.project.clone()))
        .collect();
    for (project, name) in &mut names {
        if let Some(topic) = projection.nodes.get(&format!("{project}/topic/{project}")) {
            name.clone_from(&topic.title);
        }
    }
    names
}

fn write_projection(
    tx: &rusqlite::Transaction<'_>,
    projection: &Projection,
    projects: &BTreeMap<String, String>,
) -> rusqlite::Result<()> {
    for (id, name) in projects {
        tx.execute(
            "INSERT INTO projects (id, name) VALUES (?1, ?2)",
            params![id, name],
        )?;
    }
    let mut insert_node = tx.prepare(&format!(
        "INSERT INTO nodes ({NODE_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)"
    ))?;
    for node in projection.nodes.values() {
        // `Attrs` is a BTreeMap, so the stored JSON is canonical.
        let attrs = serde_json::to_string(&node.attrs).expect("attrs serialize");
        let aliases = serde_json::to_string(&node.aliases).expect("aliases serialize");
        insert_node.execute(params![
            node.key,
            node.project,
            node.kind.as_str(),
            node.title,
            node.summary,
            node.body,
            attrs,
            aliases,
            node.confidence,
            node.rev as i64,
            node.retired,
            node.retire_reason,
            node.created_seq as i64,
            node.updated_seq as i64,
            node.created_at_ms,
        ])?;
    }
    let mut insert_edge =
        tx.prepare("INSERT INTO edges (from_key, rel, to_key) VALUES (?1, ?2, ?3)")?;
    for edge in &projection.edges {
        insert_edge.execute(params![edge.from, edge.rel.as_str(), edge.to])?;
    }
    let mut insert_conflict = tx.prepare(
        "INSERT INTO conflicts (seq, session, line, key, op, base_rev, current_rev)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for conflict in &projection.conflicts {
        insert_conflict.execute(params![
            conflict.seq as i64,
            conflict.session,
            conflict.line as i64,
            conflict.key,
            conflict.op,
            conflict.base_rev as i64,
            conflict.current_rev as i64,
        ])?;
    }
    Ok(())
}
