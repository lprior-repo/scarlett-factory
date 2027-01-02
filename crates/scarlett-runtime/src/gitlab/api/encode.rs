use std::fmt::Write as _;

use super::Query;

pub(super) fn encode_uri_component(text: &str) -> String {
    percent_encode(text, |byte| {
        byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte)
    })
}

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
    let _ = write!(out, "%{byte:02X}");
}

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

pub(super) fn project_path(project_id: &str) -> String {
    let target = match numeric_project_prefix(project_id) {
        Some(target) => target,
        None => project_id,
    };
    format!("/api/v4/projects/{}", encode_uri_component(target))
}

fn numeric_project_prefix(project_id: &str) -> Option<&str> {
    let digits_end = match project_id.bytes().position(|byte| !byte.is_ascii_digit()) {
        Some(end) => end,
        None => project_id.len(),
    };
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
    project_id.get(..digits_end)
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
