//! Deterministic projection of CNF op logs into nodes and edges (`MPW-WP03`).
//!
//! The projection is a pure function of the ordered records, so the SQLite index can be
//! dropped and rebuilt from the log with an identical result.
//!
//! Ordering and conflict rules:
//!
//! * Records are numbered in canonical log order (session ULID, then line). That number is
//!   a node's `created_seq` / `updated_seq`.
//! * Records are applied in causal order: a record waits until every revision it requires
//!   was produced, which is the same resolution `op_log` uses to validate parents. Among
//!   ready records, canonical log order decides.
//! * A write whose `base_rev` is not the node's current revision is a conflict. It is
//!   recorded and not applied, as upstream CNF specifies for a stale `base_rev`. A repeated
//!   `upsert` with `base_rev: 0` and identical content is an idempotent no-op.
//! * `patch.attrs` merges keys into the stored attrs; `patch` carries only changed fields.

use crate::op_log::LoggedRecord;
use crate::record::{Attrs, CnfRecord, NodeKind, Relation};
use crate::{MpwError, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// A projected node: the latest accepted revision of one CNF key.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub key: String,
    /// The CNF topic segment of the key. It identifies the MPW project.
    pub project: String,
    pub kind: NodeKind,
    pub title: String,
    pub summary: String,
    pub body: Option<String>,
    pub attrs: Attrs,
    pub aliases: Vec<String>,
    pub confidence: Option<f64>,
    pub rev: u64,
    pub retired: bool,
    pub retire_reason: Option<String>,
    /// Canonical log position of the record that created the node.
    pub created_seq: u64,
    /// Canonical log position of the last record applied to the node.
    pub updated_seq: u64,
    /// Creation time derived from the creating session's ULID, in Unix milliseconds.
    pub created_at_ms: i64,
}

/// A directed edge `from --rel--> to`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Edge {
    pub from: String,
    pub rel: Relation,
    pub to: String,
}

/// A write that was not applied because its `base_rev` was stale.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Conflict {
    pub seq: u64,
    pub session: String,
    pub line: usize,
    pub key: String,
    pub op: &'static str,
    pub base_rev: u64,
    pub current_rev: u64,
}

/// The complete projected state of a project log.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    pub nodes: BTreeMap<String, Node>,
    pub edges: BTreeSet<Edge>,
    pub conflicts: Vec<Conflict>,
    pub record_count: usize,
}

/// Returns the project (topic) segment of a CNF key.
pub fn project_of(key: &str) -> &str {
    key.split('/').next().unwrap_or(key)
}

/// Decodes the 48-bit millisecond timestamp in the first ten characters of a session ULID.
pub fn ulid_timestamp_ms(session: &str) -> Option<i64> {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let prefix = session.get(..10)?;
    let mut value: u64 = 0;
    for byte in prefix.bytes() {
        let digit = ALPHABET.iter().position(|&candidate| candidate == byte)?;
        value = value.checked_mul(32)?.checked_add(digit as u64)?;
    }
    i64::try_from(value).ok()
}

/// Parses `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SS[.fff][Z]` (UTC) into Unix milliseconds.
pub fn parse_timestamp(value: &str) -> Option<i64> {
    let (date, time) = match value.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (value, None),
    };
    let mut parts = date.split('-');
    let year: i64 = parts.next().filter(|p| p.len() == 4)?.parse().ok()?;
    let month: i64 = parts.next().filter(|p| p.len() == 2)?.parse().ok()?;
    let day: i64 = parts.next().filter(|p| p.len() == 2)?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || day < 1 || day > days_in(year, month)
    {
        return None;
    }
    let mut millis = days_from_civil(year, month, day) * 86_400_000;
    if let Some(time) = time {
        let time = time.strip_suffix('Z').unwrap_or(time);
        let (clock, fraction) = match time.split_once('.') {
            Some((clock, fraction)) => (clock, Some(fraction)),
            None => (time, None),
        };
        let mut parts = clock.split(':');
        let hour: i64 = parts.next().filter(|p| p.len() == 2)?.parse().ok()?;
        let minute: i64 = parts.next().filter(|p| p.len() == 2)?.parse().ok()?;
        let second: i64 = parts.next().filter(|p| p.len() == 2)?.parse().ok()?;
        if parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        millis += ((hour * 60 + minute) * 60 + second) * 1000;
        if let Some(fraction) = fraction {
            if fraction.is_empty()
                || fraction.len() > 9
                || !fraction.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let padded = format!("{fraction:0<3}");
            millis += padded[..3].parse::<i64>().ok()?;
        }
    }
    Some(millis)
}

