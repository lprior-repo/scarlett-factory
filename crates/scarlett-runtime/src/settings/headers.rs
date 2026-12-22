use serde_json::Value;

use crate::settings::js::{Obj, field, js_trim, string_value};

pub const MAX_CUSTOM_PROVIDER_HEADERS: usize = 20;
pub const MAX_CUSTOM_PROVIDER_HEADER_VALUE_LENGTH: usize = 4096;
const MAX_QUOTED_NAME_LENGTH: usize = 100;

const REFUSED_CUSTOM_PROVIDER_HEADER_NAMES: [&str; 11] = [
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "expect",
    "te",
    "trailer",
    "proxy-connection",
];

fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '!' | '#'
                        | '$'
                        | '%'
                        | '&'
                        | '\''
                        | '*'
                        | '+'
                        | '-'
                        | '.'
                        | '^'
                        | '_'
                        | '`'
                        | '|'
                        | '~'
                )
        })
}

fn has_invalid_value_character(value: &str) -> bool {
    value.chars().any(|c| {
        !(c == '\t' || ('\u{20}'..='\u{7e}').contains(&c) || ('\u{a0}'..='\u{ff}').contains(&c))
    })
}

fn is_control_character(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}')
}

fn quotable_name(name: &str) -> String {
    let units: Vec<u16> = name.encode_utf16().collect();
    let shown: String = String::from_utf16_lossy(&units[..units.len().min(MAX_QUOTED_NAME_LENGTH)])
        .chars()
        .map(|c| if is_control_character(c) { ' ' } else { c })
        .collect();
    if units.len() > MAX_QUOTED_NAME_LENGTH {
        format!("{shown}...")
    } else {
        shown
    }
}

pub fn custom_provider_auth_header_name(auth_scheme: Option<&Value>) -> &'static str {
    if string_value(auth_scheme) == Some("x-api-key") {
        "x-api-key"
    } else {
        "Authorization"
    }
}

pub fn is_custom_provider_auth_scheme(value: Option<&Value>) -> bool {
    matches!(string_value(value), Some("bearer" | "x-api-key"))
}

pub fn custom_provider_header_problem(
    headers: Option<&Value>,
    auth_scheme: Option<&Value>,
) -> Option<String> {
    let Some(Value::Array(list)) = headers else {
        return Some("Custom headers must be a list.".to_string());
    };
    if list.len() > MAX_CUSTOM_PROVIDER_HEADERS {
        return Some(format!(
            "A provider can send at most {MAX_CUSTOM_PROVIDER_HEADERS} custom headers."
        ));
    }
    let auth_header = custom_provider_auth_header_name(auth_scheme).to_ascii_lowercase();
    let mut seen = std::collections::BTreeSet::new();
    for header in list {
        if !matches!(header, Value::Object(_) | Value::Array(_)) {
            return Some("Each custom header needs a name and a value.".to_string());
        }
        let Some(name) = string_value(field(Some(header), "name")) else {
            return Some("Each custom header name must be text.".to_string());
        };
        if !is_header_name(name) {
            return Some(format!(
                "\"{}\" is not a valid header name.",
                quotable_name(name)
            ));
        }
        let lower = name.to_ascii_lowercase();
        if REFUSED_CUSTOM_PROVIDER_HEADER_NAMES.contains(&lower.as_str()) {
            return Some(format!(
                "The {name} header is set by the HTTP client and cannot be sent as a custom header."
            ));
        }
        if lower == auth_header {
            return Some(format!(
                "The {name} header carries the API key for this auth scheme and cannot be sent as a custom header."
            ));
        }
        if !seen.insert(lower) {
            return Some(format!("The {name} header is listed more than once."));
        }
        let Some(value) = field(Some(header), "value") else {
            continue;
        };
        let Some(value) = value.as_str() else {
            return Some(format!("The {name} header value must be text."));
        };
        if js_trim(value).is_empty() {
            return Some(format!("The {name} header has no value."));
        }
        if value.encode_utf16().count() > MAX_CUSTOM_PROVIDER_HEADER_VALUE_LENGTH {
            return Some(format!(
                "The {name} header value is longer than {MAX_CUSTOM_PROVIDER_HEADER_VALUE_LENGTH} characters."
            ));
        }
        if value.contains(['\r', '\n']) {
            return Some(format!(
                "The {name} header value cannot contain a line break."
            ));
        }
        if has_invalid_value_character(value) {
            return Some(format!(
                "The {name} header value can only hold printable characters up to U+00FF."
            ));
        }
    }
    None
}

pub fn merge_headers_ignoring_case(sources: &[Option<&Obj>]) -> Obj {
    let mut merged: Vec<(String, (String, Value))> = Vec::new();
    for source in sources.iter().flatten() {
        for (name, value) in source.iter() {
            let key = name.to_ascii_lowercase();
            merged.retain(|(k, _)| *k != key);
            merged.push((key, (name.clone(), value.clone())));
        }
    }
    let (mut indexed, plain): (Vec<_>, Vec<_>) = merged
        .into_iter()
        .map(|(_, entry)| entry)
        .partition(|(name, _)| is_array_index(name));
    indexed.sort_by_key(|(name, _)| name.parse::<u64>().unwrap_or(u64::MAX));
    indexed.into_iter().chain(plain).collect()
}

fn is_array_index(key: &str) -> bool {
    key.parse::<u32>()
        .is_ok_and(|n| n < u32::MAX && n.to_string() == key)
}
