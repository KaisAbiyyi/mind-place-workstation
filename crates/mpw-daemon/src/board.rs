//! Read-only views of a project for UI clients (`MPW-WP11`).
//!
//! Every call rebuilds the index from the op log in memory and lays the local claim state
//! over it, as the CLI does, so a view is never older than the files. Calls sweep ended
//! leases first, which is the daemon's job. All text stays as the log has it: the UI shows
//! it as text and never as markup.
//!
//! "Running long" (`kelamaan`) signals, from the design (`tasks-and-board.md`):
//!
//! * `stale_heartbeat`: a held task has had no sign of life for [`STALE_HEARTBEAT_MS`];
//! * `slow_in_status`: a task has stayed in its status longer than a fixed baseline
//!   ([`baseline_ms`]); real baselines need the ledger (`WP10`);
//! * `review_loop`: review asked for changes more than [`MAX_REVIEW_LOOPS`] times.
//!
//! Consecutive red CI is not reported yet: it needs the GitHub mirror wired into the
//! daemon. A project's level is its oldest active task plus the tasks done in 7 days.

use mpw_core::claims::{ClaimStore, TaskEvent};
use mpw_core::compiler::{compile, CompileOptions, Role, Target};
use mpw_core::lanes::{Lane, LaneSet, TaskNode, TaskStatus, DEFAULT_PAGE_SIZE};
use mpw_core::projection::Node;
use mpw_core::record::NodeKind;
use mpw_core::ruleset::{ChainEntry, RuleChange, RuleScope};
use mpw_core::status::Transition;
use mpw_core::{MpwError, Result, SqliteStore};
use mpw_notify::collect::red_ci;
use mpw_notify::{Settings, Summary};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const HOUR_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;
/// Held tasks with no sign of life for this long are flagged.
pub const STALE_HEARTBEAT_MS: i64 = 2 * HOUR_MS;
/// More rounds of requested changes than this are flagged.
pub const MAX_REVIEW_LOOPS: usize = 2;
const MAX_NEEDS_YOU: usize = 50;
const TEXT_LIMIT: usize = 200;
/// Longest task summary or detail text sent to a client.
const DETAIL_LIMIT: usize = 4000;
/// No rule is longer, so a rule is never cut: the owner edits what is shown.
const RULE_LIMIT: usize = 4096;
const MAX_CHECKLIST: usize = 50;

/// Time a task may spend in a status before it is called slow.
pub const fn baseline_ms(status: TaskStatus) -> Option<i64> {
    match status {
        TaskStatus::Claimed => Some(HOUR_MS),
        TaskStatus::InProgress => Some(8 * HOUR_MS),
        TaskStatus::Review | TaskStatus::Blocked => Some(DAY_MS),
        _ => None,
    }
}

/// A project directory the daemon serves.
#[derive(Clone, Debug)]
pub struct Board {
    root: PathBuf,
}

struct View {
    index: SqliteStore,
    claims: ClaimStore,
    tasks: Vec<TaskNode>,
    ignored: Vec<String>,
}

/// What the board knows about one task that is held, in review or blocked.
struct Signals {
    owner: Option<String>,
    since_ms: i64,
    claimed_at_ms: Option<i64>,
    last_note: Option<String>,
    warnings: Vec<Value>,
}

