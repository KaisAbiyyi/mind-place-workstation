//! Skills manager (`MPW-WP15`, `docs/design/context-compiler.md` §8).
//!
//! * **Registry fetch & commit pinning:** fetches skills from free/open JSON registries
//!   (HTTPS, loopback HTTP, or local file/git repos), pins exact commits and content
//!   digests in `.mindplace/skills.lock`, and tracks `trusted` labels.
//! * **Diff before install/update:** computes unified file diffs before modifying
//!   `.mindplace/skills/<name>/` or `.mindplace/skills.lock`.
//! * **Per-project install, per-task activation:** skills are installed once under the
//!   project's `.mindplace/skills/<name>/` and activated only in task worktrees that
//!   select them, written to each agent's skill directory (`.claude/skills/` for Claude Code,
//!   `.agents/skills/` for Codex and `agy`).
//! * **Skill recommendation:** recommends skills with explicit reasons either via a cheap
//!   [`LlmClient`] structured call or deterministic offline matching.

use crate::compiler::{valid_name, FileMode, GeneratedFile};
use crate::llm::{LlmClient, LlmRequest, LlmRole};
use crate::materialize::{collect_assets, materialize, Written};
use crate::projection::{attr_str, Node};
use crate::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use ureq::http::Uri;

pub const SKILLS_DIR: &str = ".mindplace/skills";
pub const SKILLS_LOCK_FILE: &str = ".mindplace/skills.lock";
pub const TASK_SKILLS_FILE: &str = ".mindplace/runtime/task-skills.json";
const MAX_REGISTRY_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SKILL_FILES: usize = 64;
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_SKILL_BYTES: usize = 1024 * 1024;
const MAX_RECOMMENDATIONS: usize = 5;

/// Agent target controlling which worktree directory receives active skills.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkillAgent {
    Claude,
    Codex,
    Agy,
}

impl SkillAgent {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Agy];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|agent| agent.as_str() == raw)
    }

    /// Relative skill directory inside a task worktree for this agent.
    pub const fn skills_dir(self) -> &'static str {
        match self {
            Self::Claude => ".claude/skills",
            Self::Codex | Self::Agy => ".agents/skills",
        }
    }
}

/// Trust classification attached to a registry or installed skill.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrustLabel {
    Trusted,
    #[default]
    Community,
    Untrusted,
}

impl TrustLabel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Community => "community",
            Self::Untrusted => "untrusted",
        }
    }

    pub const fn is_trusted(self) -> bool {
        matches!(self, Self::Trusted)
    }
}

/// One file belonging to a skill package (relative path + UTF-8/raw text content).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryFile {
    pub path: String,
    pub content: String,
}

/// One skill entry published by a free/open skill registry index.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrySkill {
    pub name: String,
    #[serde(default)]
    pub publisher: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Git repository URL or local repo path (used when `files` is omitted).
    #[serde(default)]
    pub repo: Option<String>,
    /// Relative subdirectory inside `repo` containing `SKILL.md`.
    #[serde(default)]
    pub subpath: Option<String>,
    /// Pinned 40-hex Git commit SHA.
    pub commit: String,
    #[serde(default)]
    pub trusted: bool,
    /// Optional inline file list for HTTP/static JSON registries.
    #[serde(default)]
    pub files: Vec<RegistryFile>,
}

/// Free/open skill registry index document.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryIndex {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub registry: String,
    #[serde(default)]
    pub trusted_publishers: Vec<String>,
    #[serde(default)]
    pub skills: Vec<RegistrySkill>,
}

const fn default_schema_version() -> u32 {
    1
}

impl RegistryIndex {
    pub fn from_json(raw: &str) -> Result<Self> {
        let index: Self = serde_json::from_str(raw).map_err(|err| {
            MpwError::InvalidInput(format!("invalid skills registry JSON: {err}"))
        })?;
        if index.schema_version != 1 {
            return Err(MpwError::InvalidInput(format!(
                "unsupported skills registry schema_version {}",
                index.schema_version
            )));
        }
        if index.registry.trim().is_empty() {
            return Err(MpwError::InvalidInput(
                "skills registry name must not be empty".into(),
            ));
        }
        for skill in &index.skills {
            validate_skill_name(&skill.name)?;
            validate_commit_sha(&skill.commit)?;
        }
        Ok(index)
    }

