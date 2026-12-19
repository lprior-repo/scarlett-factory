const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

pub fn js_trim(text: &str) -> &str {
    crate::decisions::js_compat::js_trim(text)
}

pub fn js_to_number(text: &str) -> f64 {
    crate::domain::js_text::js_number(Some(text))
}

pub fn optional_positive_integer(value: Option<&str>) -> Option<u64> {
    let parsed = value.map_or(f64::NAN, js_to_number);
    if parsed.fract() == 0.0 && parsed.abs() <= MAX_SAFE_INTEGER && parsed > 0.0 {
        Some(parsed as u64)
    } else {
        None
    }
}
