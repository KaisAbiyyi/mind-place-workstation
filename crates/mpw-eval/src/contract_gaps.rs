//! Finds names the hidden tests use that the interface contract does not mention. A contract
//! that leaves out a name the tests call makes the task unsolvable for reasons that have
//! nothing to do with the agent (pilot 2: pr-43 left out `report::Comparison` and
//! `Validation::valid`).
//!
//! A name needs to be in the contract when the hidden tests use it and either:
//! 1. It does not exist anywhere in the repository at the parent commit and appears in the PR's
//!    own non-test files, or
//! 2. It is a public item (`pub fn`, `pub const`, `pub struct`, `export function`, …) newly added
//!    by the PR's non-test diff (catching methods/constants such as `as_str`, `load`, `fetch`,
//!    `failures`, `valid`, or `ALL` whose bare name already existed elsewhere at the base commit).
//!
//! Names the tests define for themselves (helpers, local variables) are not in the PR's other
//! files, so they are not asked for. This is a heuristic for the person writing the contract:
//! it reads names, not meaning, and a reviewer decides what to add.
//!
//! Names come from the test code itself (identifiers of three characters or more), from
//! command-line flags inside strings (`--mode`) and from strings that are a single lower-case
//! word (JSON keys such as `"merge_decision"`). Comments and other strings are left out, so
//! expected values and UI copy are not asked for.

use crate::taskset::Task;
use mpw_core::{MpwError, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};

/// What one task's contract is missing.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Gap {
    pub task: String,
    /// Names the hidden tests use that are new in the PR and absent from the contract.
    pub missing: Vec<String>,
}

/// Checks the contracts in `texts` (task id → contract) for every task that has one.
pub fn check(repo: &Path, tasks: &[&Task], texts: &BTreeMap<String, String>) -> Result<Vec<Gap>> {
    let mut gaps = Vec::new();
    for task in tasks {
        let Some(text) = texts.get(&task.id) else {
            continue;
        };
        let needed = needed_names(repo, task)?;
        let said = words(text);
        let missing: Vec<String> = needed
            .into_iter()
            .filter(|name| !said.contains(name))
            .collect();
        gaps.push(Gap {
            task: task.id.clone(),
            missing,
        });
    }
    Ok(gaps)
}

/// The names a contract for `task` should mention.
pub fn needed_names(repo: &Path, task: &Task) -> Result<BTreeSet<String>> {
    let mut used = BTreeSet::new();
    for file in &task.test_files {
        let source = git_show(repo, &task.merge_sha, file)?;
        used.extend(names_in(&source, file.ends_with(".rs")));
    }
    if used.is_empty() {
        return Ok(used);
    }
    let at_base = tree_words(repo, &task.base_sha, &[])?;
    let new: BTreeSet<String> = used.difference(&at_base).cloned().collect();
    let mut needed = if new.is_empty() {
        BTreeSet::new()
    } else {
        let in_change = tree_words(repo, &task.merge_sha, &task.test_files)?;
        new.intersection(&in_change).cloned().collect()
    };
    let declared = added_public_names(repo, task)?;
    needed.extend(used.intersection(&declared).cloned());
    Ok(needed)
}

/// Public items newly declared in the PR's non-test source files (`base_sha..merge_sha`).
fn added_public_names(repo: &Path, task: &Task) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for file in &task.source_files {
        let rust = file.ends_with(".rs");
        let ts = file.ends_with(".ts") || file.ends_with(".tsx");
        if !rust && !ts {
            continue;
        }
        let diff = git_output(
            repo,
            &["diff", "-U0", &task.base_sha, &task.merge_sha, "--", file],
            None,
        )?;
        names.extend(declared_public_names(&String::from_utf8_lossy(&diff), rust));
    }
    Ok(names)
}

/// Extracts newly added public item names from a unified diff of one Rust or TypeScript file.
fn declared_public_names(diff: &str, rust: bool) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in diff.lines() {
        let Some(added) = line.strip_prefix('+') else {
            continue;
        };
        if added.starts_with("++") {
            continue;
        }
        let trimmed = added.trim_start();
        if let Some(name) = if rust {
            rust_pub_item(trimmed)
        } else {
            ts_export_item(trimmed)
        } {
            if name.chars().count() >= 3 {
                names.insert(name.to_owned());
            }
        }
    }
    names
}

