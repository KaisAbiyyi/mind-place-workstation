//! Context compiler v1 (`MPW-WP07`, `docs/design/context-compiler.md`).
//!
//! Compiles the effective ruleset and a task into the small files an agent reads. The
//! chain is for learning; the prompt gets only the result, as pointers: a clause id and
//! one sentence, with the full text one `mpw rule show` away.
//!
//! * **Budget:** each role has a token budget. When the rules do not fit, the clauses with
//!   the lowest `utility` are dropped (ties: the larger key first) and a one-line notice
//!   says how many. The fixed part (role preface, task brief) never shrinks; if it alone
//!   is over the budget, compiling fails.
//! * **Filters:** a rule may carry `roles`, `kinds` (task `kind`) and `paths` attrs, each a
//!   comma-separated list. Filters keep a rule when relevance cannot be ruled out, so a task
//!   without a `kind` still gets rules limited to some kinds.
//! * **Deterministic:** no clock, no randomness, a fixed order and LF line ends. The same
//!   input gives the same bytes, and the part that does not depend on the task comes first,
//!   so a prompt cache can reuse the prefix.
//! * **Provenance** is kept in HTML comments. Claude Code strips them before injection, so
//!   they cost no tokens there; for Codex, which reads the file as it is, they are limited to
//!   one header comment and are counted.
//! * Tokens are estimated, not tokenized: [`BYTES_PER_TOKEN`] bytes per token, rounded up,
//!   on the text that is injected. The estimate is deliberately on the high side.

use crate::projection::{attr_f64, attr_str, Edge, Node};
use crate::ruleset::{EffectiveRule, EffectiveRuleset};
use crate::utility::{lint_contradictions, ClauseUtility};
use crate::{MpwError, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Conservative bytes per token of the estimator.
pub const BYTES_PER_TOKEN: usize = 3;
/// Longest one-line rule text, in characters.
const MAX_LINE_CHARS: usize = 240;
const MAX_LIST_ITEMS: usize = 32;
const DEFAULT_UTILITY: f64 = 0.5;
/// First path of the always-on Claude Code file.
pub const CLAUDE_ALWAYS_FILE: &str = ".claude/rules/mpw.md";
pub const CODEX_FILE: &str = "AGENTS.md";
pub const BLOCK_BEGIN: &str = "<!-- mpw:begin";
pub const BLOCK_END: &str = "<!-- mpw:end -->";

/// Who the context is for.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Role {
    Implementor,
    Reviewer,
    Planner,
}

impl Role {
    pub const ALL: [Self; 3] = [Self::Implementor, Self::Reviewer, Self::Planner];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Implementor => "implementor",
            Self::Reviewer => "reviewer",
            Self::Planner => "planner",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == value)
    }

    /// The injected-token budget when the caller sets none. The implementor starts at about
    /// 2K tokens (design §8); a reviewer also reads the done report, a planner the board.
    pub const fn default_budget(self) -> usize {
        match self {
            Self::Implementor => 2_000,
            Self::Reviewer => 3_000,
            Self::Planner => 4_000,
        }
    }

    const fn preface(self) -> &'static str {
        match self {
            Self::Implementor => {
                "Do the task through the `mpw` CLI; `mpw guide` has the steps. Report with \
                 `mpw task checkpoint` and `mpw task done`. Do not review or merge your own \
                 work. The rules below are pointers: `mpw rule show <clause>` gives the full text."
            }
            Self::Reviewer => {
                "Review read-only: do not edit code, and do not review or merge work you \
                 wrote. Judge the change against the rules below. `mpw rule show <clause>` gives the \
                 full text; `mpw task show <task>` gives the task, the done report, and a \
                 note when the rules changed since the claim."
            }
            Self::Planner => {
                "You plan: work packages, ADRs and priorities. Plans written below planner \
                 tier stay draft until a planner-tier model adopts them. `mpw rule show \
                 <clause>` gives the full text of a rule; `mpw task list` shows the board."
            }
        }
    }
}

/// Which agent reads the files.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Target {
    /// Claude Code: `.claude/rules/*.md`, path-scoped rules load only when matching files
    /// are touched.
    Claude,
    /// Codex and `agy`: one block in `AGENTS.md`, filtered here because it cannot lazy-load.
    Codex,
}

impl Target {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|target| target.as_str() == value)
    }

    /// Whether the agent drops HTML comments before they reach the model.
    const fn strips_comments(self) -> bool {
        matches!(self, Self::Claude)
    }
}

/// How a generated file is written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileMode {
    /// The whole file belongs to MPW.
    Whole,
    /// Only the marked block belongs to MPW; the rest of the file is someone else's.
    Block,
}

