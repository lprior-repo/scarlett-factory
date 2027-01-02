use axum::{
    body::Bytes,
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::Response,
};
use serde_json::{Map, Value, json};

use super::super::{factory_js_text, native_json};

pub(in super::super) async fn parse(
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Option<Value>, String> {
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
    decode_json(text).map(Some)
}

fn decode_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|_| {
        scarlett_core::contracts::v8_json_diagnostic::json_parse_error(text)
            .unwrap_or_else(|| "Invalid JSON in request body".to_owned())
    })
}

pub(super) async fn parse_trace_query(
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Option<Value>, String> {
    use serde_json::value::RawValue;
    type RawFields<'a> = std::collections::BTreeMap<String, &'a RawValue>;
    match parse(headers, body.clone()).await {
        Err(error)
            if headers
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| {
                    v.contains("application/json") && !v.contains("multipart/form-data")
                }) =>
        {
            let text = String::from_utf8_lossy(&body);
            let mut root: RawFields<'_> =
                serde_json::from_str(strip_bom(&text)).map_err(|_| error.clone())?;
            let pagination = root.remove("pagination").ok_or_else(|| error.clone())?;
            let mut fields: RawFields<'_> =
                serde_json::from_str(pagination.get()).map_err(|_| error.clone())?;
            let mut result = Map::new();
            for field in ["page", "perPage"] {
                if let Some(raw) = fields.remove(field) {
                    let parsed = decode_json(raw.get()).or_else(|_| {
                        overflow_pagination_value(raw.get()).ok_or_else(|| error.clone())
                    })?;
                    result.insert(field.to_owned(), parsed);
                }
            }
            let mut root = root
                .into_iter()
                .map(|(key, raw)| decode_json(raw.get()).map(|value| (key, value)))
                .collect::<Result<Map<_, _>, _>>()?;
            root.insert("pagination".to_owned(), Value::Object(result));
            Ok(Some(Value::Object(root)))
        }
        result => result,
    }
}

fn overflow_pagination_value(raw: &str) -> Option<Value> {
    let mut value = factory_js_text::json_value(raw.as_bytes()).ok()?;
    loop {
        match value {
            factory_js_text::JsValue::Array(mut items) if items.len() == 1 => {
                value = items.pop()?
            }
            factory_js_text::JsValue::Number(number) if number.is_infinite() => {
                return Some(Value::String(
                    if number.is_sign_positive() {
                        "Infinity"
                    } else {
                        "-Infinity"
                    }
                    .to_owned(),
                ));
            }
            _ => return None,
        }
    }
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

pub(in super::super) fn bad_request(headers: &HeaderMap, message: String) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":"body","message":message}]}),
        headers,
    )
}
