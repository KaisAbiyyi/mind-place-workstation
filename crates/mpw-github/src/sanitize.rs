//! Cleaning of text that comes from GitHub (`MPW-WP05`: GitHub text is data, not instruction).
//!
//! Titles, check names, logins and error messages are written by people and by other tools.
//! Before any of it is stored or shown, it is reduced to one line of printable text of
//! bounded length, with nothing that can hide or reorder characters. It is only ever kept as
//! a field. No code path parses it for commands.

use sha2::{Digest, Sha256};

/// Longest PR title kept.
pub const MAX_TITLE_CHARS: usize = 200;
/// Longest check name kept.
pub const MAX_CHECK_NAME_CHARS: usize = 100;
/// Longest error message kept.
pub const MAX_MESSAGE_CHARS: usize = 300;

/// Characters that are invisible or change text direction.
fn is_hidden_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// One line of printable text of at most `max_chars` characters.
///
/// Control characters (newlines and tabs included) become spaces, invisible and
/// direction-changing characters are dropped, runs of whitespace collapse to one space, and
/// text over the limit ends in `…`.
pub fn clean_text(input: &str, max_chars: usize) -> String {
    let mut chars: Vec<char> = Vec::new();
    let mut pending_space = false;
    for c in input.chars() {
        if is_hidden_format(c) {
            continue;
        }
        if c.is_control() || c.is_whitespace() {
            pending_space = !chars.is_empty();
            continue;
        }
        if pending_space {
            chars.push(' ');
            pending_space = false;
        }
        chars.push(c);
        if chars.len() > max_chars {
            // Long enough to know it does not fit; no need to read the rest.
            break;
        }
    }
    if chars.len() <= max_chars {
        return chars.into_iter().collect();
    }
    if max_chars == 0 {
        return String::new();
    }
    let kept: String = chars[..max_chars - 1].iter().collect();
    format!("{}…", kept.trim_end())
}

/// Longest login accepted. github.com stops at 39, but Enterprise Managed Users and
/// Enterprise Server logins can be longer.
pub const MAX_LOGIN_LEN: usize = 100;

/// Whether `input` has the shape of a GitHub login.
///
/// ASCII letters, digits, `-`, `_` and `.`, starting with a letter or digit. `_` is how
/// Enterprise Managed Users (`octocat_acme`) are named and `.` appears in Enterprise Server
/// logins from LDAP (`john.doe`). Apps end in `[bot]`.
pub fn is_valid_login(input: &str) -> bool {
    let name = input.strip_suffix("[bot]").unwrap_or(input);
    !name.is_empty()
        && name.len() <= MAX_LOGIN_LEN
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// The identity key of a login read from GitHub.
///
/// A valid login is returned unchanged. Anything else becomes `invalid-login:<hash>`, where
/// the hash is taken over the raw text: distinct odd logins stay distinct, so they can never
/// be merged into one reviewer or commenter, and the `:` keeps the key from ever equalling a
/// real login (such as the account the mirror runs as).
pub fn clean_login(input: &str) -> String {
    if is_valid_login(input) {
        return input.to_owned();
    }
    let digest = Sha256::digest(input.as_bytes());
    let hash: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("invalid-login:{hash}")
}

/// `input` cleaned and wrapped as a Markdown code span, so it cannot format the comment,
/// mention anybody, or link an issue.
pub fn code_span(input: &str, max_chars: usize) -> String {
    let cleaned = clean_text(input, max_chars).replace('`', "'");
    format!("`{cleaned}`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_whitespace_and_control_characters() {
        assert_eq!(clean_text("  a\n\tb \u{0}c  ", 50), "a b c");
        assert_eq!(clean_text("\n\n", 50), "");
    }

    #[test]
    fn drops_direction_overrides_and_invisible_characters() {
        let hostile = "evil\u{202E}gnp.exe\u{200B}\u{FEFF}";
        assert_eq!(clean_text(hostile, 50), "evilgnp.exe");
    }

    #[test]
    fn truncates_with_an_ellipsis_within_the_limit() {
        let cleaned = clean_text(&"x".repeat(50), 10);
        assert_eq!(cleaned.chars().count(), 10);
        assert!(cleaned.ends_with('…'));
        assert_eq!(clean_text("short", 10), "short");
        assert_eq!(clean_text("anything", 0), "");
    }

    #[test]
    fn never_exceeds_the_limit_with_multibyte_text() {
        let cleaned = clean_text(&"é ".repeat(100), 21);
        assert!(cleaned.chars().count() <= 21);
    }

    #[test]
    fn real_logins_of_every_flavour_are_kept_as_they_are() {
        for login in [
            "octo-cat",
            "dependabot[bot]",
            "john.doe",
            "octocat_acme",
            "a",
            "ab--cd",
            &"a".repeat(MAX_LOGIN_LEN),
        ] {
            assert!(is_valid_login(login), "{login}");
            assert_eq!(clean_login(login), login);
        }
    }

    #[test]
    fn invalid_logins_get_distinct_keys_that_never_equal_a_login() {
        let bad = [
            "",
            "-x",
            ".x",
            "_x",
            "a b",
            "a/b",
            "@x",
            "x
@y",
            &"a".repeat(MAX_LOGIN_LEN + 1),
        ];
        let keys: Vec<String> = bad.iter().map(|login| clean_login(login)).collect();
        for (login, key) in bad.iter().zip(&keys) {
            assert!(!is_valid_login(login), "{login:?}");
            assert!(key.starts_with("invalid-login:"), "{key}");
            assert!(!is_valid_login(key), "a key must never pass as a login");
            assert_eq!(&clean_login(login), key, "stable for the same text");
        }
        let unique: std::collections::BTreeSet<_> = keys.iter().collect();
        assert_eq!(unique.len(), keys.len(), "distinct logins stay distinct");
    }

    #[test]
    fn code_span_neutralizes_markdown_mentions_and_backticks() {
        assert_eq!(code_span("@someone #12 `x`", 50), "`@someone #12 'x'`");
        assert_eq!(code_span("a\nb", 50), "`a b`");
    }
}
