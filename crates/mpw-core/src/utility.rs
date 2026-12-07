//! Clause utility scoring, eviction, contradiction linting, and deterministic lesson dedup
//! (`MPW-WP14`, `docs/design/context-compiler.md`).
//!
//! * **Utility scoring:** derives a bounded deterministic score in `[0.0, 1.0]` per effective
//!   rule from ledger review citations, direct WP13 review findings (P0/P1/P2), and dormant
//!   clean-dispatch decay. No wall clock or randomness is used.
//! * **Eviction:** rules scoring below [`UtilityPolicy::eviction_threshold`] (unless pinned)
//!   are marked for eviction from the compiled prompt set while remaining untouched in the
//!   append-only op log and rule chain.
//! * **Contradiction lint:** detects direct active-active contradictions, self-contradictions,
//!   editorial-inherited active contradictions, unresolved duplicate active clauses, and stale
//!   contradiction edges.
//! * **Deterministic lesson dedup:** collapses repeated [`LessonCandidate`]s across tasks/runs
//!   using [`deterministic_lesson_key`], merging evidence and scopes regardless of input order,
//!   and flags matches against active rules in the chain.

use crate::distiller::{deterministic_lesson_key, LessonCandidate};
use crate::ledger;
use crate::projection::{attr_f64, attr_str, Edge};
use crate::record::{Evidence, Relation};
use crate::reviewer::{FindingSeverity, ReviewFinding};
use crate::ruleset::{ChainEntry, EffectiveRule, EffectiveRuleset, RuleChange};
use crate::{MpwError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Default baseline utility when a rule defines no explicit `attrs.utility`.
pub const DEFAULT_BASE_UTILITY: f64 = 0.5;
/// Default eviction threshold below which non-pinned rules leave the compiled set.
pub const DEFAULT_EVICTION_THRESHOLD: f64 = 0.2;

/// Tuning parameters for deterministic per-clause utility scoring and eviction.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct UtilityPolicy {
    pub default_base_utility: f64,
    pub eviction_threshold: f64,
    /// Weight multiplied by `ln(1 + ledger_citations)`.
    pub ledger_citation_weight: f64,
    pub p0_finding_weight: f64,
    pub p1_finding_weight: f64,
    pub p2_finding_weight: f64,
    pub max_citation_boost: f64,
    /// Decay per clean dispatch when a clause has zero citations across the window.
    pub dormant_decay_per_dispatch: f64,
    /// Milder decay per clean dispatch when a clause has been cited at least once.
    pub cited_decay_per_dispatch: f64,
    pub max_decay: f64,
}

impl Default for UtilityPolicy {
    fn default() -> Self {
        Self {
            default_base_utility: DEFAULT_BASE_UTILITY,
            eviction_threshold: DEFAULT_EVICTION_THRESHOLD,
            ledger_citation_weight: 0.15,
            p0_finding_weight: 0.25,
            p1_finding_weight: 0.15,
            p2_finding_weight: 0.06,
            max_citation_boost: 0.50,
            dormant_decay_per_dispatch: 0.04,
            cited_decay_per_dispatch: 0.015,
            max_decay: 0.45,
        }
    }
}

impl UtilityPolicy {
    pub fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("default_base_utility", self.default_base_utility),
            ("eviction_threshold", self.eviction_threshold),
            ("ledger_citation_weight", self.ledger_citation_weight),
            ("p0_finding_weight", self.p0_finding_weight),
            ("p1_finding_weight", self.p1_finding_weight),
            ("p2_finding_weight", self.p2_finding_weight),
            ("max_citation_boost", self.max_citation_boost),
            (
                "dormant_decay_per_dispatch",
                self.dormant_decay_per_dispatch,
            ),
            ("cited_decay_per_dispatch", self.cited_decay_per_dispatch),
            ("max_decay", self.max_decay),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(MpwError::InvalidInput(format!(
                    "utility policy {name} must be a non-negative finite number"
                )));
            }
        }
        if self.eviction_threshold > 1.0 || self.default_base_utility > 1.0 {
            return Err(MpwError::InvalidInput(
                "utility thresholds and defaults must be in [0.0, 1.0]".into(),
            ));
        }
        Ok(())
    }
}

