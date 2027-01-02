use super::Query;
use crate::uri::encode_uri_component;

pub(super) fn query_suffix(query: Query<'_>) -> String {
    let mut pairs = query
        .iter()
        .filter_map(|(key, value)| value.as_deref().map(|value| (*key, value)))
        .peekable();
    if pairs.peek().is_none() {
        return String::new();
    }
    form_urlencoded::Serializer::for_suffix(String::from("?"), 1)
        .extend_pairs(pairs)
        .finish()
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
        assert_eq!(project_path("a b!~*'()/:"), "/api/v4/projects/a%20b!~*'()%2F%3A");
    }

    #[test]
    fn form_encoding_differs_from_uri_component() {
        assert_eq!(query_suffix(&[("iids[]", Some("a b!".into()))]), "?iids%5B%5D=a+b%21");
    }

    #[test]
    fn numeric_prefix_requires_rest_without_terminators() {
        assert_eq!(numeric_project_prefix("12:group/app"), Some("12"));
        assert_eq!(numeric_project_prefix("12:"), None);
        assert_eq!(numeric_project_prefix("12:a\nb"), None);
        assert_eq!(numeric_project_prefix("group/app"), None);
    }
}
