//! Session-scoped CNF logs and deterministic Markdown exports.

use crate::{
    format::CNF_V1_LIMITS as LIMITS,
    record::{CnfRecord, NodeRevision},
    MpwError, Result,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const LOG_DIR: &str = ".mindplace/log";
const VIEW_DIR: &str = ".mindplace/views";
const LOG_BYTES: usize = LIMITS.max_records_per_shard * (LIMITS.max_record_bytes + 1);
const VIEW_BYTES: usize = LOG_BYTES + 256;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct LogSummary {
    pub sessions: usize,
    pub records: usize,
}

struct SessionLog {
    bytes: Vec<u8>,
    records: Vec<CnfRecord>,
}

type Logs = BTreeMap<String, SessionLog>;

/// One validated record with its position in the project log.
#[derive(Clone, Debug, PartialEq)]
pub struct LoggedRecord {
    pub session: String,
    /// 1-based line number inside the session file.
    pub line: usize,
    pub record: CnfRecord,
}

/// Reads every session log in canonical order: session ULID ascending, then line ascending.
///
/// The records are parsed and cross-session references are validated, so a caller can
/// project them without re-checking the log. This does not compare against a Git baseline;
/// use [`verify`] for the append-only check.
pub fn read_records(root: &Path) -> Result<Vec<LoggedRecord>> {
    let logs = load_logs(root)?;
    validate_parents(&logs)?;
    Ok(logs
        .into_iter()
        .flat_map(|(session, log)| {
            log.records
                .into_iter()
                .enumerate()
                .map(move |(index, record)| LoggedRecord {
                    session: session.clone(),
                    line: index + 1,
                    record,
                })
        })
        .collect())
}

/// Appends one batch to its session. Verify the repository to check references across sessions.
pub fn append_records(root: &Path, session: &str, records: &[CnfRecord]) -> Result<()> {
    if !valid_session(session) {
        return Err(MpwError::InvalidInput(
            "expected a canonical session ULID".into(),
        ));
    }
    if !(1..=LIMITS.max_records_per_append).contains(&records.len()) {
        return Err(MpwError::InvalidInput(
            "expected 1–200 records per append".into(),
        ));
    }
    let mut batch = Vec::new();
    for record in records {
        batch.extend(record.to_json_line()?);
        batch.push(b'\n');
    }

    let dir = project_dir(root, "log", true)?;
    let path = dir.join(format!("{session}.jsonl"));
    check_file(&path)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|err| io_error(&path, err))?;
    file.lock().map_err(|err| io_error(&path, err))?;
    let existing = read_limited(&file, &path, LOG_BYTES)?;
    let count = parse_log(session, &existing)?.len();
    if count + records.len() > LIMITS.max_records_per_shard {
        return Err(violation(format!(
            "{session}: session exceeds 2000 records"
        )));
    }
    file.seek(SeekFrom::End(0))
        .map_err(|err| io_error(&path, err))?;
    if let Err(write_error) = file.write_all(&batch).and_then(|()| file.sync_data()) {
        file.set_len(existing.len() as u64)
            .and_then(|()| file.sync_data())
            .map_err(|rollback_error| {
                violation(format!(
                    "{}: append failed ({write_error}) and rollback failed ({rollback_error})",
                    path.display()
                ))
            })?;
        return Err(io_error(&path, write_error));
    }
    Ok(())
}

/// Validates all operation logs and regenerates their Markdown views.
pub fn generate_views(root: &Path) -> Result<LogSummary> {
    let logs = load_logs(root)?;
    validate_parents(&logs)?;
    let dir = project_dir(root, "views", !logs.is_empty())?;
    let views = view_paths(&dir, &logs)?;
    for (session, log) in &logs {
        let path = dir.join(format!("{session}.md"));
        let contents = render_view(session, log);
        if let Some(existing) = views.get(session) {
            if read_file(existing, VIEW_BYTES)? == contents {
                continue;
            }
        }
        let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|err| io_error(&dir, err))?;
        temp.write_all(&contents)
            .map_err(|err| io_error(&path, err))?;
        temp.persist(&path)
            .map_err(|err| io_error(&path, err.error))?;
    }
    Ok(summary(&logs))
}

/// Verifies working-tree logs against a committed Git baseline and checks generated views.
pub fn verify(root: &Path, base: &str) -> Result<LogSummary> {
    let logs = load_logs(root)?;
    verify_prefixes(root, base, &logs)?;
    validate_parents(&logs)?;
    let dir = project_dir(root, "views", false)?;
    let views = view_paths(&dir, &logs)?;
    for (session, log) in &logs {
        let path = views
            .get(session)
            .ok_or_else(|| violation(format!("{VIEW_DIR}/{session}.md is missing")))?;
        if read_file(path, VIEW_BYTES)? != render_view(session, log) {
            return Err(violation(format!("{VIEW_DIR}/{session}.md is out of sync")));
        }
    }
    Ok(summary(&logs))
}

