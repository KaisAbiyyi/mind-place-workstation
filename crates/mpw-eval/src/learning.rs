//! The two hooks of a learning condition: `reset` gives a replicate an MPW project with no
//! lesson in it, and `learn` turns one finished train trial into lesson candidates.
//!
//! Neither writes to the owner's project. `reset` copies it, and `learn` writes into that
//! copy only, so the lessons of condition C reach no other condition.

use crate::proc::git;
use crate::run::read_results;
use crate::taskset::Split;
use crate::trial::total_tokens;
use mpw_core::compiler::Role;
use mpw_core::distiller::{self, DistillInput, LessonCandidate, PromotionOptions};
use mpw_core::llm::{LlmClient, LlmRequest, LlmResponse};
use mpw_core::planner::AuthorTier;
use mpw_core::record::{CnfRecord, Evidence, NodeKind};
use mpw_core::{op_log, MpwError, PortHealth, Result, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::path::{Path, PathBuf};

/// Marks a directory `reset` made, inside the part of `.mindplace` Git ignores. `reset` only
/// replaces, and `learn` only writes into, a directory that has it.
const MARKER: &str = ".mindplace/runtime/eval-learning-copy";
/// What `learn` writes into the trial's raw directory.
pub const LESSONS: &str = "lessons.json";

/// Bytes of one evidence quote. A lesson record holds its quotes and must stay under the
/// format's record limit.
const QUOTE_BYTES: usize = 600;
/// Bytes of the diff and of the test output shown to the distiller. The prompt travels as one
/// command-line argument, which Windows limits to about 32,000 characters.
const PATCH_BYTES: usize = 5_000;
const LOG_BYTES: usize = 4_000;
const RATIONALE_BYTES: usize = 1_500;

fn io_error(path: &Path, err: &std::io::Error) -> MpwError {
    MpwError::Unavailable(format!("{}: {err}", path.display()))
}

fn invalid(message: impl Into<String>) -> MpwError {
    MpwError::InvalidInput(message.into())
}

/// Whether any record of the project's log is a promoted lesson.
fn has_lessons(project: &Path) -> Result<bool> {
    Ok(op_log::read_records(project)?.iter().any(|logged| {
        matches!(
            &logged.record,
            CnfRecord::Upsert { attrs, .. } | CnfRecord::Supersede { attrs, .. }
                if attrs.contains_key("lesson_key")
        )
    }))
}

/// Copies plain files and directories; anything else (a link) is left out. `keep` sees the
/// path relative to `from`, with `/`.
fn copy_tree(from: &Path, to: &Path, at: &str, keep: &dyn Fn(&str) -> bool) -> Result<()> {
    std::fs::create_dir_all(to).map_err(|err| io_error(to, &err))?;
    let entries = std::fs::read_dir(from).map_err(|err| io_error(from, &err))?;
    for entry in entries {
        let entry = entry.map_err(|err| io_error(from, &err))?;
        let name = entry.file_name();
        let relative = format!("{at}{}", name.to_string_lossy());
        if !keep(&relative) {
            continue;
        }
        let kind = entry.file_type().map_err(|err| io_error(from, &err))?;
        if kind.is_dir() {
            copy_tree(
                &entry.path(),
                &to.join(&name),
                &format!("{relative}/"),
                keep,
            )?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), to.join(&name))
                .map_err(|err| io_error(&entry.path(), &err))?;
        }
    }
    Ok(())
}

/// Claims, sockets and worktrees belong to the running project; the ledger (which scores the
/// rules) and the task skills are part of what a compile reads.
fn part_of_the_setup(path: &str) -> bool {
    match path.split_once('/') {
        Some(("runtime", file)) => file.starts_with("ledger.sqlite3") || file == "task-skills.json",
        _ => !matches!(path, "daemon" | "worktrees" | "index"),
    }
}

/// An existing copy is moved aside, never deleted.
fn move_aside(dir: &Path) -> Result<PathBuf> {
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let aside = (1..)
        .map(|n| dir.with_file_name(format!("{name}.before-reset-{n}")))
        .find(|path| !path.exists())
        .ok_or_else(|| MpwError::ContractViolation("no free name to move aside".into()))?;
    std::fs::rename(dir, &aside).map_err(|err| io_error(dir, &err))?;
    Ok(aside)
}

