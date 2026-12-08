//! Field readers matching the dist's `text`, `count` and `commitSha` helpers, and the session link
//! builder (`factorySessionUrl`) with its `encodeURIComponent` escaping.

use serde_json::Value;

/// `text(value)`: a non-blank string, returned exactly as written.
pub fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

/// `count(value)`: a number, `None` for any other JSON type.
pub fn count(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

/// `commitSha(value)`: a 40- or 64-digit hex commit id (either case), returned as written.
pub fn commit_sha(value: Option<&Value>) -> Option<&str> {
    let sha = value.and_then(Value::as_str)?;
    let well_formed =
        (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    well_formed.then_some(sha)
}

/// `factoryUiOrigin()`: the configured public origin without trailing slashes, `None` when blank.
pub fn ui_origin(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_end_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// `factorySessionUrl({factoryProjectId, sessionId, threadId})`, `None` without a public origin.
pub fn session_url(
    origin: Option<&str>,
    factory_project_id: &str,
    session_id: &str,
    thread_id: &str,
) -> Option<String> {
    let origin = ui_origin(origin)?;
    Some(format!(
        "{origin}/factories/{}/workspaces/{}/threads/{}",
        encode_uri_component(factory_project_id),
        encode_uri_component(session_id),
        encode_uri_component(thread_id),
    ))
}

/// `encodeURIComponent`: ASCII alphanumerics and `-_.!~*'()` stay, every other UTF-8 byte is escaped.
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