    /// Loads a registry index from a local JSON file path or an HTTP(S) URL.
    pub fn fetch(source: &str) -> Result<Self> {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return Err(MpwError::InvalidInput(
                "registry source must not be empty".into(),
            ));
        }
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            let uri: Uri = trimmed
                .parse()
                .map_err(|err| MpwError::InvalidInput(format!("invalid registry URL: {err}")))?;
            let host = uri.host().unwrap_or_default();
            if trimmed.starts_with("http://")
                && !matches!(host, "127.0.0.1" | "localhost" | "[::1]")
            {
                return Err(MpwError::ContractViolation(
                    "plain HTTP registry URLs are permitted only for loopback hosts; use HTTPS"
                        .into(),
                ));
            }
            let agent = ureq::Agent::new_with_config(
                ureq::config::Config::builder()
                    .timeout_global(Some(Duration::from_secs(15)))
                    .max_redirects(0)
                    .build(),
            );
            let mut response = agent
                .get(trimmed)
                .call()
                .map_err(|err| MpwError::Unavailable(format!("fetch registry {trimmed}: {err}")))?;
            let mut body = Vec::new();
            response
                .body_mut()
                .as_reader()
                .take(MAX_REGISTRY_BYTES + 1)
                .read_to_end(&mut body)
                .map_err(|err| MpwError::Unavailable(format!("read registry body: {err}")))?;
            if body.len() as u64 > MAX_REGISTRY_BYTES {
                return Err(MpwError::ContractViolation(
                    "registry index exceeds 2 MiB size limit".into(),
                ));
            }
            let text = String::from_utf8(body)
                .map_err(|_| MpwError::InvalidInput("registry index must be UTF-8".into()))?;
            return Self::from_json(&text);
        }
        let path = Path::new(trimmed);
        let meta = fs::symlink_metadata(path)
            .map_err(|err| MpwError::Unavailable(format!("registry {}: {err}", path.display())))?;
        if !meta.is_file() || meta.len() > MAX_REGISTRY_BYTES {
            return Err(MpwError::ContractViolation(format!(
                "registry {} must be a plain file within 2 MiB",
                path.display()
            )));
        }
        let text = fs::read_to_string(path)
            .map_err(|err| MpwError::Unavailable(format!("read {}: {err}", path.display())))?;
        Self::from_json(&text)
    }

    pub fn trust_label_for(&self, skill: &RegistrySkill) -> TrustLabel {
        if skill.trusted
            || (!skill.publisher.is_empty()
                && self
                    .trusted_publishers
                    .iter()
                    .any(|pub_name| pub_name.eq_ignore_ascii_case(&skill.publisher)))
        {
            TrustLabel::Trusted
        } else {
            TrustLabel::Community
        }
    }

    pub fn find(&self, name: &str) -> Option<&RegistrySkill> {
        self.skills.iter().find(|skill| skill.name == name)
    }

    pub fn search(&self, query: Option<&str>, trusted_only: bool) -> Vec<SkillSearchHit> {
        let needle = query
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_ascii_lowercase);
        let mut hits: Vec<SkillSearchHit> = self
            .skills
            .iter()
            .filter_map(|skill| {
                let trust = self.trust_label_for(skill);
                if trusted_only && !trust.is_trusted() {
                    return None;
                }
                if let Some(q) = &needle {
                    let matched = skill.name.to_ascii_lowercase().contains(q)
                        || skill.description.to_ascii_lowercase().contains(q)
                        || skill.publisher.to_ascii_lowercase().contains(q)
                        || skill
                            .tags
                            .iter()
                            .any(|tag| tag.to_ascii_lowercase().contains(q));
                    if !matched {
                        return None;
                    }
                }
                Some(SkillSearchHit {
                    name: skill.name.clone(),
                    publisher: skill.publisher.clone(),
                    description: skill.description.clone(),
                    tags: skill.tags.clone(),
                    commit: skill.commit.clone(),
                    trust_label: trust,
                    trusted: trust.is_trusted(),
                })
            })
            .collect();
        hits.sort_by(|a, b| b.trusted.cmp(&a.trusted).then_with(|| a.name.cmp(&b.name)));
        hits
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SkillSearchHit {
    pub name: String,
    pub publisher: String,
    pub description: String,
    pub tags: Vec<String>,
    pub commit: String,
    pub trust_label: TrustLabel,
    pub trusted: bool,
}

/// Pinned file digest recorded inside `.mindplace/skills.lock`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockedFile {
    pub path: String,
    pub sha256: String,
}

/// One commit-pinned installed skill entry in `.mindplace/skills.lock`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockedSkill {
    pub name: String,
    pub registry: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    pub commit: String,
    pub sha256: String,
    pub trusted: bool,
    pub trust_label: TrustLabel,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub files: Vec<LockedFile>,
}

/// Project-scoped lockfile persisted at `.mindplace/skills.lock`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsLock {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub skills: BTreeMap<String, LockedSkill>,
}

impl Default for SkillsLock {
    fn default() -> Self {
        Self {
            schema_version: 1,
            skills: BTreeMap::new(),
        }
    }
}

impl SkillsLock {
    pub fn load(project_root: &Path) -> Result<Self> {
        let path = project_root.join(SKILLS_LOCK_FILE);
        match fs::read_to_string(&path) {
            Ok(raw) => {
                let lock: Self = serde_json::from_str(&raw).map_err(|err| {
                    MpwError::ContractViolation(format!("{}: {err}", path.display()))
                })?;
                if lock.schema_version != 1 {
                    return Err(MpwError::ContractViolation(format!(
                        "{}: unsupported schema_version {}",
                        path.display(),
                        lock.schema_version
                    )));
                }
                Ok(lock)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(MpwError::Unavailable(format!("{}: {err}", path.display()))),
        }
    }

    pub fn save(&self, project_root: &Path) -> Result<()> {
        let path = project_root.join(SKILLS_LOCK_FILE);
        let dir = path.parent().expect("skills.lock has parent");
        fs::create_dir_all(dir)
            .map_err(|err| MpwError::Unavailable(format!("{}: {err}", dir.display())))?;
        let mut encoded = serde_json::to_string_pretty(self)
            .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
        encoded.push('\n');
        let mut tmp = tempfile::NamedTempFile::new_in(dir)
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        tmp.write_all(encoded.as_bytes())
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        tmp.as_file()
            .sync_all()
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        tmp.persist(&path)
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        Ok(())
    }
}

/// Per-task active skill selections stored under `.mindplace/runtime/task-skills.json`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSkillMap {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub tasks: BTreeMap<String, Vec<String>>,
}