/// `path` in a form two paths can be compared in, whether or not it exists yet: the part that
/// exists is resolved (links, short names, letter case), and Windows' `\\?\` prefix, which
/// only a resolved path carries, is dropped.
pub fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let real = absolute
        .ancestors()
        .find_map(|dir| {
            let real = dir.canonicalize().ok()?;
            Some(real.join(absolute.strip_prefix(dir).ok()?))
        })
        .unwrap_or(absolute);
    match real.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(plain) if !plain.starts_with("UNC\\") => PathBuf::from(plain),
        _ => real,
    }
}

/// Makes `project` a fresh copy of `baseline`, which must hold no lesson.
pub fn reset(baseline: &Path, project: &Path) -> Result<()> {
    if !baseline.join(".mindplace/log").is_dir() {
        return Err(invalid(format!(
            "--baseline {} is not an MPW project (no .mindplace/log)",
            baseline.display()
        )));
    }
    let (from, to) = (resolved(baseline), resolved(project));
    if from.starts_with(&to) || to.starts_with(&from) {
        return Err(invalid(
            "--project must be a directory apart from the baseline",
        ));
    }
    if has_lessons(baseline)? {
        return Err(invalid(format!(
            "{} already holds distilled lessons; a replicate must start without any",
            baseline.display()
        )));
    }
    let empty =
        |dir: &Path| std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none());
    if project.exists() && !empty(project) {
        if !project.join(MARKER).is_file() {
            return Err(invalid(format!(
                "{} exists and was not made by reset; it is left alone",
                project.display()
            )));
        }
        move_aside(project)?;
    }
    // Marked first, so a copy that stops halfway can still be replaced by the next reset.
    let marker = project.join(MARKER);
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent).map_err(|err| io_error(parent, &err))?;
    }
    std::fs::write(&marker, "").map_err(|err| io_error(&marker, &err))?;
    copy_tree(
        &baseline.join(".mindplace"),
        &project.join(".mindplace"),
        "",
        &part_of_the_setup,
    )?;
    // Its own repository: a data directory inside a Git worktree must not make the compiler
    // read the main checkout of that repository instead of this copy.
    git(project, &["init", "-q"])?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct LearnRequest<'a> {
    /// The copy `reset` made.
    pub project: &'a Path,
    /// `raw/<trial>` of a finished train trial.
    pub trial_dir: &'a Path,
    /// MPW task the trial ran under; its project is the lessons' topic.
    pub task: &'a str,
    pub model: &'a str,
    /// Promote the candidates into rules. The caller states that it has planner-class
    /// authority to do so; without it they are only recorded.
    pub promote: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Lessons {
    pub trial: String,
    pub task: String,
    /// Model the distiller reported.
    pub model: String,
    /// Tokens the distiller spent; they are not part of the trial's own count.
    pub total_tokens: Option<u64>,
    pub candidates: Vec<LessonCandidate>,
    /// Keys of the rules added to the project copy.
    pub promoted: Vec<String>,
}

/// Keeps the token count of the call `run_distill` makes, which its output leaves out.
struct Metered<'a> {
    inner: &'a dyn LlmClient,
    tokens: Cell<Option<u64>>,
}

impl LlmClient for Metered<'_> {
    fn adapter_name(&self) -> &'static str {
        self.inner.adapter_name()
    }

    fn health(&self) -> Result<PortHealth> {
        self.inner.health()
    }

    fn complete(&self, request: &LlmRequest) -> Result<LlmResponse> {
        let response = self.inner.complete(request)?;
        self.tokens
            .set(response.usage.as_ref().and_then(total_tokens));
        Ok(response)
    }
}

/// At most `max` bytes, cut at a character boundary, keeping the start or the end.
fn cut(text: &str, max: usize, keep_end: bool) -> &str {
    if text.len() <= max {
        return text;
    }
    if keep_end {
        let mut start = text.len() - max;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        &text[start..]
    } else {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    }
}

fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// The lines of a test log that say what failed, with what follows each; the end of the log
/// when none stands out.
fn failures(log: &str) -> String {
    let mut wanted = Vec::new();
    let mut follow = 0;
    for line in log.lines() {
        if ["FAILED", "✖ ", "panicked", "error:", "error[", "assert"]
            .iter()
            .any(|sign| line.contains(sign))
        {
            follow = 4;
        }
        if follow > 0 {
            follow -= 1;
            wanted.push(line);
        }
    }
    if wanted.is_empty() {
        cut(log, LOG_BYTES, true).to_owned()
    } else {
        cut(&wanted.join("\n"), LOG_BYTES, false).to_owned()
    }
}

fn evidence(trial: &str, file: &str, index: i64, whole: &str, quote: &str) -> Option<Evidence> {
    let quote = cut(quote.trim(), QUOTE_BYTES, false);
    if quote.is_empty() {
        return None;
    }
    let hash = |text: &str| format!("{:x}", Sha256::digest(text.as_bytes()));
    Some(Evidence {
        src: format!("src:v1:{}", hash(&format!("mpw:eval:{trial}:{file}"))),
        msg: index,
        span: [0, quote.len() as i64],
        sha: format!("sha256:{}", hash(whole)),
        quote: Some(quote.to_owned()),
    })
}

/// A session id that sorts by time and differs per trial.
fn session_id(seed: &str) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    let digest = Sha256::digest(seed.as_bytes());
    let mut id = String::with_capacity(26);
    for shift in (0..10).rev() {
        id.push(ALPHABET[((millis >> (shift * 5)) & 31) as usize] as char);
    }
    id.extend(
        digest
            .iter()
            .take(16)
            .map(|byte| ALPHABET[(byte & 31) as usize] as char),
    );
    id
}

fn one_line(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    flat.trim().chars().take(max).collect()
}

