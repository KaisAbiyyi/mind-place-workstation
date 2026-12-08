use crate::runtime::{unavailable, Runtime};
use mpw_core::claims::{Clock, SystemClock};
use mpw_core::record::{CnfRecord, Evidence, NodeKind, Relation};
use mpw_core::{op_log, MpwError, Result, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const MAX_BODY: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditTemplate {
    project: String,
    previous: Option<String>,
    text: String,
}

#[derive(Serialize)]
struct Version {
    version: String,
    previous: Option<String>,
    text: String,
    head: bool,
}

fn scope(project: &str) -> Result<String> {
    if project.is_empty()
        || project.len() > 64
        || !project
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(MpwError::InvalidInput("invalid project id".into()));
    }
    Ok(format!("{project}/artifact/prompt-template-"))
}

fn history(index: &SqliteStore, project: &str) -> Result<Vec<Version>> {
    let prefix = scope(project)?;
    let mut nodes = index.nodes(project, Some(NodeKind::Artifact))?;
    nodes.retain(|node| node.key.starts_with(&prefix) && !node.retired && node.body.is_some());
    nodes.sort_by_key(|node| node.created_seq);
    let edges: BTreeMap<_, _> = index
        .edges()?
        .into_iter()
        .filter(|edge| {
            edge.rel == Relation::Supersedes
                && edge.from.starts_with(&prefix)
                && edge.to.starts_with(&prefix)
        })
        .map(|edge| (edge.from, edge.to))
        .collect();
    Ok(nodes
        .into_iter()
        .map(|node| {
            let previous = edges
                .get(&node.key)
                .map(|key| key.trim_start_matches(&prefix).to_owned());
            let head = !edges.values().any(|key| *key == node.key);
            Version {
                version: node.key.trim_start_matches(&prefix).to_owned(),
                previous,
                text: node.body.unwrap_or_default(),
                head,
            }
        })
        .collect())
}

fn template_record(prefix: &str, id: &str, previous: Option<&str>, text: String) -> CnfRecord {
    let key = format!("{prefix}{id}");
    let sha = format!("{:x}", Sha256::digest(text.as_bytes()));
    let evidence = vec![Evidence {
        src: format!("src:v1:{sha}"),
        msg: 0,
        span: [0, text.len() as i64],
        sha: format!("sha256:{sha}"),
        quote: None,
    }];
    let title = "Dispatch prompt template".to_owned();
    let summary = "Operator-supplied instructions for task dispatch.".to_owned();
    if let Some(previous) = previous {
        CnfRecord::Supersede {
            key,
            kind: NodeKind::Artifact,
            supersedes: format!("{prefix}{previous}"),
            title,
            summary,
            body: Some(text),
            attrs: Default::default(),
            aliases: Vec::new(),
            evidence,
            confidence: None,
            base_rev: 0,
        }
    } else {
        CnfRecord::Upsert {
            key,
            kind: NodeKind::Artifact,
            title,
            summary,
            body: Some(text),
            attrs: Default::default(),
            aliases: Vec::new(),
            evidence,
            confidence: None,
            base_rev: 0,
        }
    }
}

fn session_id(timestamp: i64) -> Result<String> {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes[6..]).map_err(unavailable)?;
    bytes[..6].copy_from_slice(&(timestamp as u64).to_be_bytes()[2..]);
    let mut value = u128::from_be_bytes(bytes);
    let mut output = ['0'; 26];
    for digit in output.iter_mut().rev() {
        *digit = char::from(ALPHABET[(value & 31) as usize]);
        value >>= 5;
    }
    Ok(output.into_iter().collect())
}

impl Runtime {
    fn template_history(&self, project: &str) -> Result<Vec<Version>> {
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild(&self.project)?;
        history(&index, project)
    }

    pub(crate) fn operator_templates(&self, project: &str) -> Result<Value> {
        Ok(json!(self.template_history(project)?))
    }

    pub(crate) fn prompt_template(&self, project: &str, version: &str) -> Result<String> {
        self.template_history(project)?
            .into_iter()
            .find(|entry| entry.version == version)
            .map(|entry| entry.text)
            .ok_or_else(|| MpwError::InvalidInput("unknown prompt template version".into()))
    }

    pub(crate) fn save_template(&self, edit: EditTemplate) -> Result<Value> {
        let prefix = scope(&edit.project)?;
        if edit.text.trim().is_empty() || edit.text.len() > MAX_BODY {
            return Err(MpwError::InvalidInput(format!(
                "template must contain 1 to {MAX_BODY} bytes"
            )));
        }
        let _locked = self.template_write.lock().map_err(unavailable)?;
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild(&self.project)?;
        if !index
            .projects()?
            .iter()
            .any(|project| project.id == edit.project)
        {
            return Err(MpwError::InvalidInput("unknown project".into()));
        }
        let current = history(&index, &edit.project)?;
        // A retry after the append succeeded can still repair a failed view write.
        if current
            .iter()
            .any(|entry| entry.head && entry.previous == edit.previous && entry.text == edit.text)
        {
            op_log::generate_views(&self.project)?;
            return Ok(json!(current));
        }
        if match edit.previous.as_deref() {
            Some(previous) => !current
                .iter()
                .any(|entry| entry.version == previous && entry.head),
            None => !current.is_empty(),
        } {
            return Err(MpwError::IllegalTransition(
                "template has changed; reopen the editor".into(),
            ));
        }
        let last = index
            .nodes(&edit.project, Some(NodeKind::Artifact))?
            .into_iter()
            .filter(|node| node.key.starts_with(&prefix))
            .map(|node| node.created_at_ms)
            .max()
            .unwrap_or_default();
        let session = session_id(SystemClock.now_ms().max(last.saturating_add(1)))?;
        let version = session.to_ascii_lowercase();
        let record = template_record(&prefix, &version, edit.previous.as_deref(), edit.text);
        op_log::append_records(&self.project, &session, &[record])?;
        op_log::generate_views(&self.project)?;
        self.operator_templates(&edit.project)
    }
}