/// Computed utility and eviction decision for one effective rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClauseUtility {
    pub key: String,
    pub clause: String,
    pub base_utility: f64,
    pub ledger_citations: u64,
    pub review_p0: u32,
    pub review_p1: u32,
    pub review_p2: u32,
    pub clean_dispatches_without_citation: u64,
    pub rework_dispatches_with_citation: u64,
    pub score: f64,
    pub pinned: bool,
    pub evict: bool,
}

fn is_pinned(rule: &EffectiveRule) -> bool {
    match rule.attrs.get("pinned") {
        Some(serde_json::Value::Bool(value)) => *value,
        Some(serde_json::Value::String(value)) => value.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn round6(value: f64) -> f64 {
    (value * 1_000_000.0).round() / 1_000_000.0
}

fn clause_matches_key(rule: &EffectiveRule, candidate: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    if rule.key == trimmed {
        return true;
    }
    rule.clause
        .as_deref()
        .is_some_and(|clause| clause.eq_ignore_ascii_case(trimmed))
}

/// Computes deterministic per-clause utility scores from ledger entries and review findings.
///
/// Keyed by `rule.key` so compiler lookups are O(log n) and deterministic.
pub fn score_clause_utilities(
    ruleset: &EffectiveRuleset,
    ledger_entries: &[ledger::Entry],
    review_findings: &[ReviewFinding],
    policy: &UtilityPolicy,
) -> Result<BTreeMap<String, ClauseUtility>> {
    policy.validate()?;
    let project_prefix = format!("{}/", ruleset.project);
    let project_entries: Vec<&ledger::Entry> = ledger_entries
        .iter()
        .filter(|entry| {
            entry.task_id.starts_with(&project_prefix)
                || entry.task_id == ruleset.project
                || ruleset.rules.iter().any(|rule| {
                    entry
                        .review
                        .review_findings_by_clause
                        .keys()
                        .any(|clause| clause_matches_key(rule, clause))
                })
        })
        .collect();

    let mut out = BTreeMap::new();
    for rule in &ruleset.rules {
        let label = rule.clause.as_deref().unwrap_or(&rule.key).to_owned();
        let base_utility = match rule.attrs.get("utility") {
            None => policy.default_base_utility,
            Some(_) => attr_f64(&rule.attrs, "utility")
                .filter(|value| value.is_finite())
                .ok_or_else(|| {
                    MpwError::ContractViolation(format!("rule {label}: utility must be a number"))
                })?
                .clamp(0.0, 1.0),
        };
        let pinned = is_pinned(rule);

        let mut ledger_citations: u64 = 0;
        let mut clean_dispatches_without_citation: u64 = 0;
        let mut rework_dispatches_with_citation: u64 = 0;
        for entry in &project_entries {
            let cited: u64 = entry
                .review
                .review_findings_by_clause
                .iter()
                .filter(|(clause, _)| clause_matches_key(rule, clause))
                .map(|(_, count)| u64::from(*count))
                .sum();
            if cited > 0 {
                ledger_citations = ledger_citations.saturating_add(cited);
                if entry.review.rework_count > 0 {
                    rework_dispatches_with_citation =
                        rework_dispatches_with_citation.saturating_add(1);
                }
            } else if entry.review.rework_count == 0 && entry.review.first_pass_ci != Some(false) {
                clean_dispatches_without_citation =
                    clean_dispatches_without_citation.saturating_add(1);
            }
        }

        let mut review_p0: u32 = 0;
        let mut review_p1: u32 = 0;
        let mut review_p2: u32 = 0;
        for finding in review_findings {
            if finding
                .clause
                .as_deref()
                .is_some_and(|clause| clause_matches_key(rule, clause))
            {
                match finding.severity {
                    FindingSeverity::P0 => review_p0 = review_p0.saturating_add(1),
                    FindingSeverity::P1 => review_p1 = review_p1.saturating_add(1),
                    FindingSeverity::P2 => review_p2 = review_p2.saturating_add(1),
                }
            }
        }

        let total_citations = ledger_citations
            .saturating_add(u64::from(review_p0))
            .saturating_add(u64::from(review_p1))
            .saturating_add(u64::from(review_p2));
        let citation_boost = (policy.ledger_citation_weight * (1.0 + ledger_citations as f64).ln()
            + policy.p0_finding_weight * f64::from(review_p0)
            + policy.p1_finding_weight * f64::from(review_p1)
            + policy.p2_finding_weight * f64::from(review_p2))
        .min(policy.max_citation_boost);
        let decay_rate = if total_citations == 0 {
            policy.dormant_decay_per_dispatch
        } else {
            policy.cited_decay_per_dispatch
        };
        let decay = (decay_rate * clean_dispatches_without_citation as f64).min(policy.max_decay);
        let score = round6((base_utility + citation_boost - decay).clamp(0.0, 1.0));
        let evict = !pinned && score < policy.eviction_threshold;

        out.insert(
            rule.key.clone(),
            ClauseUtility {
                key: rule.key.clone(),
                clause: label,
                base_utility,
                ledger_citations,
                review_p0,
                review_p1,
                review_p2,
                clean_dispatches_without_citation,
                rework_dispatches_with_citation,
                score,
                pinned,
                evict,
            },
        );
    }
    Ok(out)
}

/// Severity of a contradiction or chain-hygiene lint issue.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LintSeverity {
    Error,
    Warning,
}

/// Category of contradiction lint issue.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContradictionKind {
    /// Two effective rules directly joined by a `contradicts` edge.
    ActiveDirect,
    /// A rule contradicts itself.
    SelfContradiction,
    /// An active rule only made an editorial change over an ancestor that contradicts another active rule.
    InheritedEditorial,
    /// An active rule supersedes an ancestor that contradicted another active rule (verify resolution).
    InheritedFromAncestor,
    /// Multiple effective rules share the exact same clause ID (e.g. unresolved fork or duplicate).
    DuplicateActiveClause,
    /// A `contradicts` edge touches a retired/superseded rule in scope.
    StaleContradictionEdge,
}