fn summary(logs: &Logs) -> LogSummary {
    LogSummary {
        sessions: logs.len(),
        records: logs.values().map(|log| log.records.len()).sum(),
    }
}

fn violation(message: impl Into<String>) -> MpwError {
    MpwError::ContractViolation(message.into())
}

fn io_error(path: &Path, err: io::Error) -> MpwError {
    MpwError::Unavailable(format!("{path:?}: {err}"))
}

fn valid_session(session: &str) -> bool {
    session.len() == 26
        && matches!(session.as_bytes().first(), Some(b'0'..=b'7'))
        && session.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'A'..=b'H' | b'J'..=b'K' | b'M'..=b'N' | b'P'..=b'T' | b'V'..=b'Z'))
}

fn project_dir(root: &Path, child: &str, create: bool) -> Result<PathBuf> {
    let parent = root.join(".mindplace");
    let dir = parent.join(child);
    for path in [&parent, &dir] {
        if create {
            match fs::create_dir(path) {
                Ok(()) => continue,
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(io_error(path, err)),
            }
        }
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => {}
            Err(err) if !create && err.kind() == io::ErrorKind::NotFound => break,
            Ok(_) => return Err(violation(format!("{path:?} must be a directory"))),
            Err(err) => return Err(io_error(path, err)),
        }
    }
    Ok(dir)
}

fn check_file(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(violation(format!("{path:?} must be a regular file"))),
        Err(err) => Err(io_error(path, err)),
    }
}

fn paths_by_session(dir: &Path, extension: &str) -> Result<BTreeMap<String, PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(err) => return Err(io_error(dir, err)),
    };
    let mut entries = entries
        .collect::<io::Result<Vec<_>>>()
        .map_err(|err| io_error(dir, err))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    let mut paths = BTreeMap::new();
    for entry in entries {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some(extension) {
            // Allow an empty-directory marker in the log, but no hidden or nested streams.
            if extension == "jsonl" {
                if path.file_name().and_then(|name| name.to_str()) != Some(".gitkeep") {
                    return Err(violation(format!(
                        "unexpected entry in {LOG_DIR}: {path:?}"
                    )));
                }
                check_file(&path)?;
            }
            continue;
        }
        let session = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| valid_session(stem))
            .ok_or_else(|| violation(format!("expected ULID.{extension}: {path:?}")))?;
        check_file(&path)?;
        paths.insert(session.to_owned(), path);
    }
    Ok(paths)
}

fn read_limited(reader: impl Read, path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| io_error(path, err))?;
    if bytes.len() > limit {
        return Err(violation(format!(
            "{} exceeds {limit} bytes",
            path.display()
        )));
    }
    Ok(bytes)
}

fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|err| io_error(path, err))?;
    read_limited(file, path, limit)
}

fn parse_log(session: &str, bytes: &[u8]) -> Result<Vec<CnfRecord>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let lines = bytes
        .strip_suffix(b"\n")
        .ok_or_else(|| violation(format!("{session}: log must end with LF")))?;
    let mut records = Vec::new();
    for (index, line) in lines.split(|&byte| byte == b'\n').enumerate() {
        if index >= LIMITS.max_records_per_shard {
            return Err(violation(format!(
                "{session}: session exceeds 2000 records"
            )));
        }
        let record = CnfRecord::from_json_line(line)
            .map_err(|err| violation(format!("{LOG_DIR}/{session}.jsonl:{}: {err}", index + 1)))?;
        records.push(record);
    }
    Ok(records)
}

fn load_logs(root: &Path) -> Result<Logs> {
    let dir = project_dir(root, "log", false)?;
    let mut logs = BTreeMap::new();
    for (session, path) in paths_by_session(&dir, "jsonl")? {
        let file = File::open(&path).map_err(|err| io_error(&path, err))?;
        file.lock_shared().map_err(|err| io_error(&path, err))?;
        let bytes = read_limited(&file, &path, LOG_BYTES)?;
        let records = parse_log(&session, &bytes)?;
        logs.insert(session, SessionLog { bytes, records });
    }
    Ok(logs)
}

