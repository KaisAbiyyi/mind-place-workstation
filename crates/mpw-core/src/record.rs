//! The pinned CNF v1 wire format, with MPW's local Rule kind.

use crate::{format::CNF_V1_LIMITS as LIMITS, MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const JSON_SCHEMA: &str = include_str!("../schema/cnf-record-v1.json");

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Topic,
    Entity,
    Concept,
    Decision,
    Fact,
    Question,
    Task,
    Event,
    Artifact,
    Rule,
}

impl NodeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Topic => "topic",
            Self::Entity => "entity",
            Self::Concept => "concept",
            Self::Decision => "decision",
            Self::Fact => "fact",
            Self::Question => "question",
            Self::Task => "task",
            Self::Event => "event",
            Self::Artifact => "artifact",
            Self::Rule => "rule",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    PartOf,
    About,
    DependsOn,
    Supports,
    Contradicts,
    Supersedes,
    DecidedIn,
    Mentions,
    RelatedTo,
}

impl Relation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PartOf => "part_of",
            Self::About => "about",
            Self::DependsOn => "depends_on",
            Self::Supports => "supports",
            Self::Contradicts => "contradicts",
            Self::Supersedes => "supersedes",
            Self::DecidedIn => "decided_in",
            Self::Mentions => "mentions",
            Self::RelatedTo => "related_to",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "part_of" => Self::PartOf,
            "about" => Self::About,
            "depends_on" => Self::DependsOn,
            "supports" => Self::Supports,
            "contradicts" => Self::Contradicts,
            "supersedes" => Self::Supersedes,
            "decided_in" => Self::DecidedIn,
            "mentions" => Self::Mentions,
            "related_to" => Self::RelatedTo,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub src: String,
    pub msg: i64,
    pub span: [i64; 2],
    pub sha: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

pub type Attrs = BTreeMap<String, Value>;
pub(crate) type NodeRevision<'a> = (&'a str, u64);

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum CnfRecord {
    Upsert {
        key: String,
        kind: NodeKind,
        title: String,
        summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default, skip_serializing_if = "Attrs::is_empty")]
        attrs: Attrs,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        aliases: Vec<String>,
        evidence: Vec<Evidence>,
        #[serde(skip_serializing_if = "Option::is_none")]
        confidence: Option<f64>,
        #[serde(default)]
        base_rev: i64,
    },
    Patch {
        key: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default)]
        clear_body: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        attrs: Option<Attrs>,
        #[serde(skip_serializing_if = "Option::is_none")]
        aliases: Option<Vec<String>>,
        evidence: Vec<Evidence>,
        #[serde(skip_serializing_if = "Option::is_none")]
        confidence: Option<f64>,
        base_rev: i64,
    },
    Supersede {
        key: String,
        kind: NodeKind,
        supersedes: String,
        title: String,
        summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default, skip_serializing_if = "Attrs::is_empty")]
        attrs: Attrs,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        aliases: Vec<String>,
        evidence: Vec<Evidence>,
        #[serde(skip_serializing_if = "Option::is_none")]
        confidence: Option<f64>,
        #[serde(default)]
        base_rev: i64,
    },
    Retire {
        key: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        evidence: Vec<Evidence>,
        base_rev: i64,
    },
    Link {
        from: String,
        rel: Relation,
        to: String,
        evidence: Vec<Evidence>,
        #[serde(skip_serializing_if = "Option::is_none")]
        confidence: Option<f64>,
    },
    Unlink {
        from: String,
        rel: Relation,
        to: String,
        evidence: Vec<Evidence>,
    },
}

impl CnfRecord {
    pub fn from_json_line(line: &[u8]) -> Result<Self> {
        if line.is_empty()
            || line.len() > LIMITS.max_record_bytes
            || line.iter().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
        {
            return Err(invalid(
                "expected one UTF-8 JSON record of at most 8192 bytes",
            ));
        }
        let record: Self = serde_json::from_slice(line).map_err(|err| {
            invalid(format!(
                "invalid CNF JSON: {}",
                err.to_string().escape_debug()
            ))
        })?;
        record.validate()?;
        Ok(record)
    }

    pub(crate) fn to_json_line(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let line = serde_json::to_vec(self)
            .map_err(|err| invalid(format!("cannot encode CNF record: {err}")))?;
        if line.len() > LIMITS.max_record_bytes {
            return Err(invalid("encoded record exceeds 8192 bytes"));
        }
        Ok(line)
    }