/// One file to write below a worktree root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratedFile {
    /// Relative, `/`-separated.
    pub path: String,
    pub content: Vec<u8>,
    pub mode: FileMode,
}

#[derive(Clone, Copy, Debug)]
pub struct CompileOptions {
    pub role: Role,
    pub target: Target,
    /// Injected-token budget; the role's default when `None`.
    pub budget_tokens: Option<usize>,
}

/// A rule that was left out, and why.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Omitted {
    pub clause: String,
    pub key: String,
    /// `role`, `kind`, `paths` or `budget`.
    pub reason: &'static str,
}

/// What was compiled and how big it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub role: Role,
    pub target: Target,
    pub budget_tokens: usize,
    /// Estimated injected tokens of everything compiled, if all of it is loaded.
    pub tokens: usize,
    /// Of those, the part loaded at the start (the rest loads when matching files are used).
    pub always_tokens: usize,
    /// Bytes of the generated text files, comments included.
    pub bytes: usize,
    pub ruleset_hash: String,
    /// Clauses in the output, in order.
    pub included: Vec<String>,
    pub omitted: Vec<Omitted>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Compiled {
    pub files: Vec<GeneratedFile>,
    /// Skills the task asks for (task attr `skills`); copying them is [`crate::materialize`].
    pub skills: Vec<String>,
    /// MCP servers the task asks for (task attr `mcp`).
    pub mcp: Vec<String>,
    pub report: Report,
}

/// Estimated tokens of `text`.
pub fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(BYTES_PER_TOKEN)
}

/// The part of a generated file that reaches the model: without front matter, and without
/// HTML comments when the agent strips them.
pub fn injected_text(text: &str, strips_comments: bool) -> String {
    let body = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n").map(|(_, body)| body))
        .unwrap_or(text);
    if !strips_comments {
        return body.to_owned();
    }
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

struct Entry<'a> {
    rule: &'a EffectiveRule,
    paths: Vec<String>,
    utility: f64,
}

impl Entry<'_> {
    fn label(&self) -> &str {
        self.rule.clause.as_deref().unwrap_or(&self.rule.key)
    }
}

/// Compiles `ruleset` and `task` for one role and target.
///
/// `edges` is every edge of the index; two effective rules joined by `contradicts` make the
/// compile fail, because the agent could not obey both.
pub fn compile(
    ruleset: &EffectiveRuleset,
    task: Option<&Node>,
    edges: &[Edge],
    options: CompileOptions,
) -> Result<Compiled> {
    compile_with_utility(ruleset, task, edges, options, &BTreeMap::new())
}