fn validate_parents(logs: &Logs) -> Result<()> {
    // Resolve parents across streams, without choosing which concurrent patch wins.
    let mut queue = VecDeque::new();
    let mut waiting = BTreeMap::<NodeRevision<'_>, Vec<usize>>::new();
    let mut pending = Vec::<(NodeRevision<'_>, usize)>::new();
    for record in logs.values().flat_map(|log| &log.records) {
        if let Some(revision) = record.produced_revision() {
            let mut parents = 0;
            for parent in record.required_revisions().into_iter().flatten() {
                waiting.entry(parent).or_default().push(pending.len());
                parents += 1;
            }
            if parents == 0 {
                queue.push_back(revision);
            } else {
                pending.push((revision, parents));
            }
        }
    }
    let mut known = BTreeSet::new();
    while let Some(revision) = queue.pop_front() {
        if known.insert(revision) {
            for index in waiting.remove(&revision).into_iter().flatten() {
                let (child, remaining) = &mut pending[index];
                *remaining -= 1;
                if *remaining == 0 {
                    queue.push_back(*child);
                }
            }
        }
    }
    for (session, log) in logs {
        for (line, record) in log.records.iter().enumerate() {
            for (key, revision) in record.required_revisions().into_iter().flatten() {
                if !known.contains(&(key, revision)) {
                    return Err(violation(format!("{LOG_DIR}/{session}.jsonl:{}: missing or unresolved parent {key} at revision {revision}", line + 1)));
                }
            }
        }
    }
    Ok(())
}

fn view_paths(dir: &Path, logs: &Logs) -> Result<BTreeMap<String, PathBuf>> {
    let views = paths_by_session(dir, "md")?;
    if let Some(session) = views.keys().find(|session| !logs.contains_key(*session)) {
        return Err(violation(format!(
            "{VIEW_DIR}/{session}.md has no matching log"
        )));
    }
    Ok(views)
}

fn render_view(session: &str, log: &SessionLog) -> Vec<u8> {
    let mut output = format!("# Session {session}\n\nGenerated from `{LOG_DIR}/{session}.jsonl`. Edit the log by appending records.\n\n```jsonl\n").into_bytes();
    output.extend_from_slice(&log.bytes);
    output.extend_from_slice(b"```\n");
    output
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|err| io_error(Path::new("git"), err))?;
    if !output.status.success() {
        return Err(violation(format!(
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output.stdout)
}

fn verify_prefixes(root: &Path, base: &str, logs: &Logs) -> Result<()> {
    if !git(root, &["rev-parse", "--show-prefix"])?
        .trim_ascii()
        .is_empty()
    {
        return Err(MpwError::InvalidInput(
            "verify must run at the Git project root (or use --project)".into(),
        ));
    }
    let spec = format!("{base}^{{commit}}");
    let commit = git(root, &["rev-parse", "--verify", "--end-of-options", &spec])?;
    let commit =
        std::str::from_utf8(commit.trim_ascii()).map_err(|_| violation("invalid Git commit ID"))?;
    let tree = git(
        root,
        &["ls-tree", "-rlz", "--full-tree", commit, "--", LOG_DIR],
    )?;
    for entry in tree
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let entry =
            std::str::from_utf8(entry).map_err(|_| violation("invalid baseline log path"))?;
        let (info, filename) = entry
            .split_once('\t')
            .ok_or_else(|| violation("invalid Git tree entry"))?;
        let mut info = info.split_whitespace();
        let mode = info.next();
        let kind = info.next();
        let id = info.next();
        let size = info.next().and_then(|value| value.parse::<usize>().ok());
        if filename == ".mindplace/log/.gitkeep" && mode == Some("100644") {
            continue;
        }
        let session = filename
            .strip_prefix(".mindplace/log/")
            .and_then(|path| path.strip_suffix(".jsonl"))
            .filter(|session| valid_session(session));
        let (Some(session), Some(id), Some(size)) = (session, id, size) else {
            return Err(violation(format!(
                "invalid baseline log entry {filename:?}"
            )));
        };
        if kind != Some("blob") || !matches!(mode, Some("100644" | "100755")) || size > LOG_BYTES {
            return Err(violation(format!(
                "invalid baseline log type or size: {filename}"
            )));
        }
        let current = logs
            .get(session)
            .ok_or_else(|| violation(format!("append-only violation: {filename} was removed")))?;
        let previous = git(root, &["cat-file", "blob", id])?;
        if (!previous.is_empty() && !previous.ends_with(b"\n"))
            || !current.bytes.starts_with(&previous)
        {
            return Err(violation(format!(
                "append-only violation: {filename} changed its baseline bytes"
            )));
        }
    }
    Ok(())
}