impl Board {
    /// Opens a project root. It must hold `.mindplace/log`.
    pub fn open(root: &Path) -> Result<Self> {
        if !root.join(".mindplace/log").is_dir() {
            return Err(MpwError::InvalidInput(format!(
                "{} has no .mindplace/log",
                root.display()
            )));
        }
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    fn view(&self) -> Result<View> {
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild(&self.root)?;
        let mut claims = ClaimStore::open_project(&self.root)?;
        claims.expire_leases()?;
        let (tasks, ignored) = claims.board_tasks(&index)?;
        Ok(View {
            index,
            claims,
            tasks,
            ignored,
        })
    }

    /// The home view: projects, what needs a person, what is running, what runs long. The
    /// notification targets come from the environment.
    pub fn home(&self, now_ms: i64) -> Result<Value> {
        self.home_with(now_ms, Settings::summary_from_env())
    }

    /// [`Board::home`] with the notification summary given, so tests need not touch the
    /// environment of the whole process.
    pub fn home_with(&self, now_ms: i64, notifications: Summary) -> Result<Value> {
        let view = self.view()?;
        let signals = view.signals(now_ms)?;
        let by_key: BTreeMap<&str, &TaskNode> = view
            .tasks
            .iter()
            .map(|task| (task.key.as_str(), task))
            .collect();

        let mut projects = Vec::new();
        for project in view.index.projects()? {
            let (lane_set, _) = view.claims.lanes(&view.index, &project.id)?;
            let mut active: Vec<i64> = Vec::new();
            for task in view.tasks.iter().filter(|task| task.project == project.id) {
                if let Some(signal) = signals.get(&task.key) {
                    if is_active(task.status) {
                        active.push(signal.claimed_at_ms.unwrap_or(signal.since_ms));
                    }
                }
            }
            let done_week = view
                .tasks
                .iter()
                .filter(|task| task.project == project.id)
                .filter(|task| {
                    task.completed_at_ms
                        .is_some_and(|at| now_ms.saturating_sub(at) <= 7 * DAY_MS)
                })
                .count();
            projects.push(json!({
                "id": project.id,
                "name": project.name,
                "tasks": project.tasks,
                // Rules in effect, not every version ever written.
                "rules": view.index.effective_ruleset(&project.id, None)?.rules.len(),
                "now": lane_set.now.len(),
                "up_next": lane_set.up_next.len(),
                "last_done": lane_set.last_done.len(),
                "active": active.len(),
                "oldest_active_since_ms": active.iter().min(),
                "done_last_7_days": done_week,
            }));
        }

        let mut needs_you = Vec::new();
        for question in view.open_questions()? {
            needs_you.push((
                question.asked_at_ms,
                json!({
                    "kind": "question",
                    "task": question.task,
                    "title": title_of(&by_key, &question.task),
                    "text": clip(&question.question),
                    "by": clip(&question.asked_by),
                    "since_ms": question.asked_at_ms,
                }),
            ));
        }
        let mut in_progress: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut running_long = Vec::new();
        for task in &view.tasks {
            let Some(signal) = signals.get(&task.key) else {
                continue;
            };
            let item = task_json(task, Some(signal), 0);
            match task.status {
                TaskStatus::Review => needs_you.push((
                    signal.since_ms,
                    json!({
                        "kind": "review",
                        "task": task.key,
                        "title": clip(&task.title),
                        "text": signal.last_note.clone().unwrap_or_default(),
                        "by": signal.owner,
                        "since_ms": signal.since_ms,
                    }),
                )),
                TaskStatus::Blocked => needs_you.push((
                    signal.since_ms,
                    json!({
                        "kind": "blocked",
                        "task": task.key,
                        "title": clip(&task.title),
                        "text": signal.last_note.clone().unwrap_or_default(),
                        "by": signal.owner,
                        "since_ms": signal.since_ms,
                    }),
                )),
                _ => {}
            }
            if is_active(task.status) {
                in_progress
                    .entry(task.project.clone())
                    .or_default()
                    .push(item.clone());
            }
            if !signal.warnings.is_empty() {
                running_long.push(item);
            }
        }
        for (task, event) in view.latest_events()? {
            let (kind, text) = match event.transition {
                // Review asked for changes and nobody has submitted again.
                Transition::Rework => ("changes_requested", event.note.as_deref()),
                // The lease ran out and nobody has taken the task back.
                Transition::Expire if matches!(by_key.get(task.as_str()), Some(t) if t.status == TaskStatus::Ready) => {
                    ("lease_expired", None)
                }
                _ => continue,
            };
            if !by_key.contains_key(task.as_str()) {
                continue;
            }
            needs_you.push((
                event.at_ms,
                json!({
                    "kind": kind,
                    "task": task,
                    "title": title_of(&by_key, &task),
                    "text": text.map(clip).unwrap_or_default(),
                    "by": (!event.actor.is_empty()).then(|| clip(&event.actor)),
                    "since_ms": event.at_ms,
                }),
            ));
        }
        // Red checks on an open pull request, as the GitHub mirror last saw them. The mirror
        // is optional; without one, or when it cannot be read, there is simply nothing here.
        for red in red_ci(&self.root, &view.claims).unwrap_or_default() {
            if let Some(task) = by_key.get(red.task.as_str()) {
                let since = signals
                    .get(&red.task)
                    .map_or(now_ms, |signal| signal.since_ms);
                needs_you.push((
                    since,
                    json!({
                        "kind": "ci_red",
                        "task": red.task,
                        "title": clip(&task.title),
                        "text": "",
                        "by": Value::Null,
                        "since_ms": since,
                    }),
                ));
            }
        }
        needs_you.sort_by(|a, b| a.0.cmp(&b.0));
        needs_you.truncate(MAX_NEEDS_YOU);

        Ok(json!({
            "generated_at_ms": now_ms,
            "projects": projects,
            "needs_you": needs_you.into_iter().map(|(_, item)| item).collect::<Vec<_>>(),
            "in_progress": in_progress
                .into_iter()
                .map(|(project, tasks)| json!({ "project": project, "tasks": tasks }))
                .collect::<Vec<_>>(),
            "running_long": running_long,
            // Whether phone notifications are on. Only yes or no: never a topic, token,
            // chat id or server address.
            "notifications": {
                "active": notifications.active(),
                "ntfy": notifications.ntfy,
                "telegram": notifications.telegram,
                "misconfigured": notifications.misconfigured,
            },
            "thresholds": {
                "stale_heartbeat_ms": STALE_HEARTBEAT_MS,
                "max_review_loops": MAX_REVIEW_LOOPS,
            },
        }))
    }

    /// One project: the first page of each lane and the rule chain.
    pub fn project(&self, id: &str, now_ms: i64) -> Result<Value> {
        let view = self.view()?;
        view.require_project(id)?;
        let (lane_set, _) = view.claims.lanes(&view.index, id)?;
        let signals = view.signals(now_ms)?;
        let questions = view.claims.open_question_counts()?;
        let name = view
            .index
            .projects()?
            .into_iter()
            .find(|project| project.id == id)
            .map_or_else(|| id.to_owned(), |project| project.name);

        let ruleset = view.index.effective_ruleset(id, None)?;
        let rules = view.index.nodes(id, Some(NodeKind::Rule))?;
        let mut chain = view.index.rule_chain(id, None)?;
        // Rules of one task only are part of the project's history too.
        let tasks: BTreeSet<&str> = rules
            .iter()
            .filter_map(|rule| rule.attrs.get("task")?.as_str())
            .collect();
        for task in tasks {
            chain.extend(
                view.index
                    .rule_chain(id, Some(task))?
                    .into_iter()
                    .filter(|entry| matches!(entry.scope, RuleScope::Task(_))),
            );
        }
        Ok(json!({
            "id": id,
            "name": name,
            "generated_at_ms": now_ms,
            "lanes": {
                "now": view.lane_page(&lane_set, Lane::Now, 0, DEFAULT_PAGE_SIZE, &signals, &questions),
                "up_next": view.lane_page(&lane_set, Lane::UpNext, 0, DEFAULT_PAGE_SIZE, &signals, &questions),
                "last_done": view.lane_page(&lane_set, Lane::LastDone, 0, DEFAULT_PAGE_SIZE, &signals, &questions),
            },
            "ignored": view.ignored.iter().filter(|key| key.starts_with(&format!("{id}/"))).collect::<Vec<_>>(),
            "ruleset": {
                "hash": ruleset.hash,
                "count": ruleset.rules.len(),
                "forks": ruleset.forks,
            },
            "chain": chain
                .iter()
                .map(|entry| chain_json(entry, rules.iter().find(|rule| rule.key == entry.key))).collect::<Vec<_>>(),
        }))
    }

    /// A page of one lane, for "load more".
    pub fn lane(
        &self,
        id: &str,
        lane: &str,
        offset: usize,
        limit: usize,
        now_ms: i64,
    ) -> Result<Value> {
        let lane = match lane {
            "now" => Lane::Now,
            "up_next" => Lane::UpNext,
            "last_done" => Lane::LastDone,
            other => {
                return Err(MpwError::InvalidInput(format!("unknown lane '{other}'")));
            }
        };
        let view = self.view()?;
        view.require_project(id)?;
        let (lane_set, _) = view.claims.lanes(&view.index, id)?;
        let signals = view.signals(now_ms)?;
        let questions = view.claims.open_question_counts()?;
        Ok(view.lane_page(&lane_set, lane, offset, limit, &signals, &questions))
    }
}

impl Board {
    /// One task in detail (`MPW-WP21`): its text, acceptance checklist, what it waits on and
    /// what it opens, and the rules that apply to it.
    pub fn task(&self, project: &str, key: &str, now_ms: i64) -> Result<Value> {
        let view = self.view()?;
        view.require_project(project)?;
        let node = match view.index.node(key)? {
            Some(node)
                if node.kind == NodeKind::Task && !node.retired && node.project == project =>
            {
                node
            }
            _ => return Err(MpwError::InvalidInput(format!("no task '{key}'"))),
        };
        let entry = view.tasks.iter().find(|task| task.key == key);
        let by_key: BTreeMap<&str, &TaskNode> = view
            .tasks
            .iter()
            .map(|task| (task.key.as_str(), task))
            .collect();
        let events = view.claims.events(key)?;
        let signals = view.signals(now_ms)?;
        let signal = signals.get(key);
        let since_ms = entry.map(|task| {
            events
                .iter()
                .rev()
                .find(|event| event.to == task.status)
                .map_or(task.created_at_ms, |event| event.at_ms)
        });
        let related = |keys: Vec<&str>| -> Vec<Value> {
            keys.into_iter()
                .map(|other| {
                    let task = by_key.get(other);
                    json!({
                        "key": other,
                        "title": task.map_or_else(|| other.to_owned(), |task| clip(&task.title)),
                        "status": task.map(|task| task.status.as_str()),
                    })
                })
                .collect()
        };
        let prerequisites = related(
            entry
                .map(|task| task.depends_on.iter().map(String::as_str).collect())
                .unwrap_or_default(),
        );
        let opens = related(
            view.tasks
                .iter()
                .filter(|other| other.depends_on.iter().any(|dependency| dependency == key))
                .map(|other| other.key.as_str())
                .collect(),
        );
        let text_attr = |name: &str| node.attrs.get(name).and_then(Value::as_str).map(clip);
        let ruleset = view.index.effective_ruleset(project, Some(key))?;
        Ok(json!({
            "key": node.key,
            "project": project,
            "title": clip(&node.title),
            "summary": clip_to(&node.summary, DETAIL_LIMIT),
            "body": node.body.as_deref().map(|body| clip_block(body, DETAIL_LIMIT)),
            "status": entry.map(|task| task.status.as_str()),
            "importance": entry.map(|task| task.importance),
            "since_ms": since_ms,
            "owner": signal.and_then(|signal| signal.owner.clone()),
            "last_note": signal.and_then(|signal| signal.last_note.clone()),
            "warnings": signal.map_or_else(Vec::new, |signal| signal.warnings.clone()),
            "environment": text_attr("environment"),
            "lock": text_attr("lock"),
            "open_questions": view.claims.open_question_counts()?.get(key).copied().unwrap_or(0),
            "acceptance": node.body.as_deref().map_or_else(Vec::new, checklist),
            "prerequisites": prerequisites,
            "opens": opens,
            "rules": ruleset.rules.iter().map(|rule| json!({
                "key": rule.key,
                "clause": rule.clause,
                "title": clip(&rule.title),
                "scope": match &rule.scope {
                    RuleScope::Project => "project",
                    RuleScope::Task(_) => "task",
                },
            })).collect::<Vec<_>>(),
            "ruleset_hash": ruleset.hash,
        }))
    }