impl TaskSkillMap {
    pub fn load(project_root: &Path) -> Result<Self> {
        let path = project_root.join(TASK_SKILLS_FILE);
        match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map_err(|err| MpwError::ContractViolation(format!("{}: {err}", path.display()))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                schema_version: 1,
                tasks: BTreeMap::new(),
            }),
            Err(err) => Err(MpwError::Unavailable(format!("{}: {err}", path.display()))),
        }
    }

    pub fn save(&self, project_root: &Path) -> Result<()> {
        let path = project_root.join(TASK_SKILLS_FILE);
        let dir = path.parent().expect("task-skills.json has parent");
        fs::create_dir_all(dir)
            .map_err(|err| MpwError::Unavailable(format!("{}: {err}", dir.display())))?;
        let mut encoded = serde_json::to_string_pretty(self)
            .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
        encoded.push('\n');
        let mut tmp = tempfile::NamedTempFile::new_in(dir)
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        tmp.write_all(encoded.as_bytes())
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        tmp.as_file()
            .sync_all()
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        tmp.persist(&path)
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        Ok(())
    }
}

/// Kind of change for one file in a pre-install/pre-update diff.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Added,
    Modified,
    Removed,
    Unchanged,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FileDiff {
    pub path: String,
    pub kind: DiffKind,
    pub unified_diff: String,
}

/// Complete diff preview produced before installing or updating a skill.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SkillDiff {
    pub name: String,
    pub registry: String,
    pub is_update: bool,
    pub previous_commit: Option<String>,
    pub target_commit: String,
    pub previous_sha256: Option<String>,
    pub target_sha256: String,
    pub trust_label: TrustLabel,
    pub trusted: bool,
    pub has_changes: bool,
    pub files: Vec<FileDiff>,
}

/// Fetches the validated file tree for `skill` from inline registry files or its pinned Git commit.
pub fn fetch_skill_files(skill: &RegistrySkill) -> Result<BTreeMap<String, Vec<u8>>> {
    validate_skill_name(&skill.name)?;
    validate_commit_sha(&skill.commit)?;

    let mut files = BTreeMap::new();
    if !skill.files.is_empty() {
        for file in &skill.files {
            validate_relative_file_path(&file.path)?;
            let bytes = file.content.as_bytes().to_vec();
            if bytes.len() > MAX_FILE_BYTES {
                return Err(MpwError::ContractViolation(format!(
                    "skill {} file {} exceeds {MAX_FILE_BYTES} bytes",
                    skill.name, file.path
                )));
            }
            if files.insert(file.path.clone(), bytes).is_some() {
                return Err(MpwError::ContractViolation(format!(
                    "skill {} lists duplicate file {}",
                    skill.name, file.path
                )));
            }
        }
    } else if let Some(repo) = &skill.repo {
        files = fetch_from_git_commit(repo, &skill.commit, skill.subpath.as_deref())?;
    } else {
        return Err(MpwError::InvalidInput(format!(
            "skill '{}' provides neither inline files nor a git repo",
            skill.name
        )));
    }

    validate_skill_tree(&skill.name, &files)?;
    Ok(files)
}

