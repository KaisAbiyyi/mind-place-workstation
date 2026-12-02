//! Effective ruleset projection and rule-chain view (`MPW-WP03`, `docs/design/rule-chain.md`).
//!
//! Conventions over CNF `kind: rule` nodes:
//!
//! * The project is the key's topic segment. A rule without a `task` attr is a project rule;
//!   a rule whose `task` attr is a task key belongs to that task.
//! * `attrs.clause` is the atomic clause ID (`R-014`); `attrs.change` is `amend`,
//!   `editorial` or `retract`.
//! * A new version is a new node that supersedes the old one (edge `from` newer `to` older).
//!   Rules are never updated in place for the chain.
//! * The **chain** is the supersedes DAG, listed newest created first.
//! * The **effective ruleset** is every rule head: not retired, not superseded by another
//!   rule in scope, and not a `retract`. A fork (two versions superseding the same rule)
//!   keeps both heads until a `fork-merge` version or an owner choice supersedes them; the
//!   fork is reported.
//! * The ruleset **hash** covers project, task and every effective rule, so a claim can pin
//!   it and a reviewer can judge against exactly that version.

use crate::projection::{attr_str, Edge, Node};
use crate::record::{Attrs, NodeKind, Relation};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Domain separation for ruleset hashes.
const HASH_DOMAIN: &str = "mpw:ruleset:v1\0";

/// How a rule version changes its predecessor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleChange {
    Amend,
    /// Wording only; not a learning signal.
    Editorial,
    Retract,
}

impl RuleChange {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "amend" => Some(Self::Amend),
            "editorial" => Some(Self::Editorial),
            "retract" => Some(Self::Retract),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Amend => "amend",
            Self::Editorial => "editorial",
            Self::Retract => "retract",
        }
    }
}

/// Where a rule applies.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RuleScope {
    Project,
    Task(String),
}

/// One rule in the effective ruleset.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveRule {
    pub key: String,
    pub clause: Option<String>,
    pub scope: RuleScope,
    pub title: String,
    pub summary: String,
    pub body: Option<String>,
    pub rev: u64,
    /// The rule node's attrs, for the context compiler (`roles`, `paths`, `utility`, ...).
    /// They are not part of the ruleset hash; `rev` covers every change to them.
    pub attrs: Attrs,
}

/// The compiled ruleset an agent reads, plus the hash a claim pins.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveRuleset {
    pub project: String,
    pub task: Option<String>,
    /// Project rules first, then task rules; each ordered by clause ID, then key.
    pub rules: Vec<EffectiveRule>,
    /// `sha256:<hex>` over the project, task and effective rules.
    pub hash: String,
    /// Keys of rules that were superseded by more than one version (unresolved forks).
    pub forks: Vec<String>,
}

/// One row of the chain view.
#[derive(Clone, Debug, PartialEq)]
pub struct ChainEntry {
    pub key: String,
    pub clause: Option<String>,
    pub scope: RuleScope,
    pub title: String,
    pub rev: u64,
    /// `None` when `attrs.change` is missing or unknown.
    pub change: Option<RuleChange>,
    pub retired: bool,
    pub created_seq: u64,
    pub created_at_ms: i64,
    /// Older versions this rule supersedes.
    pub supersedes: Vec<String>,
    /// Newer versions that supersede this rule.
    pub superseded_by: Vec<String>,
    pub effective: bool,
    /// Whether more than one version supersedes this rule.
    pub forked: bool,
}

struct Scoped<'a> {
    node: &'a Node,
    scope: RuleScope,
    change: Option<RuleChange>,
}

/// Keeps the rules visible from `project` (and `task`, when given), ordered by key.
fn in_scope<'a>(nodes: &'a [Node], project: &str, task: Option<&str>) -> Vec<Scoped<'a>> {
    let mut scoped: Vec<Scoped<'a>> = nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Rule && node.project == project)
        .filter_map(|node| {
            let scope = match attr_str(&node.attrs, "task") {
                None => RuleScope::Project,
                Some(owner) if Some(owner) == task => RuleScope::Task(owner.to_owned()),
                Some(_) => return None,
            };
            let change = attr_str(&node.attrs, "change").and_then(RuleChange::parse);
            Some(Scoped {
                node,
                scope,
                change,
            })
        })
        .collect();
    scoped.sort_by(|a, b| a.node.key.cmp(&b.node.key));
    scoped
}

type KeyLinks<'a> = BTreeMap<&'a str, Vec<&'a str>>;

/// `newer -> older` and `older -> newer` maps over the in-scope supersedes edges.
fn supersedes_maps<'a>(scoped: &[Scoped<'a>], edges: &'a [Edge]) -> (KeyLinks<'a>, KeyLinks<'a>) {
    let keys: BTreeSet<&str> = scoped.iter().map(|rule| rule.node.key.as_str()).collect();
    let mut older: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut newer: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in edges.iter().filter(|edge| {
        edge.rel == Relation::Supersedes
            && keys.contains(edge.from.as_str())
            && keys.contains(edge.to.as_str())
    }) {
        older.entry(&edge.from).or_default().push(&edge.to);
        newer.entry(&edge.to).or_default().push(&edge.from);
    }
    (older, newer)
}