    fn validate(&self) -> Result<()> {
        match self {
            Self::Upsert {
                key,
                kind,
                title,
                summary,
                body,
                attrs,
                aliases,
                evidence,
                confidence,
                base_rev,
            }
            | Self::Supersede {
                key,
                kind,
                title,
                summary,
                body,
                attrs,
                aliases,
                evidence,
                confidence,
                base_rev,
                ..
            } => {
                validate_key(key, Some(*kind))?;
                if *base_rev < 0 {
                    return Err(invalid("base_rev must be nonnegative"));
                }
                if let Self::Supersede { supersedes, .. } = self {
                    validate_pair(key, supersedes)?;
                }
                validate_content(
                    Some(title),
                    Some(summary),
                    body.as_deref(),
                    Some(attrs),
                    Some(aliases),
                    *confidence,
                )?;
                validate_evidence(evidence)?;
            }
            Self::Patch {
                key,
                title,
                summary,
                body,
                clear_body,
                attrs,
                aliases,
                evidence,
                confidence,
                base_rev,
            } => {
                validate_key(key, None)?;
                if *base_rev < 1 || (*clear_body && body.is_some()) {
                    return Err(invalid(
                        "patch requires a positive base_rev and cannot both set and clear body",
                    ));
                }
                validate_content(
                    title.as_deref(),
                    summary.as_deref(),
                    body.as_deref(),
                    attrs.as_ref(),
                    aliases.as_deref(),
                    *confidence,
                )?;
                validate_evidence(evidence)?;
            }
            Self::Retire {
                key,
                reason,
                evidence,
                base_rev,
            } => {
                validate_key(key, None)?;
                if *base_rev < 1 {
                    return Err(invalid("retire requires a positive base_rev"));
                }
                if let Some(reason) = reason {
                    validate_text(reason, LIMITS.max_node_summary_chars, false)?;
                }
                validate_evidence(evidence)?;
            }
            Self::Link {
                from,
                to,
                evidence,
                confidence,
                ..
            } => {
                validate_pair(from, to)?;
                validate_confidence(*confidence)?;
                validate_evidence(evidence)?;
            }
            Self::Unlink {
                from, to, evidence, ..
            } => {
                validate_pair(from, to)?;
                validate_evidence(evidence)?;
            }
        }
        Ok(())
    }

    pub(crate) fn produced_revision(&self) -> Option<NodeRevision<'_>> {
        match self {
            Self::Upsert { key, base_rev, .. }
            | Self::Patch { key, base_rev, .. }
            | Self::Supersede { key, base_rev, .. }
            | Self::Retire { key, base_rev, .. } => Some((key, *base_rev as u64 + 1)),
            Self::Link { .. } | Self::Unlink { .. } => None,
        }
    }

    pub(crate) fn required_revisions(&self) -> [Option<NodeRevision<'_>>; 2] {
        match self {
            Self::Upsert { base_rev: 0, .. } => [None, None],
            Self::Upsert { key, base_rev, .. }
            | Self::Patch { key, base_rev, .. }
            | Self::Retire { key, base_rev, .. } => [Some((key, *base_rev as u64)), None],
            Self::Supersede {
                key,
                supersedes,
                base_rev,
                ..
            } => [
                Some((supersedes, 1)),
                (*base_rev > 0).then_some((key, *base_rev as u64)),
            ],
            Self::Link { from, to, .. } | Self::Unlink { from, to, .. } => {
                [Some((from, 1)), Some((to, 1))]
            }
        }
    }
}

/// Derives a key for new records. Existing keys stay stable when titles change.
pub fn key_from_title(topic: &str, kind: NodeKind, title: &str) -> Result<String> {
    if !valid_slug(topic) {
        return Err(invalid("topic must be a CNF slug"));
    }
    validate_text(title, LIMITS.max_node_title_chars, true)?;
    let title = title.trim();
    let words = title.split(|character: char| !character.is_ascii_alphanumeric());
    let mut slug = words
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    if slug.len() > 64 || slug.is_empty() || !title.is_ascii() {
        let hash = format!("{:x}", Sha256::digest(title.to_lowercase().as_bytes()));
        slug.truncate(47);
        let prefix = slug.trim_end_matches('-');
        slug = format!(
            "{}-{}",
            if prefix.is_empty() { "title" } else { prefix },
            &hash[..16]
        );
    }
    Ok(format!("{topic}/{}/{slug}", kind.as_str()))
}