fn fetch_from_git_commit(
    repo: &str,
    commit: &str,
    subpath: Option<&str>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let subpath_clean = match subpath.map(str::trim).filter(|s| !s.is_empty()) {
        Some(path) => {
            validate_relative_file_path(path)?;
            Some(path.trim_end_matches('/').to_owned())
        }
        None => None,
    };

    let tmp = tempfile::tempdir().map_err(|err| MpwError::Unavailable(err.to_string()))?;
    let checkout_dir = tmp.path();
    let repo_path = Path::new(repo);
    let git_dir: PathBuf = if repo_path.is_dir() {
        repo_path.to_path_buf()
    } else {
        // Clone bare/shallow for remote repository URLs and verify exact commit exists.
        if !(repo.starts_with("https://") || repo.starts_with("file://")) {
            return Err(MpwError::ContractViolation(
                "remote skill repository must use https://, file://, or a local directory".into(),
            ));
        }
        run_git(checkout_dir, &["init", "-q"])?;
        run_git(checkout_dir, &["remote", "add", "origin", repo])?;
        run_git(checkout_dir, &["fetch", "--depth", "1", "origin", commit])?;
        checkout_dir.to_path_buf()
    };

    // Verify commit resolves to the exact pinned 40-hex SHA.
    let resolved = run_git(
        &git_dir,
        &["rev-parse", "--verify", &format!("{commit}^{{commit}}")],
    )?;
    if !resolved.trim().eq_ignore_ascii_case(commit) {
        return Err(MpwError::ContractViolation(format!(
            "pinned commit {commit} did not match resolved git object {}",
            resolved.trim()
        )));
    }

    let tree_spec = match &subpath_clean {
        Some(sub) => format!("{commit}:{sub}"),
        None => commit.to_owned(),
    };
    let listed = run_git(&git_dir, &["ls-tree", "-r", "--name-only", &tree_spec])?;
    let mut files = BTreeMap::new();
    for line in listed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        validate_relative_file_path(line)?;
        let blob_spec = match &subpath_clean {
            Some(sub) => format!("{commit}:{sub}/{line}"),
            None => format!("{commit}:{line}"),
        };
        let output = Command::new("git")
            .current_dir(&git_dir)
            .args(["cat-file", "blob", &blob_spec])
            .output()
            .map_err(|err| MpwError::Unavailable(format!("git cat-file: {err}")))?;
        if !output.status.success() {
            return Err(MpwError::Unavailable(format!(
                "git cat-file {blob_spec} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        if output.stdout.len() > MAX_FILE_BYTES {
            return Err(MpwError::ContractViolation(format!(
                "skill file {line} exceeds {MAX_FILE_BYTES} bytes"
            )));
        }
        files.insert(line.to_owned(), output.stdout);
    }
    Ok(files)
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .map_err(|err| MpwError::Unavailable(format!("git {args:?}: {err}")))?;
    if !output.status.success() {
        return Err(MpwError::Unavailable(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout)
        .map_err(|_| MpwError::Unavailable("git output was not UTF-8".into()))
}

/// Computes a pre-install/pre-update diff without touching `.mindplace/skills/` or `skills.lock`.
pub fn preview_skill_diff(
    project_root: &Path,
    registry: &RegistryIndex,
    name: &str,
) -> Result<(SkillDiff, BTreeMap<String, Vec<u8>>)> {
    validate_skill_name(name)?;
    let skill = registry
        .find(name)
        .ok_or_else(|| MpwError::InvalidInput(format!("skill '{name}' not found in registry")))?;
    let incoming = fetch_skill_files(skill)?;
    let target_sha = package_sha256(&incoming);
    let lock = SkillsLock::load(project_root)?;
    let existing_lock = lock.skills.get(name);
    let existing_dir = project_root.join(SKILLS_DIR).join(name);
    let current = if existing_dir.is_dir() {
        read_installed_tree(&existing_dir)?
    } else {
        BTreeMap::new()
    };
    let is_update = existing_lock.is_some() || !current.is_empty();
    let trust_label = existing_lock
        .map(|entry| entry.trust_label)
        .unwrap_or_else(|| registry.trust_label_for(skill));

    let mut all_paths: BTreeSet<&str> = BTreeSet::new();
    for path in current.keys() {
        all_paths.insert(path.as_str());
    }
    for path in incoming.keys() {
        all_paths.insert(path.as_str());
    }

    let mut diffs = Vec::new();
    let mut has_changes = false;
    for path in all_paths {
        let old = current.get(path).map(|b| String::from_utf8_lossy(b));
        let new = incoming.get(path).map(|b| String::from_utf8_lossy(b));
        let (kind, unified) = match (old.as_deref(), new.as_deref()) {
            (None, Some(new_text)) => {
                has_changes = true;
                (DiffKind::Added, unified_diff(path, "", new_text))
            }
            (Some(old_text), None) => {
                has_changes = true;
                (DiffKind::Removed, unified_diff(path, old_text, ""))
            }
            (Some(old_text), Some(new_text)) if old_text == new_text => {
                (DiffKind::Unchanged, String::new())
            }
            (Some(old_text), Some(new_text)) => {
                has_changes = true;
                (DiffKind::Modified, unified_diff(path, old_text, new_text))
            }
            (None, None) => unreachable!(),
        };
        diffs.push(FileDiff {
            path: path.to_owned(),
            kind,
            unified_diff: unified,
        });
    }
    if existing_lock.is_none_or(|entry| entry.commit != skill.commit) {
        has_changes = true;
    }

    let diff = SkillDiff {
        name: skill.name.clone(),
        registry: registry.registry.clone(),
        is_update,
        previous_commit: existing_lock.map(|entry| entry.commit.clone()),
        target_commit: skill.commit.clone(),
        previous_sha256: existing_lock.map(|entry| entry.sha256.clone()),
        target_sha256: target_sha,
        trust_label,
        trusted: trust_label.is_trusted(),
        has_changes,
        files: diffs,
    };
    Ok((diff, incoming))
}

/// Installs or updates a skill into `<project>/.mindplace/skills/<name>/` and pins it in
/// `.mindplace/skills.lock`. Always returns the computed [`SkillDiff`].
///
/// When `apply` is `false`, nothing on disk is modified (dry-run diff preview).
pub fn install_or_update_skill(
    project_root: &Path,
    registry: &RegistryIndex,
    name: &str,
    apply: bool,
) -> Result<SkillDiff> {
    let (diff, incoming) = preview_skill_diff(project_root, registry, name)?;
    if !apply {
        return Ok(diff);
    }
    let skill = registry
        .find(name)
        .ok_or_else(|| MpwError::InvalidInput(format!("skill '{name}' not found in registry")))?;
    let skills_root = project_root.join(SKILLS_DIR);
    fs::create_dir_all(&skills_root)
        .map_err(|err| MpwError::Unavailable(format!("{}: {err}", skills_root.display())))?;
    let target_dir = skills_root.join(name);
    if target_dir.exists() {
        let meta = fs::symlink_metadata(&target_dir)
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(MpwError::ContractViolation(format!(
                "{} must be a plain directory",
                target_dir.display()
            )));
        }
        fs::remove_dir_all(&target_dir)
            .map_err(|err| MpwError::Unavailable(format!("{}: {err}", target_dir.display())))?;
    }
    fs::create_dir_all(&target_dir)
        .map_err(|err| MpwError::Unavailable(format!("{}: {err}", target_dir.display())))?;

    let mut locked_files = Vec::new();
    for (rel_path, bytes) in &incoming {
        let full = target_dir.join(rel_path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| MpwError::Unavailable(format!("{}: {err}", parent.display())))?;
        }
        fs::write(&full, bytes)
            .map_err(|err| MpwError::Unavailable(format!("{}: {err}", full.display())))?;
        locked_files.push(LockedFile {
            path: rel_path.clone(),
            sha256: sha256_hex(bytes),
        });
    }

    let mut lock = SkillsLock::load(project_root)?;
    lock.skills.insert(
        name.to_owned(),
        LockedSkill {
            name: skill.name.clone(),
            registry: registry.registry.clone(),
            source: skill
                .repo
                .clone()
                .unwrap_or_else(|| registry.registry.clone()),
            subpath: skill.subpath.clone(),
            commit: skill.commit.clone(),
            sha256: diff.target_sha256.clone(),
            trusted: diff.trusted,
            trust_label: diff.trust_label,
            description: skill.description.clone(),
            tags: skill.tags.clone(),
            files: locked_files,
        },
    );
    lock.save(project_root)?;
    Ok(diff)
}

/// Updates the trust label of an installed skill in `.mindplace/skills.lock`.
pub fn set_skill_trust(project_root: &Path, name: &str, label: TrustLabel) -> Result<LockedSkill> {
    validate_skill_name(name)?;
    let mut lock = SkillsLock::load(project_root)?;
    let entry = lock.skills.get_mut(name).ok_or_else(|| {
        MpwError::InvalidInput(format!("skill '{name}' is not installed in skills.lock"))
    })?;
    entry.trust_label = label;
    entry.trusted = label.is_trusted();
    let updated = entry.clone();
    lock.save(project_root)?;
    Ok(updated)
}

/// Verifies that an installed skill on disk matches its pinned `.mindplace/skills.lock` digest
/// (when present in `skills.lock`) and contains `SKILL.md`.
pub fn verify_installed_skill(project_root: &Path, name: &str) -> Result<()> {
    validate_skill_name(name)?;
    let dir = project_root.join(SKILLS_DIR).join(name);
    if !dir.is_dir() {
        return Err(MpwError::InvalidInput(format!(
            "skill '{name}' is not installed under {SKILLS_DIR}"
        )));
    }
    let files = read_installed_tree(&dir)?;
    validate_skill_tree(name, &files)?;
    let lock = SkillsLock::load(project_root)?;
    if let Some(pinned) = lock.skills.get(name) {
        let actual = package_sha256(&files);
        if actual != pinned.sha256 {
            return Err(MpwError::ContractViolation(format!(
                "skill '{name}' on disk ({actual}) does not match skills.lock digest ({})",
                pinned.sha256
            )));
        }
    }
    Ok(())
}

/// Activates an installed project skill for a specific task (`task_key`).
pub fn activate_skill_for_task(
    project_root: &Path,
    task_key: &str,
    skill_name: &str,
) -> Result<Vec<String>> {
    verify_installed_skill(project_root, skill_name)?;
    let mut map = TaskSkillMap::load(project_root)?;
    let list = map.tasks.entry(task_key.to_owned()).or_default();
    if !list.iter().any(|item| item == skill_name) {
        list.push(skill_name.to_owned());
        list.sort();
        list.dedup();
    }
    let active = list.clone();
    map.save(project_root)?;
    Ok(active)
}

/// Deactivates a skill for a specific task.
pub fn deactivate_skill_for_task(
    project_root: &Path,
    task_key: &str,
    skill_name: &str,
) -> Result<Vec<String>> {
    validate_skill_name(skill_name)?;
    let mut map = TaskSkillMap::load(project_root)?;
    let active = if let Some(list) = map.tasks.get_mut(task_key) {
        list.retain(|item| item != skill_name);
        let remaining = list.clone();
        if list.is_empty() {
            map.tasks.remove(task_key);
        }
        remaining
    } else {
        Vec::new()
    };
    map.save(project_root)?;
    Ok(active)
}

/// Returns the sorted, deduplicated set of active skills for `task_key`, combining
/// `task.attrs.skills` (from the op log) and local per-task activations in `task-skills.json`.
pub fn effective_task_skills(
    project_root: &Path,
    task_key: &str,
    task_attr_skills: &[String],
) -> Result<Vec<String>> {
    let mut combined: BTreeSet<String> = task_attr_skills.iter().cloned().collect();
    let map = TaskSkillMap::load(project_root)?;
    if let Some(extra) = map.tasks.get(task_key) {
        for skill in extra {
            validate_skill_name(skill)?;
            combined.insert(skill.clone());
        }
    }
    Ok(combined.into_iter().collect())
}

/// Materializes ONLY the active skills for `task_key` into `worktree` at each requested
/// agent's skill location (`.claude/skills/` and/or `.agents/skills/`).
///
/// Refuses to write into `project_root` (the main checkout) so installed skills never leak
/// globally outside the task worktree that selected them.
pub fn sync_task_skills_to_worktree(
    project_root: &Path,
    worktree: &Path,
    task_key: &str,
    task_attr_skills: &[String],
    agents: &[SkillAgent],
) -> Result<(Vec<String>, Written)> {
    let canon_root = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    let canon_worktree = worktree
        .canonicalize()
        .map_err(|err| MpwError::InvalidInput(format!("worktree {}: {err}", worktree.display())))?;
    if canon_root == canon_worktree {
        return Err(MpwError::ContractViolation(
            "cannot materialize per-task skills into the main project checkout".into(),
        ));
    }

    let active = effective_task_skills(project_root, task_key, task_attr_skills)?;
    for skill in &active {
        verify_installed_skill(project_root, skill)?;
    }

    let mut dirs: BTreeSet<&str> = BTreeSet::new();
    for agent in agents {
        dirs.insert(agent.skills_dir());
    }
    let mut files: Vec<GeneratedFile> = Vec::new();
    for dir in dirs {
        let is_claude = dir == ".claude/skills";
        files.extend(collect_assets(project_root, is_claude, &active, &[])?);
    }
    let written = materialize(&canon_worktree, &files)?;
    Ok((active, written))
}

/// One recommended skill with a human-readable reason.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SkillRecommendation {
    pub name: String,
    pub reason: String,
    pub confidence: f64,
    pub trust_label: TrustLabel,
    pub already_installed: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SkillRecommendationReport {
    pub task: String,
    pub method: String,
    pub recommendations: Vec<SkillRecommendation>,
}

/// Deterministic offline skill recommendation matching task title/summary/kind/paths against
/// installed skills and optional registry entries, explaining the exact match reasons.
pub fn recommend_skills_heuristic(
    task: &Node,
    installed: &SkillsLock,
    registry: Option<&RegistryIndex>,
    limit: usize,
) -> SkillRecommendationReport {
    let max_items = limit.clamp(1, MAX_RECOMMENDATIONS);
    let task_kind = attr_str(&task.attrs, "kind").unwrap_or_default();
    let task_paths = attr_str(&task.attrs, "paths").unwrap_or_default();
    let task_tokens = tokenize(&format!(
        "{} {} {} {} {}",
        task.key, task.title, task.summary, task_kind, task_paths
    ));

    let candidates = collect_recommendation_candidates(installed, registry);
    let mut scored: Vec<(f64, SkillRecommendation)> = Vec::new();
    for cand in candidates {
        let skill_tokens = tokenize(&format!(
            "{} {} {}",
            cand.name,
            cand.description,
            cand.tags.join(" ")
        ));
        let mut matched: Vec<String> = task_tokens.intersection(&skill_tokens).cloned().collect();
        matched.sort();
        let tag_hits: Vec<String> = cand
            .tags
            .iter()
            .filter(|tag| task_tokens.contains(&tag.to_ascii_lowercase()))
            .cloned()
            .collect();
        if matched.is_empty() && tag_hits.is_empty() {
            continue;
        }
        let base_score = (matched.len() as f64 * 0.18 + tag_hits.len() as f64 * 0.25).min(0.85);
        let trust_bonus = if cand.trust_label.is_trusted() {
            0.10
        } else {
            0.0
        };
        let installed_bonus = if cand.already_installed { 0.05 } else { 0.0 };
        let confidence =
            ((base_score + trust_bonus + installed_bonus).clamp(0.1, 1.0) * 100.0).round() / 100.0;
        let reason = format!(
            "Matches task terms [{}]{} ({} skill{})",
            matched.join(", "),
            if tag_hits.is_empty() {
                String::new()
            } else {
                format!(" and tags [{}]", tag_hits.join(", "))
            },
            cand.trust_label.as_str(),
            if cand.already_installed {
                ", already installed in project"
            } else {
                ", available in registry"
            }
        );
        scored.push((
            confidence,
            SkillRecommendation {
                name: cand.name,
                reason,
                confidence,
                trust_label: cand.trust_label,
                already_installed: cand.already_installed,
            },
        ));
    }

    scored.sort_by(|(sa, a), (sb, b)| {
        sb.total_cmp(sa)
            .then_with(|| b.trust_label.is_trusted().cmp(&a.trust_label.is_trusted()))
            .then_with(|| a.name.cmp(&b.name))
    });
    let recommendations = scored
        .into_iter()
        .take(max_items)
        .map(|(_, rec)| rec)
        .collect();
    SkillRecommendationReport {
        task: task.key.clone(),
        method: "heuristic".into(),
        recommendations,
    }
}

/// LLM-backed skill recommendation agent returning grounded recommendations with reasons.
pub fn recommend_skills_with_llm(
    llm: &dyn LlmClient,
    task: &Node,
    installed: &SkillsLock,
    registry: Option<&RegistryIndex>,
    model_override: Option<&str>,
    limit: usize,
) -> Result<SkillRecommendationReport> {
    let max_items = limit.clamp(1, MAX_RECOMMENDATIONS);
    let candidates = collect_recommendation_candidates(installed, registry);
    if candidates.is_empty() {
        return Ok(SkillRecommendationReport {
            task: task.key.clone(),
            method: "llm".into(),
            recommendations: Vec::new(),
        });
    }
    let by_name: BTreeMap<String, CandidateInfo> = candidates
        .iter()
        .map(|c| (c.name.clone(), c.clone()))
        .collect();

    let catalog_text = candidates
        .iter()
        .map(|c| {
            format!(
                "- {} [trust={}, installed={}]: {} (tags: {})",
                c.name,
                c.trust_label.as_str(),
                c.already_installed,
                c.description,
                c.tags.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["recommendations"],
        "properties": {
            "recommendations": {
                "type": "array",
                "maxItems": max_items,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "reason", "confidence"],
                    "properties": {
                        "name": { "type": "string", "minLength": 1 },
                        "reason": { "type": "string", "minLength": 1, "maxLength": 240 },
                        "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
                    }
                }
            }
        }
    });
    let system = "You recommend at most the requested number of relevant agent skills for an MPW \
                  task. Only recommend skill names from the supplied catalog, explain the concrete \
                  reason for each, and return ONLY JSON matching the schema.";
    let prompt = format!(
        "Task: {}\nTitle: {}\nSummary: {}\nKind: {}\nPaths: {}\n\nAvailable skills:\n{catalog_text}\n\n\
         Recommend up to {max_items} skills with concise reasons.",
        task.key,
        task.title,
        task.summary,
        attr_str(&task.attrs, "kind").unwrap_or("unspecified"),
        attr_str(&task.attrs, "paths").unwrap_or("unspecified"),
    );

    let mut req = LlmRequest::new(LlmRole::Distiller, system, prompt).with_json_schema(schema);
    if let Some(model) = model_override {
        req = req.with_model(model);
    }
    let resp = llm.complete(&req)?;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawRecs {
        recommendations: Vec<RawRec>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawRec {
        name: String,
        reason: String,
        confidence: f64,
    }
    let raw: RawRecs = serde_json::from_value(resp.structured_json()?).map_err(|err| {
        MpwError::ContractViolation(format!("invalid skill recommendation JSON: {err}"))
    })?;
    if raw.recommendations.len() > max_items {
        return Err(MpwError::ContractViolation(format!(
            "recommender returned {} skills, exceeding max {max_items}",
            raw.recommendations.len()
        )));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in raw.recommendations {
        let Some(cand) = by_name.get(&item.name) else {
            return Err(MpwError::ContractViolation(format!(
                "recommender invented unknown skill '{}'",
                item.name
            )));
        };
        let reason = item.reason.trim();
        if reason.is_empty() {
            return Err(MpwError::ContractViolation(format!(
                "recommendation for '{}' must include a non-empty reason",
                item.name
            )));
        }
        if !item.confidence.is_finite() || !(0.0..=1.0).contains(&item.confidence) {
            return Err(MpwError::ContractViolation(format!(
                "recommendation confidence for '{}' must be in 0.0..=1.0",
                item.name
            )));
        }
        if seen.insert(item.name.clone()) {
            out.push(SkillRecommendation {
                name: item.name,
                reason: reason.to_owned(),
                confidence: (item.confidence * 100.0).round() / 100.0,
                trust_label: cand.trust_label,
                already_installed: cand.already_installed,
            });
        }
    }
    Ok(SkillRecommendationReport {
        task: task.key.clone(),
        method: format!("llm:{}", resp.model),
        recommendations: out,
    })
}

#[derive(Clone)]
struct CandidateInfo {
    name: String,
    description: String,
    tags: Vec<String>,
    trust_label: TrustLabel,
    already_installed: bool,
}

fn collect_recommendation_candidates(
    installed: &SkillsLock,
    registry: Option<&RegistryIndex>,
) -> Vec<CandidateInfo> {
    let mut map: BTreeMap<String, CandidateInfo> = BTreeMap::new();
    for entry in installed.skills.values() {
        map.insert(
            entry.name.clone(),
            CandidateInfo {
                name: entry.name.clone(),
                description: entry.description.clone(),
                tags: entry.tags.clone(),
                trust_label: entry.trust_label,
                already_installed: true,
            },
        );
    }
    if let Some(reg) = registry {
        for skill in &reg.skills {
            let trust = reg.trust_label_for(skill);
            map.entry(skill.name.clone())
                .or_insert_with(|| CandidateInfo {
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    tags: skill.tags.clone(),
                    trust_label: trust,
                    already_installed: false,
                });
        }
    }
    map.into_values().collect()
}

fn tokenize(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|tok| tok.len() >= 3)
        .filter(|tok| {
            !matches!(
                tok.as_str(),
                "the" | "and" | "for" | "with" | "from" | "that" | "this" | "task" | "use"
            )
        })
        .collect()
}

fn validate_skill_name(name: &str) -> Result<()> {
    valid_name(name)
        .then_some(())
        .ok_or_else(|| MpwError::InvalidInput(format!("invalid skill name {name:?}")))
}

fn validate_commit_sha(commit: &str) -> Result<()> {
    if commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(MpwError::InvalidInput(format!(
            "skill commit must be a 40-hex SHA, got {commit:?}"
        )))
    }
}

fn validate_relative_file_path(path: &str) -> Result<()> {
    if path.is_empty() || path.contains('\\') || path.contains(':') {
        return Err(MpwError::ContractViolation(format!(
            "unsafe skill file path {path:?}"
        )));
    }
    let parsed = Path::new(path);
    let mut has_component = false;
    for component in parsed.components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_str().ok_or_else(|| {
                    MpwError::ContractViolation(format!("non-UTF-8 skill path {path:?}"))
                })?;
                if s.starts_with('.') {
                    return Err(MpwError::ContractViolation(format!(
                        "hidden file component not allowed in skill path {path:?}"
                    )));
                }
                has_component = true;
            }
            _ => {
                return Err(MpwError::ContractViolation(format!(
                    "unsafe skill file path {path:?}"
                )));
            }
        }
    }
    if !has_component {
        return Err(MpwError::ContractViolation("empty skill file path".into()));
    }
    Ok(())
}

