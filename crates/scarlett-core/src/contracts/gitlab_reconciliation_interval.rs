pub fn optional_positive_integer(value: Option<&str>) -> Option<u64> {
    let text = value?.trim_matches(crate::contracts::js_whitespace);
    let number = crate::domain::js_text::js_number(Some(text));
    if !crate::contracts::is_safe_integer(number) || number <= 0.0 {
        return None;
    }
    match u64::try_from(number) {
        Ok(integer) => Some(integer),
        Err(_) => None,
    }
}

pub fn gitlab_reconciliation_interval(
    primary: Option<&str>,
    older_data: Option<&str>,
) -> Option<u64> {
    let selected = match primary {
        Some(value)
            if !value
                .trim_matches(crate::contracts::js_whitespace)
                .is_empty() =>
        {
            Some(value)
        }
        _ => older_data,
    };
    optional_positive_integer(selected)
}

#[cfg(test)]
mod tests {
    use super::{gitlab_reconciliation_interval, optional_positive_integer};

    #[test]
    fn parses_js_whitespace_decimal_and_radix_forms() {
        assert_eq!(optional_positive_integer(None), None);
        assert_eq!(
            optional_positive_integer(Some(" \u{feff}42\u{2003}")),
            Some(42)
        );
        assert_eq!(optional_positive_integer(Some("1.2e2")), Some(120));
        assert_eq!(optional_positive_integer(Some("0x2a")), Some(42));
        assert_eq!(optional_positive_integer(Some("0b101010")), Some(42));
        assert_eq!(optional_positive_integer(Some("0o52")), Some(42));
        assert_eq!(
            optional_positive_integer(Some("9007199254740991.0")),
            Some(9_007_199_254_740_991)
        );
    }

    #[test]
    fn rejects_nonpositive_unsafe_and_malformed_numbers() {
        for value in [
            "1e400",
            "0x20000000000000",
            "0b100000000000000000000000000000000000000000000000000000000000000",
            "0o4000000000000000000000",
        ] {
            assert_eq!(optional_positive_integer(Some(value)), None, "{value}");
        }
        for value in [
            "",
            "0",
            "-1",
            "1.5",
            "Infinity",
            "NaN",
            "0x",
            "+0x2a",
            "1e",
            "1e2e3",
            "9007199254740992",
        ] {
            assert_eq!(optional_positive_integer(Some(value)), None, "{value:?}");
        }
        assert_eq!(
            optional_positive_integer(Some("9007199254740991")),
            Some(9_007_199_254_740_991)
        );
    }

    #[test]
    fn primary_nonblank_value_wins_and_blank_primary_uses_older() {
        assert_eq!(
            gitlab_reconciliation_interval(Some("  "), Some("17")),
            Some(17)
        );
        assert_eq!(
            gitlab_reconciliation_interval(Some(" 23 "), Some("17")),
            Some(23)
        );
        assert_eq!(
            gitlab_reconciliation_interval(Some("invalid"), Some("17")),
            None
        );
        assert_eq!(gitlab_reconciliation_interval(None, Some("17")), Some(17));
        assert_eq!(gitlab_reconciliation_interval(None, None), None);
    }
}