/// Compiles `ruleset` and `task` using computed per-clause utility scores (`MPW-WP14`).
///
/// Rules whose [`ClauseUtility::evict`] flag is set are omitted with reason `"evicted"`
/// (remaining intact in the rule chain). Non-evicted rules use [`ClauseUtility::score`] to
/// prioritize retention when the compiled prompt approaches the role's token budget.
pub fn compile_with_utility(
    ruleset: &EffectiveRuleset,
    task: Option<&Node>,
    edges: &[Edge],
    options: CompileOptions,
    utilities: &BTreeMap<String, ClauseUtility>,
) -> Result<Compiled> {
    reject_contradictions(ruleset, edges)?;
    let budget = options
        .budget_tokens
        .unwrap_or(options.role.default_budget());
    let task_kind = task.and_then(|task| attr_str(&task.attrs, "kind"));
    let task_paths = match task {
        Some(task) => list_attr(&task.attrs, "paths", &task.key)?,
        None => Vec::new(),
    };
    let (skills, mcp) = match task {
        Some(task) => (
            name_list(&task.attrs, "skills", &task.key)?,
            name_list(&task.attrs, "mcp", &task.key)?,
        ),
        None => (Vec::new(), Vec::new()),
    };

    let mut omitted = Vec::new();
    let mut kept: Vec<Entry<'_>> = Vec::new();
    for rule in &ruleset.rules {
        let who = rule.clause.as_deref().unwrap_or(&rule.key);
        let roles = list_attr(&rule.attrs, "roles", who)?;
        let kinds = list_attr(&rule.attrs, "kinds", who)?;
        let paths = list_attr(&rule.attrs, "paths", who)?;
        for path in &paths {
            valid_glob(path)
                .then_some(())
                .ok_or_else(|| violation(format!("rule {who}: invalid path glob {path:?}")))?;
        }
        for role in &roles {
            Role::parse(role)
                .ok_or_else(|| violation(format!("rule {who}: unknown role {role:?}")))?;
        }
        let base_utility = match rule.attrs.get("utility") {
            None => DEFAULT_UTILITY,
            Some(_) => attr_f64(&rule.attrs, "utility")
                .filter(|value| value.is_finite())
                .ok_or_else(|| violation(format!("rule {who}: utility must be a number")))?,
        };
        let (utility, evicted) = match utilities.get(&rule.key) {
            Some(scored) => (scored.score, scored.evict),
            None => (base_utility, false),
        };
        let skip = if !roles.is_empty() && !roles.iter().any(|r| r == options.role.as_str()) {
            Some("role")
        } else if !kinds.is_empty()
            && task_kind.is_some_and(|kind| !kinds.iter().any(|k| k == kind))
        {
            Some("kind")
        } else if options.target == Target::Codex
            && !paths.is_empty()
            && !task_paths.is_empty()
            && !paths
                .iter()
                .any(|glob| task_paths.iter().any(|path| overlaps(glob, path)))
        {
            Some("paths")
        } else if evicted {
            Some("evicted")
        } else {
            None
        };
        match skip {
            Some(reason) => omitted.push(Omitted {
                clause: who.to_owned(),
                key: rule.key.clone(),
                reason,
            }),
            None => kept.push(Entry {
                rule,
                paths,
                utility,
            }),
        }
    }

    // Drop the least useful clause until the estimate fits.
    let mut dropped = 0usize;
    let mut files = render(ruleset, task, &kept, dropped, options, budget);
    let mut tokens = measure(&files, options.target);
    while tokens.total > budget {
        let Some(worst) = kept
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                a.utility
                    .total_cmp(&b.utility)
                    .then_with(|| b.rule.key.cmp(&a.rule.key))
            })
            .map(|(index, _)| index)
        else {
            return Err(MpwError::InvalidInput(format!(
                "the {budget}-token budget is smaller than the fixed part of the {} context \
                 ({} tokens)",
                options.role.as_str(),
                tokens.total
            )));
        };
        let gone = kept.remove(worst);
        omitted.push(Omitted {
            clause: gone.label().to_owned(),
            key: gone.rule.key.clone(),
            reason: "budget",
        });
        dropped += 1;
        files = render(ruleset, task, &kept, dropped, options, budget);
        tokens = measure(&files, options.target);
    }

    let report = Report {
        role: options.role,
        target: options.target,
        budget_tokens: budget,
        tokens: tokens.total,
        always_tokens: tokens.always,
        bytes: files.iter().map(|file| file.content.len()).sum(),
        ruleset_hash: ruleset.hash.clone(),
        included: kept.iter().map(|entry| entry.label().to_owned()).collect(),
        omitted,
    };
    Ok(Compiled {
        files,
        skills,
        mcp,
        report,
    })
}

fn violation(message: String) -> MpwError {
    MpwError::ContractViolation(message)
}

fn reject_contradictions(ruleset: &EffectiveRuleset, edges: &[Edge]) -> Result<()> {
    let report = lint_contradictions(ruleset, &[], edges);
    if let Some(issue) = report.errors().next() {
        return Err(violation(issue.message.clone()));
    }
    Ok(())
}

struct Tokens {
    total: usize,
    always: usize,
}

fn measure(files: &[GeneratedFile], target: Target) -> Tokens {
    let mut tokens = Tokens {
        total: 0,
        always: 0,
    };
    for file in files {
        let text = String::from_utf8_lossy(&file.content);
        let count = estimate_tokens(&injected_text(&text, target.strips_comments()));
        tokens.total += count;
        if !text.starts_with("---\n") {
            tokens.always += count;
        }
    }
    tokens
}