fn is_effective(rule: &Scoped<'_>, newer: &BTreeMap<&str, Vec<&str>>) -> bool {
    !rule.node.retired
        && rule.change != Some(RuleChange::Retract)
        && !newer.contains_key(rule.node.key.as_str())
}

/// Compiles the effective ruleset of `project`, with `task` rules when a task is given.
///
/// `nodes` and `edges` may cover several projects; unrelated rules are ignored.
pub fn effective_ruleset(
    project: &str,
    task: Option<&str>,
    nodes: &[Node],
    edges: &[Edge],
) -> EffectiveRuleset {
    let scoped = in_scope(nodes, project, task);
    let (_, newer) = supersedes_maps(&scoped, edges);
    let mut rules: Vec<EffectiveRule> = scoped
        .iter()
        .filter(|rule| is_effective(rule, &newer))
        .map(|rule| EffectiveRule {
            key: rule.node.key.clone(),
            clause: attr_str(&rule.node.attrs, "clause").map(str::to_owned),
            scope: rule.scope.clone(),
            title: rule.node.title.clone(),
            summary: rule.node.summary.clone(),
            body: rule.node.body.clone(),
            rev: rule.node.rev,
            attrs: rule.node.attrs.clone(),
        })
        .collect();
    rules.sort_by(|a, b| {
        a.scope
            .cmp(&b.scope)
            .then(a.clause.cmp(&b.clause))
            .then(a.key.cmp(&b.key))
    });
    let forks = scoped
        .iter()
        .filter(|rule| {
            newer
                .get(rule.node.key.as_str())
                .is_some_and(|v| v.len() > 1)
        })
        .map(|rule| rule.node.key.clone())
        .collect();
    let hash = ruleset_hash(project, task, &rules);
    EffectiveRuleset {
        project: project.to_owned(),
        task: task.map(str::to_owned),
        rules,
        hash,
        forks,
    }
}

fn ruleset_hash(project: &str, task: Option<&str>, rules: &[EffectiveRule]) -> String {
    let rules: Vec<Value> = rules
        .iter()
        .map(|rule| {
            json!({
                "key": rule.key,
                "clause": rule.clause,
                "scope": match &rule.scope {
                    RuleScope::Project => "project",
                    RuleScope::Task(_) => "task",
                },
                "title": rule.title,
                "summary": rule.summary,
                "body": rule.body,
                "rev": rule.rev,
            })
        })
        .collect();
    let payload = json!({ "project": project, "task": task, "rules": rules });
    let mut hasher = Sha256::new();
    hasher.update(HASH_DOMAIN.as_bytes());
    hasher.update(payload.to_string().as_bytes());
    format!("sha256:{:x}", hasher.finalize())
}

