//! Rules the owner writes, changes or imports from the UI (`MPW-WP25` §4.5 and §4.7).
//!
//! Each change appends to the op log, so it makes a new ruleset version; nothing is edited in
//! place. The reason, the author and the source are attributes of the new record.

use crate::registry::ulid;
use crate::runtime::{unavailable, Runtime};
use mpw_core::claims::{Clock, SystemClock};
use mpw_core::op_log::{self, LoggedRecord};
use mpw_core::projection::Node;
use mpw_core::record::{key_from_title, Attrs, CnfRecord, Evidence, NodeKind};
use mpw_core::utility::lint_contradictions;
use mpw_core::{MpwError, Result, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

const MAX_TITLE: usize = 120;
const MAX_SUMMARY: usize = 400;
const MAX_BODY: usize = 4096;
const MAX_REASON: usize = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateRule {
    pub title: String,
    pub body: String,
    pub reason: String,
    /// A task key; without it the rule holds for the whole project.
    #[serde(default)]
    pub task: Option<String>,
    /// Only check: say what the lint finds and write nothing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateRule {
    pub key: String,
    pub body: String,
    pub reason: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// Where an imported rule comes from. Lines count from 1 and include both ends.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuleSource {
    pub path: String,
    pub sha256: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportRule {
    pub title: String,
    pub body: String,
    pub source: RuleSource,
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn invalid(message: impl Into<String>) -> MpwError {
    MpwError::InvalidInput(message.into())
}

/// What is wrong with a rule's text, if anything.
pub(crate) fn check_text(title: &str, body: &str) -> Result<()> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE || title.chars().any(char::is_control)
    {
        return Err(invalid(format!(
            "a rule needs a one-line title of at most {MAX_TITLE} characters"
        )));
    }
    if body.trim().is_empty() || body.len() > MAX_BODY || body.contains('\0') {
        return Err(invalid(format!(
            "a rule needs a text of at most {MAX_BODY} bytes"
        )));
    }
    Ok(())
}

fn check_reason(reason: &str) -> Result<String> {
    let reason = one_line(reason, MAX_REASON + 1);
    if reason.is_empty() || reason.chars().count() > MAX_REASON {
        return Err(invalid(format!(
            "a reason of at most {MAX_REASON} characters is required"
        )));
    }
    Ok(reason)
}

fn one_line(text: &str, limit: usize) -> String {
    text.split(|ch: char| ch.is_control() || ch.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(limit)
        .collect()
}

/// `Human — <name>` from the project's git identity.
pub(crate) fn author(root: &Path) -> String {
    let name = std::process::Command::new("git")
        .current_dir(root)
        .args(["config", "--get", "user.name"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| one_line(&String::from_utf8_lossy(&output.stdout), 80))
        .filter(|name| !name.is_empty());
    format!("Human — {}", name.as_deref().unwrap_or("owner"))
}

struct Draft<'a> {
    key: String,
    title: &'a str,
    body: &'a str,
    clause: String,
    reason: String,
    author: &'a str,
    source: String,
    task: Option<&'a str>,
    evidence: Evidence,
    supersedes: Option<String>,
}

fn record(draft: Draft<'_>) -> CnfRecord {
    let mut attrs = Attrs::new();
    let mut set = |name: &str, value: &str| attrs.insert(name.into(), json!(value));
    set("clause", &draft.clause);
    set("change", "amend");
    set("reason", &draft.reason);
    set("author", draft.author);
    set("source", &draft.source);
    if let Some(task) = draft.task {
        set("task", task);
    }
    let title = draft.title.trim().to_owned();
    let summary = one_line(draft.body, MAX_SUMMARY);
    let body = Some(draft.body.trim().to_owned());
    let evidence = vec![draft.evidence];
    match draft.supersedes {
        Some(supersedes) => CnfRecord::Supersede {
            key: draft.key,
            kind: NodeKind::Rule,
            supersedes,
            title,
            summary,
            body,
            attrs,
            aliases: Vec::new(),
            evidence,
            confidence: None,
            base_rev: 0,
        },
        None => CnfRecord::Upsert {
            key: draft.key,
            kind: NodeKind::Rule,
            title,
            summary,
            body,
            attrs,
            aliases: Vec::new(),
            evidence,
            confidence: None,
            base_rev: 0,
        },
    }
}

/// Evidence for a text the owner typed: the text itself.
fn own_evidence(text: &str) -> Evidence {
    let sha = sha256(text.as_bytes());
    Evidence {
        src: format!("src:v1:{sha}"),
        msg: 0,
        span: [0, text.len() as i64],
        sha: format!("sha256:{sha}"),
        quote: None,
    }
}

/// Keys and clause numbers already used in a project.
struct Names {
    topic: String,
    keys: BTreeSet<String>,
    clause: u32,
}

impl Names {
    fn new(topic: &str, rules: &[Node]) -> Self {
        let clause = rules
            .iter()
            .filter_map(|rule| rule.attrs.get("clause")?.as_str()?.strip_prefix("R-"))
            .filter_map(|number| number.parse::<u32>().ok())
            .max()
            .unwrap_or(0);
        Self {
            topic: topic.to_owned(),
            keys: rules.iter().map(|rule| rule.key.clone()).collect(),
            clause,
        }
    }

    fn key(&mut self, title: &str) -> Result<String> {
        let base = key_from_title(&self.topic, NodeKind::Rule, title.trim())?;
        let mut key = base.clone();
        let mut number = 2;
        while self.keys.contains(&key) {
            let suffix = format!("-{number}");
            let (head, slug) = base.rsplit_once('/').expect("a key has three parts");
            let keep = slug.len().min(64 - suffix.len());
            key = format!("{head}/{}{suffix}", slug[..keep].trim_end_matches('-'));
            number += 1;
        }
        self.keys.insert(key.clone());
        Ok(key)
    }

    fn next_clause(&mut self) -> String {
        self.clause += 1;
        format!("R-{:03}", self.clause)
    }
}

/// Records for rules taken from files of the project. The caller checked the sources.
/// Rules that are already there, word for word, are left out.
pub(crate) fn import_records(
    root: &Path,
    topic: &str,
    existing: &[Node],
    rules: &[ImportRule],
    author: &str,
) -> Result<Vec<CnfRecord>> {
    let mut names = Names::new(topic, existing);
    let mut records = Vec::new();
    for rule in rules {
        check_text(&rule.title, &rule.body)?;
        let body = rule.body.trim();
        if existing.iter().any(|node| {
            !node.retired && node.title == rule.title.trim() && node.body.as_deref() == Some(body)
        }) {
            continue;
        }
        let source = &rule.source;
        let bytes = std::fs::read(root.join(&source.path)).map_err(unavailable)?;
        let (start, end) = line_span(&bytes, source.start_line, source.end_line)
            .ok_or_else(|| invalid(format!("{} has no such lines", source.path)))?;
        records.push(record(Draft {
            key: names.key(&rule.title)?,
            title: &rule.title,
            body,
            clause: names.next_clause(),
            reason: one_line(&format!("diimpor dari {}", source.path), MAX_REASON),
            author,
            source: one_line(
                &format!(
                    "{}#L{}-L{} sha256:{}",
                    source.path, source.start_line, source.end_line, source.sha256
                ),
                512,
            ),
            task: None,
            evidence: Evidence {
                src: format!("src:v1:{}", sha256(source.path.as_bytes())),
                msg: 0,
                span: [start as i64, end as i64],
                sha: format!("sha256:{}", source.sha256),
                quote: None,
            },
            supersedes: None,
        }));
    }
    Ok(records)
}

/// Byte range of the lines `start..=end`, counted from 1.
pub(crate) fn line_span(bytes: &[u8], start: usize, end: usize) -> Option<(usize, usize)> {
    if start == 0 || end < start {
        return None;
    }
    let mut offset = 0;
    let mut from = None;
    for (index, line) in bytes.split_inclusive(|byte| *byte == b'\n').enumerate() {
        if index + 1 == start {
            from = Some(offset);
        }
        offset += line.len();
        if index + 1 == end {
            return from
                .filter(|from| offset > *from)
                .map(|from| (from, offset));
        }
    }
    None
}

impl Runtime {
    fn rules_index(&self, topic: &str) -> Result<(Vec<LoggedRecord>, SqliteStore)> {
        let records = op_log::read_records(&self.project)?;
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild_from_records(&records)?;
        if !index.projects()?.iter().any(|project| project.id == topic) {
            return Err(invalid("no project with that id"));
        }
        Ok((records, index))
    }

    pub(crate) fn create_rule(&self, topic: &str, request: CreateRule) -> Result<Value> {
        check_text(&request.title, &request.body)?;
        let reason = check_reason(&request.reason)?;
        let _locked = self.template_write.lock().map_err(unavailable)?;
        let (records, index) = self.rules_index(topic)?;
        let task = request
            .task
            .as_deref()
            .map(str::trim)
            .filter(|task| !task.is_empty());
        if let Some(task) = task {
            index
                .node(task)?
                .filter(|node| node.kind == NodeKind::Task && node.project == topic)
                .ok_or_else(|| invalid("no task with that key in this project"))?;
        }
        let mut names = Names::new(topic, &index.nodes(topic, Some(NodeKind::Rule))?);
        let author = author(&self.project);
        let new = record(Draft {
            key: names.key(&request.title)?,
            title: &request.title,
            body: &request.body,
            clause: names.next_clause(),
            reason,
            author: &author,
            source: "owner".into(),
            task,
            evidence: own_evidence(request.body.trim()),
            supersedes: None,
        });
        self.write_rule(topic, task, records, new, request.dry_run)
    }

    pub(crate) fn update_rule(&self, topic: &str, request: UpdateRule) -> Result<Value> {
        let reason = check_reason(&request.reason)?;
        let _locked = self.template_write.lock().map_err(unavailable)?;
        let (records, index) = self.rules_index(topic)?;
        let old = index
            .node(&request.key)?
            .filter(|node| node.kind == NodeKind::Rule && node.project == topic)
            .ok_or_else(|| invalid("no rule with that key in this project"))?;
        let task = old.attrs.get("task").and_then(Value::as_str);
        if !index
            .effective_ruleset(topic, task)?
            .rules
            .iter()
            .any(|rule| rule.key == old.key)
        {
            return Err(MpwError::IllegalTransition(
                "this rule has a newer version; open that one".into(),
            ));
        }
        let title = request.title.as_deref().unwrap_or(&old.title);
        check_text(title, &request.body)?;
        if title.trim() == old.title && old.body.as_deref() == Some(request.body.trim()) {
            return Err(invalid("the new text is the same as the current one"));
        }
        let mut names = Names::new(topic, &index.nodes(topic, Some(NodeKind::Rule))?);
        let clause = match old.attrs.get("clause").and_then(Value::as_str) {
            Some(clause) => clause.to_owned(),
            None => names.next_clause(),
        };
        let author = author(&self.project);
        let new = record(Draft {
            key: names.key(title)?,
            title,
            body: &request.body,
            clause,
            reason,
            author: &author,
            source: "owner".into(),
            task,
            evidence: own_evidence(request.body.trim()),
            supersedes: Some(old.key.clone()),
        });
        self.write_rule(topic, task, records, new, request.dry_run)
    }

    /// Lints the ruleset as it would be, then writes the record unless this is a dry run.
    fn write_rule(
        &self,
        topic: &str,
        task: Option<&str>,
        mut records: Vec<LoggedRecord>,
        new: CnfRecord,
        dry_run: bool,
    ) -> Result<Value> {
        let last = records
            .last()
            .and_then(|logged| mpw_core::projection::ulid_timestamp_ms(&logged.session))
            .unwrap_or_default();
        // A later session than any other, so the record applies after what it builds on.
        let session = ulid(SystemClock.now_ms().max(last.saturating_add(1)))?;
        records.push(LoggedRecord {
            session: session.clone(),
            line: 1,
            record: new.clone(),
        });
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild_from_records(&records)?;
        let ruleset = index.effective_ruleset(topic, task)?;
        let chain = index.rule_chain(topic, task)?;
        let report = lint_contradictions(&ruleset, &chain, &index.edges()?);
        let key = match &new {
            CnfRecord::Upsert { key, .. } | CnfRecord::Supersede { key, .. } => key.clone(),
            _ => unreachable!("a rule is written as an upsert or a supersede"),
        };
        if !dry_run {
            op_log::append_records(&self.project, &session, &[new])?;
            op_log::generate_views(&self.project)?;
        }
        Ok(json!({
            "key": key,
            "saved": !dry_run,
            "ruleset": ruleset.hash,
            "issues": report
                .issues
                .iter()
                .map(|issue| json!({ "severity": issue.severity, "message": issue.message }))
                .collect::<Vec<_>>(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_map_to_bytes() {
        let text = b"a\nbb\r\nccc";
        assert_eq!(line_span(text, 1, 1), Some((0, 2)));
        assert_eq!(line_span(text, 2, 3), Some((2, 9)));
        assert_eq!(line_span(text, 3, 4), None);
        assert_eq!(line_span(text, 0, 1), None);
        assert_eq!(line_span(text, 2, 1), None);
    }

    #[test]
    fn keys_stay_unique_and_short() {
        let mut names = Names::new("demo", &[]);
        let long = "a very long title that goes on and on until the slug has no room left at all";
        let keys: BTreeSet<String> = (0..12).map(|_| names.key(long).unwrap()).collect();
        assert_eq!(keys.len(), 12);
        assert!(keys
            .iter()
            .all(|key| key.rsplit('/').next().unwrap().len() <= 64));
        assert_eq!(names.next_clause(), "R-001");
    }
}
