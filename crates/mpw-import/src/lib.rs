//! Importing a Notion project into MPW's op log (`MPW-WP18`).
//!
//! The input is files, not the Notion API: the CSV export of the project's task database and,
//! optionally, the Markdown export of its *Projects* page for the first rules. That needs no
//! token and no network, and the files are the evidence the records point to.
//!
//! * **Dry run first.** Nothing is written unless `write` is set, and a write is refused while
//!   the report has errors.
//! * **Nothing silently lost.** Every prerequisite reference is counted. Those that name a task
//!   in the export become `depends_on` links; codes of tasks outside the export (another
//!   repository) are kept in the task's `external_prerequisites` attr; anything else is an
//!   error unless `allow_unresolved` is set.
//! * **Safe to repeat.** Tasks already in the log are compared: identical ones are left alone,
//!   changed ones are patched against their current revision, and links that exist are not
//!   added again. Nothing is deleted.
//! * **Checked before it is written.** The new records are projected together with the
//!   existing log, so cycles, bad revisions and format errors show up in the dry run.
//!
//! Evidence of each record is its CSV row (or rules-page item): `src` is a hash of the whole
//! file under the importer's own domain, `msg` is the row, `sha` is the hash of the row text.
//! That is not Mind Place's source identity (`MPW-WP19` aligns it), so the span is not
//! resolvable in an archive yet.

pub mod csv;
pub mod notion;
pub mod rules;

use mpw_core::lanes::TaskStatus;
use mpw_core::op_log::{self, LoggedRecord};
use mpw_core::projection::{self, Node};
use mpw_core::record::{key_from_title, Attrs, CnfRecord, Evidence, NodeKind, Relation};
use mpw_core::{MpwError, Result, SqliteStore};
use notion::{Columns, SourceTask};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const SOURCE_DOMAIN: &str = "mpw:notion-import:v1\0";
const TITLE_CHARS: usize = 120;
const SUMMARY_CHARS: usize = 400;
const BODY_BYTES: usize = 4096;
const ATTR_CHARS: usize = 512;
const RECORDS_PER_APPEND: usize = 200;
const RECORDS_PER_SESSION: usize = 2000;
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// What to import and how.
#[derive(Clone, Debug)]
pub struct Options {
    /// The project root that holds (or will hold) `.mindplace/log`.
    pub root: PathBuf,
    /// The CNF topic: the project id in keys (`<topic>/task/...`).
    pub topic: String,
    /// The display name of the project; the topic when `None`.
    pub topic_title: Option<String>,
    pub csv: PathBuf,
    pub rules: Option<PathBuf>,
    pub rules_heading: Option<String>,
    /// Field name to exact CSV header (`status` to `State`).
    pub columns: BTreeMap<String, String>,
    /// Source status (any case) to status, for names [`TaskStatus`] does not know.
    pub status_map: BTreeMap<String, TaskStatus>,
    pub allow_unresolved: bool,
    pub write: bool,
    /// Current time, used only for the names of new session logs.
    pub now_ms: u64,
}

/// What a run found and did. `errors` empty means a write is allowed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub wrote: bool,
    pub root: String,
    pub csv_name: String,
    pub source_id: String,
    pub rows: usize,
    pub columns: BTreeMap<String, String>,
    pub ignored_columns: Vec<String>,
    pub tasks_created: Vec<String>,
    pub tasks_updated: Vec<String>,
    pub tasks_unchanged: usize,
    pub tasks_in_log_only: usize,
    pub prerequisite_refs: usize,
    pub edges_new: usize,
    pub edges_existing: usize,
    pub external_prerequisites: Vec<(String, String)>,
    pub unresolved_prerequisites: Vec<(String, String)>,
    pub rules_found: usize,
    pub rules_created: Vec<String>,
    pub rules_unchanged: usize,
    pub rules_differ: Vec<String>,
    pub topic_created: bool,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub records: usize,
    pub sessions: Vec<String>,
}

