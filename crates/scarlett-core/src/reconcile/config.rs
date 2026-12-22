pub fn js_trim(text: &str) -> &str {
    text.trim_matches(crate::contracts::js_whitespace)
}

pub fn js_to_number(text: &str) -> f64 {
    crate::domain::js_text::js_number(Some(text))
}

pub fn optional_positive_integer(value: Option<&str>) -> Option<u64> {
    crate::contracts::gitlab_reconciliation_interval::optional_positive_integer(value)
}
