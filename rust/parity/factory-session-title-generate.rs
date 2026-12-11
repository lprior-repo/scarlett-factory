//! The pure rules behind the original's sidebar session title normalization: collapse
//! whitespace, cap at 80 code points, and trim the end.

use super::factory_js_text::is_whitespace;

// session-title.ts MAX_SESSION_TITLE_LENGTH, counted in code points.
const MAX_SESSION_TITLE_LENGTH: usize = 80;

/// session-title.ts normalizeSessionTitle: collapse whitespace, cap at 80 code points, trim the end.
pub(super) fn normalize_session_title(title: &str) -> Option<String> {
    let mut collapsed = String::with_capacity(title.len());
    let mut pending_space = false;
    for c in title.chars() {
        if is_whitespace(c) {
            pending_space = true;
            continue;
        }
        if pending_space && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        pending_space = false;
        collapsed.push(c);
    }
    let capped: String = collapsed.chars().take(MAX_SESSION_TITLE_LENGTH).collect();
    let trimmed = capped.trim_end_matches(is_whitespace);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_collapse_whitespace_and_cap_at_eighty_code_points() {
        assert_eq!(
            normalize_session_title("  a \n\t b  "),
            Some("a b".to_owned())
        );
        let long = "🙂".repeat(90);
        let capped = normalize_session_title(&long).unwrap_or_default();
        assert_eq!(capped.chars().count(), 80);
        assert_eq!(normalize_session_title(" \n "), None);
    }
}
