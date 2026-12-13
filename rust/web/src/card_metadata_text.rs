pub(super) fn trim(value: &str) -> &str {
    value.trim_matches(|c| {
        matches!(
            c,
            '\u{0009}'..='\u{000D}'
                | '\u{0020}'
                | '\u{00A0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
        )
    })
}

pub(super) fn normalize_description(value: &str) -> Option<String> {
    let trimmed = trim(value);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{normalize_description, trim};

    #[test]
    fn matches_pinned_javascript_trim_at_distinguishing_boundaries() {
        assert_eq!(trim("\u{FEFF}\u{00A0} title \u{2029}\u{FEFF}"), "title");
        assert_eq!(trim("\u{0085}title\u{0085}"), "\u{0085}title\u{0085}");
        assert_eq!(trim("\u{180E}title\u{200B}"), "\u{180E}title\u{200B}");
        assert_eq!(
            trim(" lead\u{FEFF}in\u{2002} middle "),
            "lead\u{FEFF}in\u{2002} middle"
        );
        assert_eq!(normalize_description("\u{FEFF}\u{3000}"), None);
        assert_eq!(normalize_description("\u{0085}"), Some("\u{0085}".into()));
    }
}