fn days_in(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

struct Fields<'a> {
    kind: NodeKind,
    title: &'a str,
    summary: &'a str,
    body: Option<&'a str>,
    attrs: &'a Attrs,
    aliases: &'a [String],
    confidence: Option<f64>,
}

#[derive(Default)]
struct Projector {
    out: Projection,
}

/// Projects canonically ordered records into nodes, edges and conflicts.
///
/// Fails when a record's parents never resolve, or when `depends_on` or `supersedes`
/// edges form a cycle (both relations must stay DAGs).
pub fn project(records: &[LoggedRecord]) -> Result<Projection> {
    let mut projector = Projector::default();
    projector.out.record_count = records.len();
    let mut produced: BTreeSet<(&str, u64)> = BTreeSet::new();
    let mut remaining: Vec<usize> = (0..records.len()).collect();
    while !remaining.is_empty() {
        let before = remaining.len();
        let mut deferred = Vec::new();
        for &index in &remaining {
            let record = &records[index].record;
            let ready = record
                .required_revisions()
                .into_iter()
                .flatten()
                .all(|revision| produced.contains(&revision));
            if !ready {
                deferred.push(index);
                continue;
            }
            projector.apply(index as u64, &records[index]);
            if let Some(revision) = record.produced_revision() {
                produced.insert(revision);
            }
        }
        if deferred.len() == before {
            let first = &records[deferred[0]];
            return Err(MpwError::ContractViolation(format!(
                "{}:{}: missing or unresolved parent revision",
                first.session, first.line
            )));
        }
        remaining = deferred;
    }
    projector.out.conflicts.sort_by_key(|conflict| conflict.seq);
    ensure_acyclic(&projector.out.edges, Relation::DependsOn)?;
    ensure_acyclic(&projector.out.edges, Relation::Supersedes)?;
    Ok(projector.out)
}