/// One deterministic lint finding.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ContradictionIssue {
    pub severity: LintSeverity,
    pub kind: ContradictionKind,
    pub from_key: String,
    pub to_key: String,
    pub clause_a: Option<String>,
    pub clause_b: Option<String>,
    pub message: String,
}

/// Complete contradiction lint report for a ruleset and its chain.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ContradictionReport {
    pub issues: Vec<ContradictionIssue>,
}

impl ContradictionReport {
    pub fn has_errors(&self) -> bool {
        self.issues
            .iter()
            .any(|issue| issue.severity == LintSeverity::Error)
    }

    pub fn errors(&self) -> impl Iterator<Item = &ContradictionIssue> {
        self.issues
            .iter()
            .filter(|issue| issue.severity == LintSeverity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &ContradictionIssue> {
        self.issues
            .iter()
            .filter(|issue| issue.severity == LintSeverity::Warning)
    }
}

/// Lints `contradicts` edges and active clause conflicts across `ruleset`, `chain`, and `edges`.
pub fn lint_contradictions(
    ruleset: &EffectiveRuleset,
    chain: &[ChainEntry],
    edges: &[Edge],
) -> ContradictionReport {
    let active_by_key: BTreeMap<&str, &EffectiveRule> = ruleset
        .rules
        .iter()
        .map(|rule| (rule.key.as_str(), rule))
        .collect();
    let chain_by_key: BTreeMap<&str, &ChainEntry> = chain
        .iter()
        .map(|entry| (entry.key.as_str(), entry))
        .collect();

    let mut issues: BTreeSet<ContradictionIssue> = BTreeSet::new();
    let mut direct_pairs: BTreeSet<(String, String)> = BTreeSet::new();

    for edge in edges
        .iter()
        .filter(|edge| edge.rel == Relation::Contradicts)
    {
        let from = edge.from.as_str();
        let to = edge.to.as_str();
        let from_active = active_by_key.get(from).copied();
        let to_active = active_by_key.get(to).copied();

        if from == to && from_active.is_some() {
            let clause = from_active.and_then(|rule| rule.clause.clone());
            issues.insert(ContradictionIssue {
                severity: LintSeverity::Error,
                kind: ContradictionKind::SelfContradiction,
                from_key: edge.from.clone(),
                to_key: edge.to.clone(),
                clause_a: clause.clone(),
                clause_b: clause,
                message: format!(
                    "rule {} contradicts itself; supersede or retire it",
                    edge.from
                ),
            });
            continue;
        }

        if let (Some(a), Some(b)) = (from_active, to_active) {
            let pair = canonical_pair(&a.key, &b.key);
            if direct_pairs.insert(pair) {
                issues.insert(ContradictionIssue {
                    severity: LintSeverity::Error,
                    kind: ContradictionKind::ActiveDirect,
                    from_key: edge.from.clone(),
                    to_key: edge.to.clone(),
                    clause_a: a.clause.clone(),
                    clause_b: b.clause.clone(),
                    message: format!(
                        "rules {} and {} contradict each other; supersede or retire one",
                        edge.from, edge.to
                    ),
                });
            }
            continue;
        }

        // Check whether a contradiction edge on an ancestor in `chain` still reaches active heads.
        let from_in_scope = from_active.is_some() || chain_by_key.contains_key(from);
        let to_in_scope = to_active.is_some() || chain_by_key.contains_key(to);
        if from_in_scope && to_in_scope {
            let from_heads = active_descendants(from, &active_by_key, &chain_by_key);
            let to_heads = active_descendants(to, &active_by_key, &chain_by_key);
            if from_heads.is_empty() || to_heads.is_empty() {
                issues.insert(ContradictionIssue {
                    severity: LintSeverity::Warning,
                    kind: ContradictionKind::StaleContradictionEdge,
                    from_key: edge.from.clone(),
                    to_key: edge.to.clone(),
                    clause_a: chain_by_key
                        .get(from)
                        .and_then(|entry| entry.clause.clone()),
                    clause_b: chain_by_key.get(to).and_then(|entry| entry.clause.clone()),
                    message: format!(
                        "stale contradicts edge between {} and {} (at least one side is inactive)",
                        edge.from, edge.to
                    ),
                });
            } else {
                for (head_a, editorial_only_a) in &from_heads {
                    for (head_b, editorial_only_b) in &to_heads {
                        if head_a == head_b {
                            continue;
                        }
                        let pair = canonical_pair(head_a, head_b);
                        if direct_pairs.contains(&pair) {
                            continue;
                        }
                        let (severity, kind, reason) = if *editorial_only_a && *editorial_only_b {
                            (
                                LintSeverity::Error,
                                ContradictionKind::InheritedEditorial,
                                format!(
                                    "active rules {head_a} and {head_b} inherit unresolved contradiction from {} <-> {} via editorial-only changes",
                                    edge.from, edge.to
                                ),
                            )
                        } else {
                            (
                                LintSeverity::Warning,
                                ContradictionKind::InheritedFromAncestor,
                                format!(
                                    "active rules {head_a} and {head_b} descend from contradicting ancestors {} <-> {}; verify resolution",
                                    edge.from, edge.to
                                ),
                            )
                        };
                        issues.insert(ContradictionIssue {
                            severity,
                            kind,
                            from_key: (*head_a).to_owned(),
                            to_key: (*head_b).to_owned(),
                            clause_a: active_by_key
                                .get(head_a)
                                .and_then(|rule| rule.clause.clone()),
                            clause_b: active_by_key
                                .get(head_b)
                                .and_then(|rule| rule.clause.clone()),
                            message: reason,
                        });
                    }
                }
            }
        }
    }

    // Detect duplicate active rules sharing the exact same normalized clause ID.
    let mut by_clause: BTreeMap<String, Vec<&EffectiveRule>> = BTreeMap::new();
    for rule in &ruleset.rules {
        if let Some(clause) = rule
            .clause
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            by_clause
                .entry(clause.to_ascii_uppercase())
                .or_default()
                .push(rule);
        }
    }
    for (clause_id, rules) in by_clause {
        if rules.len() > 1 {
            for window in rules.windows(2) {
                let (a, b) = (window[0], window[1]);
                issues.insert(ContradictionIssue {
                    severity: LintSeverity::Warning,
                    kind: ContradictionKind::DuplicateActiveClause,
                    from_key: a.key.clone(),
                    to_key: b.key.clone(),
                    clause_a: a.clause.clone(),
                    clause_b: b.clause.clone(),
                    message: format!(
                        "multiple active rules share clause {clause_id}: {} and {} (merge fork or supersede)",
                        a.key, b.key
                    ),
                });
            }
        }
    }

    ContradictionReport {
        issues: issues.into_iter().collect(),
    }
}

fn canonical_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
}