    /// What each role reads at the start, against its budget (`MPW-WP07` compiler, Claude
    /// target), for the project's rules without any one task.
    pub fn rules_budget(&self, project: &str) -> Result<Value> {
        let view = self.view()?;
        view.require_project(project)?;
        let ruleset = view.index.effective_ruleset(project, None)?;
        let edges = view.index.edges()?;
        let roles: Vec<Value> = Role::ALL
            .into_iter()
            .map(|role| {
                let options = CompileOptions {
                    role,
                    target: Target::Claude,
                    budget_tokens: None,
                };
                match compile(&ruleset, None, &edges, options) {
                    Ok(compiled) => json!({
                        "role": role.as_str(),
                        "budget_tokens": compiled.report.budget_tokens,
                        "tokens": compiled.report.tokens,
                        "always_tokens": compiled.report.always_tokens,
                        "included": compiled.report.included.len(),
                        "omitted": compiled.report.omitted.len(),
                    }),
                    Err(err) => json!({
                        "role": role.as_str(),
                        "budget_tokens": role.default_budget(),
                        "error": clip(&err.to_string()),
                    }),
                }
            })
            .collect();
        Ok(json!({ "ruleset_hash": ruleset.hash, "roles": roles }))
    }
}

/// The `- [ ]` / `- [x]` lines of a task body.
fn checklist(body: &str) -> Vec<Value> {
    body.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let rest = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))?;
            let (done, text) = if let Some(text) = rest.strip_prefix("[ ]") {
                (false, text)
            } else if let Some(text) = rest
                .strip_prefix("[x]")
                .or_else(|| rest.strip_prefix("[X]"))
            {
                (true, text)
            } else {
                return None;
            };
            Some(json!({ "text": clip(text), "done": done }))
        })
        .take(MAX_CHECKLIST)
        .collect()
}