impl Projector {
    fn apply(&mut self, seq: u64, logged: &LoggedRecord) {
        let created_at_ms = ulid_timestamp_ms(&logged.session).unwrap_or(0);
        match &logged.record {
            CnfRecord::Upsert {
                key,
                kind,
                title,
                summary,
                body,
                attrs,
                aliases,
                confidence,
                base_rev,
                ..
            } => {
                let fields = Fields {
                    kind: *kind,
                    title,
                    summary,
                    body: body.as_deref(),
                    attrs,
                    aliases,
                    confidence: *confidence,
                };
                self.write(
                    seq,
                    created_at_ms,
                    logged,
                    "upsert",
                    key,
                    *base_rev,
                    &fields,
                );
            }
            CnfRecord::Supersede {
                key,
                kind,
                supersedes,
                title,
                summary,
                body,
                attrs,
                aliases,
                confidence,
                base_rev,
                ..
            } => {
                let fields = Fields {
                    kind: *kind,
                    title,
                    summary,
                    body: body.as_deref(),
                    attrs,
                    aliases,
                    confidence: *confidence,
                };
                if self.write(
                    seq,
                    created_at_ms,
                    logged,
                    "supersede",
                    key,
                    *base_rev,
                    &fields,
                ) {
                    self.out.edges.insert(Edge {
                        from: key.clone(),
                        rel: Relation::Supersedes,
                        to: supersedes.clone(),
                    });
                }
            }
            CnfRecord::Patch {
                key,
                title,
                summary,
                body,
                clear_body,
                attrs,
                aliases,
                confidence,
                base_rev,
                ..
            } => {
                if let Some(node) = self.current(seq, logged, "patch", key, *base_rev) {
                    if let Some(title) = title {
                        node.title.clone_from(title);
                    }
                    if let Some(summary) = summary {
                        node.summary.clone_from(summary);
                    }
                    if *clear_body {
                        node.body = None;
                    } else if let Some(body) = body {
                        node.body = Some(body.clone());
                    }
                    if let Some(attrs) = attrs {
                        node.attrs.extend(attrs.clone());
                    }
                    if let Some(aliases) = aliases {
                        node.aliases.clone_from(aliases);
                    }
                    if let Some(confidence) = confidence {
                        node.confidence = Some(*confidence);
                    }
                    node.rev += 1;
                    node.updated_seq = seq;
                }
            }
            CnfRecord::Retire {
                key,
                reason,
                base_rev,
                ..
            } => {
                if let Some(node) = self.current(seq, logged, "retire", key, *base_rev) {
                    node.retired = true;
                    node.retire_reason.clone_from(reason);
                    node.rev += 1;
                    node.updated_seq = seq;
                }
            }
            CnfRecord::Link { from, rel, to, .. } => {
                self.out.edges.insert(Edge {
                    from: from.clone(),
                    rel: *rel,
                    to: to.clone(),
                });
            }
            CnfRecord::Unlink { from, rel, to, .. } => {
                self.out.edges.remove(&Edge {
                    from: from.clone(),
                    rel: *rel,
                    to: to.clone(),
                });
            }
        }
    }

    /// Returns the node when `base_rev` is current; otherwise records a conflict.
    fn current(
        &mut self,
        seq: u64,
        logged: &LoggedRecord,
        op: &'static str,
        key: &str,
        base_rev: i64,
    ) -> Option<&mut Node> {
        let base_rev = base_rev as u64;
        let current_rev = self.out.nodes.get(key).map_or(0, |node| node.rev);
        if current_rev == base_rev && current_rev > 0 {
            return self.out.nodes.get_mut(key);
        }
        self.conflict(seq, logged, op, key, base_rev, current_rev);
        None
    }

    fn conflict(
        &mut self,
        seq: u64,
        logged: &LoggedRecord,
        op: &'static str,
        key: &str,
        base_rev: u64,
        current_rev: u64,
    ) {
        self.out.conflicts.push(Conflict {
            seq,
            session: logged.session.clone(),
            line: logged.line,
            key: key.to_owned(),
            op,
            base_rev,
            current_rev,
        });
    }

    /// Creates or replaces a node. Returns whether the record was accepted.
    #[allow(clippy::too_many_arguments)]
    fn write(
        &mut self,
        seq: u64,
        created_at_ms: i64,
        logged: &LoggedRecord,
        op: &'static str,
        key: &str,
        base_rev: i64,
        fields: &Fields<'_>,
    ) -> bool {
        let base_rev = base_rev as u64;
        match self.out.nodes.get_mut(key) {
            None if base_rev == 0 => {
                self.out.nodes.insert(
                    key.to_owned(),
                    Node {
                        key: key.to_owned(),
                        project: project_of(key).to_owned(),
                        kind: fields.kind,
                        title: fields.title.to_owned(),
                        summary: fields.summary.to_owned(),
                        body: fields.body.map(str::to_owned),
                        attrs: fields.attrs.clone(),
                        aliases: fields.aliases.to_vec(),
                        confidence: fields.confidence,
                        rev: 1,
                        retired: false,
                        retire_reason: None,
                        created_seq: seq,
                        updated_seq: seq,
                        created_at_ms,
                    },
                );
                true
            }
            Some(node) if node.rev == base_rev && base_rev > 0 => {
                node.kind = fields.kind;
                node.title = fields.title.to_owned();
                node.summary = fields.summary.to_owned();
                node.body = fields.body.map(str::to_owned);
                node.attrs = fields.attrs.clone();
                node.aliases = fields.aliases.to_vec();
                node.confidence = fields.confidence;
                node.retired = false;
                node.retire_reason = None;
                node.rev += 1;
                node.updated_seq = seq;
                true
            }
            Some(node) if base_rev == 0 && same_content(node, fields) => true,
            existing => {
                let current_rev = existing.map_or(0, |node| node.rev);
                self.conflict(seq, logged, op, key, base_rev, current_rev);
                false
            }
        }
    }
}

