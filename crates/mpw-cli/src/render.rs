//! Terminal-safe text and command output.
//!
//! Task, rule and question text is data written by other people or agents. Before it is
//! printed, control and direction-changing characters are removed, and multi-line text is
//! indented so it cannot pass for the CLI's own lines.

use mpw_core::{MpwError, Result};
use serde_json::Value;

const INDENT: &str = "  ";

fn is_unsafe(character: char) -> bool {
    (character.is_control() && character != '\t')
        || matches!(
            character,
            '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// One line of foreign text.
pub fn line(text: &str) -> String {
    text.chars()
        .map(|character| {
            if is_unsafe(character) || character == '\t' {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Foreign text of any length, every line indented.
pub fn block(text: &str) -> String {
    text.lines()
        .map(|part| {
            let clean: String = part
                .chars()
                .map(|character| if is_unsafe(character) { ' ' } else { character })
                .collect();
            format!("{INDENT}{clean}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whole minutes from now until `at_ms`, rounded up, never negative.
pub fn minutes_left(at_ms: i64, now_ms: i64) -> i64 {
    (at_ms.saturating_sub(now_ms).max(0) + 59_999) / 60_000
}

/// The short text, or the complete JSON value with `--json`.
pub fn output(json: bool, text: Vec<String>, value: Value) -> Result<String> {
    if json {
        serde_json::to_string_pretty(&value)
            .map_err(|err| MpwError::ContractViolation(err.to_string()))
    } else {
        Ok(text.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escapes_and_indents_every_line() {
        assert_eq!(line("a\u{1b}[31m\nb\u{202E}c"), "a [31m b c");
        assert_eq!(
            block("one\r\ndispatch: fake\u{7}"),
            "  one\n  dispatch: fake "
        );
    }

    #[test]
    fn rounds_remaining_minutes_up() {
        assert_eq!(minutes_left(60_001, 0), 2);
        assert_eq!(minutes_left(60_000, 0), 1);
        assert_eq!(minutes_left(0, 5), 0);
    }
}