fn is_active(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Claimed | TaskStatus::InProgress | TaskStatus::Review
    )
}

/// Foreign text, bounded and without control characters.
fn clip(text: &str) -> String {
    clip_to(text, TEXT_LIMIT)
}

fn clip_to(text: &str, limit: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > limit {
        flat.chars().take(limit - 1).collect::<String>() + "…"
    } else {
        flat
    }
}

/// Foreign text that keeps its line breaks, bounded and without other control characters.
fn clip_block(text: &str, limit: usize) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect();
    if clean.chars().count() > limit {
        clean.chars().take(limit - 1).collect::<String>() + "…"
    } else {
        clean
    }
}

fn title_of(by_key: &BTreeMap<&str, &TaskNode>, key: &str) -> String {
    by_key
        .get(key)
        .map_or_else(|| key.to_owned(), |task| clip(&task.title))
}

impl View {
    fn require_project(&self, id: &str) -> Result<()> {
        if self
            .index
            .projects()?
            .iter()
            .any(|project| project.id == id)
        {
            Ok(())
        } else {
            Err(MpwError::InvalidInput(format!("no project '{id}'")))
        }
    }

    /// The latest transition of every task that has one.
    fn latest_events(&self) -> Result<BTreeMap<String, TaskEvent>> {
        const PAGE: usize = 1000;
        let mut latest = BTreeMap::new();
        let mut after = 0;
        loop {
            let page = self.claims.events_after(after, PAGE)?;
            let Some(last) = page.last() else { break };
            after = last.seq;
            let full = page.len() == PAGE;
            for event in page {
                latest.insert(event.task.clone(), event);
            }
            if !full {
                break;
            }
        }
        Ok(latest)
    }

