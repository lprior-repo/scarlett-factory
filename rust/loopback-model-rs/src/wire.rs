use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::Response;
use serde_json::Value;
use serde_json::json;

pub const CREATED_AT: i64 = 1_700_000_000;
pub const OWNED_BY: &str = "loopback";

pub fn json_response(status: StatusCode, body: Value) -> Response {
    let mut response = Response::new(axum::body::Body::from(body.to_string()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

pub fn sse_response(bytes: Vec<u8>) -> Response {
    let mut response = Response::new(axum::body::Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    response
}

pub fn sse_stream(chunks: &[Value]) -> Vec<u8> {
    let mut bytes = chunks
        .iter()
        .filter_map(|chunk| serde_json::to_string(chunk).ok())
        .map(|line| format!("data: {line}\n\n").into_bytes())
        .flatten()
        .collect::<Vec<u8>>();
    bytes.extend_from_slice(b"data: [DONE]\n\n");
    bytes
}

pub fn error_body(
    message: &str,
    error_type: &str,
    code: Option<&str>,
    param: Option<&str>,
) -> Value {
    json!({
        "error": {
            "message": message,
            "type": error_type,
            "code": code,
            "param": param,
        }
    })
}

pub fn error_response(
    status: StatusCode,
    message: &str,
    error_type: &str,
    code: Option<&str>,
    param: Option<&str>,
) -> Response {
    json_response(status, error_body(message, error_type, code, param))
}

pub fn models_list(model_ids: &[String]) -> Value {
    json!({
        "object": "list",
        "data": model_ids
            .iter()
            .map(|id| json!({
                "id": id,
                "object": "model",
                "created": CREATED_AT,
                "owned_by": OWNED_BY,
            }))
            .collect::<Vec<Value>>(),
    })
}

pub fn status_code(value: u16) -> StatusCode {
    match StatusCode::from_u16(value) {
        Ok(status) => status,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}