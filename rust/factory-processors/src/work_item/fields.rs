use serde_json::Value;

pub fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

pub fn count(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

pub fn commit_sha(value: Option<&Value>) -> Option<&str> {
    let sha = value.and_then(Value::as_str)?;
    let well_formed =
        (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    well_formed.then_some(sha)
}

pub fn ui_origin(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_end_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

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