fn same_content(node: &Node, fields: &Fields<'_>) -> bool {
    node.kind == fields.kind
        && node.title == fields.title
        && node.summary == fields.summary
        && node.body.as_deref() == fields.body
        && &node.attrs == fields.attrs
        && node.aliases == fields.aliases
        && node.confidence == fields.confidence
        && !node.retired
}

fn ensure_acyclic(edges: &BTreeSet<Edge>, relation: Relation) -> Result<()> {
    let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut successors: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in edges.iter().filter(|edge| edge.rel == relation) {
        indegree.entry(&edge.from).or_insert(0);
        *indegree.entry(&edge.to).or_insert(0) += 1;
        successors.entry(&edge.from).or_default().push(&edge.to);
    }
    let mut queue: VecDeque<&str> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(key, _)| *key)
        .collect();
    while let Some(key) = queue.pop_front() {
        indegree.remove(key);
        for next in successors.get(key).into_iter().flatten() {
            if let Some(degree) = indegree.get_mut(next) {
                *degree -= 1;
                if *degree == 0 {
                    queue.push_back(next);
                }
            }
        }
    }
    if indegree.is_empty() {
        return Ok(());
    }
    let involved: Vec<&str> = indegree.keys().copied().take(5).collect();
    Err(MpwError::ContractViolation(format!(
        "{} edges contain a cycle involving {}",
        relation.as_str(),
        involved.join(", ")
    )))
}

/// Reads a string attr.
pub(crate) fn attr_str<'a>(attrs: &'a Attrs, name: &str) -> Option<&'a str> {
    match attrs.get(name) {
        Some(Value::String(value)) => Some(value),
        _ => None,
    }
}

/// Reads a numeric attr.
pub(crate) fn attr_f64(attrs: &Attrs, name: &str) -> Option<f64> {
    match attrs.get(name) {
        Some(Value::Number(value)) => value.as_f64(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dates_and_datetimes() {
        assert_eq!(parse_timestamp("1970-01-01"), Some(0));
        assert_eq!(parse_timestamp("1970-01-02T00:00:01Z"), Some(86_401_000));
        assert_eq!(
            parse_timestamp("2026-12-01T10:57:00.5Z"),
            Some(1_796_122_620_500)
        );
        assert_eq!(parse_timestamp("2024-02-29"), Some(1_709_164_800_000));
        for invalid in [
            "2026-02-29",
            "2026-13-01",
            "2026-1-01",
            "x",
            "2026-12-01T25:00:00Z",
            "",
        ] {
            assert_eq!(parse_timestamp(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn decodes_ulid_time() {
        assert_eq!(ulid_timestamp_ms("00000000000000000000000000"), Some(0));
        // Cross-checked with an independent Crockford base32 decode.
        assert_eq!(
            ulid_timestamp_ms("01AN4Z07BY79KA1307SR9X4MV3"),
            Some(1_465_824_320_894)
        );
        assert_eq!(
            ulid_timestamp_ms("01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            Some(1_469_922_850_259)
        );
        assert_eq!(ulid_timestamp_ms("short"), None);
    }

    #[test]
    fn project_is_the_key_topic() {
        assert_eq!(project_of("mpw/task/wp03"), "mpw");
    }
}