/// A distilled lesson made safe to compile: a role or glob the compiler does not know would
/// make every later trial of the condition fail to prepare.
fn sanitized(candidate: &LessonCandidate) -> LessonCandidate {
    let mut lesson = candidate.clone();
    // A record has a size limit, and quotes of code grow when escaped.
    lesson.evidence.truncate(2);
    lesson.title = one_line(&lesson.title, 120);
    lesson.rule_summary = one_line(&lesson.rule_summary, 240);
    lesson.rationale = cut(&printable(&lesson.rationale), RATIONALE_BYTES, false).to_owned();
    lesson.roles.retain(|role| Role::parse(role).is_some());
    // A kind filter would hide the lesson from tasks of another kind for no tested reason.
    lesson.kinds.clear();
    lesson.paths.retain(|glob| {
        !glob.is_empty()
            && glob.len() <= 200
            && !glob.starts_with('/')
            && !glob.split('/').any(|part| part == "..")
            && glob
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/*?".contains(&b))
    });
    lesson
}

/// Appends a rule for every candidate the project does not already hold.
fn promote(
    project: &Path,
    topic: &str,
    trial: &str,
    candidates: &[LessonCandidate],
) -> Result<Vec<String>> {
    let mut index = SqliteStore::open_in_memory()?;
    index.rebuild(project)?;
    let rules = index.nodes(topic, Some(NodeKind::Rule))?;
    let mut keys: Vec<String> = rules.iter().map(|node| node.key.clone()).collect();
    let mut lessons: Vec<String> = rules
        .iter()
        .filter_map(|node| node.attrs.get("lesson_key").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    let mut records = Vec::new();
    let mut promoted = Vec::new();
    for candidate in candidates {
        let mut lesson = sanitized(candidate);
        // The distiller keys a lesson by the clause the model names, so different lessons that
        // name the same one would collide. None of them amends it here: the title tells them
        // apart.
        lesson.clause = None;
        lesson.deterministic_key = distiller::deterministic_lesson_key(topic, None, &lesson.title);
        let id = lesson.deterministic_key.rsplit(':').next().unwrap_or("new");
        let record = distiller::promote_lesson_to_rule(
            &lesson,
            &PromotionOptions {
                topic: topic.to_owned(),
                promoter_tier: AuthorTier::PlannerClass,
                // Never the clause the model named: two live rules must not share one.
                clause: format!("R-LEARN-{id}"),
                supersedes_rule_key: None,
                version_tag: None,
                utility: Some(0.75),
            },
        )?;
        let CnfRecord::Upsert { key, .. } = &record else {
            continue;
        };
        if keys.contains(key) || lessons.contains(&lesson.deterministic_key) {
            continue;
        }
        keys.push(key.clone());
        lessons.push(lesson.deterministic_key.clone());
        promoted.push(key.clone());
        records.push(record);
    }
    if !records.is_empty() {
        op_log::append_records(project, &session_id(trial), &records)?;
        op_log::generate_views(project)?;
    }
    Ok(promoted)
}

/// Distils lesson candidates from a finished train trial. A held-out trial is refused: it
/// measures, it does not teach.
pub fn learn(llm: &dyn LlmClient, request: &LearnRequest) -> Result<Lessons> {
    let trial = request
        .trial_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| invalid("--trial must name a raw/<trial> directory"))?;
    let data = std::path::absolute(request.trial_dir)
        .ok()
        .and_then(|dir| dir.parent()?.parent().map(Path::to_path_buf))
        .ok_or_else(|| invalid("--trial must name a raw/<trial> directory"))?;
    // The recorded result decides the split, not the caller.
    let results = read_results(&data)?;
    let result = results
        .iter()
        .rev()
        .find(|result| result.trial == trial && result.status.counts())
        .ok_or_else(|| invalid(format!("{trial} has no finished result to learn from")))?;
    if result.split != Split::Train {
        return Err(invalid(format!(
            "{trial} is a held-out trial: held-out tasks measure, they do not teach"
        )));
    }
    if request.promote && !request.project.join(MARKER).is_file() {
        return Err(invalid(format!(
            "{} was not made by reset; lessons are not promoted into it",
            request.project.display()
        )));
    }

    let mut index = SqliteStore::open_in_memory()?;
    index.rebuild(request.project)?;
    let node = index
        .node(request.task)?
        .ok_or_else(|| invalid(format!("unknown task '{}'", request.task)))?;

    let read = |name: &str| {
        std::fs::read(request.trial_dir.join(name))
            .map(|bytes| printable(&String::from_utf8_lossy(&bytes)))
            .unwrap_or_default()
    };
    let mut spans = Vec::new();
    let mut tests = String::new();
    for (index, run) in result.oracle.iter().enumerate() {
        let log = format!(
            "{}\n{}",
            read(&format!("oracle-{index}.out")),
            read(&format!("oracle-{index}.err"))
        );
        let failed = failures(&log);
        spans.extend(evidence(&trial, "oracle", index as i64, &log, &failed));
        // Only the end of this is shown: a passing suite must not push a failing one out.
        if result.passed || !run.passed() {
            tests.push_str(&failed);
            tests.push('\n');
        }
    }
    let patch = read("change.patch");
    spans.extend(evidence(&trial, "change.patch", 0, &patch, &patch));
    let mut lessons = Lessons {
        trial: trial.clone(),
        task: request.task.to_owned(),
        model: request.model.to_owned(),
        total_tokens: None,
        candidates: Vec::new(),
        promoted: Vec::new(),
    };
    if !spans.is_empty() {
        let score = result
            .targets_total
            .zip(result.targets_passed)
            .map_or_else(String::new, |(total, passed)| {
                format!(" {passed} of {total} target tests passed.")
            });
        let outcome = if result.passed { "passed" } else { "failed" };
        let done = format!(
            "The hidden tests {outcome}.{score}\n\nThe change (diff):\n{}\n\nTest output:\n{}",
            cut(&patch, PATCH_BYTES, false),
            cut(&tests, LOG_BYTES, true),
        );
        let metered = Metered {
            inner: llm,
            tokens: Cell::new(None),
        };
        let distilled = distiller::run_distill(
            &metered,
            &DistillInput {
                topic: node.project.clone(),
                task_key: request.task.to_owned(),
                task_summary: node.summary.clone(),
                done_summary: done,
                review_findings: Vec::new(),
                evidence: spans,
                model_override: Some(request.model.to_owned()),
            },
        )?;
        lessons.total_tokens = metered.tokens.get();
        lessons.model = distilled.model;
        lessons.candidates = distilled.candidates;
        if request.promote {
            lessons.promoted =
                promote(request.project, &node.project, &trial, &lessons.candidates)?;
        }
    }
    let path = request.trial_dir.join(LESSONS);
    let text = serde_json::to_string_pretty(&lessons)
        .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
    std::fs::write(&path, text + "\n").map_err(|err| io_error(&path, &err))?;
    Ok(lessons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_keep_whole_characters() {
        assert_eq!(cut("aé✖b", 3, false), "aé");
        assert_eq!(cut("aé✖b", 2, true), "b");
        assert_eq!(cut("ab", 9, true), "ab");
    }

    #[test]
    fn a_session_id_is_a_ulid() {
        let id = session_id("pr-2.C.r1");
        assert_eq!(id.len(), 26);
        assert!(matches!(id.as_bytes()[0], b'0'..=b'7'), "{id}");
    }

    #[test]
    fn failures_are_picked_out_of_a_long_log() {
        let log = format!(
            "{}test a ... FAILED\nleft: 1\nright: 2\n",
            "noise\n".repeat(50)
        );
        let picked = failures(&log);
        assert!(picked.starts_with("test a ... FAILED"), "{picked}");
        assert!(picked.contains("right: 2"));
    }

    #[test]
    fn a_project_inside_the_baseline_is_refused_before_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        let baseline = dir.path().join("project");
        std::fs::create_dir_all(baseline.join(".mindplace/log")).unwrap();
        let nested = baseline.join("data/copy");
        let err = reset(&baseline, &nested).unwrap_err();
        assert!(err.to_string().contains("apart from the baseline"), "{err}");
        assert!(!nested.exists());
        assert_eq!(resolved(&nested), resolved(&baseline).join("data/copy"));
    }

    #[test]
    fn different_lessons_that_name_the_same_clause_are_both_kept() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".mindplace/log")).unwrap();
        // What the distiller returns: the key comes from the clause, not from the title.
        let candidate = |title: &str| LessonCandidate {
            deterministic_key: distiller::deterministic_lesson_key("demo", Some("R-002"), title),
            clause: Some("R-002".into()),
            title: title.into(),
            rule_summary: "keep it".into(),
            rationale: "because".into(),
            roles: Vec::new(),
            kinds: Vec::new(),
            paths: Vec::new(),
            evidence: evidence("t", "change.patch", 0, "diff", "diff")
                .into_iter()
                .collect(),
        };
        let add = |trial: &str, title: &str| {
            promote(project.path(), "demo", trial, &[candidate(title)])
                .unwrap()
                .len()
        };
        assert_eq!(add("pr-1.C.r1", "Run the formatter"), 1);
        assert_eq!(add("pr-2.C.r1", "Check the exit code"), 1);
        // The same lesson learned twice is still one rule.
        assert_eq!(add("pr-3.C.r1", "Run the formatter"), 0);
    }

    #[test]
    fn a_lesson_is_cleared_of_roles_and_globs_the_compiler_refuses() {
        let lesson = sanitized(&LessonCandidate {
            deterministic_key: "lesson:demo:abc".into(),
            clause: Some("R-004".into()),
            title: "Two\nlines".into(),
            rule_summary: "keep it".into(),
            rationale: "because".into(),
            roles: vec!["developer".into(), "implementor".into()],
            kinds: vec!["bug".into()],
            paths: vec!["../x".into(), "src/**".into()],
            evidence: Vec::new(),
        });
        assert_eq!(lesson.title, "Two lines");
        assert_eq!(lesson.roles, ["implementor"]);
        assert!(lesson.kinds.is_empty());
        assert_eq!(lesson.paths, ["src/**"]);
    }
}