/// Lists every rule in scope, newest created first (ties broken by key descending).
pub fn rule_chain(
    project: &str,
    task: Option<&str>,
    nodes: &[Node],
    edges: &[Edge],
) -> Vec<ChainEntry> {
    let scoped = in_scope(nodes, project, task);
    let (older, newer) = supersedes_maps(&scoped, edges);
    let owned = |keys: Option<&Vec<&str>>| -> Vec<String> {
        let mut keys: Vec<String> = keys
            .into_iter()
            .flatten()
            .map(|key| (*key).to_owned())
            .collect();
        keys.sort();
        keys
    };
    let mut chain: Vec<ChainEntry> = scoped
        .iter()
        .map(|rule| {
            let key = rule.node.key.as_str();
            ChainEntry {
                key: rule.node.key.clone(),
                clause: attr_str(&rule.node.attrs, "clause").map(str::to_owned),
                scope: rule.scope.clone(),
                title: rule.node.title.clone(),
                rev: rule.node.rev,
                change: rule.change,
                retired: rule.node.retired,
                created_seq: rule.node.created_seq,
                created_at_ms: rule.node.created_at_ms,
                supersedes: owned(older.get(key)),
                superseded_by: owned(newer.get(key)),
                effective: is_effective(rule, &newer),
                forked: newer.get(key).is_some_and(|versions| versions.len() > 1),
            }
        })
        .collect();
    chain.sort_by(|a, b| {
        b.created_seq
            .cmp(&a.created_seq)
            .then_with(|| b.key.cmp(&a.key))
    });
    chain
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Attrs;

    fn rule(key: &str, seq: u64, attrs: &[(&str, &str)]) -> Node {
        Node {
            key: key.into(),
            project: crate::projection::project_of(key).into(),
            kind: NodeKind::Rule,
            title: format!("title {key}"),
            summary: "s".into(),
            body: None,
            attrs: attrs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), Value::String((*value).to_owned())))
                .collect::<Attrs>(),
            aliases: vec![],
            confidence: None,
            rev: 1,
            retired: false,
            retire_reason: None,
            created_seq: seq,
            updated_seq: seq,
            created_at_ms: 0,
        }
    }

    fn supersedes(newer: &str, older: &str) -> Edge {
        Edge {
            from: newer.into(),
            rel: Relation::Supersedes,
            to: older.into(),
        }
    }

    #[test]
    fn superseded_and_retracted_rules_leave_the_ruleset() {
        let nodes = [
            rule("p/rule/a1", 0, &[("clause", "R-001")]),
            rule("p/rule/a2", 1, &[("clause", "R-001"), ("change", "amend")]),
            rule("p/rule/b1", 2, &[("clause", "R-002")]),
            rule(
                "p/rule/b2",
                3,
                &[("clause", "R-002"), ("change", "retract")],
            ),
            rule("p/rule/c1", 4, &[("clause", "R-003")]),
        ];
        let edges = [
            supersedes("p/rule/a2", "p/rule/a1"),
            supersedes("p/rule/b2", "p/rule/b1"),
        ];
        let ruleset = effective_ruleset("p", None, &nodes, &edges);
        let keys: Vec<&str> = ruleset.rules.iter().map(|rule| rule.key.as_str()).collect();
        assert_eq!(keys, ["p/rule/a2", "p/rule/c1"]);
        assert!(ruleset.forks.is_empty());
    }

    #[test]
    fn task_rules_apply_only_to_their_task() {
        let nodes = [
            rule("p/rule/project", 0, &[("clause", "R-001")]),
            rule(
                "p/rule/mine",
                1,
                &[("task", "p/task/one"), ("clause", "R-100")],
            ),
            rule(
                "p/rule/theirs",
                2,
                &[("task", "p/task/two"), ("clause", "R-200")],
            ),
            rule("q/rule/other-project", 3, &[]),
        ];
        let project_only = effective_ruleset("p", None, &nodes, &[]);
        assert_eq!(project_only.rules.len(), 1);
        let for_task = effective_ruleset("p", Some("p/task/one"), &nodes, &[]);
        let keys: Vec<&str> = for_task
            .rules
            .iter()
            .map(|rule| rule.key.as_str())
            .collect();
        assert_eq!(keys, ["p/rule/project", "p/rule/mine"]);
        assert_ne!(project_only.hash, for_task.hash);
    }

    #[test]
    fn hash_follows_content_and_not_input_order() {
        let a = rule("p/rule/a", 0, &[("clause", "R-001")]);
        let b = rule("p/rule/b", 1, &[("clause", "R-002")]);
        let forward = effective_ruleset("p", None, &[a.clone(), b.clone()], &[]);
        let reverse = effective_ruleset("p", None, &[b.clone(), a.clone()], &[]);
        assert_eq!(forward.hash, reverse.hash);
        assert!(forward.hash.starts_with("sha256:"));
        let mut edited = b;
        edited.rev = 2;
        edited.summary = "changed".into();
        assert_ne!(
            forward.hash,
            effective_ruleset("p", None, &[a, edited], &[]).hash
        );
    }

    #[test]
    fn a_fork_keeps_both_heads_and_is_reported() {
        let nodes = [
            rule("p/rule/base", 0, &[("clause", "R-001")]),
            rule("p/rule/left", 1, &[("clause", "R-001")]),
            rule("p/rule/right", 2, &[("clause", "R-001")]),
        ];
        let edges = [
            supersedes("p/rule/left", "p/rule/base"),
            supersedes("p/rule/right", "p/rule/base"),
        ];
        let ruleset = effective_ruleset("p", None, &nodes, &edges);
        assert_eq!(ruleset.rules.len(), 2);
        assert_eq!(ruleset.forks, ["p/rule/base"]);
        let chain = rule_chain("p", None, &nodes, &edges);
        assert!(
            chain
                .iter()
                .find(|entry| entry.key == "p/rule/base")
                .unwrap()
                .forked
        );
    }

    #[test]
    fn chain_is_newest_first_with_links() {
        let nodes = [
            rule("p/rule/v1", 0, &[("clause", "R-001")]),
            rule(
                "p/rule/v2",
                1,
                &[("clause", "R-001"), ("change", "editorial")],
            ),
            rule("p/rule/v3", 2, &[("clause", "R-001"), ("change", "amend")]),
        ];
        let edges = [
            supersedes("p/rule/v2", "p/rule/v1"),
            supersedes("p/rule/v3", "p/rule/v2"),
        ];
        let chain = rule_chain("p", None, &nodes, &edges);
        let keys: Vec<&str> = chain.iter().map(|entry| entry.key.as_str()).collect();
        assert_eq!(keys, ["p/rule/v3", "p/rule/v2", "p/rule/v1"]);
        assert_eq!(chain[0].supersedes, ["p/rule/v2"]);
        assert_eq!(chain[1].superseded_by, ["p/rule/v3"]);
        assert_eq!(chain[1].change, Some(RuleChange::Editorial));
        assert!(chain[0].effective && !chain[1].effective && !chain[2].effective);
    }
}
