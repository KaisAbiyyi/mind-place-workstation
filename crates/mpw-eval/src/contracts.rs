//! Interface contracts: per task, the names the owner's hidden tests call (modules, files,
//! signatures, commands, routes), written by the owner and frozen before a run.
//!
//! A merged PR's tests use names the assignment text never mentions, so without a contract
//! a trial measures whether the agent guessed the owner's naming. A contract lists only those
//! names, never an assertion or a hint at the implementation.
//!
//! Contracts live in `contracts/<task>.md` in the data directory, apart from `taskset.json`,
//! so `mpw eval build` and `validate` never touch them. `mpw eval freeze` records the hash of
//! every contract in `contracts.lock.json`; from then on a contract that changes, appears or
//! disappears stops the run. A run's `meta.json` records the combined hash too, so a run that
//! started under one set of contracts cannot continue under another.

use crate::taskset::TaskSet;
use crate::trial::now_secs;
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DIR: &str = "contracts";
pub const LOCK: &str = "contracts.lock.json";
const SCHEMA: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    pub schema: u32,
    pub frozen_at: i64,
    /// Task id → SHA-256 of `contracts/<task>.md`.
    pub files: BTreeMap<String, String>,
}

impl Lock {
    /// One hash for the whole frozen set.
    pub fn hash(&self) -> String {
        let mut hasher = Sha256::new();
        for (task, sha) in &self.files {
            hasher.update(task.as_bytes());
            hasher.update([0]);
            hasher.update(sha.as_bytes());
            hasher.update([0]);
        }
        format!("{:x}", hasher.finalize())
    }
}

/// The frozen contracts, checked against their lock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Contracts {
    pub texts: BTreeMap<String, String>,
    pub lock: Lock,
}

impl Contracts {
    pub fn get(&self, task: &str) -> Option<&str> {
        self.texts.get(task).map(String::as_str)
    }

    pub fn sha256(&self, task: &str) -> Option<&str> {
        self.lock.files.get(task).map(String::as_str)
    }

    pub fn hash(&self) -> String {
        self.lock.hash()
    }
}

fn sha_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn dir_of(data: &Path) -> PathBuf {
    data.join(DIR)
}

/// The contract files present now, task id → text. A file name that is not `<id>.md` is
/// refused rather than ignored, so a typo cannot silently leave a task without its contract.
pub fn read_drafts(data: &Path) -> Result<BTreeMap<String, String>> {
    let dir = dir_of(data);
    let mut found = BTreeMap::new();
    if !dir.exists() {
        return Ok(found);
    }
    let entries = std::fs::read_dir(&dir)
        .map_err(|err| MpwError::Unavailable(format!("read {}: {err}", dir.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|err| MpwError::Unavailable(format!("read {}: {err}", dir.display())))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(task) = name.strip_suffix(".md").filter(|id| !id.is_empty()) else {
            return Err(MpwError::InvalidInput(format!(
                "{} is not a contract: name contract files <task id>.md",
                path.display()
            )));
        };
        let text = std::fs::read_to_string(&path)
            .map_err(|err| MpwError::Unavailable(format!("read {}: {err}", path.display())))?;
        found.insert(task.to_owned(), text);
    }
    Ok(found)
}

fn read_lock(data: &Path) -> Result<Option<Lock>> {
    let path = data.join(LOCK);
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|err| MpwError::Unavailable(format!("read {}: {err}", path.display())))?;
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map(Some)
        .map_err(|err| MpwError::InvalidInput(format!("{}: {err}", path.display())))
}

/// The frozen contracts, or `None` when this experiment uses none (no `contracts/` and no
/// lock). Contracts that exist but are not frozen, or that changed since they were frozen,
/// are an error: a trial must never run on a contract the owner has not approved.
pub fn load(data: &Path) -> Result<Option<Contracts>> {
    let drafts = read_drafts(data)?;
    let Some(lock) = read_lock(data)? else {
        if drafts.is_empty() {
            return Ok(None);
        }
        return Err(MpwError::InvalidInput(format!(
            "{} holds {} interface contracts that are not frozen; review them, then run \
             `mpw eval freeze`",
            dir_of(data).display(),
            drafts.len()
        )));
    };
    let mut problems = Vec::new();
    for (task, sha) in &lock.files {
        match drafts.get(task) {
            None => problems.push(format!("{task}: frozen contract is missing")),
            Some(text) if sha_hex(text.as_bytes()) != *sha => {
                problems.push(format!("{task}: contract changed after it was frozen"));
            }
            Some(_) => {}
        }
    }
    for task in drafts.keys().filter(|task| !lock.files.contains_key(*task)) {
        problems.push(format!("{task}: contract was added after freezing"));
    }
    if !problems.is_empty() {
        return Err(MpwError::InvalidInput(format!(
            "interface contracts do not match {LOCK}: {}",
            problems.join("; ")
        )));
    }
    Ok(Some(Contracts {
        texts: drafts,
        lock,
    }))
}

