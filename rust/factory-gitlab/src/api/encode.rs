//! `encodeURIComponent`, `URLSearchParams` serialization, and the project-path rewrite.

use std::fmt::Write as _;

use super::Query;

/// `encodeURIComponent`: unreserved set is ALPHA DIGIT `-_.!~*'()`.
pub(super) fn encode_uri_component(text: &str) -> String {
    percent_encode(text, |byte| {
        byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte)
    })
}

/// `URLSearchParams` serialization: ALPHA DIGIT `*-._` stay, space becomes `+`.
fn form_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte == b' ' {
            out.push('+');
        } else if byte.is_ascii_alphanumeric() || b"*-._".contains(&byte) {
            out.push(char::from(byte));
        } else {
            push_percent(&mut out, byte);
        }
    }
    out
}

fn percent_encode(text: &str, keep: impl Fn(u8) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if keep(byte) {
            out.push(char::from(byte));
        } else {
            push_percent(&mut out, byte);
        }
    }
    out
}

fn push_percent(out: &mut String, byte: u8) {
    // Writing to a String cannot fail.
    let _ = write!(out, "%{byte:02X}");
}

/// `?k=v&...` for every `Some` pair in order, or `""` when none remain (`query.size > 0`).
pub(super) fn query_suffix(query: Query<'_>) -> String {
    let pairs: Vec<String> = query
        .iter()
        .filter_map(|(key, value)| {
            value
                .as_ref()
                .map(|value| format!("{}={}", form_encode(key), form_encode(value)))
        })
        .collect();
    if pairs.is_empty() {
        String::new()
    } else {
        format!("?{}", pairs.join("&"))
    }
}

/// Builds `/api/v4/projects/<id>` for a project identifier.
///
/// The original encodes `projectId` and then rewrites the segment when the
/// decoded value is `<digits>:<rest>`, keeping only `<digits>`. Here the same
/// result is computed from the raw identifier, since decoding undoes encoding.
pub(super) fn project_path(project_id: &str) -> String {
    let target = numeric_project_prefix(project_id).unwrap_or(project_id);
    format!("/api/v4/projects/{}", encode_uri_component(target))
}

/// `^(\d+):(.+)$` without the `m` flag: `.` excludes line terminators.
fn numeric_project_prefix(project_id: &str) -> Option<&str> {
    let digits_end = project_id
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(project_id.len());
    if digits_end == 0 {
        return None;
    }
    let rest = project_id.get(digits_end..)?.strip_prefix(':')?;
    let has_terminator = rest
        .chars()
        .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
    if rest.is_empty() || has_terminator {
        return None;
    }
    Some(&project_id[..digits_end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_component_keeps_js_unreserved_set() {
        assert_eq!(encode_uri_component("a b!~*'()/:"), "a%20b!~*'()%2F%3A");
    }

    #[test]
    fn form_encoding_differs_from_uri_component() {
        assert_eq!(form_encode("iids[]"), "iids%5B%5D");
        assert_eq!(form_encode("a b!"), "a+b%21");
    }

    #[test]
    fn numeric_prefix_requires_rest_without_terminators() {
        assert_eq!(numeric_project_prefix("12:group/app"), Some("12"));
        assert_eq!(numeric_project_prefix("12:"), None);
        assert_eq!(numeric_project_prefix("12:a\nb"), None);
        assert_eq!(numeric_project_prefix("group/app"), None);
    }
}