fn validate_skill_tree(name: &str, files: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    if files.len() > MAX_SKILL_FILES {
        return Err(MpwError::ContractViolation(format!(
            "skill '{name}' has {} files, exceeding max {MAX_SKILL_FILES}",
            files.len()
        )));
    }
    if !files.contains_key("SKILL.md") {
        return Err(MpwError::InvalidInput(format!(
            "skill '{name}' is missing required SKILL.md"
        )));
    }
    let total: usize = files.values().map(Vec::len).sum();
    if total > MAX_SKILL_BYTES {
        return Err(MpwError::ContractViolation(format!(
            "skill '{name}' total size {total} exceeds {MAX_SKILL_BYTES} bytes"
        )));
    }
    Ok(())
}

fn read_installed_tree(dir: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    walk_tree(dir, Path::new(""), &mut files)?;
    Ok(files)
}

fn walk_tree(dir: &Path, rel: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|err| MpwError::Unavailable(format!("{}: {err}", dir.display())))?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|err| MpwError::Unavailable(format!("{}: {err}", dir.display())))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let name = name
            .to_str()
            .filter(|n| !n.starts_with('.'))
            .ok_or_else(|| MpwError::ContractViolation("unsupported file name in skill".into()))?;
        let full = entry.path();
        let next_rel = rel.join(name);
        let meta = fs::symlink_metadata(&full)
            .map_err(|err| MpwError::Unavailable(format!("{}: {err}", full.display())))?;
        if meta.is_dir() {
            walk_tree(&full, &next_rel, out)?;
        } else if meta.is_file() {
            let bytes = fs::read(&full)
                .map_err(|err| MpwError::Unavailable(format!("{}: {err}", full.display())))?;
            out.insert(next_rel.to_string_lossy().replace('\\', "/"), bytes);
        } else {
            return Err(MpwError::ContractViolation(format!(
                "{} is not a plain file",
                full.display()
            )));
        }
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn package_sha256(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"mpw:skill:v1\0");
    for (path, bytes) in files {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
        hasher.update(b"\0");
    }
    format!("sha256:{:x}", hasher.finalize())
}

