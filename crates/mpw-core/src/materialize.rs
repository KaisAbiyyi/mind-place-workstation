//! Writing compiled context into a task worktree (`MPW-WP07`).
//!
//! Generated files are the project's own files only by agreement, so nothing here ever
//! overwrites a file MPW did not write:
//!
//! * A **whole** file is written only when it does not exist, is identical, or is listed in
//!   the manifest of an earlier run. Anything else is a conflict, reported before any file
//!   is touched.
//! * A **block** file (`AGENTS.md`) keeps everything outside the `mpw:begin` and `mpw:end`
//!   markers.
//! * A file from an earlier run that is no longer generated is removed, unless someone
//!   edited it since; then it is left alone and reported.
//! * Paths are relative and plain, and no component may be a symbolic link.
//!
//! The manifest is `.mindplace/runtime/materialized.json`, which Git ignores. Skills and
//! MCP servers come from the main checkout: `.mindplace/skills/<name>/` and
//! `.mindplace/mcp/<name>.json`.

use crate::compiler::{valid_name, FileMode, GeneratedFile, BLOCK_BEGIN, BLOCK_END};
use crate::{MpwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

const MANIFEST: &str = ".mindplace/runtime/materialized.json";
const MAX_SKILL_FILES: usize = 64;
const MAX_ASSET_BYTES: u64 = 256 * 1024;
const MAX_SKILL_BYTES: u64 = 1024 * 1024;
const MAX_MCP_BYTES: u64 = 16 * 1024;

#[derive(Debug, Default, Deserialize, Serialize)]
struct Manifest {
    version: u32,
    files: Vec<Recorded>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Recorded {
    path: String,
    sha256: String,
    block: bool,
    /// The file did not exist before the block was added.
    created: bool,
}

/// What a run did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Written {
    pub written: Vec<String>,
    pub unchanged: Vec<String>,
    pub removed: Vec<String>,
    /// Generated earlier, edited since, and therefore left in place.
    pub kept_edited: Vec<String>,
}

fn io_error(path: &Path, err: io::Error) -> MpwError {
    MpwError::Unavailable(format!("{}: {err}", path.display()))
}

fn violation(message: String) -> MpwError {
    MpwError::ContractViolation(message)
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

/// Copies the skills and MCP servers a task asks for out of the main checkout `root`.
///
/// Claude Code gets `.claude/skills/<name>/...` and `.mcp.json`; Codex gets
/// `.agents/skills/<name>/...` (no MCP file in v1).
pub fn collect_assets(
    root: &Path,
    claude: bool,
    skills: &[String],
    mcp: &[String],
) -> Result<Vec<GeneratedFile>> {
    let mut files = Vec::new();
    let skills_dir = if claude {
        ".claude/skills"
    } else {
        ".agents/skills"
    };
    for name in skills {
        check_name(name)?;
        let source = root.join(".mindplace/skills").join(name);
        if !source.is_dir() {
            return Err(MpwError::InvalidInput(format!(
                "no skill {name:?} in .mindplace/skills"
            )));
        }
        let mut found = Vec::new();
        let mut total = 0;
        walk(&source, Path::new(""), &mut found, &mut total)?;
        if !found.iter().any(|(relative, _)| relative == "SKILL.md") {
            return Err(MpwError::InvalidInput(format!(
                "skill {name:?} has no SKILL.md in .mindplace/skills"
            )));
        }
        for (relative, content) in found {
            files.push(GeneratedFile {
                path: format!("{skills_dir}/{name}/{relative}"),
                content,
                mode: FileMode::Whole,
            });
        }
    }
    if claude && !mcp.is_empty() {
        let mut servers = Map::new();
        for name in mcp {
            check_name(name)?;
            let path = root.join(".mindplace/mcp").join(format!("{name}.json"));
            if !path.is_file() {
                return Err(MpwError::InvalidInput(format!(
                    "no MCP server {name:?} in .mindplace/mcp"
                )));
            }
            let bytes = read_plain_file(&path, MAX_MCP_BYTES)?;
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|err| violation(format!("{}: {err}", path.display())))?;
            if !value.is_object() {
                return Err(violation(format!(
                    "{} must be a JSON object",
                    path.display()
                )));
            }
            servers.insert(name.clone(), value);
        }
        let mut text = serde_json::to_string_pretty(&json!({ "mcpServers": servers }))
            .map_err(|err| violation(err.to_string()))?;
        text.push('\n');
        files.push(GeneratedFile {
            path: ".mcp.json".to_owned(),
            content: text.into_bytes(),
            mode: FileMode::Whole,
        });
    }
    Ok(files)
}

fn check_name(name: &str) -> Result<()> {
    valid_name(name)
        .then_some(())
        .ok_or_else(|| MpwError::InvalidInput(format!("invalid name {name:?}")))
}

fn read_plain_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).map_err(|err| io_error(path, err))?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(violation(format!(
            "{} must be a plain file of at most {limit} bytes",
            path.display()
        )));
    }
    fs::read(path).map_err(|err| io_error(path, err))
}

