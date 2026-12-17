use axum::{
    body::Bytes,
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::Response,
};
use serde_json::{Map, Value, json};

use super::super::{factory_js_text, native_json};

pub(super) async fn parse(headers: &HeaderMap, body: Bytes) -> Result<Option<Value>, String> {
    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if content_type.contains("multipart/form-data") {
        return multipart_object(content_type, body).await.map(Some);
    }
    if !content_type.contains("application/json") {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&body);
    let text = strip_bom(&text);
    if text.trim_matches(factory_js_text::is_whitespace).is_empty() {
        return Ok(None);
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.to_string().starts_with("number out of range") => {
            let normalized = normalize_overflow_floats(text);
            serde_json::from_str(&normalized).map(Some).map_err(|_| parse_failure(text))
        }
        Err(_) => Err(parse_failure(text)),
    }
}

fn parse_failure(text: &str) -> String {
    mastra_contracts::v8_json_diagnostic::json_parse_error(text)
        .unwrap_or_else(|| "Invalid JSON in request body".to_owned())
}

fn normalize_overflow_floats(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output: Vec<u8> = Vec::with_capacity(text.len());
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let c = bytes[index];
        if in_string {
            output.push(c);
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        match c {
            b'"' => {
                in_string = true;
                output.push(c);
                index += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = index;
                index = scan_number(bytes, index);
                let token = &text[start..index];
                if token.parse::<f64>().is_ok_and(|f| f.is_infinite()) {
                    let sentinel: &[u8] = if token.starts_with('-') {
                        b"-1e308"
                    } else {
                        b"1e308"
                    };
                    output.extend_from_slice(sentinel);
                } else {
                    output.extend_from_slice(&bytes[start..index]);
                }
            }
            _ => {
                output.push(c);
                index += 1;
            }
        }
    }
    String::from_utf8(output).unwrap_or_else(|_| text.to_owned())
}

fn scan_number(bytes: &[u8], mut index: usize) -> usize {
    if bytes.get(index) == Some(&b'-') {
        index += 1;
    }
    while matches!(bytes.get(index), Some(b'0'..=b'9')) {
        index += 1;
    }
    if bytes.get(index) == Some(&b'.') && matches!(bytes.get(index + 1), Some(b'0'..=b'9')) {
        index += 1;
        while matches!(bytes.get(index), Some(b'0'..=b'9')) {
            index += 1;
        }
    }
    if matches!(bytes.get(index), Some(b'e') | Some(b'E')) {
        let mut next = index + 1;
        if matches!(bytes.get(next), Some(b'+') | Some(b'-')) {
            next += 1;
        }
        if matches!(bytes.get(next), Some(b'0'..=b'9')) {
            index = next;
            while matches!(bytes.get(index), Some(b'0'..=b'9')) {
                index += 1;
            }
        }
    }
    index
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

async fn multipart_object(content_type: &str, body: Bytes) -> Result<Value, String> {
    const BAD_FORM: &str = "Failed to parse body as FormData.";
    const BAD_TYPE: &str = "Content-Type was not one of \"multipart/form-data\" or \"application/x-www-form-urlencoded\".";
    let boundary = multer::parse_boundary(content_type).map_err(|error| match error {
        multer::Error::NoMultipart | multer::Error::DecodeContentType(_) => BAD_TYPE.to_owned(),
        _ => BAD_FORM.to_owned(),
    })?;
    let stream = futures_util::stream::once(async move { Ok::<_, std::convert::Infallible>(body) });
    let mut multipart = multer::Multipart::new(stream, boundary);
    let mut fields = Map::new();
    while let Some(field) = multipart.next_field().await.map_err(|_| BAD_FORM)? {
        let Some(name) = field.name() else {
            return Err(BAD_FORM.to_owned());
        };
        if matches!(name, "__proto__" | "prototype" | "constructor") {
            continue;
        }
        let name = name.to_owned();
        let value = if field.file_name().is_some() {
            // File parts reach these schemas as objects rather than text fields.
            // These two endpoints never consume file bytes.
            Value::Object(Map::new())
        } else {
            let bytes = field.bytes().await.map_err(|_| BAD_FORM)?;
            let text = String::from_utf8_lossy(&bytes);
            let text = strip_bom(&text);
            serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
        };
        fields.insert(name, value);
    }
    Ok(Value::Object(fields))
}

pub(super) fn bad_request(headers: &HeaderMap, message: String) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":"body","message":message}]}),
        headers,
    )
}
#[cfg(test)]
mod overflow_tests {
    use super::normalize_overflow_floats;
    use serde_json::Value;

    #[test]
    fn overflowing_float_literals_become_finite_sentinels() {
        let normalized = normalize_overflow_floats(r#"{"page":1e400,"perPage":-1e400}"#);
        assert_eq!(normalized, r#"{"page":1e308,"perPage":-1e308}"#);
        let parsed: Value = serde_json::from_str(&normalized).unwrap();
        assert_eq!(parsed["page"].as_f64(), Some(1e308));
        assert_eq!(parsed["perPage"].as_f64(), Some(-1e308));
    }

    #[test]
    fn in_range_and_string_tokens_are_untouched() {
        let source = r#"{"n":1.5e10,"lit":"1e400","m":9007199254740993}"#;
        assert_eq!(normalize_overflow_floats(source), source);
    }
}