impl Report {
    pub fn to_json(&self) -> Value {
        let pairs = |items: &[(String, String)]| -> Vec<Value> {
            items
                .iter()
                .map(|(task, reference)| json!({ "task": task, "reference": reference }))
                .collect()
        };
        json!({
            "mode": if self.wrote { "write" } else { "dry-run" },
            "root": self.root,
            "source": {
                "csv": self.csv_name,
                "id": self.source_id,
                "rows": self.rows,
                "columns": self.columns,
                "ignored_columns": self.ignored_columns,
            },
            "tasks": {
                "created": self.tasks_created,
                "updated": self.tasks_updated,
                "unchanged": self.tasks_unchanged,
                "in_log_only": self.tasks_in_log_only,
            },
            "dependencies": {
                "references": self.prerequisite_refs,
                "links_new": self.edges_new,
                "links_existing": self.edges_existing,
                "external": pairs(&self.external_prerequisites),
                "unresolved": pairs(&self.unresolved_prerequisites),
            },
            "rules": {
                "found": self.rules_found,
                "created": self.rules_created,
                "unchanged": self.rules_unchanged,
                "differ": self.rules_differ,
            },
            "topic_created": self.topic_created,
            "warnings": self.warnings,
            "errors": self.errors,
            "written": { "records": self.records, "sessions": self.sessions },
        })
    }

    /// Short lines for people.
    pub fn summary(&self, verbose: bool) -> Vec<String> {
        let mut lines = vec![format!(
            "{} of {}: {} rows, {} tasks to create, {} to update, {} unchanged",
            if self.wrote { "imported" } else { "dry run" },
            self.csv_name,
            self.rows,
            self.tasks_created.len(),
            self.tasks_updated.len(),
            self.tasks_unchanged
        )];
        lines.push(format!(
            "dependencies: {} references → {} new links, {} already there, {} outside the export, {} unresolved",
            self.prerequisite_refs,
            self.edges_new,
            self.edges_existing,
            self.external_prerequisites.len(),
            self.unresolved_prerequisites.len()
        ));
        if self.rules_found > 0 || !self.rules_created.is_empty() {
            lines.push(format!(
                "rules: {} found, {} to create, {} unchanged, {} differ from the log",
                self.rules_found,
                self.rules_created.len(),
                self.rules_unchanged,
                self.rules_differ.len()
            ));
        }
        if verbose {
            lines.extend(self.tasks_created.iter().map(|key| format!("  + {key}")));
            lines.extend(self.tasks_updated.iter().map(|key| format!("  ~ {key}")));
            lines.extend(self.rules_created.iter().map(|key| format!("  + {key}")));
            lines.extend(self.external_prerequisites.iter().map(|(task, reference)| {
                format!("  outside the export: {task} needs {reference}")
            }));
        }
        lines.extend(
            self.unresolved_prerequisites
                .iter()
                .map(|(task, reference)| format!("  unresolved: {task} needs {reference:?}")),
        );
        lines.extend(self.warnings.iter().map(|w| format!("warning: {w}")));
        lines.extend(self.errors.iter().map(|e| format!("error: {e}")));
        if self.wrote {
            lines.push(format!(
                "wrote {} records to {}",
                self.records,
                self.sessions.join(", ")
            ));
        } else if self.errors.is_empty() {
            lines.push("nothing written; add --write to import".to_owned());
        } else {
            lines.push("nothing written; fix the errors above first".to_owned());
        }
        lines
    }
}

fn invalid(message: impl Into<String>) -> MpwError {
    MpwError::InvalidInput(message.into())
}