fn rust_pub_item(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("pub ")?;
    for prefix in [
        "const fn ",
        "async fn ",
        "unsafe fn ",
        "const unsafe fn ",
        "async unsafe fn ",
        "fn ",
        "struct ",
        "enum ",
        "trait ",
        "type ",
        "mod ",
        "const ",
        "static ",
    ] {
        if let Some(after) = rest.strip_prefix(prefix) {
            return leading_ident(after);
        }
    }
    None
}

fn ts_export_item(line: &str) -> Option<&str> {
    let mut rest = line.strip_prefix("export ")?;
    if let Some(after) = rest.strip_prefix("default ") {
        rest = after;
    }
    if let Some(after) = rest.strip_prefix("async ") {
        rest = after;
    }
    for prefix in [
        "function ",
        "const ",
        "let ",
        "class ",
        "interface ",
        "type ",
        "enum ",
    ] {
        if let Some(after) = rest.strip_prefix(prefix) {
            return leading_ident(after);
        }
    }
    None
}

fn leading_ident(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let end = text
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .unwrap_or(text.len());
    let ident = &text[..end];
    let first = ident.chars().next()?;
    (first.is_ascii_alphabetic() || first == '_').then_some(ident)
}

fn git_show(repo: &Path, sha: &str, file: &str) -> Result<String> {
    let output = Command::new("git")
        .args(["show", &format!("{sha}:{file}")])
        .current_dir(repo)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| MpwError::Unavailable(format!("start git: {err}")))?;
    if !output.status.success() {
        return Err(MpwError::Unavailable(format!(
            "git show {sha}:{file} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Every word and `--flag` in the text files of the tree at `sha`, leaving out the files in
/// `skip`, documentation and Markdown (a name a document mentions is not an interface).
fn tree_words(repo: &Path, sha: &str, skip: &[String]) -> Result<BTreeSet<String>> {
    let listing = git_output(repo, &["ls-tree", "-r", "-z", sha], None)?;
    let mut blobs = Vec::new();
    for entry in listing
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let entry = String::from_utf8_lossy(entry);
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split_whitespace();
        let (Some(_mode), Some("blob"), Some(object)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if skip.iter().any(|file| file == path)
            || path.starts_with("docs/")
            || path.to_ascii_lowercase().ends_with(".md")
        {
            continue;
        }
        blobs.push(object.to_owned());
    }
    let request: String = blobs.iter().map(|object| format!("{object}\n")).collect();
    let batch = git_output(repo, &["cat-file", "--batch"], Some(request.as_bytes()))?;
    let mut words = BTreeSet::new();
    let mut rest = batch.as_slice();
    while let Some(newline) = rest.iter().position(|byte| *byte == b'\n') {
        let header = String::from_utf8_lossy(&rest[..newline]).into_owned();
        rest = &rest[newline + 1..];
        let Some(size) = header
            .split_whitespace()
            .nth(2)
            .and_then(|n| n.parse::<usize>().ok())
        else {
            continue;
        };
        let size = size.min(rest.len());
        let content = &rest[..size];
        rest = &rest[(size + 1).min(rest.len())..];
        if content.len() > 4_000_000 || content.contains(&0) {
            continue;
        }
        collect_words(&String::from_utf8_lossy(content), &mut words);
    }
    Ok(words)
}

fn git_output(repo: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
    use std::io::Write;
    let mut child = Command::new("git")
        .args(args)
        .current_dir(repo)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| MpwError::Unavailable(format!("start git: {err}")))?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        let input = input.to_vec();
        // Written from another thread so a full output pipe cannot stall the write.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let output = child
        .wait_with_output()
        .map_err(|err| MpwError::Unavailable(format!("wait for git: {err}")))?;
    if !output.status.success() {
        return Err(MpwError::Unavailable(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output.stdout)
}

/// Identifiers (`[A-Za-z0-9_]` runs) and `--flags` of `text`.
fn collect_words(text: &str, words: &mut BTreeSet<String>) {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'-' && bytes.get(index + 1) == Some(&b'-') {
            let start = index;
            index += 2;
            while index < bytes.len()
                && (bytes[index].is_ascii_lowercase()
                    || bytes[index].is_ascii_digit()
                    || bytes[index] == b'-')
            {
                index += 1;
            }
            if index > start + 2 {
                words.insert(text[start..index].to_owned());
            }
        } else if byte.is_ascii_alphanumeric() || byte == b'_' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            words.insert(text[start..index].to_owned());
        } else {
            index += 1;
        }
    }
}

/// Every word-like token of `text`, for matching names against a contract.
fn words(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut current = String::new();
    let mut flush = |current: &mut String| {
        if !current.is_empty() {
            let token = std::mem::take(current);
            if let Some(flag) = token.strip_prefix("--") {
                found.insert(flag.to_owned());
            }
            found.insert(token.trim_start_matches('-').to_owned());
            found.insert(token);
        }
    };
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            current.push(ch);
        } else {
            flush(&mut current);
        }
    }
    flush(&mut current);
    found
}

/// Names a test file uses: identifiers in code, flags and single-word keys in strings.
/// `rust` decides how quotes are read: in Rust `'` starts a lifetime or a character, in
/// TypeScript a string.
pub fn names_in(source: &str, rust: bool) -> BTreeSet<String> {
    let chars: Vec<char> = source.chars().collect();
    let mut names = BTreeSet::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        if ch == '/' && next == Some('/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
        } else if !rust && ch == '/' && regex_can_start(&chars, index) {
            // A TypeScript regular expression literal: its text is a pattern, not names.
            index += 1;
            let mut in_class = false;
            while index < chars.len() && chars[index] != '\n' {
                match chars[index] {
                    '\\' => index += 1,
                    '[' => in_class = true,
                    ']' => in_class = false,
                    '/' if !in_class => break,
                    _ => {}
                }
                index += 1;
            }
            index += 1;
        } else if ch == '/' && next == Some('*') {
            index += 2;
            while index + 1 < chars.len() && !(chars[index] == '*' && chars[index + 1] == '/') {
                index += 1;
            }
            index += 2;
        } else if rust
            && ch == 'r'
            && (next == Some('#') || next == Some('"'))
            && !ident_before(&chars, index)
        {
            // Raw string: r"..." or r#"..."#.
            let mut hashes = 0;
            let mut at = index + 1;
            while chars.get(at) == Some(&'#') {
                hashes += 1;
                at += 1;
            }
            if chars.get(at) != Some(&'"') {
                index += 1;
                continue;
            }
            let start = at + 1;
            let mut end = start;
            while end < chars.len() {
                if chars[end] == '"' && (1..=hashes).all(|k| chars.get(end + k) == Some(&'#')) {
                    break;
                }
                end += 1;
            }
            string_names(&chars[start..end.min(chars.len())], &mut names);
            index = end + 1 + hashes;
        } else if ch == '"' || ch == '`' || (!rust && ch == '\'') {
            let start = index + 1;
            let mut end = start;
            while end < chars.len() && chars[end] != ch {
                if chars[end] == '\\' {
                    end += 1;
                }
                end += 1;
            }
            string_names(&chars[start..end.min(chars.len())], &mut names);
            index = end + 1;
        } else if rust && ch == '\'' {
            // A character literal ('x', '\n') is skipped; a lifetime ('a) is just a name.
            if chars.get(index + 2) == Some(&'\'') {
                index += 3;
            } else if next == Some('\\') {
                index += 2;
                while index < chars.len() && chars[index] != '\'' {
                    index += 1;
                }
                index += 1;
            } else {
                index += 1;
            }
        } else if ch.is_alphabetic() || ch == '_' {
            let start = index;
            while index < chars.len() && (chars[index].is_alphanumeric() || chars[index] == '_') {
                index += 1;
            }
            let word: String = chars[start..index].iter().collect();
            if word.chars().count() >= 3 {
                names.insert(word);
            }
        } else {
            index += 1;
        }
    }
    names
}

