use crate::runtime::{read_bounded, save, unavailable, Runtime};
use crate::worktree;
use mpw_core::{MpwError, Result, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::path::PathBuf;

const MAX_HISTORY: usize = 128;
const MAX_BODY: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditTemplate {
    project: String,
    previous: Option<u32>,
    text: String,
}

#[derive(Deserialize, Serialize)]
struct Version {
    version: u32,
    previous: Option<u32>,
    text: String,
}

impl Runtime {
    fn template_path(&self, project: &str) -> Result<PathBuf> {
        if project.is_empty()
            || project.len() > 64
            || !project
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(MpwError::InvalidInput("invalid project id".into()));
        }
        let directory = self.project.join(".mindplace/prompt-templates");
        if fs::symlink_metadata(&directory)
            .is_ok_and(|metadata| !metadata.is_dir() || metadata.is_symlink())
        {
            return Err(MpwError::ContractViolation(
                "expected a local prompt template directory".into(),
            ));
        }
        let path = directory.join(format!("{project}.json"));
        if fs::symlink_metadata(&path)
            .is_ok_and(|metadata| !metadata.is_file() || metadata.is_symlink())
        {
            return Err(MpwError::ContractViolation(
                "expected a regular prompt template file".into(),
            ));
        }
        Ok(path)
    }

    fn template_history(&self, project: &str) -> Result<Vec<Version>> {
        let path = self.template_path(project)?;
        match File::open(path) {
            Ok(file) => {
                serde_json::from_slice(&read_bounded(file, 4 * 1024 * 1024)?).map_err(unavailable)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(unavailable(error)),
        }
    }

    pub(crate) fn operator_templates(&self, project: &str) -> Result<Value> {
        Ok(json!(self.template_history(project)?))
    }

    pub(crate) fn prompt_template(&self, project: &str, version: u32) -> Result<String> {
        self.template_history(project)?
            .into_iter()
            .find(|entry| entry.version == version)
            .map(|entry| entry.text)
            .ok_or_else(|| MpwError::InvalidInput("unknown prompt template version".into()))
    }

    pub(crate) fn save_template(&self, edit: EditTemplate) -> Result<Value> {
        let path = self.template_path(&edit.project)?;
        if edit.text.trim().is_empty() || edit.text.len() > MAX_BODY {
            return Err(MpwError::InvalidInput(format!(
                "template must contain 1 to {MAX_BODY} bytes"
            )));
        }
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild(&self.project)?;
        if !index
            .projects()?
            .iter()
            .any(|project| project.id == edit.project)
        {
            return Err(MpwError::InvalidInput("unknown project".into()));
        }
        let _locked = self.template_write.lock().map_err(unavailable)?;
        let mut history = self.template_history(&edit.project)?;
        let previous = history.last().map(|entry| entry.version);
        if edit.previous != previous {
            return Err(MpwError::IllegalTransition(
                "template has changed; reopen the editor".into(),
            ));
        }
        if history.len() >= MAX_HISTORY {
            return Err(MpwError::InvalidInput("template history is full".into()));
        }
        let version = previous
            .unwrap_or_default()
            .checked_add(1)
            .ok_or_else(|| MpwError::InvalidInput("template version overflow".into()))?;
        history.push(Version {
            version,
            previous,
            text: edit.text,
        });
        worktree::directory(path.parent().expect("template directory"))?;
        save(
            &path,
            &serde_json::to_vec_pretty(&history).map_err(unavailable)?,
        )?;
        Ok(json!(history))
    }
}
