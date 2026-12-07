//! Port of `session/session-title.js::normalizeSessionTitle`.

pub const MAX_SESSION_TITLE_LENGTH: usize = 80;

/// The JavaScript `\s` / `String.prototype.trim` whitespace set.
pub(crate) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// Collapse runs of whitespace to one space, trim, cap at 80 code points, and
/// trim the end again. `None` when nothing readable remains.
pub fn normalize_session_title(title: &str) -> Option<String> {
    let mut collapsed = String::with_capacity(title.len());
    let mut in_space = false;
    for c in title.chars() {
        if is_js_space(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    let trimmed = collapsed.trim_matches(|c| c == ' ');
    let capped: String = trimmed.chars().take(MAX_SESSION_TITLE_LENGTH).collect();
    let out = capped.trim_end_matches(is_js_space);
    if out.is_empty() {
        None
    } else {
        Some(out.to_owned())
    }
}