fn slug_ok(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn read_text(path: &Path) -> Result<(String, Vec<u8>)> {
    let metadata =
        std::fs::metadata(path).map_err(|err| invalid(format!("{}: {err}", path.display())))?;
    if !metadata.is_file() || metadata.len() > csv::MAX_BYTES as u64 {
        return Err(invalid(format!(
            "{} must be a file of at most {} bytes",
            path.display(),
            csv::MAX_BYTES
        )));
    }
    let bytes = std::fs::read(path).map_err(|err| invalid(format!("{}: {err}", path.display())))?;
    let text = String::from_utf8(bytes.clone())
        .map_err(|_| invalid(format!("{} is not UTF-8 text", path.display())))?;
    Ok((text, bytes))
}

fn source_id(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(SOURCE_DOMAIN.as_bytes());
    hasher.update(bytes);
    format!("src:v1:{:x}", hasher.finalize())
}

fn evidence(src: &str, message: usize, raw: &str) -> Vec<Evidence> {
    vec![Evidence {
        src: src.to_owned(),
        msg: message as i64,
        span: [0, raw.chars().count().max(1) as i64],
        sha: format!("sha256:{:x}", Sha256::digest(raw.as_bytes())),
        quote: None,
    }]
}

fn clip(text: &str, max: usize, what: &str, warnings: &mut Vec<String>) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    warnings.push(format!(
        "{what} was longer than {max} characters and was cut"
    ));
    text.chars().take(max - 1).collect::<String>() + "…"
}

/// `MPW-WP03` becomes `mpw-wp03`; `None` when that is not a usable slug.
fn id_slug(id: &str) -> Option<String> {
    let mut slug = String::new();
    for c in id.to_lowercase().chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '-'
        };
        if c != '-' || !slug.ends_with('-') {
            slug.push(c);
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    slug_ok(&slug).then_some(slug)
}

/// The key of each task, with a hash suffix added to the later one of two that collide.
fn assign_keys(
    topic: &str,
    tasks: &[SourceTask],
    warnings: &mut Vec<String>,
) -> Result<Vec<String>> {
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut keys = Vec::new();
    for task in tasks {
        let base = match task.id.as_deref().and_then(id_slug) {
            Some(slug) => format!("{topic}/task/{slug}"),
            None => key_from_title(topic, NodeKind::Task, &task.title)?,
        };
        let key = if used.contains(&base) {
            let suffix = format!("{:x}", Sha256::digest(task.raw.as_bytes()));
            let mut longer = format!("{base}-{}", &suffix[..8]);
            if longer.len() > topic.len() + 6 + 64 {
                longer = format!("{topic}/task/{}", &suffix[..16]);
            }
            warnings.push(format!(
                "row {} ({:?}) has the same key as an earlier row; it became {longer}",
                task.record, task.title
            ));
            longer
        } else {
            base
        };
        used.insert(key.clone());
        keys.push(key);
    }
    Ok(keys)
}

/// What one prerequisite cell names.
#[derive(Default)]
struct Prerequisites {
    internal: Vec<usize>,
    external: Vec<String>,
    unresolved: Vec<String>,
    references: usize,
    to_self: bool,
}

fn resolve(
    cell: &str,
    own: usize,
    by_id: &BTreeMap<String, usize>,
    by_title: &BTreeMap<String, usize>,
    has_ids: bool,
) -> Prerequisites {
    let mut found = Prerequisites::default();
    let text = notion::strip_links(cell);
    let push_internal = |found: &mut Prerequisites, index: usize| {
        if index == own {
            found.to_self = true;
        } else if !found.internal.contains(&index) {
            found.internal.push(index);
        }
        found.references += 1;
    };
    if has_ids {
        for token in notion::id_tokens(&text) {
            match by_id.get(&token.to_lowercase()) {
                Some(index) => push_internal(&mut found, *index),
                None => {
                    found.external.push(token);
                    found.references += 1;
                }
            }
        }
        // Codes were found: trust them. A cell without any code (a relation to a task whose
        // title has none) goes through the titles below, so it cannot vanish unnoticed.
        if found.references > 0 {
            return found;
        }
    }
    // Match the titles the export contains, longest first, and report whatever is left over.
    let mut chars: Vec<char> = text.chars().collect();
    let mut folded: Vec<char> = chars.iter().copied().map(fold).collect();
    let mut titles: Vec<(&String, &usize)> = by_title.iter().collect();
    titles.sort_by(|a, b| {
        b.0.chars()
            .count()
            .cmp(&a.0.chars().count())
            .then_with(|| a.0.cmp(b.0))
    });
    for (title, index) in titles {
        let needle: Vec<char> = title.chars().collect();
        while let Some(position) = find_chars(&folded, &needle) {
            push_internal(&mut found, *index);
            for slot in position..position + needle.len() {
                chars[slot] = ' ';
                folded[slot] = ' ';
            }
        }
    }
    let remaining: String = chars.into_iter().collect();
    for leftover in remaining.split(',').filter_map(notion::clean) {
        found.unresolved.push(leftover);
        found.references += 1;
    }
    found
}