/// Finds active rule heads reachable from `start` via `superseded_by`, tracking whether
/// every step along the path was `RuleChange::Editorial` (or zero steps if `start` is active).
fn active_descendants<'a>(
    start: &'a str,
    active_by_key: &BTreeMap<&'a str, &'a EffectiveRule>,
    chain_by_key: &BTreeMap<&'a str, &'a ChainEntry>,
) -> Vec<(&'a str, bool)> {
    let mut results: BTreeMap<&'a str, bool> = BTreeMap::new();
    let mut visited: BTreeSet<&'a str> = BTreeSet::new();
    let mut stack: Vec<(&'a str, bool)> = vec![(start, true)];
    while let Some((key, editorial_only)) = stack.pop() {
        if !visited.insert(key) {
            continue;
        }
        if active_by_key.contains_key(key) {
            results
                .entry(key)
                .and_modify(|existing| *existing |= editorial_only)
                .or_insert(editorial_only);
        }
        if let Some(entry) = chain_by_key.get(key) {
            for next in &entry.superseded_by {
                let next_editorial = chain_by_key
                    .get(next.as_str())
                    .is_some_and(|child| child.change == Some(RuleChange::Editorial));
                stack.push((next.as_str(), editorial_only && next_editorial));
            }
        }
    }
    results.into_iter().collect()
}

/// One deduplicated lesson merged across one or more tasks/distillation runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeduplicatedLesson {
    pub deterministic_key: String,
    pub candidate: LessonCandidate,
    pub support_count: usize,
    pub source_tasks: Vec<String>,
    /// Key of an already-active rule in the chain matching this deterministic key or clause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_rule_key: Option<String>,
}

