use super::factory_js_text::is_whitespace;

const MAX_SESSION_TITLE_LENGTH: usize = 80;

pub(super) fn normalize_session_title(title: &str) -> Option<String> {
    let mut normalized = String::with_capacity(title.len().min(MAX_SESSION_TITLE_LENGTH * 4));
    let mut char_count = 0;
    let mut pending_space = false;
    for c in title.chars() {
        if is_whitespace(c) {
            pending_space = true;
            continue;
        }
        if char_count == MAX_SESSION_TITLE_LENGTH {
            break;
        }
        if pending_space && !normalized.is_empty() {
            if char_count + 1 == MAX_SESSION_TITLE_LENGTH {
                break;
            }
            normalized.push(' ');
            char_count += 1;
        }
        pending_space = false;
        normalized.push(c);
        char_count += 1;
    }
    (!normalized.is_empty()).then_some(normalized)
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