/// Produces a readable deterministic line-based unified diff between `old` and `new`.
pub fn unified_diff(path: &str, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = if old.is_empty() {
        Vec::new()
    } else {
        old.lines().collect()
    };
    let new_lines: Vec<&str> = if new.is_empty() {
        Vec::new()
    } else {
        new.lines().collect()
    };

    // Standard LCS DP for clean minimal line diffs (bounded to skill file line counts).
    let (m, n) = (old_lines.len(), new_lines.len());
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old_lines[i] == new_lines[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = format!("--- a/{path}\n+++ b/{path}\n@@ -1,{m} +1,{n} @@\n");
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if old_lines[i] == new_lines[j] {
            out.push(' ');
            out.push_str(old_lines[i]);
            out.push('\n');
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push('-');
            out.push_str(old_lines[i]);
            out.push('\n');
            i += 1;
        } else {
            out.push('+');
            out.push_str(new_lines[j]);
            out.push('\n');
            j += 1;
        }
    }
    while i < m {
        out.push('-');
        out.push_str(old_lines[i]);
        out.push('\n');
        i += 1;
    }
    while j < n {
        out.push('+');
        out.push_str(new_lines[j]);
        out.push('\n');
        j += 1;
    }
    out
}

/// Convenience helper for generating files for one target (`Target`) from active skills.
pub fn skill_files_for_target(
    project_root: &Path,
    is_claude: bool,
    task_key: &str,
    task_attr_skills: &[String],
) -> Result<Vec<GeneratedFile>> {
    let active = effective_task_skills(project_root, task_key, task_attr_skills)?;
    for skill in &active {
        verify_installed_skill(project_root, skill)?;
    }
    collect_assets(project_root, is_claude, &active, &[])
}

/// Ensures no unused import warning when `FileMode` is referenced by callers.
#[allow(dead_code)]
fn _assert_file_mode_whole() -> FileMode {
    FileMode::Whole
}