fn invalid(message: impl Into<String>) -> MpwError {
    MpwError::InvalidInput(message.into())
}

fn valid_slug(slug: &str) -> bool {
    (1..=64).contains(&slug.len())
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn validate_key(key: &str, expected: Option<NodeKind>) -> Result<()> {
    let mut parts = key.split('/');
    let topic = parts.next();
    let kind = parts.next();
    let known = kind.is_some_and(|kind| {
        matches!(
            kind,
            "topic"
                | "entity"
                | "concept"
                | "decision"
                | "fact"
                | "question"
                | "task"
                | "event"
                | "artifact"
                | "rule"
        )
    });
    if !known
        || expected.is_some_and(|expected| kind != Some(expected.as_str()))
        || !topic.is_some_and(valid_slug)
        || !parts.next().is_some_and(valid_slug)
        || parts.next().is_some()
    {
        return Err(invalid(format!(
            "invalid CNF key or kind mismatch: {key:?}"
        )));
    }
    Ok(())
}

fn validate_pair(from: &str, to: &str) -> Result<()> {
    validate_key(from, None)?;
    validate_key(to, None)?;
    if from == to {
        return Err(invalid("CNF operation references itself"));
    }
    Ok(())
}

fn validate_text(value: &str, limit: usize, single_line: bool) -> Result<()> {
    if value.trim().is_empty()
        || value.chars().count() > limit
        || value.contains('\0')
        || (single_line && value.chars().any(char::is_control))
    {
        return Err(invalid(format!("invalid CNF text (limit {limit})")));
    }
    Ok(())
}

fn validate_content(
    title: Option<&str>,
    summary: Option<&str>,
    body: Option<&str>,
    attrs: Option<&Attrs>,
    aliases: Option<&[String]>,
    confidence: Option<f64>,
) -> Result<()> {
    if let Some(title) = title {
        validate_text(title, LIMITS.max_node_title_chars, true)?;
    }
    if let Some(summary) = summary {
        validate_text(summary, LIMITS.max_node_summary_chars, false)?;
    }
    if let Some(body) = body {
        validate_text(body, LIMITS.max_node_body_bytes, false)?;
        if body.len() > LIMITS.max_node_body_bytes {
            return Err(invalid("body exceeds 4096 UTF-8 bytes"));
        }
    }
    if let Some(attrs) = attrs {
        if attrs.len() > LIMITS.max_node_attrs {
            return Err(invalid("too many attrs"));
        }
        for (key, value) in attrs {
            let mut bytes = key.bytes();
            let valid_key = key.len() <= 48
                && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
                && bytes
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
            let valid_value = match value {
                Value::Bool(_) | Value::Number(_) => true,
                Value::String(value) => {
                    value.chars().count() <= 512 && !value.chars().any(char::is_control)
                }
                _ => false,
            };
            if !valid_key || !valid_value {
                return Err(invalid("invalid CNF attr key or value"));
            }
        }
    }
    if let Some(aliases) = aliases {
        if aliases.len() > LIMITS.max_node_aliases {
            return Err(invalid("too many aliases"));
        }
        for alias in aliases {
            validate_text(alias, LIMITS.max_node_title_chars, true)?;
        }
    }
    validate_confidence(confidence)
}

fn validate_confidence(confidence: Option<f64>) -> Result<()> {
    if confidence.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
        return Err(invalid("confidence must be between 0 and 1"));
    }
    Ok(())
}

fn valid_hex(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_evidence(evidence: &[Evidence]) -> Result<()> {
    if evidence.is_empty() || evidence.len() > LIMITS.max_evidence_spans_per_record {
        return Err(invalid("expected 1–16 evidence spans"));
    }
    let mut seen = BTreeSet::new();
    for item in evidence {
        if !item.src.strip_prefix("src:v1:").is_some_and(valid_hex)
            || item.msg < 0
            || item.span[0] < 0
            || item.span[1] <= item.span[0]
            || !item
                .sha
                .strip_prefix("b3:")
                .or_else(|| item.sha.strip_prefix("sha256:"))
                .is_some_and(valid_hex)
            || item.quote.as_ref().is_some_and(|quote| {
                quote.is_empty()
                    || quote.len() > LIMITS.max_evidence_quote_bytes
                    || quote.contains('\0')
            })
            || !seen.insert((&item.src, item.msg, item.span, &item.sha))
        {
            return Err(invalid("invalid or duplicate evidence span"));
        }
    }
    Ok(())
}