    fn open_questions(&self) -> Result<Vec<mpw_core::worker::Question>> {
        let mut open = Vec::new();
        for (task, _) in self.claims.open_question_counts()? {
            open.extend(
                self.claims
                    .questions(&task)?
                    .into_iter()
                    .filter(|question| question.answer.is_none()),
            );
        }
        Ok(open)
    }

    /// Signals for every task that is held, in review or blocked.
    fn signals(&self, now_ms: i64) -> Result<BTreeMap<String, Signals>> {
        let mut signals = BTreeMap::new();
        for task in &self.tasks {
            if !matches!(
                task.status,
                TaskStatus::Claimed
                    | TaskStatus::InProgress
                    | TaskStatus::Review
                    | TaskStatus::Blocked
            ) {
                continue;
            }
            let events = self.claims.events(&task.key)?;
            if events.is_empty() {
                continue;
            }
            signals.insert(task.key.clone(), self.signal_of(task, &events, now_ms)?);
        }
        Ok(signals)
    }

    fn signal_of(&self, task: &TaskNode, events: &[TaskEvent], now_ms: i64) -> Result<Signals> {
        let state = self.claims.state(&task.key)?;
        let held = match state.as_ref().and_then(|state| state.dispatch.as_ref()) {
            Some(dispatch) => self.claims.dispatch(dispatch)?,
            None => None,
        };
        let since_ms = events
            .iter()
            .rev()
            .find(|event| event.to == task.status)
            .map_or(0, |event| event.at_ms);
        let claimed_at_ms = events
            .iter()
            .rev()
            .find(|event| event.transition == Transition::Claim)
            .map(|event| event.at_ms);
        let note_of = |transition: Transition| {
            events
                .iter()
                .rev()
                .find(|event| event.transition == transition)
                .and_then(|event| event.note.as_deref())
                .map(clip)
        };
        let last_note = match task.status {
            TaskStatus::Review => note_of(Transition::SubmitForReview),
            TaskStatus::Blocked => note_of(Transition::Block),
            _ => self
                .claims
                .checkpoints(&task.key)?
                .last()
                .map(|checkpoint| clip(&checkpoint.note)),
        };

        let mut warnings = Vec::new();
        if matches!(task.status, TaskStatus::Claimed | TaskStatus::InProgress) {
            if let Some(held) = &held {
                let quiet = now_ms.saturating_sub(held.heartbeat_at_ms);
                if quiet > STALE_HEARTBEAT_MS {
                    warnings.push(json!({ "code": "stale_heartbeat", "duration_ms": quiet }));
                }
            }
        }
        if let Some(limit) = baseline_ms(task.status) {
            let spent = now_ms.saturating_sub(since_ms);
            if spent > limit {
                warnings.push(json!({
                    "code": "slow_in_status",
                    "duration_ms": spent,
                    "baseline_ms": limit,
                }));
            }
        }
        let loops = events
            .iter()
            .filter(|event| event.transition == Transition::Rework)
            .count();
        if loops > MAX_REVIEW_LOOPS {
            warnings.push(json!({ "code": "review_loop", "count": loops }));
        }
        Ok(Signals {
            owner: held.map(|held| clip(&held.owner)),
            since_ms,
            claimed_at_ms,
            last_note,
            warnings,
        })
    }