/// One character, lowercased when that stays one character. Matching compares these, so an
/// offset in the folded text is an offset in the original; `str::to_lowercase` can change
/// the length (`İ`), which would misalign them.
fn fold(character: char) -> char {
    let mut lower = character.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        _ => character,
    }
}

fn fold_text(text: &str) -> String {
    text.chars().map(fold).collect()
}

fn find_chars(haystack: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn rev_of(node: &Node) -> i64 {
    node.rev as i64
}

fn upsert(
    key: &str,
    kind: NodeKind,
    title: String,
    summary: String,
    body: Option<String>,
    attrs: Attrs,
    evidence: Vec<Evidence>,
) -> CnfRecord {
    CnfRecord::Upsert {
        key: key.to_owned(),
        kind,
        title,
        summary,
        body,
        attrs,
        aliases: Vec::new(),
        evidence,
        confidence: None,
        base_rev: 0,
    }
}

/// Checks the new records on top of the existing log, as a write would leave it.
fn validate(existing: &[LoggedRecord], new: &[CnfRecord], errors: &mut Vec<String>) {
    for record in new {
        let checked = serde_json::to_vec(record)
            .map_err(|err| invalid(err.to_string()))
            .and_then(|bytes| CnfRecord::from_json_line(&bytes));
        if let Err(err) = checked {
            errors.push(format!("a record is not valid CNF: {err}"));
            return;
        }
    }
    let mut all: Vec<LoggedRecord> = existing.to_vec();
    all.extend(new.iter().enumerate().map(|(line, record)| LoggedRecord {
        session: "7ZZZZZZZZZZZZZZZZZZZZZZZZZ".to_owned(),
        line: line + 1,
        record: record.clone(),
    }));
    match projection::project(&all) {
        Err(err) => errors.push(format!("the records cannot be added to the log: {err}")),
        Ok(projected) => {
            for conflict in &projected.conflicts {
                errors.push(format!(
                    "{} on {} would conflict: the log is at revision {}",
                    conflict.op, conflict.key, conflict.current_rev
                ));
            }
        }
    }
}

/// Imports the CSV (and rules page) of `options`. Reads and checks everything; writes only
/// when `options.write` is set and the report has no errors.
pub fn run(options: &Options) -> Result<Report> {
    if !slug_ok(&options.topic) {
        return Err(invalid(
            "--topic must be 1-64 lowercase letters, digits and hyphens",
        ));
    }
    if !options.root.is_dir() {
        return Err(invalid(format!(
            "the project directory {} does not exist",
            options.root.display()
        )));
    }
    let mut report = Report {
        root: options.root.display().to_string(),
        csv_name: options
            .csv
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
        ..Report::default()
    };
    let (csv_text, csv_bytes) = read_text(&options.csv)?;
    let src = source_id(&csv_bytes);
    report.source_id = src.clone();
    let records = csv::parse(&csv_text)?;
    let header = records.first().ok_or_else(|| invalid("the CSV is empty"))?;
    let columns: Columns = notion::detect(header, &options.columns)?;
    report.columns = columns
        .header
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    report.ignored_columns = columns.ignored.clone();
    let tasks = notion::read_tasks(&records, &columns);
    report.rows = tasks.len();
    if tasks.is_empty() {
        return Err(invalid("the CSV has no task rows"));
    }
    if !columns.index.contains_key("id") {
        report.warnings.push(
            "no task id column: tasks are keyed by title and prerequisites are matched by title"
                .to_owned(),
        );
    }
    if !columns.index.contains_key("status") {
        report.errors.push(
            "no status column: every task needs a status (use --columns status=<header>)"
                .to_owned(),
        );
    }
    let keys = assign_keys(&options.topic, &tasks, &mut report.warnings)?;

    let mut index = SqliteStore::open_in_memory()?;
    index.rebuild(&options.root)?;
    let existing = op_log::read_records(&options.root)?;
    let existing_edges: BTreeSet<(String, String)> = index
        .edges()?
        .into_iter()
        .filter(|edge| edge.rel == Relation::DependsOn)
        .map(|edge| (edge.from, edge.to))
        .collect();

    let mut by_id = BTreeMap::new();
    let mut by_title = BTreeMap::new();
    for (position, task) in tasks.iter().enumerate() {
        if let Some(id) = &task.id {
            by_id.entry(id.to_lowercase()).or_insert(position);
        }
        by_title.entry(fold_text(&task.title)).or_insert(position);
    }
    let has_ids = columns.index.contains_key("id");

    let mut new: Vec<CnfRecord> = Vec::new();
    let topic_key = format!("{0}/topic/{0}", options.topic);
    if index.node(&topic_key)?.is_none() {
        let title = options
            .topic_title
            .clone()
            .unwrap_or_else(|| options.topic.clone());
        new.push(upsert(
            &topic_key,
            NodeKind::Topic,
            clip(
                &title,
                TITLE_CHARS,
                "the project title",
                &mut report.warnings,
            ),
            clip(
                &format!("Imported from {}.", report.csv_name),
                SUMMARY_CHARS,
                "the project summary",
                &mut report.warnings,
            ),
            None,
            Attrs::new(),
            evidence(&src, 0, &header.raw),
        ));
        report.topic_created = true;
    }

    let mut edges: Vec<CnfRecord> = Vec::new();
    for (position, task) in tasks.iter().enumerate() {
        let key = &keys[position];
        let mut attrs = Attrs::new();
        let note = |what: String, report: &mut Report| report.warnings.push(what);
        match task.status.as_deref() {
            None => report.errors.push(format!(
                "row {} ({:?}) has no status",
                task.record, task.title
            )),
            Some(value) => match notion::parse_status(value, &options.status_map) {
                Some(status) => {
                    attrs.insert("status".into(), json!(status.as_str()));
                }
                None => report.errors.push(format!(
                    "row {} ({:?}): status {value:?} has no meaning here; map it with --status-map \"{value}=<status>\"",
                    task.record, task.title
                )),
            },
        }
        if let Some(value) = &task.importance {
            match notion::parse_importance(value) {
                Some(number) => {
                    attrs.insert("importance".into(), json!(number));
                }
                None => note(
                    format!(
                        "row {}: importance {value:?} was not understood and was left out",
                        task.record
                    ),
                    &mut report,
                ),
            }
        }
        for (field, value) in [("created", &task.created), ("completed", &task.completed)] {
            if let Some(value) = value {
                match notion::parse_date(value) {
                    Some(date) => {
                        attrs.insert(field.into(), json!(date));
                    }
                    None => note(
                        format!(
                            "row {}: {field} date {value:?} was not understood and was left out",
                            task.record
                        ),
                        &mut report,
                    ),
                }
            }
        }
        for (name, value) in [
            ("task_id", &task.id),
            ("environment", &task.environment),
            ("resource_locks", &task.locks),
        ] {
            if let Some(value) = value {
                attrs.insert(
                    name.into(),
                    json!(clip(value, ATTR_CHARS, name, &mut report.warnings)),
                );
            }
        }
        attrs.insert("source".into(), json!("notion"));

        let prerequisites = resolve(&task.prerequisites, position, &by_id, &by_title, has_ids);
        report.prerequisite_refs += prerequisites.references;
        if prerequisites.to_self {
            report.warnings.push(format!(
                "row {}: {:?} lists itself as a prerequisite; ignored",
                task.record, task.title
            ));
        }
        let label = task.id.clone().unwrap_or_else(|| task.title.clone());
        if !prerequisites.external.is_empty() {
            let joined = prerequisites.external.join(", ");
            attrs.insert(
                "external_prerequisites".into(),
                json!(clip(
                    &joined,
                    ATTR_CHARS,
                    "external prerequisites",
                    &mut report.warnings
                )),
            );
            report.external_prerequisites.extend(
                prerequisites
                    .external
                    .iter()
                    .map(|reference| (label.clone(), reference.clone())),
            );
        }
        for reference in &prerequisites.unresolved {
            report
                .unresolved_prerequisites
                .push((label.clone(), reference.clone()));
        }
        for dependency in &prerequisites.internal {
            let to = &keys[*dependency];
            if existing_edges.contains(&(key.clone(), to.clone())) {
                report.edges_existing += 1;
            } else {
                report.edges_new += 1;
                edges.push(CnfRecord::Link {
                    from: key.clone(),
                    rel: Relation::DependsOn,
                    to: to.clone(),
                    evidence: evidence(&src, task.record, &task.raw),
                    confidence: None,
                });
            }
        }

        let title = clip(&task.title, TITLE_CHARS, "a title", &mut report.warnings);
        let summary_source = task.summary.as_deref().unwrap_or(&task.title);
        let summary = clip(
            summary_source,
            SUMMARY_CHARS,
            "a summary",
            &mut report.warnings,
        );
        match index.node(key)? {
            None => {
                report.tasks_created.push(key.clone());
                new.push(upsert(
                    key,
                    NodeKind::Task,
                    title,
                    summary,
                    None,
                    attrs,
                    evidence(&src, task.record, &task.raw),
                ));
            }
            Some(node) if node.kind != NodeKind::Task => report.errors.push(format!(
                "{key} already exists in the log as a {}, not a task",
                node.kind.as_str()
            )),
            Some(node) if node.retired => report.warnings.push(format!(
                "{key} is retired in the log; it was not imported again"
            )),
            Some(node) => {
                let changed_attrs: Attrs = attrs
                    .iter()
                    .filter(|(name, value)| node.attrs.get(*name) != Some(*value))
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect();
                let title_changed = node.title != title;
                let summary_changed = node.summary != summary;
                if !title_changed && !summary_changed && changed_attrs.is_empty() {
                    report.tasks_unchanged += 1;
                } else {
                    report.tasks_updated.push(key.clone());
                    new.push(CnfRecord::Patch {
                        key: key.clone(),
                        title: title_changed.then_some(title),
                        summary: summary_changed.then_some(summary),
                        body: None,
                        clear_body: false,
                        attrs: (!changed_attrs.is_empty()).then_some(changed_attrs),
                        aliases: None,
                        evidence: evidence(&src, task.record, &task.raw),
                        confidence: None,
                        base_rev: rev_of(&node),
                    });
                }
            }
        }
    }
    let imported: BTreeSet<&String> = keys.iter().collect();
    report.tasks_in_log_only = index
        .nodes(&options.topic, Some(NodeKind::Task))?
        .iter()
        .filter(|node| !node.retired && !imported.contains(&node.key))
        .count();
    new.extend(edges);

    if !report.unresolved_prerequisites.is_empty() {
        let message = format!(
            "{} prerequisite reference(s) name no task in the export",
            report.unresolved_prerequisites.len()
        );
        if options.allow_unresolved {
            report
                .warnings
                .push(format!("{message}; they are not recorded"));
        } else {
            report.errors.push(format!(
                "{message}; fix the export or pass --allow-unresolved to import without them"
            ));
        }
    }

    if let Some(path) = &options.rules {
        let (text, bytes) = read_text(path)?;
        let rules_src = source_id(&bytes);
        match rules::parse(&text, options.rules_heading.as_deref()) {
            Err(err) => report.errors.push(err.to_string()),
            Ok(found) => {
                report.rules_found = found.len();
                let mut seen = BTreeSet::new();
                for (position, rule) in found.iter().enumerate() {
                    let key = format!("{}/rule/{}", options.topic, rule.clause.to_lowercase());
                    if !seen.insert(key.clone()) {
                        report
                            .errors
                            .push(format!("the rules page uses clause {} twice", rule.clause));
                        continue;
                    }
                    let title = clip(
                        &rule.title,
                        TITLE_CHARS,
                        "a rule title",
                        &mut report.warnings,
                    );
                    let summary = clip(
                        &rule.text,
                        SUMMARY_CHARS,
                        "a rule summary",
                        &mut report.warnings,
                    );
                    let body = rule.body.as_ref().map(|body| {
                        if body.len() > BODY_BYTES {
                            report
                                .warnings
                                .push(format!("the body of {} was cut", rule.clause));
                            body.chars().take(BODY_BYTES / 4).collect()
                        } else {
                            body.clone()
                        }
                    });
                    let mut attrs = Attrs::new();
                    attrs.insert("clause".into(), json!(rule.clause));
                    match index.node(&key)? {
                        None => {
                            report.rules_created.push(key.clone());
                            new.push(upsert(
                                &key,
                                NodeKind::Rule,
                                title,
                                summary,
                                body,
                                attrs,
                                evidence(&rules_src, position, &rule.raw),
                            ));
                        }
                        // Rules are never edited in place: a different text is a new version
                        // for a person to write, not something an import may do.
                        Some(node)
                            if node.kind == NodeKind::Rule
                                && node.title == title
                                && node.summary == summary
                                && node.body == body =>
                        {
                            report.rules_unchanged += 1;
                        }
                        Some(_) => report.rules_differ.push(key),
                    }
                }
                if !report.rules_differ.is_empty() {
                    report.warnings.push(format!(
                        "{} rule(s) differ from the log and were left alone; write a new version with supersede",
                        report.rules_differ.len()
                    ));
                }
            }
        }
    }

    validate(&existing, &new, &mut report.errors);
    report.records = new.len();

    if options.write && report.errors.is_empty() {
        report.sessions = write_records(&options.root, &src, options.now_ms, &new)?;
        op_log::generate_views(&options.root)?;
        report.wrote = true;
    } else {
        report.records = 0;
    }
    if !report.wrote {
        report.sessions.clear();
    }
    Ok(report)
}

/// A session id for a log file: the time, then 80 bits taken from a hash of the source.
fn session_id(time_ms: u64, seed: &str, number: usize) -> String {
    let mut id = String::with_capacity(26);
    for shift in (0..10).rev() {
        id.push(CROCKFORD[((time_ms >> (shift * 5)) & 31) as usize] as char);
    }
    let digest = Sha256::digest(format!("{seed}/{number}").as_bytes());
    let mut bits: u128 = 0;
    for byte in &digest[..10] {
        bits = (bits << 8) | u128::from(*byte);
    }
    for shift in (0..16).rev() {
        id.push(CROCKFORD[((bits >> (shift * 5)) & 31) as usize] as char);
    }
    id
}

fn write_records(
    root: &Path,
    seed: &str,
    now_ms: u64,
    records: &[CnfRecord],
) -> Result<Vec<String>> {
    let mut sessions = Vec::new();
    for (number, chunk) in records.chunks(RECORDS_PER_SESSION).enumerate() {
        let session = session_id(now_ms + number as u64, seed, number);
        for batch in chunk.chunks(RECORDS_PER_APPEND) {
            op_log::append_records(root, &session, batch)?;
        }
        sessions.push(session);
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_are_valid_ulids_and_sort_by_time() {
        let a = session_id(1_800_000_000_000, "x", 0);
        let b = session_id(1_800_000_000_001, "x", 1);
        assert_eq!(a.len(), 26);
        assert!(a < b);
        assert!(a.bytes().all(|c| CROCKFORD.contains(&c)));
        assert!(matches!(a.as_bytes()[0], b'0'..=b'7'));
        assert_eq!(a, session_id(1_800_000_000_000, "x", 0));
    }

    #[test]
    fn task_codes_become_keys() {
        assert_eq!(id_slug("MPW-WP03").as_deref(), Some("mpw-wp03"));
        assert_eq!(id_slug("MP-R1 / WP04").as_deref(), Some("mp-r1-wp04"));
        assert_eq!(id_slug("---"), None);
    }
}
