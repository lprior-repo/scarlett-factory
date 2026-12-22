use super::super::{add_cors, native_json};
use super::catalogue::Catalogue;
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
const BODY_LIMIT: usize = 1_048_576;
const BATCH_LIMIT: usize = 64;
pub(super) async fn handle_post(request: Request, catalogue: &Catalogue<'_>) -> Response {
    let headers = request.headers().clone();
    if !accepts_json(&headers) {
        return error_response(
            StatusCode::NOT_ACCEPTABLE,
            "Accept must include application/json",
            &headers,
        );
    }
    if !json_content_type(&headers) {
        return error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
            &headers,
        );
    }
    let bytes = match to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body too large",
                &headers,
            );
        }
    };
    let value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => value,
        Err(_) => {
            return json_rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                -32700,
                "Parse error",
                &headers,
            );
        }
    };
    if let Some(items) = value.as_array() {
        if items.is_empty() || items.len() > BATCH_LIMIT {
            return json_rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                -32600,
                "Invalid Request",
                &headers,
            );
        }
        let mut replies = Vec::with_capacity(items.len());
        for item in items {
            if let Some(reply) = dispatch_message(item, catalogue).await {
                replies.push(reply);
            }
        }
        return if replies.is_empty() {
            accepted(&headers)
        } else {
            native_json(StatusCode::OK, Value::Array(replies), &headers)
        };
    }
    match dispatch_message(&value, catalogue).await {
        Some(reply) => native_json(StatusCode::OK, reply, &headers),
        None => accepted(&headers),
    }
}

async fn dispatch_message(message: &Value, catalogue: &Catalogue<'_>) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(rpc_error(Value::Null, -32600, "Invalid Request"));
    };
    let id = object.get("id");
    let method = object.get("method").and_then(Value::as_str);
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || method.is_none()
        || id.is_some_and(|value| !(value.is_string() || value.is_number()))
    {
        return Some(rpc_error(
            id.cloned().unwrap_or(Value::Null),
            -32600,
            "Invalid Request",
        ));
    }
    let Some(id) = id else {
        return method
            .filter(|method| method.starts_with("notifications/"))
            .map_or_else(
                || Some(rpc_error(Value::Null, -32600, "Invalid Request")),
                |_| None,
            );
    };
    let id = id.clone();
    let params = match object.get("params") {
        None => None,
        Some(Value::Object(params)) => Some(params),
        Some(_) => return Some(rpc_error(id, -32600, "Invalid Request")),
    };
    let result = match method.unwrap_or_default() {
        "initialize" => initialize(params),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(catalogue.tools()),
        "tools/call" => catalogue.call(params).await,
        _ => return Some(rpc_error(id, -32601, "Method not found")),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
        Err((code, message)) => rpc_error(id, code, &message),
    })
}

fn initialize(params: Option<&serde_json::Map<String, Value>>) -> Result<Value, (i64, String)> {
    let params = params.ok_or_else(|| (-32602, "Invalid params".to_owned()))?;
    let version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| (-32602, "Invalid params".to_owned()))?;
    let version = match version {
        "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25" => version,
        _ => "2025-11-25",
    };
    if !params.get("clientInfo").is_some_and(Value::is_object)
        || !params.get("capabilities").is_some_and(Value::is_object)
    {
        return Err((-32602, "Invalid params".to_owned()));
    }
    Ok(json!({
        "protocolVersion":version,
        "capabilities":{"tools":{"listChanged":false}},
        "serverInfo":{"name":"Scarlett","version":env!("CARGO_PKG_VERSION")}
    }))
}
fn accepts_json(headers: &HeaderMap) -> bool {
    headers.get(header::ACCEPT).is_none_or(|value| {
        value.to_str().ok().is_some_and(|accept| {
            accept.split(',').any(|entry| {
                let media = entry.split(';').next().unwrap_or_default().trim();
                media == "application/json" || media == "*/*"
            })
        })
    })
}

fn json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
        })
}

pub(super) fn method_not_allowed(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::METHOD_NOT_ALLOWED, "Method not allowed").into_response();
    response.headers_mut().insert(
        header::ALLOW,
        axum::http::HeaderValue::from_static("POST, OPTIONS"),
    );
    add_cors(headers, response.headers_mut());
    response
}

fn accepted(headers: &HeaderMap) -> Response {
    let mut response = StatusCode::ACCEPTED.into_response();
    add_cors(headers, response.headers_mut());
    response
}

fn error_response(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}
fn json_rpc_error(
    status: StatusCode,
    id: Value,
    code: i64,
    message: &str,
    headers: &HeaderMap,
) -> Response {
    native_json(status, rpc_error(id, code, message), headers)
}
fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
