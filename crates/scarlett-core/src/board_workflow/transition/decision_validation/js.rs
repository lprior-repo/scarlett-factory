use serde_json::Value;

use crate::contracts::{js_whitespace, workflow_checkpoint::json_length};

pub(super) fn is_js_space(c: char) -> bool {
    js_whitespace(c)
}

pub(super) use crate::domain::js_text::js_trim;

pub(super) fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}


pub(super) fn json_text_len(value: &Value) -> usize {
    usize::try_from(json_length(value)).unwrap_or(usize::MAX)
}