/// Reads a skill folder: regular files only, bounded in count and size, sorted.
fn walk(
    dir: &Path,
    relative: &Path,
    found: &mut Vec<(String, Vec<u8>)>,
    total: &mut u64,
) -> Result<()> {
    let metadata = fs::symlink_metadata(dir).map_err(|err| io_error(dir, err))?;
    if !metadata.is_dir() {
        return Err(violation(format!("{} must be a directory", dir.display())));
    }
    let mut entries = fs::read_dir(dir)
        .and_then(|entries| entries.collect::<io::Result<Vec<_>>>())
        .map_err(|err| io_error(dir, err))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let name = name
            .to_str()
            .filter(|name| !name.starts_with('.'))
            .ok_or_else(|| violation(format!("unsupported name in {}", dir.display())))?;
        let path = entry.path();
        let relative = relative.join(name);
        let kind = fs::symlink_metadata(&path).map_err(|err| io_error(&path, err))?;
        if kind.is_dir() {
            walk(&path, &relative, found, total)?;
        } else if kind.is_file() {
            if found.len() >= MAX_SKILL_FILES {
                return Err(violation(format!("{} has too many files", dir.display())));
            }
            let content = read_plain_file(&path, MAX_ASSET_BYTES)?;
            *total += content.len() as u64;
            if *total > MAX_SKILL_BYTES {
                return Err(violation(format!("{} is too large", dir.display())));
            }
            found.push((relative.to_string_lossy().replace('\\', "/"), content));
        } else {
            return Err(violation(format!("{} is not a plain file", path.display())));
        }
    }
    Ok(())
}

/// Writes `files` below `worktree` and removes what an earlier run generated and this one
/// does not.
pub fn materialize(worktree: &Path, files: &[GeneratedFile]) -> Result<Written> {
    let mut seen = BTreeMap::new();
    for file in files {
        relative_path(&file.path)?;
        if seen.insert(file.path.as_str(), file).is_some() {
            return Err(violation(format!("{} is generated twice", file.path)));
        }
    }
    let old = load_manifest(worktree)?;
    let previous: BTreeMap<&str, &Recorded> = old
        .files
        .iter()
        .map(|record| (record.path.as_str(), record))
        .collect();

    // Check everything before writing anything.
    let mut conflicts = Vec::new();
    for file in files {
        let path = worktree.join(relative_path(&file.path)?);
        check_parents(worktree, &path)?;
        match (fs::symlink_metadata(&path), file.mode) {
            (Err(err), _) if err.kind() == io::ErrorKind::NotFound => {}
            (Err(err), _) => return Err(io_error(&path, err)),
            (Ok(metadata), _) if !metadata.is_file() => {
                return Err(violation(format!("{} is not a plain file", file.path)))
            }
            (Ok(_), FileMode::Block) => {
                block_range(&fs::read_to_string(&path).map_err(|err| io_error(&path, err))?)
                    .map_err(|why| violation(format!("{}: {why}", file.path)))?;
            }
            (Ok(_), FileMode::Whole) => {
                let current = fs::read(&path).map_err(|err| io_error(&path, err))?;
                // Ours to replace only while it is still what an earlier run wrote.
                let ours = previous
                    .get(file.path.as_str())
                    .is_some_and(|record| digest(&current) == record.sha256);
                if current != file.content && !ours {
                    conflicts.push(file.path.clone());
                }
            }
        }
    }
    if !conflicts.is_empty() {
        return Err(violation(format!(
            "refusing to overwrite files MPW did not write or that were edited since: {}",
            conflicts.join(", ")
        )));
    }

    let mut report = Written::default();
    let mut records = Vec::new();
    for file in files {
        let path = worktree.join(relative_path(&file.path)?);
        let existed = path.exists();
        let (content, created) = match file.mode {
            FileMode::Whole => (file.content.clone(), false),
            FileMode::Block => {
                let current = if existed {
                    fs::read_to_string(&path).map_err(|err| io_error(&path, err))?
                } else {
                    String::new()
                };
                let created = previous
                    .get(file.path.as_str())
                    .map_or(!existed, |record| record.created);
                (
                    replace_block(&current, &String::from_utf8_lossy(&file.content)).into_bytes(),
                    created,
                )
            }
        };
        if existed && fs::read(&path).map_err(|err| io_error(&path, err))? == content {
            report.unchanged.push(file.path.clone());
        } else {
            write_atomic(&path, &content)?;
            report.written.push(file.path.clone());
        }
        records.push(Recorded {
            path: file.path.clone(),
            sha256: digest(&file.content),
            block: file.mode == FileMode::Block,
            created,
        });
    }

    for record in &old.files {
        if seen.contains_key(record.path.as_str()) {
            continue;
        }
        let path = worktree.join(relative_path(&record.path)?);
        check_parents(worktree, &path)?;
        if remove_generated(&path, record)? {
            report.removed.push(record.path.clone());
            prune_empty_parents(worktree, &path);
        } else if path.exists() {
            report.kept_edited.push(record.path.clone());
        }
    }

    records.sort_by(|a, b| a.path.cmp(&b.path));
    save_manifest(
        worktree,
        &Manifest {
            version: 1,
            files: records,
        },
    )?;
    Ok(report)
}

