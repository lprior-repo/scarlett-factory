pub use scarlett_core::domain::js_text::is_whitespace as is_js_whitespace;

pub fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

pub fn js_trim_end(value: &str) -> &str {
    value.trim_end_matches(is_js_whitespace)
}

pub fn js_trim_start(value: &str) -> &str {
    value.trim_start_matches(is_js_whitespace)
}