/// Whether a `/` at `index` starts a regular expression rather than dividing: it does after
/// an opening bracket, an operator or a comma, and at the start of a line.
fn regex_can_start(chars: &[char], index: usize) -> bool {
    if chars.get(index + 1).is_some_and(|c| *c == '/' || *c == '*') {
        return false;
    }
    let before = chars[..index].iter().rev().find(|c| !c.is_whitespace());
    before.is_none_or(|c| "(,=:[!&|?{};+-*%<>~^".contains(*c))
}

fn ident_before(chars: &[char], index: usize) -> bool {
    index > 0 && (chars[index - 1].is_alphanumeric() || chars[index - 1] == '_')
}

/// From a string's content: `--flags`, and the whole string when it is one lower-case word
/// (a JSON key or an enum value such as `needs_you`).
fn string_names(content: &[char], names: &mut BTreeSet<String>) {
    let text: String = content.iter().collect();
    let single = text.len() >= 3
        && text.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if single {
        names.insert(text.clone());
    }
    let mut rest = text.as_str();
    while let Some(at) = rest.find("--") {
        let after = &rest[at + 2..];
        let flag: String = after
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
            .collect();
        let before_ok = at == 0 || !rest[..at].ends_with(|c: char| c.is_alphanumeric());
        if before_ok && flag.len() >= 2 && flag.starts_with(|c: char| c.is_ascii_lowercase()) {
            names.insert(format!("--{flag}"));
        }
        rest = &after[flag.len().min(after.len())..];
        if flag.is_empty() {
            rest = after;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_code_names_flags_and_keys_but_not_comments_or_copy() {
        let rust = r###"
// helper_in_comment is not a name
use mpw_eval::report::{Comparison, Scope};
fn check() {
    let x = report.comparisons[0].mcnemar.p_value; /* block_comment */
    assert!(v.valid());
    run(&["eval", "plan", "--dir", dir, "--json"]);
    assert_eq!(out["merge_decision"], "Review failed");
    let raw = r#"{"pinned_head_sha": 1}"#;
    let c = 'x';
    fn f<'a>(s: &'a str) {}
}
"###;
        let names = names_in(rust, true);
        for wanted in [
            "Comparison",
            "Scope",
            "comparisons",
            "mcnemar",
            "p_value",
            "valid",
            "eval",
            "plan",
            "--dir",
            "--json",
            "merge_decision",
            "check",
        ] {
            assert!(names.contains(wanted), "{wanted} missing from {names:?}");
        }
        for unwanted in [
            "helper_in_comment",
            "block_comment",
            "Review failed",
            "failed",
        ] {
            assert!(!names.contains(unwanted), "{unwanted} should not be read");
        }
        // A raw string's content is a string: only flags and single-word keys come out of it.
        assert!(!names.contains("pinned_head_sha"));

        let ts = "import { terminalText } from '../src/screens/terminal-text.ts';\n\
                  assert.equal(label, 'Kirim ke review');\n\
                  assert.match(text, /Belum ada tugas/);\n\
                  const half = width / 2;\n\
                  client.complete('demo', `x`);\n";
        let names = names_in(ts, false);
        assert!(names.contains("terminalText"));
        assert!(names.contains("complete"));
        assert!(!names.contains("Kirim"));
        assert!(!names.contains("Belum"));
        assert!(names.contains("width") && names.contains("half"));
    }

    #[test]
    fn a_contract_mentions_a_name_as_a_word_or_a_flag() {
        let said =
            words("`Board::home_with(&self, now_ms: i64)` and `mpw eval run --max-trials <n>`");
        for name in [
            "Board",
            "home_with",
            "now_ms",
            "--max-trials",
            "max-trials",
            "eval",
        ] {
            assert!(said.contains(name), "{name} missing from {said:?}");
        }
        assert!(!said.contains("home"));
    }

    #[test]
    fn reads_newly_added_public_rust_and_ts_items_from_diff() {
        let rust_diff = "\
+++ b/crates/mpw-notify/src/outbox.rs
+    pub fn failures(&self, limit: usize) -> Result<Vec<Failure>> {
+    pub const fn as_str(self) -> &'static str {
+    pub const ALL: [Self; 3] = [];
+    pub(crate) fn internal_helper() {}
+    fn private_helper() {}
-    pub fn removed_fn() {}
+pub struct SkillSearchHit {
";
        let found = declared_public_names(rust_diff, true);
        for wanted in ["failures", "as_str", "ALL", "SkillSearchHit"] {
            assert!(found.contains(wanted), "{wanted} missing from {found:?}");
        }
        for unwanted in ["internal_helper", "private_helper", "removed_fn"] {
            assert!(!found.contains(unwanted), "{unwanted} should be skipped");
        }

        let ts_diff = "\
+++ b/ui/src/screens/terminal-text.ts
+export function terminalText() {
+export interface NeedsYouItem {
+function helper() {}
";
        let ts_found = declared_public_names(ts_diff, false);
        assert!(ts_found.contains("terminalText"));
        assert!(ts_found.contains("NeedsYouItem"));
        assert!(!ts_found.contains("helper"));
    }
}