/// Removes the files and blocks of an earlier run, leaving edited files alone.
pub fn clean(worktree: &Path) -> Result<Written> {
    materialize(worktree, &[])
}

/// Removes a generated file, or its block. `false` when it is gone or was edited.
fn remove_generated(path: &Path, record: &Recorded) -> Result<bool> {
    let Ok(current) = fs::read(path) else {
        return Ok(false);
    };
    if !record.block {
        if digest(&current) != record.sha256 {
            return Ok(false);
        }
        fs::remove_file(path).map_err(|err| io_error(path, err))?;
        return Ok(true);
    }
    let text = String::from_utf8_lossy(&current).into_owned();
    let Ok(Some((start, end))) = block_range(&text) else {
        return Ok(false);
    };
    if digest(&text.as_bytes()[start..end]) != record.sha256 {
        return Ok(false);
    }
    let rest = format!("{}{}", &text[..start], &text[end..]);
    if record.created && rest.trim().is_empty() {
        fs::remove_file(path).map_err(|err| io_error(path, err))?;
    } else {
        write_atomic(path, format!("{}\n", rest.trim_end()).as_bytes())?;
    }
    Ok(true)
}

/// Byte range of the marked block, markers included, with its closing line end.
fn block_range(text: &str) -> std::result::Result<Option<(usize, usize)>, &'static str> {
    let begin = text.find(BLOCK_BEGIN);
    let end = text.find(BLOCK_END);
    match (begin, end) {
        (None, None) => Ok(None),
        (Some(start), Some(end)) if start < end => {
            let stop = end + BLOCK_END.len();
            let stop = if text[stop..].starts_with('\n') {
                stop + 1
            } else {
                stop
            };
            if text[start..].matches(BLOCK_BEGIN).count() != 1
                || text.matches(BLOCK_END).count() != 1
            {
                return Err("more than one MPW block");
            }
            Ok(Some((start, stop)))
        }
        _ => Err("the MPW block markers are unbalanced"),
    }
}

fn replace_block(current: &str, block: &str) -> String {
    match block_range(current) {
        Ok(Some((start, end))) => format!("{}{block}{}", &current[..start], &current[end..]),
        _ if current.trim().is_empty() => block.to_owned(),
        _ => format!("{}\n\n{block}", current.trim_end_matches('\n')),
    }
}

/// A plain relative path of normal components.
fn relative_path(path: &str) -> Result<PathBuf> {
    let candidate = Path::new(path);
    let plain = !path.is_empty()
        && !path.contains('\\')
        && candidate
            .components()
            .all(|component| matches!(component, Component::Normal(part) if !part.to_string_lossy().contains(':')));
    if plain {
        Ok(candidate.to_path_buf())
    } else {
        Err(violation(format!("unsafe generated path {path:?}")))
    }
}

/// No component below `worktree` may be a symbolic link.
fn check_parents(worktree: &Path, path: &Path) -> Result<()> {
    let mut current = worktree.to_path_buf();
    let relative = path.strip_prefix(worktree).unwrap_or(path);
    for component in relative.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(violation(format!(
                    "{} is a symbolic link",
                    current.display()
                )))
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => break,
            Err(err) => return Err(io_error(&current, err)),
        }
    }
    Ok(())
}

fn prune_empty_parents(worktree: &Path, path: &Path) {
    let mut dir = path.parent();
    while let Some(current) = dir.filter(|dir| *dir != worktree && dir.starts_with(worktree)) {
        if fs::remove_dir(current).is_err() {
            break;
        }
        dir = current.parent();
    }
}

fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| violation(format!("{} has no parent", path.display())))?;
    fs::create_dir_all(parent).map_err(|err| io_error(parent, err))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|err| io_error(parent, err))?;
    temp.write_all(content).map_err(|err| io_error(path, err))?;
    temp.persist(path)
        .map_err(|err| io_error(path, err.error))?;
    Ok(())
}

fn load_manifest(worktree: &Path) -> Result<Manifest> {
    let path = worktree.join(MANIFEST);
    check_parents(worktree, &path)?;
    match fs::read(&path) {
        Ok(bytes) => {
            let manifest: Manifest = serde_json::from_slice(&bytes)
                .map_err(|err| violation(format!("{}: {err}", path.display())))?;
            if manifest.version != 1 {
                return Err(violation(format!("{}: unknown version", path.display())));
            }
            Ok(manifest)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Manifest::default()),
        Err(err) => Err(io_error(&path, err)),
    }
}

fn save_manifest(worktree: &Path, manifest: &Manifest) -> Result<()> {
    let mut text =
        serde_json::to_string_pretty(manifest).map_err(|err| violation(err.to_string()))?;
    text.push('\n');
    write_atomic(&worktree.join(MANIFEST), text.as_bytes())
}