    fn lane_page(
        &self,
        lane_set: &LaneSet,
        lane: Lane,
        offset: usize,
        limit: usize,
        signals: &BTreeMap<String, Signals>,
        questions: &BTreeMap<String, usize>,
    ) -> Value {
        let page = lane_set.page(lane, offset, limit);
        let by_key: BTreeMap<&str, &TaskNode> = self
            .tasks
            .iter()
            .map(|task| (task.key.as_str(), task))
            .collect();
        let tasks: Vec<Value> = page
            .keys
            .iter()
            .filter_map(|key| by_key.get(key.as_str()))
            .map(|task| {
                task_json(
                    task,
                    signals.get(&task.key),
                    questions.get(&task.key).copied().unwrap_or(0),
                )
            })
            .collect();
        json!({
            "total": page.total,
            "offset": page.offset,
            "has_more": page.has_more,
            "tasks": tasks,
        })
    }
}

fn task_json(task: &TaskNode, signal: Option<&Signals>, open_questions: usize) -> Value {
    json!({
        "key": task.key,
        "project": task.project,
        "title": clip(&task.title),
        "status": task.status.as_str(),
        "importance": task.importance,
        "depends_on": task.depends_on,
        "completed_at_ms": task.completed_at_ms,
        "open_questions": open_questions,
        "owner": signal.and_then(|signal| signal.owner.clone()),
        "since_ms": signal.map(|signal| signal.since_ms),
        "last_note": signal.and_then(|signal| signal.last_note.clone()),
        "warnings": signal.map_or_else(Vec::new, |signal| signal.warnings.clone()),
    })
}

fn chain_json(entry: &ChainEntry, rule: Option<&Node>) -> Value {
    let attr = |name: &str| {
        rule?
            .attrs
            .get(name)?
            .as_str()
            .map(|text| clip_to(text, 512))
    };
    json!({
        "body": rule
            .and_then(|rule| rule.body.as_deref())
            .map(|body| clip_block(body, RULE_LIMIT)),
        "reason": attr("reason"),
        "author": attr("author"),
        "source": attr("source"),
        "key": entry.key,
        "clause": entry.clause,
        "scope": match &entry.scope {
            RuleScope::Project => "project",
            RuleScope::Task(_) => "task",
        },
        "task": match &entry.scope {
            RuleScope::Task(task) => Some(task.as_str()),
            RuleScope::Project => None,
        },
        "title": clip(&entry.title),
        "rev": entry.rev,
        "change": entry.change.map(RuleChange::as_str),
        "retired": entry.retired,
        "effective": entry.effective,
        "forked": entry.forked,
        "supersedes": entry.supersedes,
        "superseded_by": entry.superseded_by,
        "created_seq": entry.created_seq,
        "created_at_ms": entry.created_at_ms,
    })
}