/// Summary of deterministic lesson deduplication across runs/batches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DedupReport {
    pub lessons: Vec<DeduplicatedLesson>,
    pub input_count: usize,
    pub unique_count: usize,
    pub merged_duplicates: usize,
    pub matched_existing_rules: usize,
}

/// Deduplicates `(task_key, LessonCandidate)` items across runs via [`deterministic_lesson_key`].
///
/// Output is strictly deterministic and independent of input order: evidence spans, scopes,
/// and source tasks are merged and sorted canonically. If `existing_ruleset` is supplied,
/// candidates matching an already-active rule by deterministic key or clause ID record its key.
pub fn deduplicate_lessons(
    topic: &str,
    items: &[(String, LessonCandidate)],
    existing_ruleset: Option<&EffectiveRuleset>,
) -> DedupReport {
    let mut active_index: BTreeMap<String, String> = BTreeMap::new();
    let mut active_by_clause: BTreeMap<String, String> = BTreeMap::new();
    if let Some(ruleset) = existing_ruleset {
        for rule in &ruleset.rules {
            if let Some(stored_key) = attr_str(&rule.attrs, "lesson_key") {
                active_index
                    .entry(stored_key.to_owned())
                    .or_insert_with(|| rule.key.clone());
            }
            let derived = deterministic_lesson_key(topic, rule.clause.as_deref(), &rule.title);
            active_index
                .entry(derived)
                .or_insert_with(|| rule.key.clone());
            if let Some(clause) = rule
                .clause
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
            {
                active_by_clause
                    .entry(clause.to_ascii_uppercase())
                    .or_insert_with(|| rule.key.clone());
            }
        }
    }

    struct Acc {
        candidate: LessonCandidate,
        support_count: usize,
        source_tasks: BTreeSet<String>,
        roles: BTreeSet<String>,
        kinds: BTreeSet<String>,
        paths: BTreeSet<String>,
        evidence: BTreeMap<(String, i64, [i64; 2], String), Evidence>,
    }

    let mut groups: BTreeMap<String, Acc> = BTreeMap::new();
    for (task_key, candidate) in items {
        let key = deterministic_lesson_key(topic, candidate.clause.as_deref(), &candidate.title);
        let acc = groups.entry(key.clone()).or_insert_with(|| {
            let mut base = candidate.clone();
            base.deterministic_key = key.clone();
            base.clause = base
                .clause
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_ascii_uppercase);
            base.roles.clear();
            base.kinds.clear();
            base.paths.clear();
            base.evidence.clear();
            Acc {
                candidate: base,
                support_count: 0,
                source_tasks: BTreeSet::new(),
                roles: BTreeSet::new(),
                kinds: BTreeSet::new(),
                paths: BTreeSet::new(),
                evidence: BTreeMap::new(),
            }
        });
        acc.support_count += 1;
        if !task_key.trim().is_empty() {
            acc.source_tasks.insert(task_key.trim().to_owned());
        }
        // Choose canonical title/summary/rationale deterministically (lexicographically smallest
        // so shuffling input order never changes output).
        if candidate.title < acc.candidate.title {
            acc.candidate.title = candidate.title.clone();
        }
        if candidate.rule_summary < acc.candidate.rule_summary {
            acc.candidate.rule_summary = candidate.rule_summary.clone();
        }
        if candidate.rationale < acc.candidate.rationale {
            acc.candidate.rationale = candidate.rationale.clone();
        }
        if let Some(clause) = candidate
            .clause
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_ascii_uppercase)
        {
            match &mut acc.candidate.clause {
                None => acc.candidate.clause = Some(clause),
                Some(existing) if clause < *existing => *existing = clause,
                Some(_) => {}
            }
        }
        for role in &candidate.roles {
            acc.roles.insert(role.trim().to_ascii_lowercase());
        }
        for kind in &candidate.kinds {
            acc.kinds.insert(kind.trim().to_owned());
        }
        for path in &candidate.paths {
            acc.paths.insert(path.trim().to_owned());
        }
        for ev in &candidate.evidence {
            let ev_key = (ev.src.clone(), ev.msg, ev.span, ev.sha.clone());
            acc.evidence.entry(ev_key).or_insert_with(|| ev.clone());
        }
    }

    let mut matched_existing_rules = 0usize;
    let lessons: Vec<DeduplicatedLesson> = groups
        .into_iter()
        .map(|(key, mut acc)| {
            acc.candidate.roles = acc.roles.into_iter().filter(|s| !s.is_empty()).collect();
            acc.candidate.kinds = acc.kinds.into_iter().filter(|s| !s.is_empty()).collect();
            acc.candidate.paths = acc.paths.into_iter().filter(|s| !s.is_empty()).collect();
            acc.candidate.evidence = acc.evidence.into_values().collect();
            let existing_rule_key = active_index.get(&key).cloned().or_else(|| {
                acc.candidate
                    .clause
                    .as_deref()
                    .and_then(|clause| active_by_clause.get(&clause.trim().to_ascii_uppercase()))
                    .cloned()
            });
            if existing_rule_key.is_some() {
                matched_existing_rules += 1;
            }
            DeduplicatedLesson {
                deterministic_key: key,
                candidate: acc.candidate,
                support_count: acc.support_count,
                source_tasks: acc.source_tasks.into_iter().collect(),
                existing_rule_key,
            }
        })
        .collect();

    let input_count = items.len();
    let unique_count = lessons.len();
    let merged_duplicates = input_count.saturating_sub(unique_count);
    DedupReport {
        lessons,
        input_count,
        unique_count,
        merged_duplicates,
        matched_existing_rules,
    }
}