fn render(
    ruleset: &EffectiveRuleset,
    task: Option<&Node>,
    kept: &[Entry<'_>],
    dropped: usize,
    options: CompileOptions,
    budget: usize,
) -> Vec<GeneratedFile> {
    let role = options.role.as_str();
    let task_key = task.map(|task| task.key.as_str());
    // The header is the same for every task of a role, so the file starts with a stable
    // prefix; what depends on the task and its rules comes last.
    let header = format!("v1 role={role} target={}", options.target.as_str());
    let trailer = format!(
        "<!-- mpw:ruleset {}{} -->\n",
        ruleset.hash,
        task_key.map_or_else(String::new, |key| format!(" task={key}"))
    );
    let more = match task_key {
        Some(key) => format!("mpw rule show --task {key}"),
        None => "mpw rule show".to_owned(),
    };
    let notice = (dropped > 0).then(|| {
        format!(
            "Not shown: {dropped} more rule(s) beyond the {budget}-token budget; run `{more}`.\n"
        )
    });
    let brief = task.map(|task| {
        format!(
            "## Task\n\n{}: {}\n{}\nDetails: `mpw task show {}`\n",
            task.key,
            one_line(&task.title),
            one_line(&task.summary),
            task.key
        )
    });

    let mut files = Vec::new();
    match options.target {
        Target::Claude => {
            let (scoped, always): (Vec<&Entry<'_>>, Vec<&Entry<'_>>) =
                kept.iter().partition(|entry| !entry.paths.is_empty());
            let mut text = format!("<!-- mpw:compiled {header} -->\n# MPW · {role}\n\n");
            text.push_str(options.role.preface());
            text.push_str("\n\n## Rules\n\n");
            for entry in &always {
                text.push_str(&rule_line(entry, true));
            }
            text.push_str(notice.as_deref().unwrap_or(""));
            if let Some(brief) = &brief {
                text.push('\n');
                text.push_str(brief);
            }
            text.push_str(&trailer);
            files.push(GeneratedFile {
                path: CLAUDE_ALWAYS_FILE.to_owned(),
                content: text.into_bytes(),
                mode: FileMode::Whole,
            });

            let mut groups: BTreeMap<Vec<String>, Vec<&Entry<'_>>> = BTreeMap::new();
            for entry in scoped {
                let mut paths = entry.paths.clone();
                paths.sort();
                paths.dedup();
                groups.entry(paths).or_default().push(entry);
            }
            for (paths, entries) in groups {
                let digest = format!("{:x}", Sha256::digest(paths.join("\n").as_bytes()));
                let mut text = String::from("---\npaths:\n");
                for path in &paths {
                    text.push_str(&format!("  - \"{path}\"\n"));
                }
                text.push_str(&format!("---\n<!-- mpw:compiled {header} -->\n"));
                for entry in entries {
                    text.push_str(&rule_line(entry, true));
                }
                text.push_str(&trailer);
                files.push(GeneratedFile {
                    path: format!(".claude/rules/mpw-paths-{}.md", &digest[..8]),
                    content: text.into_bytes(),
                    mode: FileMode::Whole,
                });
            }
        }
        Target::Codex => {
            let mut text = format!("{BLOCK_BEGIN} {header} -->\n# MPW · {role}\n\n");
            text.push_str(options.role.preface());
            text.push_str("\n\n## Rules\n\n");
            for entry in kept {
                text.push_str(&rule_line(entry, false));
            }
            text.push_str(notice.as_deref().unwrap_or(""));
            if let Some(brief) = &brief {
                text.push('\n');
                text.push_str(brief);
            }
            text.push_str(&trailer);
            text.push_str(BLOCK_END);
            text.push('\n');
            files.push(GeneratedFile {
                path: CODEX_FILE.to_owned(),
                content: text.into_bytes(),
                mode: FileMode::Block,
            });
        }
    }
    files
}

/// `- R-001: one sentence`, with provenance when the agent strips comments.
fn rule_line(entry: &Entry<'_>, with_provenance: bool) -> String {
    let scope = if with_provenance || entry.paths.is_empty() {
        String::new()
    } else {
        format!(" [{}]", entry.paths.join(", "))
    };
    let mut line = format!(
        "- {}{scope}: {}",
        entry.label(),
        one_line(&entry.rule.summary)
    );
    if with_provenance {
        line.push_str(&format!(
            " <!-- mpw:rule key={} rev={} -->",
            entry.rule.key, entry.rule.rev
        ));
    }
    line.push('\n');
    line
}

/// Foreign text as one safe line: no control characters, no comment markers, bounded.
fn one_line(text: &str) -> String {
    let mut line: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    while line.contains("<!--") || line.contains("-->") {
        line = line.replace("<!--", "").replace("-->", "");
    }
    if line.chars().count() > MAX_LINE_CHARS {
        line = line.chars().take(MAX_LINE_CHARS - 1).collect::<String>() + "…";
    }
    line
}

/// A comma-separated attr as a list.
fn list_attr(attrs: &crate::record::Attrs, name: &str, owner: &str) -> Result<Vec<String>> {
    if !attrs.contains_key(name) {
        return Ok(Vec::new());
    }
    let text = attr_str(attrs, name)
        .ok_or_else(|| violation(format!("{owner}: attr {name} must be text")))?;
    let items: Vec<String> = text
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect();
    if items.len() > MAX_LIST_ITEMS {
        return Err(violation(format!(
            "{owner}: attr {name} has more than {MAX_LIST_ITEMS} items"
        )));
    }
    Ok(items)
}

/// A list of skill or server names: lowercase slugs.
fn name_list(attrs: &crate::record::Attrs, name: &str, owner: &str) -> Result<Vec<String>> {
    let mut names = list_attr(attrs, name, owner)?;
    for item in &names {
        if !valid_name(item) {
            return Err(violation(format!("{owner}: invalid {name} entry {item:?}")));
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

pub(crate) fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// A relative glob of safe characters: no `..`, no leading `/`, no quotes or braces.
fn valid_glob(glob: &str) -> bool {
    !glob.is_empty()
        && glob.len() <= 200
        && !glob.starts_with('/')
        && glob.split('/').all(|part| part != "..")
        && glob.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/' | b'*' | b'?')
        })
}

/// Whether `glob` can match the task path `path`. A path ending in `/` stands for a
/// directory, and then any glob that could reach into it counts.
fn overlaps(glob: &str, path: &str) -> bool {
    if path.ends_with('/') {
        let prefix = literal_prefix(glob);
        return prefix.starts_with(path) || path.starts_with(prefix);
    }
    glob_match(glob.as_bytes(), path.as_bytes())
}

fn literal_prefix(glob: &str) -> &str {
    let end = glob.find(['*', '?']).unwrap_or(glob.len());
    &glob[..end]
}

/// `*` matches within one path segment, `**` across segments, `?` one character.
pub(crate) fn glob_match(glob: &[u8], text: &[u8]) -> bool {
    match glob.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => {
            let (deep, rest) = match rest.split_first() {
                Some((b'*', after)) => (true, after.strip_prefix(b"/").unwrap_or(after)),
                _ => (false, rest),
            };
            (0..=text.len()).any(|skip| {
                (deep || !text[..skip].contains(&b'/')) && glob_match(rest, &text[skip..])
            })
        }
        Some((b'?', rest)) => text
            .split_first()
            .is_some_and(|(first, tail)| *first != b'/' && glob_match(rest, tail)),
        Some((byte, rest)) => text
            .split_first()
            .is_some_and(|(first, tail)| first == byte && glob_match(rest, tail)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_follow_path_segments() {
        for (glob, path, expected) in [
            ("src/*.rs", "src/a.rs", true),
            ("src/*.rs", "src/ui/a.rs", false),
            ("src/**/*.rs", "src/ui/deep/a.rs", true),
            ("src/**/*.rs", "src/a.rs", true),
            ("**/*.md", "docs/x/y.md", true),
            ("a?c", "abc", true),
            ("a?c", "a/c", false),
            ("docs", "docs", true),
            ("docs", "docs/a", false),
        ] {
            assert_eq!(
                glob_match(glob.as_bytes(), path.as_bytes()),
                expected,
                "{glob} {path}"
            );
        }
    }

    #[test]
    fn a_directory_overlaps_every_glob_that_can_reach_into_it() {
        assert!(overlaps("src/**/*.rs", "src/ui/"));
        assert!(overlaps("src/ui/*.ts", "src/"));
        assert!(!overlaps("docs/**", "src/ui/"));
        assert!(!overlaps("src/ui/*.ts", "src/ui/a.rs"));
        assert!(overlaps("**/*.ts", "src/ui/"));
    }

    #[test]
    fn estimates_round_up_and_strip_what_the_agent_strips() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abc"), 1);
        assert_eq!(estimate_tokens("abcd"), 2);
        let text = "---\npaths:\n  - \"a\"\n---\nkeep <!-- hidden --> this <!-- unclosed";
        assert_eq!(injected_text(text, true), "keep  this ");
        assert_eq!(
            injected_text(text, false),
            "keep <!-- hidden --> this <!-- unclosed"
        );
    }

    #[test]
    fn foreign_text_cannot_open_or_close_comments_or_add_lines() {
        let line = one_line("a <!-- b\n\u{1b}[2J --> c <<!---->!-- d");
        assert!(!line.contains("<!--") && !line.contains("-->") && !line.contains('\n'));
        assert!(!line.contains('\u{1b}'));
        let long = one_line(&"x".repeat(500));
        assert_eq!(long.chars().count(), MAX_LINE_CHARS);
    }

    #[test]
    fn globs_and_names_are_validated() {
        assert!(valid_glob("src/**/*.rs") && valid_glob("README.md"));
        for bad in ["", "/etc", "../x", "a/../b", "a\"b", "{a,b}", "a b"] {
            assert!(!valid_glob(bad), "{bad:?}");
        }
        assert!(valid_name("rust-style") && !valid_name("Rust") && !valid_name("a/b"));
    }
}
