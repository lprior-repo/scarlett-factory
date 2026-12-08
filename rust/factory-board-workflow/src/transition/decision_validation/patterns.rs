//! Hand-written matchers for the regular expressions in `validation.js`. They are ASCII-only:
//! a JS `/i` regex without the `u` flag never folds a non-ASCII character onto an ASCII one.

use super::js::is_js_space;

/// `IDENTIFIER_RE` and `BOARD_IDENTIFIER_RE`: `^[a-z0-9][a-z0-9_-]*$`.
pub(super) fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `SOURCE_REFERENCE_RE`: `^[a-z0-9_][a-z0-9_./-]*#\d+$`.
pub(super) fn is_source_reference(s: &str) -> bool {
    let Some((head, digits)) = s.split_once('#') else {
        return false;
    };
    let mut chars = head.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
}

/// `LOGIN_RE`: `^[a-z0-9_][a-z0-9_.-]*(\[bot\])?$`.
pub(super) fn is_login(s: &str) -> bool {
    let body = match s.len().checked_sub(5) {
        Some(at) if s.is_char_boundary(at) && s[at..].eq_ignore_ascii_case("[bot]") => &s[..at],
        _ => s,
    };
    let mut chars = body.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// `SKILL_NAME_RE`: `^[a-z0-9]+(?:-[a-z0-9]+)*$` (case-sensitive).
pub(super) fn is_skill_name(s: &str) -> bool {
    s.split('-').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// `/^https?:\/\/\S+$/`.
pub(super) fn is_http_url_without_spaces(s: &str) -> bool {
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.chars().any(is_js_space))
}

/// `/^https?:\/\//`.
pub(super) fn starts_with_http_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

/// `SENSITIVE_KEY_RE`, applied to a normalized metadata key.
pub(super) fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "authorization",
        "cookie",
        "credential",
        "password",
        "secret",
        "token",
    ]
    .iter()
    .any(|word| lower.contains(word))
}