/// Freezes the contracts: every runnable task must have a non-empty one, and none may name a
/// task outside the set. Refuses when already frozen, so an approved set is never rewritten
/// by accident; to change it, delete the lock by hand and start a new data directory.
pub fn freeze(data: &Path, set: &TaskSet) -> Result<Lock> {
    if data.join(LOCK).exists() {
        return Err(MpwError::InvalidInput(format!(
            "{} already exists: the contracts are frozen",
            data.join(LOCK).display()
        )));
    }
    let drafts = read_drafts(data)?;
    let mut problems = Vec::new();
    for task in set.runnable() {
        match drafts.get(&task.id) {
            None => problems.push(format!("{}: no contract", task.id)),
            Some(text) if text.trim().is_empty() => {
                problems.push(format!("{}: contract is empty", task.id));
            }
            Some(_) => {}
        }
    }
    for task in drafts.keys() {
        if !set.tasks.iter().any(|known| &known.id == task) {
            problems.push(format!("{task}: not a task of taskset.json"));
        }
    }
    if !problems.is_empty() {
        return Err(MpwError::InvalidInput(format!(
            "cannot freeze: {}",
            problems.join("; ")
        )));
    }
    let lock = Lock {
        schema: SCHEMA,
        frozen_at: now_secs(),
        files: drafts
            .iter()
            .map(|(task, text)| (task.clone(), sha_hex(text.as_bytes())))
            .collect(),
    };
    let text = serde_json::to_string_pretty(&lock)
        .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
    std::fs::write(data.join(LOCK), text + "\n")
        .map_err(|err| MpwError::Unavailable(format!("write {LOCK}: {err}")))?;
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::taskset::{Split, Task};

    fn task(id: &str) -> Task {
        Task {
            id: id.into(),
            pr: 1,
            merge_sha: "m".into(),
            base_sha: "b".into(),
            title: "t".into(),
            statement: "s".into(),
            committed_at: 0,
            order: 1,
            split: Split::Train,
            test_files: vec![],
            removed_tests: vec![],
            source_files: vec![],
            oracle: vec![],
            mpw_task: None,
            validation: None,
            targets: Vec::new(),
        }
    }

    fn set(ids: &[&str]) -> TaskSet {
        TaskSet {
            schema: 1,
            repo_head: String::new(),
            branch: String::new(),
            seed: String::new(),
            held_out_percent: 30,
            tasks: ids.iter().map(|id| task(id)).collect(),
            excluded: vec![],
        }
    }

    fn write(data: &Path, task: &str, text: &str) {
        std::fs::create_dir_all(data.join(DIR)).unwrap();
        std::fs::write(data.join(DIR).join(format!("{task}.md")), text).unwrap();
    }

    #[test]
    fn no_contracts_means_none_and_drafts_must_be_frozen_first() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap(), None);
        write(dir.path(), "pr-1", "- `mod a`");
        let err = load(dir.path()).unwrap_err().to_string();
        assert!(err.contains("not frozen"), "{err}");
    }

    #[test]
    fn freeze_needs_one_contract_per_task_and_refuses_twice() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = set(&["pr-1", "pr-2"]);
        write(dir.path(), "pr-1", "- `mod a`");
        write(dir.path(), "pr-2", "  \n");
        let err = freeze(dir.path(), &tasks).unwrap_err().to_string();
        assert!(err.contains("pr-2: contract is empty"), "{err}");
        write(dir.path(), "pr-2", "- `fn b()`");
        write(dir.path(), "pr-9", "- stray");
        let err = freeze(dir.path(), &tasks).unwrap_err().to_string();
        assert!(err.contains("pr-9: not a task"), "{err}");
        std::fs::remove_file(dir.path().join(DIR).join("pr-9.md")).unwrap();

        let lock = freeze(dir.path(), &tasks).unwrap();
        assert_eq!(lock.files.len(), 2);
        let loaded = load(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.get("pr-2"), Some("- `fn b()`"));
        assert_eq!(loaded.hash(), lock.hash());
        assert!(freeze(dir.path(), &tasks)
            .unwrap_err()
            .to_string()
            .contains("already"));
    }

    #[test]
    fn a_changed_added_or_missing_contract_is_refused_after_freezing() {
        let dir = tempfile::tempdir().unwrap();
        let tasks = set(&["pr-1", "pr-2"]);
        write(dir.path(), "pr-1", "a");
        write(dir.path(), "pr-2", "b");
        freeze(dir.path(), &tasks).unwrap();

        write(dir.path(), "pr-1", "a, edited");
        let err = load(dir.path()).unwrap_err().to_string();
        assert!(err.contains("pr-1: contract changed"), "{err}");
        write(dir.path(), "pr-1", "a");

        write(dir.path(), "pr-3", "c");
        let err = load(dir.path()).unwrap_err().to_string();
        assert!(err.contains("pr-3: contract was added"), "{err}");
        std::fs::remove_file(dir.path().join(DIR).join("pr-3.md")).unwrap();

        std::fs::remove_file(dir.path().join(DIR).join("pr-2.md")).unwrap();
        let err = load(dir.path()).unwrap_err().to_string();
        assert!(err.contains("pr-2: frozen contract is missing"), "{err}");
    }

    #[test]
    fn a_file_that_is_not_a_task_contract_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "pr-1", "a");
        std::fs::write(dir.path().join(DIR).join("notes.txt"), "x").unwrap();
        assert!(load(dir.path())
            .unwrap_err()
            .to_string()
            .contains("not a contract"));
    }
}
